// ── SINK-AGNOSTIC COLLECTOR TICK LOOP ─────────────────────────────────────────
// Extracted from main.rs's setup() so the same real loop drives the Tauri app
// (emit sink -> app_handle.emit) and the headless cadence probe (recording
// sink). The extraction is strictly behavior-preserving: same 250ms cadence,
// same 4:1 full-poll ratio, same one-PdhCollectQueryData-per-full-tick
// invariant, same catch_unwind/panic-break semantics.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex as StdMutex};
use std::time::{Duration, Instant};

use chrono::Utc;

use crate::collector::snapshot::{
    build_snapshot, compute_sensor_health, is_full_poll_tick, DegradedSensorInputs, MetricsSnapshot,
};
use crate::collector::{commit_cpu, commit_disk_network, commit_gpu, poll};
use crate::sensor::SensorRegistry;
use crate::state::{CollectorState, SafeHistoryStore};

#[derive(Clone, Default)]
pub struct LoopOptions {
    pub window_visible: Option<Arc<AtomicBool>>,
    pub live_cadence_ms: Option<Arc<AtomicU64>>,
    pub wake_signal: Option<Arc<(StdMutex<()>, Condvar)>>,
}

/// Intended live update cadence. History is still committed only on every
/// fourth emitted tick, so this is a 4 Hz live / 1 Hz history schedule.
pub const TICK_INTERVAL: Duration = Duration::from_millis(250);

/// Why a completed collector-loop invocation ended. Production supervision
/// treats `Panicked` as "replace the session"; `Stopped`/`Completed` end
/// supervision without a replacement.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LoopOutcome {
    /// The loop exhausted an explicit `LoopLimit` (probes/tests only).
    Completed,
    /// The cooperative stop flag ended the loop (application shutdown).
    Stopped,
    /// An unexpected panic escaped inside the loop; the payload is the best
    /// human-readable panic description available.
    Panicked(String),
}

fn panic_message(payload: &Box<dyn std::any::Any + Send>) -> String {
    if let Some(text) = payload.downcast_ref::<&'static str>() {
        (*text).to_string()
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else {
        "unknown panic payload".to_string()
    }
}

/// Public form of [`panic_message`] for callers that catch panics outside this
/// module (e.g. the supervised session body wrapper) and need the same
/// best-effort human-readable description for lifecycle reporting.
pub fn panic_message_of(payload: &Box<dyn std::any::Any + Send>) -> String {
    panic_message(payload)
}

/// A bounded run can be limited by ticks for deterministic unit tests or by
/// monotonic wall time for the real-hardware probe. Duration runs begin at the
/// first emitted snapshot so bootstrap/work time cannot shorten the measured
/// observation. Production uses `None`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LoopLimit {
    Ticks(u32),
    Duration(Duration),
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TickTiming {
    pub work_duration: Duration,
    pub deadline_overrun: Duration,
    pub wmi_duration: Duration,
    pub full_poll_duration: Duration,
    pub registry_duration: Duration,
    pub history_lock_duration: Duration,
}

/// Non-blocking WMI bootstrap owned by the collector thread. Core PDH/sysinfo
/// metrics start immediately; WMI retries happen between ticks with bounded
/// exponential backoff and the connection never leaves this MTA thread.
pub struct WmiBootstrap {
    connection: Option<wmi::WMIConnection>,
    attempts: u32,
    next_attempt: Instant,
    wmi_exhausted: bool,
}

impl WmiBootstrap {
    const BASE_BACKOFF: Duration = Duration::from_secs(1);
    const MAX_BACKOFF: Duration = Duration::from_secs(30);
    const MAX_ATTEMPTS: u32 = 8;

    pub fn new() -> Self {
        Self {
            connection: None,
            attempts: 0,
            next_attempt: Instant::now(),
            wmi_exhausted: false,
        }
    }

    pub fn poll(&mut self) -> Option<&wmi::WMIConnection> {
        if self.connection.is_none()
            && self.attempts < Self::MAX_ATTEMPTS
            && Instant::now() >= self.next_attempt
        {
            self.attempts += 1;
            // wmi 0.18 removed `COMLibrary`: `WMIConnection::new()` initializes
            // COM itself (CoIncrementMTAUsage, MTA) when needed and never
            // uninitializes COM on drop. The app-level semantics are unchanged:
            // construction still happens here on the collector session thread,
            // the !Send connection never leaves it, core PDH/sysinfo metrics do
            // not wait for this call (poll() runs between ticks), failures stay
            // bounded by the attempt budget + exponential backoff below.
            match wmi::WMIConnection::new() {
                Ok(connection) => {
                    eprintln!("[WMI] Background thread connection initialized (MTA).");
                    self.connection = Some(connection);
                    self.wmi_exhausted = false;
                }
                Err(error) => {
                    if self.attempts >= Self::MAX_ATTEMPTS {
                        self.wmi_exhausted = true;
                    }
                    let exponent = self.attempts.saturating_sub(1).min(5);
                    let backoff = (Self::BASE_BACKOFF * 2u32.pow(exponent)).min(Self::MAX_BACKOFF);
                    self.next_attempt = Instant::now() + backoff;
                    // Every failed attempt logs exactly one line (at most
                    // MAX_ATTEMPTS total): fully silent middle attempts made
                    // transient WMI outages undiagnosable from stderr alone.
                    let attempt = self.attempts;
                    let max_attempts = Self::MAX_ATTEMPTS;
                    eprintln!("[WMI] attempt {attempt}/{max_attempts} failed: {error:?}; next retry in {backoff:?}");
                }
            }
        }
        self.connection.as_ref()
    }

    pub fn connection(&self) -> Option<&wmi::WMIConnection> {
        self.connection.as_ref()
    }

    pub fn is_exhausted(&self) -> bool {
        self.wmi_exhausted
    }
}

/// Offloads synchronous `Win32_PerfFormattedData_Counters_ThermalZoneInformation`
/// WMI queries onto a dedicated `"wmi-thermal"` MTA background thread so cold
/// WMI stalls never block the 250ms collector tick thread.
struct WmiThermalPoller {
    latest: Arc<StdMutex<(bool, Option<f64>)>>,
    worker_stop: Arc<AtomicBool>,
    worker_paused: Arc<AtomicBool>,
    wake: Arc<(StdMutex<()>, Condvar)>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl WmiThermalPoller {
    const POLL_INTERVAL: Duration = Duration::from_secs(5);

    fn spawn(cpu_vendor: crate::hardware::CpuVendor) -> Self {
        let latest = Arc::new(StdMutex::new((false, None)));
        let worker_stop = Arc::new(AtomicBool::new(false));
        let worker_paused = Arc::new(AtomicBool::new(false));
        let wake = Arc::new((StdMutex::new(()), Condvar::new()));

        let latest_bg = Arc::clone(&latest);
        let stop_bg = Arc::clone(&worker_stop);
        let paused_bg = Arc::clone(&worker_paused);
        let wake_bg = Arc::clone(&wake);

        let handle = match std::thread::Builder::new()
            .name("wmi-thermal".to_string())
            .spawn(move || {
                let mut prober = crate::collector::cpu::CpuTempProber::new(cpu_vendor);
                while !stop_bg.load(Ordering::Acquire) {
                    if paused_bg.load(Ordering::Acquire) {
                        let (lock, cvar) = &*wake_bg;
                        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                        while paused_bg.load(Ordering::Acquire) && !stop_bg.load(Ordering::Acquire)
                        {
                            guard = cvar.wait(guard).unwrap_or_else(|e| e.into_inner());
                        }
                        continue;
                    }
                    let temp = prober.poll();
                    {
                        let mut guard = latest_bg.lock().unwrap_or_else(|e| e.into_inner());
                        *guard = (true, temp);
                    }
                    let (lock, cvar) = &*wake_bg;
                    let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                    if !stop_bg.load(Ordering::Acquire) && !paused_bg.load(Ordering::Acquire) {
                        let _ = cvar
                            .wait_timeout(guard, Self::POLL_INTERVAL)
                            .unwrap_or_else(|e| e.into_inner());
                    }
                }
            }) {
            Ok(handle) => Some(handle),
            Err(_) => {
                *latest.lock().unwrap_or_else(|e| e.into_inner()) = (true, None);
                None
            }
        };

        Self {
            latest,
            worker_stop,
            worker_paused,
            wake,
            handle,
        }
    }

    fn read(&self) -> (bool, Option<f64>) {
        *self.latest.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn set_paused(&self, paused: bool) {
        let prev = self.worker_paused.swap(paused, Ordering::Release);
        if prev != paused {
            let _guard = self.wake.0.lock().unwrap_or_else(|e| e.into_inner());
            self.wake.1.notify_all();
        }
    }
}

impl Drop for WmiThermalPoller {
    fn drop(&mut self) {
        self.worker_stop.store(true, Ordering::Release);
        {
            let _guard = self.wake.0.lock().unwrap_or_else(|e| e.into_inner());
            self.wake.1.notify_all();
        }
        if let Some(handle) = self.handle.take() {
            let deadline = Instant::now() + Duration::from_millis(200);
            while !handle.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            if handle.is_finished() {
                let _ = handle.join();
            }
        }
    }
}

impl Default for WmiBootstrap {
    fn default() -> Self {
        Self::new()
    }
}

/// Advances a deadline without accumulating missed work. If a tick has
/// overrun its deadline (or Windows Sleep / Modern Standby jumped forward),
/// the next tick snaps `now + period` up to the next `period` grid boundary
/// aligned to `loop_epoch`, guaranteeing at least one full `period` of wait
/// without catch-up burst-polling.
pub fn rebase_deadline(previous_deadline: Duration, now: Duration, period: Duration) -> Duration {
    let min_gap = Duration::from_nanos(((period.as_nanos() * 2) / 3).min(u64::MAX as u128) as u64);
    let next = previous_deadline.saturating_add(period);
    if next >= now.saturating_add(min_gap) {
        next
    } else {
        let min_next = now.saturating_add(period);
        let period_ns = period.as_nanos().max(1);
        let step = min_next.as_nanos().saturating_add(period_ns - 1) / period_ns;
        Duration::from_nanos((step.saturating_mul(period_ns)).min(u64::MAX as u128) as u64)
    }
}

fn wait_until_deadline(
    deadline: Instant,
    stop: Option<&AtomicBool>,
    paused: Option<&AtomicBool>,
    wake_signal: Option<&Arc<(StdMutex<()>, Condvar)>>,
) -> bool {
    if let Some(signal) = wake_signal {
        let (lock, cvar) = &**signal;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if stop.is_some_and(|flag| flag.load(Ordering::Acquire)) {
                return false;
            }
            if paused.is_some_and(|flag| flag.load(Ordering::Acquire)) {
                return true;
            }
            let now = Instant::now();
            if now >= deadline {
                return true;
            }
            let remaining = deadline.saturating_duration_since(now);
            let (next_guard, _) = cvar
                .wait_timeout(guard, remaining)
                .unwrap_or_else(|e| e.into_inner());
            guard = next_guard;
        }
    } else {
        loop {
            if stop.is_some_and(|flag| flag.load(Ordering::Acquire)) {
                return false;
            }
            let now = Instant::now();
            if now >= deadline {
                return true;
            }
            std::thread::sleep((deadline - now).min(Duration::from_millis(10)));
        }
    }
}

fn wait_while_paused(
    paused: &AtomicBool,
    stop: Option<&AtomicBool>,
    wake_signal: &Arc<(StdMutex<()>, Condvar)>,
) -> bool {
    let (lock, cvar) = &**wake_signal;
    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    while paused.load(Ordering::Acquire) {
        if stop.is_some_and(|flag| flag.load(Ordering::Acquire)) {
            return false;
        }
        guard = cvar.wait(guard).unwrap_or_else(|e| e.into_inner());
    }
    !stop.is_some_and(|flag| flag.load(Ordering::Acquire))
}

/// Project the history store's monotonic epoch onto a wall-clock origin once.
/// The resulting IPC timestamp remains useful to the frontend/X axis while
/// subsequent samples cannot move backwards when the system clock is adjusted.
pub fn monotonic_timestamp_ms(wall_origin_ms: u64, epoch: Instant, now: Instant) -> u64 {
    wall_origin_ms.saturating_add(now.saturating_duration_since(epoch).as_millis() as u64)
}

/// Runs the real collector tick loop with default options (`LoopOptions::default()`).
#[allow(clippy::too_many_arguments)]
pub fn run_collector_loop(
    state: &mut CollectorState,
    wmi_bootstrap: &mut WmiBootstrap,
    registry: &mut SensorRegistry,
    store: &SafeHistoryStore,
    limit: Option<LoopLimit>,
    stop: Option<&AtomicBool>,
    paused: Option<&AtomicBool>,
    on_timing: impl FnMut(TickTiming),
    on_wmi_ready: impl FnMut(&mut CollectorState, &wmi::WMIConnection),
    emit: impl FnMut(&MetricsSnapshot),
    on_error: impl FnMut(&str),
) -> LoopOutcome {
    run_collector_loop_with_options(
        state,
        wmi_bootstrap,
        registry,
        store,
        limit,
        stop,
        paused,
        LoopOptions::default(),
        on_timing,
        on_wmi_ready,
        emit,
        on_error,
    )
}

/// Runs the real collector tick loop, delivering each built snapshot to `emit`.
///
/// Supports `LoopOptions` for hidden-to-tray CPU diet (`window_visible`),
/// live emission cadence (`live_cadence_ms`), and condition-variable wakeup
/// (`wake_signal`) while preserving the 1 Hz `HistoryStore` commit invariant.
#[allow(clippy::too_many_arguments)]
pub fn run_collector_loop_with_options(
    state: &mut CollectorState,
    wmi_bootstrap: &mut WmiBootstrap,
    registry: &mut SensorRegistry,
    store: &SafeHistoryStore,
    limit: Option<LoopLimit>,
    stop: Option<&AtomicBool>,
    paused: Option<&AtomicBool>,
    options: LoopOptions,
    mut on_timing: impl FnMut(TickTiming),
    mut on_wmi_ready: impl FnMut(&mut CollectorState, &wmi::WMIConnection),
    mut emit: impl FnMut(&MetricsSnapshot),
    mut on_error: impl FnMut(&str),
) -> LoopOutcome {
    if matches!(limit, Some(LoopLimit::Ticks(0))) {
        return LoopOutcome::Completed;
    }
    if stop.is_some_and(|flag| flag.load(Ordering::Acquire)) {
        return LoopOutcome::Stopped;
    }

    // Re-baseline the fresh session's rate counters before the first tick: a
    // recovered session constructs brand-new PDH handles whose rate counters
    // have no baseline (first reading would be a fabricated 0%), and the
    // sysinfo network counters need their delta window reset so the startup or
    // recovery gap cannot aggregate into a single network spike. The first
    // tick's deadline is then offset one full period so every committed value —
    // including the very first — is a genuine ~250ms delta.
    let _ = crate::collector::prime_rate_baselines(state);
    state.network_last_refresh = Instant::now();

    let loop_epoch = Instant::now();
    // History outlives a collector session. Copy its immutable projection once
    // so a recovery after an NTP/user clock adjustment cannot rewind or jump
    // the retained ring. Session deadlines still start at `loop_epoch`.
    let (wall_origin_ms, clock_epoch, mut last_timestamp_ms) = {
        let mut s = store.lock().unwrap_or_else(|e| e.into_inner());
        let (origin, epoch) =
            s.timestamp_clock(Utc::now().timestamp_millis().max(0) as u64, loop_epoch);
        let newest = s.timestamps.back().copied().unwrap_or(0);
        (origin, epoch, newest)
    };
    let mut next_deadline = loop_epoch + TICK_INTERVAL;
    let mut grid_slot: u32 = 0;
    let mut emitted_count: u32 = 0;
    let mut pending_full_poll = false;
    let mut wmi_ready = false;
    let mut thermal_poller: Option<WmiThermalPoller> = None;
    let mut was_paused = false;
    let mut first_emit_epoch: Option<Instant> = None;

    let mut last_pdh_ok = state.pdh.query.is_some();
    let mut last_gpu_read_failed = state.pdh.gpu_3d_counter.is_none();
    let mut last_disk_read_failed = state.pdh.disk_active_counter.is_none();
    let mut last_cpu_temp_available = false;

    loop {
        if matches!(limit, Some(LoopLimit::Ticks(0))) {
            return LoopOutcome::Completed;
        }
        if stop.is_some_and(|flag| flag.load(Ordering::Acquire)) {
            return LoopOutcome::Stopped;
        }
        // Wait until THIS tick's deadline before polling. The rate baselines
        // were primed moments ago; sampling immediately would fabricate a
        // near-zero-delta first reading. Shutdown stays responsive inside
        // wait_until_deadline.
        if !wait_until_deadline(next_deadline, stop, paused, options.wake_signal.as_ref()) {
            return LoopOutcome::Stopped;
        }

        let is_paused = paused.is_some_and(|flag| flag.load(Ordering::Acquire));
        if is_paused {
            was_paused = true;
            if let Some(ref poller) = thermal_poller {
                poller.set_paused(true);
            }
            if let (Some(paused_flag), Some(signal)) = (paused, options.wake_signal.as_ref()) {
                if !wait_while_paused(paused_flag, stop, signal) {
                    return LoopOutcome::Stopped;
                }
                // Resumed from Condvar park: re-prime rate baselines and schedule next tick.
                was_paused = false;
                pending_full_poll = true;
                let window_visible = options
                    .window_visible
                    .as_ref()
                    .is_none_or(|v| v.load(Ordering::Acquire));
                if let Some(ref poller) = thermal_poller {
                    poller.set_paused(!window_visible);
                }
                let _ = crate::collector::prime_rate_baselines(state);
                state.network_last_refresh = Instant::now();
                let now = Instant::now();
                let elapsed_since_epoch = now.saturating_duration_since(loop_epoch);
                let previous_deadline = next_deadline.saturating_duration_since(loop_epoch);
                next_deadline = loop_epoch
                    + rebase_deadline(previous_deadline, elapsed_since_epoch, TICK_INTERVAL);
                continue;
            }
            let now = Instant::now();
            let elapsed_since_epoch = now.saturating_duration_since(loop_epoch);
            let previous_deadline = next_deadline.saturating_duration_since(loop_epoch);
            next_deadline =
                loop_epoch + rebase_deadline(previous_deadline, elapsed_since_epoch, TICK_INTERVAL);
            continue;
        }
        if was_paused {
            was_paused = false;
            pending_full_poll = true;
            let window_visible = options
                .window_visible
                .as_ref()
                .is_none_or(|v| v.load(Ordering::Acquire));
            if let Some(ref poller) = thermal_poller {
                poller.set_paused(!window_visible);
            }
            let _ = crate::collector::prime_rate_baselines(state);
            state.network_last_refresh = Instant::now();
            let now = Instant::now();
            let elapsed_since_epoch = now.saturating_duration_since(loop_epoch);
            let previous_deadline = next_deadline.saturating_duration_since(loop_epoch);
            next_deadline =
                loop_epoch + rebase_deadline(previous_deadline, elapsed_since_epoch, TICK_INTERVAL);
            continue;
        }

        let window_visible = options
            .window_visible
            .as_ref()
            .is_none_or(|v| v.load(Ordering::Acquire));
        let cadence_ms = options
            .live_cadence_ms
            .as_ref()
            .map_or(250, |c| c.load(Ordering::Acquire));

        if let Some(ref poller) = thermal_poller {
            poller.set_paused(!window_visible);
        }

        let full_poll_tick = pending_full_poll || is_full_poll_tick(grid_slot);
        let run_off_tick = !full_poll_tick && window_visible && cadence_ms < 1000;

        if full_poll_tick || run_off_tick {
            if full_poll_tick {
                pending_full_poll = false;
            }
            let tick_started = Instant::now();
            let deadline_overrun = tick_started.saturating_duration_since(next_deadline);
            let thermal_settled = if let Some(ref poller) = thermal_poller {
                let (settled, cached_temp) = poller.read();
                state.cpu_temp_cache = Some((tick_started, cached_temp));
                settled
            } else {
                false
            };
            let tick_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                // Do not make the first core snapshot wait for COM/WMI startup.
                // A connection that is already ready is safe to use; an initial
                // attempt is deferred until after this tick has been emitted.
                let wmi_con = wmi_bootstrap.connection();
                let wmi_exhausted = wmi_bootstrap.is_exhausted();
                // Every 4th tick: full poll (one PdhCollectQueryData). Otherwise: registry
                // only (CPU + GPU, one PdhCollectQueryData in GpuSensorProvider).
                let full_poll_started = Instant::now();
                let raw = if full_poll_tick {
                    Some(poll(&mut *state, wmi_con))
                } else {
                    None
                };
                let full_poll_duration = if full_poll_tick {
                    full_poll_started.elapsed()
                } else {
                    Duration::ZERO
                };
                let registry_started = Instant::now();
                let provider_names = registry.provider_names();
                let reg_raw = if !full_poll_tick {
                    registry.poll_all(&mut *state, wmi_con, next_deadline)
                } else {
                    (0..registry.len()).map(|_| None).collect()
                };
                let registry_duration = if !full_poll_tick {
                    registry_started.elapsed()
                } else {
                    Duration::ZERO
                };

                if let Some(ref r) = raw {
                    last_pdh_ok = r.pdh_ok;
                    last_gpu_read_failed = r.gpu_read_failed;
                    last_disk_read_failed = r.disk_read_failed;
                    last_cpu_temp_available = r.cpu_temp_c.is_some();
                } else {
                    for (name, reg_opt) in provider_names.iter().zip(reg_raw.iter()) {
                        if let Some(r) = reg_opt {
                            match *name {
                                "cpu" => last_cpu_temp_available = r.cpu_temp_c.is_some(),
                                "gpu" => {
                                    last_pdh_ok = r.pdh_ok;
                                    last_gpu_read_failed = r.gpu_read_failed;
                                }
                                _ => {}
                            }
                        }
                    }
                }

                if (thermal_settled || wmi_exhausted) && !last_cpu_temp_available {
                    state.cpu_temp_error_lock.get_or_init(|| {
                        eprintln!("[Thermal] CPU temperature unavailable (Win32_PerfFormattedData_Counters_ThermalZoneInformation not present or empty).");
                    });
                }

                let history_lock_started = Instant::now();
                // ONE timestamp per tick, from the session's monotonic projection.
                // It is handed to both the history ring (full ticks only) and the
                // emitted snapshot, so the value the frontend appends against the
                // payload is identical BY CONSTRUCTION rather than recomputed from
                // a second clock. Clamped non-decreasing across sleep jumps.
                let tick_timestamp_ms =
                    monotonic_timestamp_ms(wall_origin_ms, clock_epoch, Instant::now())
                        .max(last_timestamp_ms);
                last_timestamp_ms = tick_timestamp_ms;
                let snapshot = {
                    let mut s = store.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(ref r) = raw {
                        commit_disk_network(&mut s, r);
                        commit_cpu(&mut s, r);
                        commit_gpu(&mut s, r);
                        s.push_timestamp(tick_timestamp_ms);
                    }
                    registry.commit_all(&mut s, &reg_raw);
                    let has_nvidia_gpu = s.gpu_entries.iter().any(|(key, name, _)| {
                        s.gpu_vendors
                            .get(key)
                            .cloned()
                            .unwrap_or_else(|| crate::hardware::classify_gpu(name).0)
                            == crate::hardware::GpuVendor::Nvidia
                    });
                    let (degraded, unavailable) = compute_sensor_health(&DegradedSensorInputs {
                        pdh_ok: last_pdh_ok,
                        gpu_read_failed: last_gpu_read_failed,
                        disk_read_failed: last_disk_read_failed,
                        wmi_connected: thermal_settled,
                        wmi_exhausted,
                        cpu_temp_available: last_cpu_temp_available,
                        has_nvidia_gpu,
                        nvidia_standby: state.nvidia_standby,
                        nvml_expected_unavailable: state.nvidia_expected_unavailable,
                        nvml_runtime_error: state.nvidia_runtime_error,
                    });
                    s.degraded_sensors = degraded;
                    s.unavailable_sensors = unavailable;
                    build_snapshot(&s, full_poll_tick, tick_timestamp_ms)
                };
                let history_lock_duration = history_lock_started.elapsed();

                (
                    snapshot,
                    TickTiming {
                        work_duration: tick_started.elapsed(),
                        deadline_overrun,
                        wmi_duration: Duration::ZERO,
                        full_poll_duration,
                        registry_duration,
                        history_lock_duration,
                    },
                )
            }));

            match tick_result {
                Ok((snapshot, mut timing)) => {
                    first_emit_epoch.get_or_insert_with(Instant::now);
                    emit(&snapshot);

                    // WMI is optional enrichment. Starting the attempt after the
                    // first snapshot makes CPU/memory/network liveness observable
                    // even when COM/WMI is unavailable or slow to initialize. The
                    // connection remains owned by this MTA collector thread.
                    if !wmi_ready {
                        let wmi_started = Instant::now();
                        let wmi_result =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                if let Some(connection) = wmi_bootstrap.poll() {
                                    on_wmi_ready(&mut *state, connection);
                                    wmi_ready = true;
                                }
                            }));
                        timing.wmi_duration = wmi_started.elapsed();
                        timing.work_duration = tick_started.elapsed();
                        if let Err(payload) = wmi_result {
                            let message = panic_message(&payload);
                            eprintln!("[Collector] WMI bootstrap panicked: {message}");
                            on_error(&message);
                            return LoopOutcome::Panicked(message);
                        }
                        if wmi_ready && thermal_poller.is_none() {
                            let poller = WmiThermalPoller::spawn(state.cpu_identity.vendor.clone());
                            poller.set_paused(!window_visible);
                            thermal_poller = Some(poller);
                        }
                    }
                    on_timing(timing);
                    emitted_count = emitted_count.wrapping_add(1);
                }
                Err(payload) => {
                    let message = panic_message(&payload);
                    eprintln!("[Collector] background thread panicked: {message}");
                    on_error(&message);
                    return LoopOutcome::Panicked(message);
                }
            }
        }

        if let Some(LoopLimit::Ticks(max)) = limit {
            if emitted_count >= max {
                return LoopOutcome::Completed;
            }
        }
        if let Some(LoopLimit::Duration(duration)) = limit {
            if first_emit_epoch.is_some_and(|epoch| epoch.elapsed() >= duration) {
                return LoopOutcome::Completed;
            }
        }

        let now = Instant::now();
        let elapsed_since_epoch = now.saturating_duration_since(loop_epoch);
        let previous_deadline = next_deadline.saturating_duration_since(loop_epoch);
        let new_rel = rebase_deadline(previous_deadline, elapsed_since_epoch, TICK_INTERVAL);
        let period_ns = TICK_INTERVAL.as_nanos().max(1);
        let slots_advanced =
            ((new_rel.saturating_sub(previous_deadline)).as_nanos() / period_ns).max(1) as u32;
        let next_slot = grid_slot.wrapping_add(slots_advanced);
        let skipped_full_slot = !is_full_poll_tick(next_slot)
            && (1..slots_advanced.min(4))
                .any(|offset| is_full_poll_tick(grid_slot.wrapping_add(offset)));
        if skipped_full_slot {
            pending_full_poll = true;
        }
        grid_slot = next_slot;
        next_deadline = loop_epoch + new_rel;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sensor::CpuSensorProvider;
    use crate::state::HistoryStore;

    // Drives run_collector_loop with a bounded tick count (2.3). A real
    // CollectorState is used (precedent: collector/nvidia.rs and collector/mod.rs
    // 5.7) so the test exercises the actual poll/commit/build path; WMI is None
    // and tolerated. Pins that the extraction preserved the 4:1 cadence gate.
    #[test]
    fn test_run_collector_loop_bounded_ticks_preserve_cadence_gate() {
        let mut state = CollectorState::new();
        let mut registry = SensorRegistry::new();
        registry.register(CpuSensorProvider);
        // Production registers GpuSensorProvider only after the profile shows
        // GPUs; keep this headless run CPU-only (matches the 5.7 precedent).
        let store = SafeHistoryStore::new(HistoryStore::new("test"));
        let mut wmi_bootstrap = WmiBootstrap::new();

        let mut emit_count = 0u32;
        let mut on_tick_count = 0u32;
        let mut error_count = 0u32;

        let outcome = run_collector_loop(
            &mut state,
            &mut wmi_bootstrap,
            &mut registry,
            &store,
            Some(LoopLimit::Ticks(8)),
            None,
            None,
            |_timing| {},
            |_state, _wmi| {},
            |snap| {
                emit_count += 1;
                if snap.on_tick {
                    on_tick_count += 1;
                }
            },
            |_msg| {
                error_count += 1;
            },
        );

        assert_eq!(
            outcome,
            LoopOutcome::Completed,
            "a bounded clean run completes"
        );
        assert_eq!(emit_count, 8, "exactly 8 ticks must emit");
        assert_eq!(error_count, 0, "a bounded clean run must not error");
        assert_eq!(
            on_tick_count, 2,
            "ticks 0 and 4 are the full-poll ticks of 8 (4:1 gate preserved)"
        );
    }

    // Drives the REAL run_collector_loop with a provider that panics on its 2nd
    // poll. Assertions: exactly one on_error delivery, no further emits after
    // the panicking tick, and the outcome surfaces as LoopOutcome::Panicked for
    // supervision.
    #[test]
    fn test_run_collector_loop_panicking_provider_emits_one_error_and_stops() {
        use crate::sensor::SensorProvider;
        use crate::state::{HistoryStore, RawPoll};

        struct PanicProvider {
            polls: u32,
        }

        impl SensorProvider for PanicProvider {
            fn poll(
                &mut self,
                _state: &mut CollectorState,
                _wmi_con: Option<&wmi::WMIConnection>,
            ) -> RawPoll {
                self.polls += 1;
                if self.polls == 2 {
                    panic!("synthetic provider panic");
                }
                RawPoll::default()
            }

            fn commit(&mut self, _store: &mut HistoryStore, _raw: &RawPoll) {}

            fn poll_interval(&self) -> std::time::Duration {
                // This test is about panic containment, not provider cadence;
                // make every registry pass eligible so the second pass is
                // deterministic even when the host is under load.
                std::time::Duration::ZERO
            }
        }

        let mut state = CollectorState::new();
        let mut registry = SensorRegistry::new();
        registry.register(CpuSensorProvider);
        registry.register(PanicProvider { polls: 0 });
        let store = SafeHistoryStore::new(HistoryStore::new("test"));
        let mut wmi_bootstrap = WmiBootstrap::new();

        let mut emit_count = 0u32;
        let mut error_messages: Vec<String> = Vec::new();

        let outcome = run_collector_loop(
            &mut state,
            &mut wmi_bootstrap,
            &mut registry,
            &store,
            Some(LoopLimit::Ticks(10)), // the panic must stop the loop well before tick 10
            None,
            None,
            |_timing| {},
            |_state, _wmi| {},
            |_snap| emit_count += 1,
            |msg| error_messages.push(msg.to_string()),
        );

        // Cadence: tick 0 is a full poll (emit, provider untouched), tick 1 is
        // the provider's 1st poll (emit), tick 2 is its 2nd poll → panics.
        assert_eq!(
            emit_count, 2,
            "no emits may happen after the panicking tick"
        );
        assert_eq!(
            error_messages,
            vec!["synthetic provider panic".to_string()],
            "exactly one on_error with actual panic payload and the loop must stop"
        );
        // The panic must be surfaced to supervision with a descriptive payload
        // so the supervisor can replace the session instead of failing silently.
        assert_eq!(
            outcome,
            LoopOutcome::Panicked("synthetic provider panic".to_string()),
            "the synthetic panic payload must reach the caller"
        );
    }

    #[test]
    fn test_rebase_deadline_skips_missed_periods_without_catch_up_burst() {
        let period = Duration::from_millis(250);
        assert_eq!(
            rebase_deadline(
                Duration::from_millis(250),
                Duration::from_millis(260),
                period
            ),
            Duration::from_millis(500)
        );
        assert_eq!(
            rebase_deadline(
                Duration::from_millis(250),
                Duration::from_millis(1_250),
                period
            ),
            Duration::from_millis(1_500)
        );
        // Sleep / Modern Standby jump landing mid-grid snaps `now + period` up to grid boundary
        assert_eq!(
            rebase_deadline(
                Duration::from_millis(250),
                Duration::from_millis(3_600_123),
                period
            ),
            Duration::from_millis(3_600_500)
        );
        assert_eq!(
            rebase_deadline(
                Duration::from_millis(250),
                Duration::from_millis(500),
                period
            ),
            Duration::from_millis(750)
        );
        // Overrun near a grid boundary (e.g. finishing at 1179ms, 71ms before 1250ms)
        // must skip 1250ms and land at 1500ms so wait >= period and result % period == 0.
        let overrun_now = Duration::from_millis(1_179);
        let rebased = rebase_deadline(Duration::from_millis(250), overrun_now, period);
        assert_eq!(rebased, Duration::from_millis(1_500));
        assert!(rebased - overrun_now >= period);
        assert_eq!(rebased.as_nanos() % period.as_nanos(), 0);

        // Long full-poll work finishing with < 2/3 period remaining (e.g. 160ms work after
        // 250ms deadline -> 410ms, leaving 90ms < 166.67ms before 500ms) must skip 500ms
        // and land at 750ms (340ms wait >= 166.67ms) so cadence_probe never sees a <150ms interval.
        let long_poll_now = Duration::from_millis(410);
        let rebased_long = rebase_deadline(Duration::from_millis(250), long_poll_now, period);
        assert_eq!(rebased_long, Duration::from_millis(750));
        assert!(rebased_long - long_poll_now >= Duration::from_millis(166));
    }

    #[test]
    fn test_monotonic_timestamp_projection_never_moves_backwards() {
        let epoch = Instant::now();
        let earlier = monotonic_timestamp_ms(1_000_000, epoch, epoch + Duration::from_millis(250));
        let later = monotonic_timestamp_ms(1_000_000, epoch, epoch + Duration::from_millis(500));
        assert_eq!(earlier, 1_000_250);
        assert_eq!(later, 1_000_500);
        assert!(later >= earlier);
    }

    #[test]
    fn test_replacement_sessions_use_retained_history_clock_for_ring_and_live() {
        let mut history = HistoryStore::new("test");
        // A deliberately distinct history origin models an earlier session
        // followed by a wall-clock adjustment without changing the host clock.
        let origin = 9_000_000_000_000;
        history.timestamp_clock(origin, Instant::now());
        let store = SafeHistoryStore::new(history);
        let mut previous = origin;
        for _ in 0..2 {
            let mut state = CollectorState::new();
            let mut registry = SensorRegistry::new();
            registry.register(CpuSensorProvider);
            let mut wmi = WmiBootstrap::new();
            let mut emitted = None;
            let outcome = run_collector_loop(
                &mut state,
                &mut wmi,
                &mut registry,
                &store,
                Some(LoopLimit::Ticks(1)),
                None,
                None,
                |_| {},
                |_, _| {},
                |snapshot| {
                    emitted = Some(snapshot.timestamp_ms);
                },
                |_| {},
            );
            assert_eq!(outcome, LoopOutcome::Completed);
            let timestamp = emitted.expect("a session must emit its first full tick");
            assert!(
                timestamp > previous,
                "replacement discarded the retained history clock"
            );
            let history = store.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(history.timestamps.back(), Some(&timestamp));
            previous = timestamp;
        }
    }

    // REGRESSION (first-poll timing): a fresh/recovered session primes its
    // rate baselines, then MUST wait out the full initial tick deadline before
    // the first poll/commit. The pre-fix loop entered the poll body before any
    // wait, producing a near-zero-delta first reading microseconds after
    // priming. The threshold is 3/4 of TICK_INTERVAL: the fixed loop lands at
    // ~250ms (+ poll work), the buggy one at single-digit milliseconds — no
    // realistic scheduling jitter bridges that gap.
    #[test]
    fn test_first_poll_waits_for_initial_deadline_after_rate_priming() {
        let mut state = CollectorState::new();
        let mut registry = SensorRegistry::new();
        registry.register(CpuSensorProvider);
        let store = SafeHistoryStore::new(HistoryStore::new("test"));
        let mut wmi_bootstrap = WmiBootstrap::new();

        let started = Instant::now();
        let mut emit_times: Vec<Duration> = Vec::new();

        let outcome = run_collector_loop(
            &mut state,
            &mut wmi_bootstrap,
            &mut registry,
            &store,
            Some(LoopLimit::Ticks(2)),
            None,
            None,
            |_timing| {},
            |_state, _wmi| {},
            |_snap| {
                emit_times.push(started.elapsed());
            },
            |_msg| {},
        );

        assert_eq!(outcome, LoopOutcome::Completed);
        assert_eq!(emit_times.len(), 2);
        let first = emit_times[0];
        let floor = TICK_INTERVAL - TICK_INTERVAL / 4;
        assert!(
            first >= floor,
            "first poll fired {first:?} after baseline priming — a fresh session must wait for its initial {TICK_INTERVAL:?} deadline before polling"
        );
        let second = emit_times[1];
        // Grid bound, NOT a gap bound. The loop schedules on a fixed deadline
        // grid (`deadline_k >= epoch + k * TICK_INTERVAL`; `rebase_deadline`
        // only ever moves a deadline right), so `deadline_2` is at least two
        // full periods after priming at any load — and `started` precedes the
        // loop epoch, so this threshold is a strict lower bound. A gap-based
        // bound (`second >= first + floor`) is UNSOUND: when tick 0 is
        // delayed by scheduling load but lands before its successor's grid
        // point, the second emit legitimately closes up behind it (observed:
        // first ~430ms, second 614.78ms on a healthy grid). That contradicts
        // collector-time-fidelity's contract — "Work time SHALL NOT be added
        // to the period… the next scheduled tick is due at the next 250 ms
        // deadline from the monotonic schedule, not 330 ms after the prior
        // start". The pre-fix loop still trips this bound: both of its polls
        // landed inside one period.
        assert!(
            second >= TICK_INTERVAL * 2,
            "second poll fired {second:?} after priming — cadence collapsed (must respect the {TICK_INTERVAL:?} deadline grid)"
        );
    }

    #[test]
    fn test_run_collector_loop_honors_stop_before_startup_work() {
        let mut state = CollectorState::new();
        let mut registry = SensorRegistry::new();
        registry.register(CpuSensorProvider);
        let store = SafeHistoryStore::new(HistoryStore::new("test"));
        let mut wmi_bootstrap = WmiBootstrap::new();
        let stop = AtomicBool::new(true);
        let mut emits = 0_u32;

        let outcome = run_collector_loop(
            &mut state,
            &mut wmi_bootstrap,
            &mut registry,
            &store,
            None,
            Some(&stop),
            None,
            |_| {},
            |_, _| {},
            |_| emits += 1,
            |_| {},
        );

        assert_eq!(
            emits, 0,
            "a stop requested during app shutdown must prevent a new tick"
        );
        assert_eq!(
            outcome,
            LoopOutcome::Stopped,
            "shutdown reports a cooperative stop"
        );
    }

    #[test]
    fn test_run_collector_loop_pauses_without_emitting_and_resumes_cleanly() {
        let mut state = CollectorState::new();
        let mut registry = SensorRegistry::new();
        registry.register(CpuSensorProvider);
        let store = SafeHistoryStore::new(HistoryStore::new("test"));
        let mut wmi_bootstrap = WmiBootstrap::new();
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let paused = std::sync::Arc::new(AtomicBool::new(true));
        let emits = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));

        let unpause_thread = std::thread::spawn({
            let paused = std::sync::Arc::clone(&paused);
            let stop = std::sync::Arc::clone(&stop);
            let emits = std::sync::Arc::clone(&emits);
            move || {
                std::thread::sleep(Duration::from_millis(350));
                // While paused past the first 250ms deadline, zero emits must have occurred.
                assert_eq!(emits.load(Ordering::Relaxed), 0);
                paused.store(false, Ordering::Relaxed);
                std::thread::sleep(Duration::from_millis(700));
                stop.store(true, Ordering::Relaxed);
            }
        });

        let outcome = run_collector_loop(
            &mut state,
            &mut wmi_bootstrap,
            &mut registry,
            &store,
            None,
            Some(&stop),
            Some(&paused),
            |_| {},
            |_, _| {},
            |_| {
                emits.fetch_add(1, Ordering::Relaxed);
            },
            |_| {},
        );

        unpause_thread.join().unwrap();
        assert_eq!(outcome, LoopOutcome::Stopped);
        assert!(
            emits.load(Ordering::Relaxed) >= 1,
            "resuming must emit fresh ticks"
        );
    }

    #[test]
    fn test_wmi_thermal_poller_settle_controls_cpu_temp_unavailable_tag() {
        // Before thermal settles (even after WMI bootstrap connects), "cpu_temp"
        // must NOT be emitted; once settled with None, "cpu_temp" lands in
        // unavailable_sensors while degraded_sensors stays empty.
        let (degraded, unavailable) = compute_sensor_health(&DegradedSensorInputs {
            pdh_ok: true,
            gpu_read_failed: false,
            disk_read_failed: false,
            wmi_connected: false, // reflects thermal_settled = false
            wmi_exhausted: false,
            cpu_temp_available: false,
            has_nvidia_gpu: false,
            nvidia_standby: false,
            nvml_expected_unavailable: false,
            nvml_runtime_error: false,
        });
        assert!(degraded.is_empty());
        assert!(!unavailable.contains(&"cpu_temp".to_string()));

        let (degraded_settled, unavailable_settled) =
            compute_sensor_health(&DegradedSensorInputs {
                pdh_ok: true,
                gpu_read_failed: false,
                disk_read_failed: false,
                wmi_connected: true, // reflects thermal_settled = true
                wmi_exhausted: false,
                cpu_temp_available: false,
                has_nvidia_gpu: false,
                nvidia_standby: false,
                nvml_expected_unavailable: false,
                nvml_runtime_error: false,
            });
        assert!(degraded_settled.is_empty());
        assert_eq!(unavailable_settled, vec!["cpu_temp".to_string()]);

        // Exercise real WmiThermalPoller spawn, pause/read, and bounded Drop.
        let poller = WmiThermalPoller::spawn(crate::hardware::CpuVendor::Unknown);
        poller.set_paused(true);
        let _ = poller.read();
        drop(poller);
    }

    #[test]
    fn test_hidden_window_and_slow_cadence_skip_off_ticks_but_preserve_1hz_history() {
        for (visible, cadence_ms) in [(false, 250u64), (true, 2000u64)] {
            let mut state = CollectorState::new();
            let mut registry = SensorRegistry::new();
            registry.register(CpuSensorProvider);
            let store = SafeHistoryStore::new(HistoryStore::new("test"));
            let mut wmi_bootstrap = WmiBootstrap::new();

            let options = LoopOptions {
                window_visible: Some(Arc::new(AtomicBool::new(visible))),
                live_cadence_ms: Some(Arc::new(AtomicU64::new(cadence_ms))),
                wake_signal: Some(Arc::new((StdMutex::new(()), Condvar::new()))),
            };
            let mut emits = Vec::new();
            let outcome = run_collector_loop_with_options(
                &mut state,
                &mut wmi_bootstrap,
                &mut registry,
                &store,
                Some(LoopLimit::Ticks(2)),
                None,
                None,
                options,
                |_| {},
                |_, _| {},
                |snap| emits.push(snap.on_tick),
                |_| {},
            );
            assert_eq!(outcome, LoopOutcome::Completed);
            // 2 emitted ticks (slots 0 and 4) -> 0 off-tick emits, 2 history samples.
            assert_eq!(emits, vec![true, true]);
            let guard = store.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(guard.timestamps.len(), 2);
            assert_eq!(guard.cpu_history.len(), 2);
        }
    }

    #[test]
    fn test_condvar_wake_signal_stops_paused_loop_promptly() {
        let mut state = CollectorState::new();
        let mut registry = SensorRegistry::new();
        registry.register(CpuSensorProvider);
        let store = SafeHistoryStore::new(HistoryStore::new("test"));
        let mut wmi_bootstrap = WmiBootstrap::new();

        let stop = Arc::new(AtomicBool::new(false));
        let paused = Arc::new(AtomicBool::new(true));
        let wake = Arc::new((StdMutex::new(()), Condvar::new()));

        let stop_bg = Arc::clone(&stop);
        let wake_bg = Arc::clone(&wake);
        let killer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            stop_bg.store(true, Ordering::Relaxed);
            wake_bg.1.notify_all();
        });

        let options = LoopOptions {
            window_visible: None,
            live_cadence_ms: None,
            wake_signal: Some(Arc::clone(&wake)),
        };
        let started = Instant::now();
        let outcome = run_collector_loop_with_options(
            &mut state,
            &mut wmi_bootstrap,
            &mut registry,
            &store,
            None,
            Some(&stop),
            Some(&paused),
            options,
            |_| {},
            |_, _| {},
            |_| {},
            |_| {},
        );
        killer.join().unwrap();
        assert_eq!(outcome, LoopOutcome::Stopped);
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn test_condvar_pause_resume_500_iterations_no_lost_wakeup() {
        use std::sync::atomic::AtomicUsize;

        const ITERATIONS: usize = 500;
        let paused = Arc::new(AtomicBool::new(true));
        let stop = Arc::new(AtomicBool::new(false));
        let wake = Arc::new((StdMutex::new(()), Condvar::new()));
        let completed = Arc::new(AtomicUsize::new(0));

        let waiter = std::thread::spawn({
            let paused = Arc::clone(&paused);
            let stop = Arc::clone(&stop);
            let wake = Arc::clone(&wake);
            let completed = Arc::clone(&completed);
            move || {
                for _ in 0..ITERATIONS {
                    if !wait_while_paused(&paused, Some(&stop), &wake) {
                        return false;
                    }
                    paused.store(true, Ordering::Release);
                    completed.fetch_add(1, Ordering::Release);
                }
                true
            }
        });

        let watchdog_deadline = Instant::now() + Duration::from_secs(5);
        for iter in 0..ITERATIONS {
            while completed.load(Ordering::Acquire) < iter {
                if Instant::now() >= watchdog_deadline {
                    stop.store(true, Ordering::Release);
                    let _guard = wake.0.lock().unwrap_or_else(|e| e.into_inner());
                    wake.1.notify_all();
                    panic!("lost wakeup waiting for iteration {iter} to finish");
                }
                std::thread::yield_now();
            }
            paused.store(false, Ordering::Release);
            let _guard = wake.0.lock().unwrap_or_else(|e| e.into_inner());
            wake.1.notify_all();
        }

        while completed.load(Ordering::Acquire) < ITERATIONS {
            if Instant::now() >= watchdog_deadline {
                stop.store(true, Ordering::Release);
                let _guard = wake.0.lock().unwrap_or_else(|e| e.into_inner());
                wake.1.notify_all();
                panic!("lost wakeup waiting for final iteration");
            }
            std::thread::yield_now();
        }

        assert!(waiter.join().unwrap());
        assert_eq!(completed.load(Ordering::Acquire), ITERATIONS);
    }
}
