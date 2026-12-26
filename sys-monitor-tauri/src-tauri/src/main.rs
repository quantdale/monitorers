// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex as StdMutex};
use sys_monitor_tauri::collector::{
    disk_display_name, physical_disk_list, query_disk_info_ioctl, query_disk_models_wmi,
    query_drive_letter_ioctl, run_collector_loop_with_options, LoopOptions, LoopOutcome,
    MetricsSnapshot, WmiBootstrap,
};
use sys_monitor_tauri::hardware::{
    classify_gpu, disk_kind_of, DiskInfo, DiskKind, GpuInfo, HardwareProfile,
};
use sys_monitor_tauri::sensor::{CpuSensorProvider, GpuSensorProvider, SensorRegistry};
use sys_monitor_tauri::state::{CollectorState, HistoryStore, SafeAppState, SafeHistoryStore};
use sys_monitor_tauri::{
    build_history_payload, clamp_window_secs, lock_status, supervise, CollectorLifecycleState,
    CollectorStatus, HistoryPayload, RecoveryPolicy, SafeCollectorStatus, SessionRunner,
    SessionSignals,
};
use sysinfo::System;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Emitter, Manager, RunEvent};
use tauri_plugin_store::StoreExt;

// ── MANAGED LIFECYCLE FLAGS ──────────────────────────────────────────────────

/// Cooperative shutdown flag for collector sessions (Tauri managed state).
///
/// Tauri resolves managed state by RUST TYPE: `manage()` returns `false` for a
/// type that is already registered and every `State<'_, T>` resolves to that
/// single first-registered value. Independent flags therefore MUST be distinct
/// newtypes so they can never silently alias onto one instance.
#[derive(Clone, Default)]
struct StopFlag(Arc<AtomicBool>);

/// Manual-retry request flag: signaled by the `retry_collection` command,
/// consumed by the supervisor's terminal wait (Tauri managed state).
#[derive(Clone, Default)]
struct RetryRequest(Arc<AtomicBool>);

/// User-controlled pause flag for pausing/resuming telemetry streaming.
#[derive(Clone, Default)]
struct UserPaused(Arc<AtomicBool>);

/// Controls whether closing the main window hides to the system tray instead of exiting.
#[derive(Clone)]
struct MinimizeToTray(Arc<AtomicBool>);

impl Default for MinimizeToTray {
    fn default() -> Self {
        Self(Arc::new(AtomicBool::new(true)))
    }
}

/// Tracks whether the main window is currently visible and unminimized.
#[derive(Clone)]
struct WindowVisible(Arc<AtomicBool>);

impl Default for WindowVisible {
    fn default() -> Self {
        Self(Arc::new(AtomicBool::new(true)))
    }
}

/// Marks an intentional application quit (tray Quit) so CloseRequested does not hide.
#[derive(Clone, Default)]
struct QuittingFlag(Arc<AtomicBool>);

/// Live emission cadence in milliseconds (`250 | 1000 | 2000 | 5000`, default `250`).
#[derive(Clone)]
struct LiveCadenceMs(Arc<AtomicU64>);

impl Default for LiveCadenceMs {
    fn default() -> Self {
        Self(Arc::new(AtomicU64::new(250)))
    }
}

/// Shared condition-variable wake signal for the collector loop.
#[derive(Clone, Default)]
struct CollectorWake(Arc<(StdMutex<()>, Condvar)>);

/// Forces the next 1 Hz `on_tick` snapshot to emit immediately even under slow cadence (`> 1000ms`).
#[derive(Clone, Default)]
struct ForceNextEmit(Arc<AtomicBool>);

/// Optional handle to the tray "Pause Stream" / "Resume Stream" menu item.
#[derive(Clone, Default)]
struct TrayPauseItem(Arc<StdMutex<Option<MenuItem<tauri::Wry>>>>);

/// Holds the collector-supervisor JoinHandle for bounded join on RunEvent::Exit.
#[derive(Default)]
struct SupervisorThread(StdMutex<Option<std::thread::JoinHandle<()>>>);

impl StopFlag {
    fn set(&self) {
        self.0.store(true, Ordering::Release);
    }

    fn load(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    /// Plain-atomic handle for the supervision/session boundary (the
    /// supervisor and sessions speak `Arc<AtomicBool>`, not Tauri state).
    fn signal_arc(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.0)
    }
}

impl RetryRequest {
    fn store(&self, value: bool) {
        self.0.store(value, Ordering::Release);
    }

    fn signal_arc(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.0)
    }
}

impl UserPaused {
    fn load(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    fn store(&self, value: bool) {
        self.0.store(value, Ordering::Release);
    }

    fn signal_arc(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.0)
    }
}

impl MinimizeToTray {
    fn load(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    fn store(&self, value: bool) {
        self.0.store(value, Ordering::Release);
    }
}

impl WindowVisible {
    fn load(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    fn swap(&self, value: bool) -> bool {
        self.0.swap(value, Ordering::AcqRel)
    }

    fn signal_arc(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.0)
    }
}

impl LiveCadenceMs {
    fn load(&self) -> u64 {
        self.0.load(Ordering::Acquire)
    }

    fn store(&self, value: u64) {
        self.0.store(value, Ordering::Release);
    }

    fn signal_arc(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.0)
    }
}

impl CollectorWake {
    fn notify(&self) {
        let _guard = self.0 .0.lock().unwrap_or_else(|e| e.into_inner());
        self.0 .1.notify_all();
    }

    fn signal_arc(&self) -> Arc<(StdMutex<()>, Condvar)> {
        Arc::clone(&self.0)
    }
}

impl ForceNextEmit {
    fn set(&self) {
        self.0.store(true, Ordering::Release);
    }

    fn take(&self) -> bool {
        self.0.swap(false, Ordering::AcqRel)
    }
}

fn normalize_live_cadence(cadence_ms: u64) -> u64 {
    match cadence_ms {
        250 | 1000 | 2000 | 5000 => cadence_ms,
        _ => 250,
    }
}

impl QuittingFlag {
    fn set(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    fn load(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

impl TrayPauseItem {
    fn new(item: Option<MenuItem<tauri::Wry>>) -> Self {
        Self(Arc::new(StdMutex::new(item)))
    }

    fn set_paused_label(&self, paused: bool) {
        let guard = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(item) = guard.as_ref() {
            let label = if paused {
                "Resume Stream"
            } else {
                "Pause Stream"
            };
            let _ = item.set_text(label);
        }
    }
}

impl SupervisorThread {
    fn new(handle: std::thread::JoinHandle<()>) -> Self {
        Self(StdMutex::new(Some(handle)))
    }

    fn take(&self) -> Option<std::thread::JoinHandle<()>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).take()
    }
}

struct LifecycleFlags {
    stop: StopFlag,
    retry: RetryRequest,
    user_paused: UserPaused,
}

/// Registers all lifecycle flags as DISTINCT managed types and fails loudly
/// if any registration is refused — a silently dropped registration would
/// leave the corresponding `State<'_, T>` unresolvable or aliased.
fn register_lifecycle_flags<M: tauri::Manager<R>, R: tauri::Runtime>(
    manager: &M,
) -> LifecycleFlags {
    let stop = StopFlag::default();
    let retry = RetryRequest::default();
    let user_paused = UserPaused::default();
    assert!(
        manager.manage(stop.clone()),
        "StopFlag managed-state registration was refused — lifecycle flags must be distinct managed types"
    );
    assert!(
        manager.manage(retry.clone()),
        "RetryRequest managed-state registration was refused — lifecycle flags must be distinct managed types"
    );
    assert!(
        manager.manage(user_paused.clone()),
        "UserPaused managed-state registration was refused — lifecycle flags must be distinct managed types"
    );
    assert!(
        manager.manage(MinimizeToTray::default()),
        "MinimizeToTray managed-state registration was refused — lifecycle flags must be distinct managed types"
    );
    assert!(
        manager.manage(WindowVisible::default()),
        "WindowVisible managed-state registration was refused — lifecycle flags must be distinct managed types"
    );
    assert!(
        manager.manage(QuittingFlag::default()),
        "QuittingFlag managed-state registration was refused — lifecycle flags must be distinct managed types"
    );
    assert!(
        manager.manage(LiveCadenceMs::default()),
        "LiveCadenceMs managed-state registration was refused — lifecycle flags must be distinct managed types"
    );
    assert!(
        manager.manage(CollectorWake::default()),
        "CollectorWake managed-state registration was refused — lifecycle flags must be distinct managed types"
    );
    assert!(
        manager.manage(ForceNextEmit::default()),
        "ForceNextEmit managed-state registration was refused — lifecycle flags must be distinct managed types"
    );
    LifecycleFlags {
        stop,
        retry,
        user_paused,
    }
}

// ── TAURI COMMAND — INITIAL HISTORY LOAD ────────────────────────────────────

/// Called by the frontend on mount and when the time window changes.
/// Returns the samples whose recorded timestamps fall within `window_secs` of
/// the newest committed sample; incremental updates arrive via
/// "metrics-update".
#[tauri::command]
fn get_history(state: tauri::State<SafeAppState>, window_secs: u64) -> HistoryPayload {
    // window_secs is an unvalidated u64 across the IPC boundary; clamp it to
    // [1, MAX_HISTORY] before slicing (see clamp_window_secs) so a malformed or
    // abusive value can never mean "entire history" or worse.
    let window_secs = clamp_window_secs(window_secs);
    let s = state.lock().unwrap_or_else(|e| e.into_inner());
    build_history_payload(&s, window_secs)
}

// ── TAURI COMMAND — HARDWARE PROFILE ────────────────────────────────────────

/// Returns the hardware profile (CPU, GPUs, disks) for settings/about panel. None until a collector session has run detect().
#[tauri::command]
fn get_hardware_profile(state: tauri::State<SafeAppState>) -> Option<HardwareProfile> {
    let s = state.lock().unwrap_or_else(|e| e.into_inner());
    s.profile.clone()
}

// ── TAURI COMMAND — COLLECTOR LIFECYCLE ─────────────────────────────────────

/// Latest supervised-collector lifecycle status. Lets a late-mounting frontend
/// learn the current state without waiting for the next transition event.
#[tauri::command]
fn get_collector_status(status: tauri::State<SafeCollectorStatus>) -> CollectorStatus {
    lock_status(&status).clone()
}

/// Manual retry for an exhausted recovery budget. A request is honored only
/// while supervision is `Failed`: the retry flag is signaled, a replacement
/// generation is requested, and `Failed` is returned so the caller can tell
/// the honored path from a coalesced one. Outside `Failed` the command is a
/// no-op that echoes the current state back.
///
/// This command resolves ONLY [`RetryRequest`] — never [`StopFlag`]. The two
/// are distinct managed types precisely so this wiring cannot regress.
#[tauri::command]
fn retry_collection(
    retry: tauri::State<'_, RetryRequest>,
    status: tauri::State<SafeCollectorStatus>,
) -> CollectorLifecycleState {
    let current = lock_status(&status);
    if current.state == CollectorLifecycleState::Failed {
        drop(current);
        retry.store(true);
        return CollectorLifecycleState::Failed;
    }
    current.state
}

#[derive(Clone, serde::Serialize)]
struct MonitoringPausedPayload {
    paused: bool,
}

fn apply_monitoring_paused<R: tauri::Runtime>(
    app_handle: &tauri::AppHandle<R>,
    user_paused: &UserPaused,
    paused: bool,
) -> bool {
    user_paused.store(paused);
    if !paused {
        if let Some(force) = app_handle.try_state::<ForceNextEmit>() {
            force.set();
        }
    }
    if let Some(wake) = app_handle.try_state::<CollectorWake>() {
        wake.notify();
    }
    if let Some(tray_item) = app_handle.try_state::<TrayPauseItem>() {
        tray_item.set_paused_label(paused);
    }
    let _ = app_handle.emit("monitoring-paused", MonitoringPausedPayload { paused });
    paused
}

fn sync_window_visibility<R: tauri::Runtime>(app_handle: &tauri::AppHandle<R>, visible: bool) {
    let Some(vis) = app_handle.try_state::<WindowVisible>() else {
        return;
    };
    if vis.swap(visible) == visible {
        return;
    }
    // Hiding the native window need not change WebView2 document visibility.
    let _ = app_handle.emit("window-visibility", visible);
    if visible {
        if let Some(force) = app_handle.try_state::<ForceNextEmit>() {
            force.set();
        }
        let _ = app_handle.emit("window-restored", ());
    }
    if let Some(wake) = app_handle.try_state::<CollectorWake>() {
        wake.notify();
    }
}

#[tauri::command]
fn get_window_visible(visible: tauri::State<'_, WindowVisible>) -> bool {
    visible.load()
}

fn restore_main_window<R: tauri::Runtime>(app_handle: &tauri::AppHandle<R>) {
    if let Some(window) = app_handle.get_webview_window("main") {
        let _ = window.unminimize();
        if window.show().is_ok() {
            sync_window_visibility(app_handle, true);
            let _ = window.set_focus();
        }
    }
}

#[tauri::command]
fn set_monitoring_paused(
    paused: bool,
    user_paused: tauri::State<'_, UserPaused>,
    app_handle: tauri::AppHandle,
) -> bool {
    apply_monitoring_paused(&app_handle, &user_paused, paused)
}

#[tauri::command]
fn get_monitoring_paused(user_paused: tauri::State<'_, UserPaused>) -> bool {
    user_paused.load()
}

#[tauri::command]
fn set_minimize_to_tray(enabled: bool, minimize_to_tray: tauri::State<'_, MinimizeToTray>) {
    minimize_to_tray.store(enabled);
}

#[tauri::command]
fn set_live_cadence(
    cadence_ms: u64,
    cadence: tauri::State<'_, LiveCadenceMs>,
    wake: tauri::State<'_, CollectorWake>,
    force_emit: tauri::State<'_, ForceNextEmit>,
) -> u64 {
    let normalized = normalize_live_cadence(cadence_ms);
    cadence.store(normalized);
    force_emit.set();
    wake.notify();
    normalized
}

#[tauri::command]
fn get_live_cadence(cadence: tauri::State<'_, LiveCadenceMs>) -> u64 {
    cadence.load()
}

fn emit_hardware_profile_ready(app_handle: &tauri::AppHandle, stopping: &AtomicBool) {
    if let Err(error) = app_handle.emit("hardware-profile-ready", ()) {
        static PROFILE_EMIT_ERROR: std::sync::OnceLock<()> = std::sync::OnceLock::new();
        if !stopping.load(Ordering::Relaxed) {
            PROFILE_EMIT_ERROR.get_or_init(|| {
                eprintln!("[Collector] hardware-profile-ready delivery failed: {error}");
            });
        }
    }
}

/// Best-effort append of a fatal collector error to `collector-error.log` in
/// the app-data directory, so a crash leaves a trace that survives relaunch
/// (stderr is invisible in a windowed release build). Never panics; any I/O
/// failure is reported once on stderr and otherwise ignored.
fn persist_collector_error(app_handle: &tauri::AppHandle, msg: &str) {
    let unix_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let line = sys_monitor_tauri::error_log::format_error_line(unix_secs, msg);
    let result = app_handle
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())
        .and_then(|dir| {
            sys_monitor_tauri::error_log::append_capped(
                &dir.join(sys_monitor_tauri::error_log::ERROR_LOG_FILE),
                &line,
                sys_monitor_tauri::error_log::ERROR_LOG_CAP_BYTES,
            )
            .map_err(|e| e.to_string())
        });
    if let Err(error) = result {
        static PERSIST_ERROR: std::sync::OnceLock<()> = std::sync::OnceLock::new();
        PERSIST_ERROR.get_or_init(|| {
            eprintln!("[Collector] could not persist collector-error log: {error}");
        });
    }
}

// ── SUPERVISED SESSION RUNNER ─────────────────────────────────────────────────

/// Production `SessionRunner`: launches one real collector session (fresh
/// `CollectorState`, sensor registry, WMI bootstrap) on its own thread and
/// reports outcomes back to the supervisor. All OS-facing state is constructed
/// per session and discarded when the session ends, so a replacement session
/// never inherits potentially poisoned handles or counters.
struct TauriSessionRunner {
    app_handle: tauri::AppHandle,
    cadence_log: bool,
    paused: Arc<AtomicBool>,
}

impl SessionRunner for TauriSessionRunner {
    fn start(
        &mut self,
        _generation: u32,
        signals: SessionSignals,
    ) -> std::thread::JoinHandle<LoopOutcome> {
        let app_handle = self.app_handle.clone();
        let cadence_log = self.cadence_log;
        let first_emit = signals.first_emit;
        let stop_flag = signals.stop;
        let paused_flag = Arc::clone(&self.paused);

        std::thread::Builder::new()
            .name("collector-session".to_string())
            .spawn(move || {
                // Wrap the entire session body in catch_unwind so a panic during
                // state construction, profile detection, or loop startup becomes
                // a supervised Panicked outcome instead of a silently dead
                // thread with no user-visible indication.
                match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    run_session_body(
                        &app_handle,
                        &stop_flag,
                        &paused_flag,
                        &first_emit,
                        cadence_log,
                    )
                })) {
                    Ok(outcome) => outcome,
                    Err(payload) => LoopOutcome::Panicked(
                        sys_monitor_tauri::collector::panic_message_of(&payload),
                    ),
                }
            })
            .expect("spawning a collector session thread must not fail")
    }
}

/// One supervised collector session: fresh OS-facing state, bootstrap +
/// hardware-profile enrichment, then the shared tick loop until stop/limit.
fn run_session_body(
    app_handle: &tauri::AppHandle,
    stop_flag: &AtomicBool,
    paused_flag: &AtomicBool,
    first_emit: &AtomicBool,
    cadence_log: bool,
) -> LoopOutcome {
    // Fresh session-owned OS state. CollectorState::new() must run after
    // Tauri/winit has initialised COM via CoInitializeEx for PDH/sysinfo init;
    // the WMI connection is opened lazily on this session thread (MTA affinity).
    let mut collector_state = CollectorState::new();

    // Build a useful degraded profile before WMI is available. Core
    // PDH/sysinfo collection must not wait behind WMI startup or retry sleeps.
    // Establish the second PDH sample after CollectorState::new()'s CPU sleep
    // so initial disk/GPU discovery reads valid rate counters.
    let _ = sys_monitor_tauri::collector::collect_pdh(&collector_state);
    let physical = physical_disk_list(&collector_state.sysinfo_disks, &collector_state.pdh);
    let ioctl_disk_info =
        query_disk_info_ioctl(&collector_state.sysinfo_disks, &collector_state.pdh);
    let disk_infos: Option<Vec<DiskInfo>> = if physical.is_empty() {
        None
    } else {
        Some(
            physical
                .iter()
                .map(|(disk_key, kind, sysinfo_name, _drive_index)| {
                    let ioctl = ioctl_disk_info.get(disk_key);
                    let name = ioctl
                        .and_then(|(model, _)| model.as_deref())
                        .filter(|model| !model.trim().is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| sysinfo_name.clone());
                    let kind = ioctl
                        .and_then(|(_, k)| k.clone())
                        .unwrap_or_else(|| disk_kind_of(kind));
                    DiskInfo {
                        key: disk_key.clone(),
                        name,
                        kind,
                    }
                })
                .collect(),
        )
    };
    // Re-detect with PDH-derived GPUs, reusing the CPU identity and DXGI
    // adapter catalog so startup does not repeat DXGI enumeration.
    collector_state.profile = sys_monitor_tauri::hardware::detect_with_cpu(
        Some(&collector_state.pdh),
        disk_infos,
        &collector_state.cpu_identity,
        Some((
            &mut collector_state.gpu_adapters,
            &mut collector_state.gpu_adapters_last_refresh,
        )),
    );
    let profile = &collector_state.profile;
    println!(
        "[HardwareProfile] CPU: {:?} — {}",
        profile.cpu_vendor, profile.cpu_name
    );
    for gpu in &profile.gpus {
        println!(
            "[HardwareProfile] GPU: {} — {:?} {:?}",
            gpu.name, gpu.vendor, gpu.kind
        );
    }
    for disk in &profile.disks {
        println!("[HardwareProfile] Disk: {} — {:?}", disk.name, disk.kind);
    }
    {
        let store = app_handle.state::<SafeHistoryStore>();
        let mut s = store.lock().unwrap_or_else(|e| e.into_inner());
        s.profile = Some(collector_state.profile.clone());
    }
    emit_hardware_profile_ready(app_handle, stop_flag);

    let mut registry = SensorRegistry::new();
    registry.register(CpuSensorProvider);
    // Register GPU polling even when startup discovery reports no GPU; this
    // permits a later hot-plugged adapter to appear without an application
    // restart. The provider is cheap when PDH exposes no GPU counter and never
    // holds the shared history lock.
    registry.register(GpuSensorProvider);

    let store = app_handle.state::<SafeHistoryStore>();
    let window_visible = app_handle.state::<WindowVisible>();
    let live_cadence = app_handle.state::<LiveCadenceMs>();
    let wake = app_handle.state::<CollectorWake>();
    let force_emit = app_handle.state::<ForceNextEmit>();
    // Cadence records start at the first emitted tick, not at app/WMI/profile
    // bootstrap, so startup enrichment cannot make the wall-clock SLO appear late.
    let cadence_epoch = std::cell::Cell::new(None::<std::time::Instant>);
    let last_timing = std::cell::Cell::new(Default::default());
    let full_tick_count = std::cell::Cell::new(0u64);
    let mut wmi_bootstrap = WmiBootstrap::new();
    let loop_options = LoopOptions {
        window_visible: Some(window_visible.signal_arc()),
        live_cadence_ms: Some(live_cadence.signal_arc()),
        wake_signal: Some(wake.signal_arc()),
    };
    run_collector_loop_with_options(
        &mut collector_state,
        &mut wmi_bootstrap,
        &mut registry,
        &store,
        None, // production: loop until stopped
        Some(stop_flag),
        Some(paused_flag),
        loop_options,
        |timing| last_timing.set(timing),
        |state, wmi| {
            // Recompute physical_disk_list from the live disk list inside
            // on_wmi_ready rather than capturing stale startup disks.
            // Prefer synchronous non-admin IOCTL model + NVMe bus kind, using
            // WMI Win32_DiskDrive only as secondary fallback.
            let ioctl_info = query_disk_info_ioctl(&state.sysinfo_disks, &state.pdh);
            let wmi_models = query_disk_models_wmi(Some(wmi));
            let live_physical = physical_disk_list(&state.sysinfo_disks, &state.pdh);
            let enriched_disk_infos: Option<Vec<DiskInfo>> = if live_physical.is_empty() {
                None
            } else {
                Some(
                    live_physical
                        .into_iter()
                        .map(|(disk_key, kind, sysinfo_name, drive_index)| {
                            let ioctl = ioctl_info.get(&disk_key);
                            let name = ioctl
                                .and_then(|(model, _)| model.as_deref())
                                .filter(|model| !model.trim().is_empty())
                                .map(str::to_string)
                                .unwrap_or_else(|| {
                                    disk_display_name(drive_index, &wmi_models, &sysinfo_name)
                                });
                            let kind = ioctl
                                .and_then(|(_, k)| k.clone())
                                .unwrap_or_else(|| disk_kind_of(&kind));
                            DiskInfo {
                                key: disk_key,
                                name,
                                kind,
                            }
                        })
                        .collect(),
                )
            };
            state.profile = sys_monitor_tauri::hardware::detect_with_cpu(
                Some(&state.pdh),
                enriched_disk_infos,
                &state.cpu_identity,
                Some((
                    &mut state.gpu_adapters,
                    &mut state.gpu_adapters_last_refresh,
                )),
            );
            let mut shared = store.lock().unwrap_or_else(|e| e.into_inner());
            shared.profile = Some(state.profile.clone());
            drop(shared);
            emit_hardware_profile_ready(app_handle, stop_flag);
        },
        |snap| {
            // First successful emission marks the session healthy for the
            // supervisor's lifecycle reporting — even when hidden/minimized.
            first_emit.store(true, Ordering::Relaxed);

            let profile_changed = {
                let mut shared = store.lock().unwrap_or_else(|e| e.into_inner());
                match shared.profile.as_ref() {
                    Some(current) => {
                        let mut next = reconcile_profile_with_snapshot(current, snap);
                        enrich_hotplugged_disks(&mut next);
                        if next != *current {
                            shared.profile = Some(next);
                            true
                        } else {
                            false
                        }
                    }
                    None => false,
                }
            };
            if profile_changed {
                emit_hardware_profile_ready(app_handle, stop_flag);
            }
            if cadence_log {
                let epoch = cadence_epoch.get().unwrap_or_else(|| {
                    let now = std::time::Instant::now();
                    cadence_epoch.set(Some(now));
                    now
                });
                let rec = sys_monitor_tauri::cadence::CadenceRecord::from_snapshot(
                    &store,
                    snap.on_tick,
                    epoch.elapsed().as_millis() as u64,
                    last_timing.get(),
                );
                eprintln!("{}", rec.to_json_line());
            }
            let visible = window_visible.load();
            let cadence_due = if !snap.on_tick {
                true
            } else {
                let idx = full_tick_count.get();
                full_tick_count.set(idx.wrapping_add(1));
                let cadence = live_cadence.load().max(1);
                (visible && force_emit.take()) || (idx * 1000).is_multiple_of(cadence)
            };
            if visible && cadence_due {
                if let Err(error) = app_handle.emit("metrics-update", snap) {
                    static METRICS_EMIT_ERROR: std::sync::OnceLock<()> = std::sync::OnceLock::new();
                    if !stop_flag.load(Ordering::Relaxed) {
                        METRICS_EMIT_ERROR.get_or_init(|| {
                            eprintln!("[Collector] metrics-update delivery failed: {error}");
                        });
                    }
                }
            }
        },
        |_msg| {
            // Transient in-loop panics are handled by supervision; terminal
            // persistence & "collector-error" emission happen ONLY when
            // supervision transitions to Failed (or on supervisor panic).
        },
    )
}

fn enrich_hotplugged_disks(profile: &mut HardwareProfile) {
    for disk in &mut profile.disks {
        if disk.kind == DiskKind::Unknown && disk.name == disk.key {
            for token in disk.key.split_whitespace() {
                if let Some((model, kind)) = query_drive_letter_ioctl(token) {
                    if let Some(m) = model.filter(|s| !s.trim().is_empty()) {
                        disk.name = m;
                    }
                    if let Some(k) = kind {
                        disk.kind = k;
                    }
                    break;
                }
            }
        }
    }
}

/// Reconcile the sidebar profile with the stable identities currently present
/// in the committed dashboard snapshot. This is intentionally metadata-only:
/// all PDH/WMI/sysinfo work remains on the collector thread and outside the
/// HistoryStore lock.
fn reconcile_profile_with_snapshot(
    current: &HardwareProfile,
    snapshot: &MetricsSnapshot,
) -> HardwareProfile {
    let gpus = snapshot
        .gpus
        .iter()
        .map(|gpu| {
            let existing = current.gpus.iter().find(|entry| entry.key == gpu.key);
            let vendor = match gpu.vendor.as_str() {
                "nvidia" => sys_monitor_tauri::hardware::GpuVendor::Nvidia,
                "amd" => sys_monitor_tauri::hardware::GpuVendor::Amd,
                "intel" => sys_monitor_tauri::hardware::GpuVendor::Intel,
                _ => existing
                    .filter(|entry| entry.vendor != sys_monitor_tauri::hardware::GpuVendor::Unknown)
                    .map(|entry| entry.vendor.clone())
                    .unwrap_or(sys_monitor_tauri::hardware::GpuVendor::Unknown),
            };
            let kind = existing
                .filter(|entry| entry.kind != sys_monitor_tauri::hardware::GpuKind::Unknown)
                .map(|entry| entry.kind.clone())
                .unwrap_or_else(|| classify_gpu(&gpu.name).1);
            GpuInfo {
                key: gpu.key.clone(),
                name: gpu.name.clone(),
                vendor,
                kind,
            }
        })
        .collect();
    let disks = snapshot
        .disks
        .iter()
        .map(|disk| {
            current
                .disks
                .iter()
                .find(|entry| entry.key == disk.key)
                .cloned()
                .unwrap_or_else(|| DiskInfo {
                    key: disk.key.clone(),
                    // The snapshot contract intentionally carries only the
                    // stable key; physical_disk_list/WMI can enrich the
                    // presentation on the next profile refresh.
                    name: disk.key.clone(),
                    kind: DiskKind::Unknown,
                })
        })
        .collect();
    HardwareProfile {
        cpu_vendor: current.cpu_vendor.clone(),
        cpu_name: current.cpu_name.clone(),
        gpus,
        disks,
    }
}

// ── ENTRY POINT ──────────────────────────────────────────────────────────────

fn main() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            restore_main_window(app);
        }))
        .plugin(tauri_plugin_store::Builder::default().build())
        .plugin(
            tauri_plugin_window_state::Builder::default()
                .with_state_flags(
                    tauri_plugin_window_state::StateFlags::all()
                        .difference(tauri_plugin_window_state::StateFlags::VISIBLE),
                )
                .build(),
        )
        .on_window_event(|window, event| {
            let app = window.app_handle();
            match event {
                tauri::WindowEvent::CloseRequested { api, .. } => {
                    let quitting = app.try_state::<QuittingFlag>().is_some_and(|q| q.load());
                    let minimize = app
                        .try_state::<MinimizeToTray>()
                        .is_some_and(|m| m.load());
                    if !quitting && minimize {
                        api.prevent_close();
                        if window.hide().is_ok() {
                            sync_window_visibility(app, false);
                        }
                    }
                }
                tauri::WindowEvent::Resized(_) | tauri::WindowEvent::Focused(_) => {
                    let visible = window.is_visible().unwrap_or(true)
                        && !window.is_minimized().unwrap_or(false);
                    sync_window_visibility(app, visible);
                }
                _ => {}
            }
        })
        .setup(|app| {
            // Startup fast path: only the CPU brand string is needed here, so
            // build it from a CPU-only sysinfo refresh.
            let probe_system = System::new_with_specifics(
                sysinfo::RefreshKind::nothing()
                    .with_cpu(sysinfo::CpuRefreshKind::everything()),
            );
            let cpu_name = probe_system
                .cpus()
                .first()
                .map(|c| c.brand().to_string())
                .unwrap_or_default();

            let history_store = HistoryStore::new(&cpu_name);
            app.manage(SafeHistoryStore::new(history_store));

            let policy = RecoveryPolicy::production();
            app.manage(SafeCollectorStatus::new(CollectorStatus::initial(
                policy.max_attempts,
            )));

            let flags = register_lifecycle_flags(app);

            // System tray setup
            let open_item =
                MenuItem::with_id(app, "open", "Open Monitorers", true, None::<&str>)?;
            let pause_item =
                MenuItem::with_id(app, "toggle_pause", "Pause Stream", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let tray_menu = Menu::with_items(app, &[&open_item, &pause_item, &quit_item])?;
            app.manage(TrayPauseItem::new(Some(pause_item)));

            let mut tray_builder = TrayIconBuilder::new()
                .menu(&tray_menu)
                .tooltip("Monitorers")
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "open" => restore_main_window(app),
                    "toggle_pause" => {
                        if let Some(user_paused) = app.try_state::<UserPaused>() {
                            let next = !user_paused.load();
                            apply_monitoring_paused(app, &user_paused, next);
                        }
                    }
                    "quit" => {
                        if let Some(quitting) = app.try_state::<QuittingFlag>() {
                            quitting.set();
                        }
                        if let Some(stop) = app.try_state::<StopFlag>() {
                            stop.set();
                        }
                        if let Some(wake) = app.try_state::<CollectorWake>() {
                            wake.notify();
                        }
                        app.exit(0);
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        let app = tray.app_handle();
                        if let Some(window) = app.get_webview_window("main") {
                            let is_visible = window.is_visible().unwrap_or(false)
                                && !window.is_minimized().unwrap_or(false);
                            let is_focused = window.is_focused().unwrap_or(false);
                            if is_visible && is_focused {
                                if window.hide().is_ok() {
                                    sync_window_visibility(app, false);
                                }
                            } else {
                                restore_main_window(app);
                            }
                        }
                    }
                });
            if let Some(icon) = app.default_window_icon().cloned() {
                tray_builder = tray_builder.icon(icon);
            }
            let tray = tray_builder.build(app)?;
            app.manage(tray);

            let cadence_log = std::env::var("SYSMON_CADENCE_LOG").is_ok();

            let supervisor_app_handle = app.handle().clone();
            let stop_flag = flags.stop;
            let retry_request = flags.retry;
            let paused_arc = flags.user_paused.signal_arc();
            let supervisor_join = std::thread::Builder::new()
                .name("collector-supervisor".to_string())
                .spawn(move || {
                    let mut runner = TauriSessionRunner {
                        app_handle: supervisor_app_handle.clone(),
                        cadence_log,
                        paused: paused_arc,
                    };
                    let status_store = supervisor_app_handle.state::<SafeCollectorStatus>();
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        supervise(
                            &mut runner,
                            stop_flag.signal_arc(),
                            retry_request.signal_arc(),
                            policy,
                            |status| {
                                {
                                    let mut guard = lock_status(&status_store);
                                    *guard = status.clone();
                                }
                                if status.state == CollectorLifecycleState::Failed {
                                    let reason = status
                                        .reason
                                        .as_deref()
                                        .unwrap_or("metrics collection stopped — restart the app");
                                    persist_collector_error(&supervisor_app_handle, reason);
                                    if let Err(error) =
                                        supervisor_app_handle.emit("collector-error", reason)
                                    {
                                        static COLLECTOR_ERROR_EMIT_ERROR: std::sync::OnceLock<
                                            (),
                                        > = std::sync::OnceLock::new();
                                        if !stop_flag.load() {
                                            COLLECTOR_ERROR_EMIT_ERROR.get_or_init(|| {
                                                eprintln!(
                                                    "[Collector] collector-error delivery failed: {error}"
                                                );
                                            });
                                        }
                                    }
                                }
                                if let Err(error) =
                                    supervisor_app_handle.emit("collector-status", status)
                                {
                                    static STATUS_EMIT_ERROR: std::sync::OnceLock<()> =
                                        std::sync::OnceLock::new();
                                    if !stop_flag.load() {
                                        STATUS_EMIT_ERROR.get_or_init(|| {
                                            eprintln!(
                                                "[Supervisor] collector-status delivery failed: {error}"
                                            );
                                        });
                                    }
                                }
                            },
                        );
                    }));
                    // Insurance: the supervisor itself must never die silently.
                    if result.is_err() {
                        eprintln!("[Supervisor] supervisor thread panicked");
                        persist_collector_error(
                            &supervisor_app_handle,
                            "metrics collection stopped — restart the app",
                        );
                        let _ = supervisor_app_handle.emit(
                            "collector-error",
                            "metrics collection stopped — restart the app",
                        );
                    }
                })
                .expect("spawning the supervisor thread must not fail");
            app.manage(SupervisorThread::new(supervisor_join));

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_history,
            get_hardware_profile,
            get_collector_status,
            retry_collection,
            set_monitoring_paused,
            get_monitoring_paused,
            get_window_visible,
            set_minimize_to_tray,
            set_live_cadence,
            get_live_cadence
        ])
        .build(tauri::generate_context!())
        .unwrap_or_else(|e| {
            eprintln!("error while building tauri application: {:?}", e);
            std::process::exit(1);
        });

    app.run(move |app_handle, event| {
        if matches!(event, RunEvent::Exit) {
            // Flush any debounced settings.json updates before shutting down.
            if let Some(store) = app_handle.get_store("settings.json") {
                let _ = store.save();
            }
            // Shutdown resolves ONLY the typed stop flag — it must never touch
            // RetryRequest. Only set StopFlag & join on RunEvent::Exit (never on
            // prevented close-to-tray).
            if let Some(stop) = app_handle.try_state::<StopFlag>() {
                stop.set();
            }
            if let Some(wake) = app_handle.try_state::<CollectorWake>() {
                wake.notify();
            }
            if let Some(supervisor) = app_handle.try_state::<SupervisorThread>() {
                if let Some(handle) = supervisor.take() {
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
                    while !handle.is_finished() && std::time::Instant::now() < deadline {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                    if handle.is_finished() {
                        let _ = handle.join();
                    }
                }
            }
        }
    });
}

// ── TESTS ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    #[test]
    fn test_profile_reconciliation_follows_committed_stable_device_set() {
        use super::{
            reconcile_profile_with_snapshot, DiskInfo, DiskKind, GpuInfo, HardwareProfile,
            MetricsSnapshot,
        };
        use sys_monitor_tauri::collector::{DiskSnapshot, GpuSnapshot};
        use sys_monitor_tauri::hardware::{CpuVendor, GpuKind, GpuVendor};
        use sys_monitor_tauri::SCHEMA_VERSION;

        let profile = HardwareProfile {
            cpu_vendor: CpuVendor::Unknown,
            cpu_name: "CPU".to_string(),
            gpus: vec![GpuInfo {
                key: "gpu-old".to_string(),
                name: "GeForce RTX 3060".to_string(),
                vendor: GpuVendor::Nvidia,
                kind: GpuKind::Discrete,
            }],
            disks: vec![DiskInfo {
                key: "disk-old".to_string(),
                name: "Old disk".to_string(),
                kind: DiskKind::Ssd,
            }],
        };
        let snapshot = MetricsSnapshot {
            schema_version: SCHEMA_VERSION,
            on_tick: true,
            timestamp_ms: 1_700_000_000_000,
            cpu: 10.0,
            cpu_name: "CPU".to_string(),
            cpu_temp_c: None,
            cpu_freq_ghz: None,
            cpu_kernel_pct: None,
            cpu_processes: None,
            cpu_threads: None,
            cpu_ctx_switches_per_sec: None,
            mem: 20.0,
            mem_used_gb: 1.0,
            mem_total_gb: 2.0,
            mem_avail_gb: None,
            mem_commit_used_gb: None,
            mem_commit_limit_gb: None,
            mem_cached_gb: None,
            mem_pool_paged_gb: None,
            mem_pool_nonpaged_gb: None,
            disks: vec![DiskSnapshot {
                key: "disk-new".to_string(),
                active: Some(0.0),
                read_mb_s: Some(0.0),
                write_mb_s: Some(0.0),
                avg_response_ms: Some(0.0),
                iops: None,
                temp_c: None,
                used_gb: None,
                total_gb: None,
            }],
            net_recv_kib_s: 0.0,
            net_sent_kib_s: 0.0,
            gpus: vec![GpuSnapshot {
                key: "gpu-new".to_string(),
                name: "Intel Arc A770".to_string(),
                vendor: "intel".to_string(),
                util: Some(0.0),
                temp_c: None,
                engine_3d_pct: None,
                engine_video_pct: None,
                engine_copy_pct: None,
                dedicated_mem_used_mb: None,
                dedicated_mem_total_mb: None,
                shared_mem_used_mb: None,
                shared_mem_total_mb: None,
                committed_mem_mb: None,
                nvidia: None,
                telemetry: None,
            }],
            degraded_sensors: vec![],
            unavailable_sensors: vec![],
            self_cpu_pct: None,
            self_ram_mb: None,
            self_webview_cpu_pct: None,
            self_webview_ram_mb: None,
        };

        let next = reconcile_profile_with_snapshot(&profile, &snapshot);
        assert_eq!(next.gpus[0].key, "gpu-new");
        assert_eq!(next.gpus[0].kind, GpuKind::Discrete);
        assert_eq!(next.disks[0].key, "disk-new");
        assert_eq!(next.disks[0].kind, DiskKind::Unknown);

        // Metadata can arrive after an initial DXGI failure. Reusing a known
        // key must not freeze its initially Unknown vendor forever.
        let mut degraded = next.clone();
        degraded.gpus[0].vendor = GpuVendor::Unknown;
        degraded.gpus[0].kind = GpuKind::Unknown;
        let enriched = reconcile_profile_with_snapshot(&degraded, &snapshot);
        assert_eq!(enriched.gpus[0].vendor, GpuVendor::Intel);
        assert_eq!(enriched.gpus[0].kind, GpuKind::Discrete);

        // Stripped datacenter GPU name ("A100") must retain snapshot's DXGI-resolved Nvidia vendor.
        let mut a100_snap = snapshot.clone();
        a100_snap.gpus[0].key = "gpu-a100".to_string();
        a100_snap.gpus[0].name = "A100".to_string();
        a100_snap.gpus[0].vendor = "nvidia".to_string();
        let a100_profile = reconcile_profile_with_snapshot(&profile, &a100_snap);
        assert_eq!(a100_profile.gpus[0].vendor, GpuVendor::Nvidia);
    }

    // ── Retry/stop managed-state wiring (real Tauri seam) ──
    //
    // These tests exercise the actual type-keyed managed-state resolution and
    // the real command body against a headless MockRuntime app. The historical
    // defect: two raw `Arc<AtomicBool>` values were both passed to `manage()`;
    // Tauri keys state by type, so the second registration was refused, its
    // value dropped on the floor, and BOTH the retry command and the exit path
    // resolved the shutdown flag — a Retry click could stop collection forever.

    use super::{
        apply_monitoring_paused, get_monitoring_paused, lock_status, register_lifecycle_flags,
        retry_collection, set_minimize_to_tray, supervise, sync_window_visibility,
        CollectorLifecycleState, CollectorStatus, MinimizeToTray, QuittingFlag, RecoveryPolicy,
        RetryRequest, SafeCollectorStatus, SessionRunner, SessionSignals, StopFlag, UserPaused,
        WindowVisible,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex as StdMutex};
    type SharedLog<T> = Arc<StdMutex<Vec<T>>>;
    use std::time::{Duration, Instant};
    use tauri::{Listener as _, Manager as _};

    fn failed_status(reason: &str) -> CollectorStatus {
        CollectorStatus {
            schema_version: 1,
            state: CollectorLifecycleState::Failed,
            generation: 3,
            attempt: 4,
            max_attempts: 2,
            reason: Some(reason.to_string()),
            timestamp_ms: 0,
        }
    }

    #[test]
    fn retry_command_signals_only_the_retry_flag_from_failed() {
        let app = tauri::test::mock_app();
        let flags = register_lifecycle_flags(&app);
        let stop = flags.stop;
        app.manage(StdMutex::new(failed_status("budget exhausted")));

        // The registered flags must be independent values: same-type aliasing
        // would make Arc::ptr_eq hold here.
        let retry_state = app.state::<RetryRequest>();
        assert!(!Arc::ptr_eq(&stop.signal_arc(), &retry_state.signal_arc()));

        // Real command body, real State resolution.
        let answer = retry_collection(retry_state, app.state::<SafeCollectorStatus>());
        assert_eq!(answer, CollectorLifecycleState::Failed);
        assert!(
            app.state::<RetryRequest>().0.load(Ordering::Relaxed),
            "retry must be signaled"
        );
        assert!(!stop.load(), "a Retry click must NEVER set the stop flag");
    }

    #[test]
    fn flag_resolution_is_independent_of_registration_order() {
        let app = tauri::test::mock_app();
        // Deliberately REVERSE the production registration order to prove the
        // wiring does not depend on insertion order (with aliased same-type
        // state, whichever flag registered first would absorb both writes).
        assert!(
            app.manage(RetryRequest::default()),
            "first registration must win"
        );
        assert!(
            app.manage(StopFlag::default()),
            "distinct types never collide"
        );
        // A duplicate same-type registration is refused loudly by manage();
        // our register helper asserts on it. Raw behavior check:
        assert!(
            !app.manage(RetryRequest::default()),
            "duplicate type must be refused"
        );

        app.state::<RetryRequest>().store(true);
        assert!(app.state::<RetryRequest>().0.load(Ordering::Relaxed));
        assert!(!app.state::<StopFlag>().load());
        app.state::<StopFlag>().set();
        assert!(app.state::<StopFlag>().load());
        assert!(app.state::<RetryRequest>().0.load(Ordering::Relaxed));
    }

    #[test]
    fn retry_outside_failed_is_coalesced_and_signals_nothing() {
        let app = tauri::test::mock_app();
        let flags = register_lifecycle_flags(&app);
        let stop = flags.stop;
        let mut healthy = failed_status("x");
        healthy.state = CollectorLifecycleState::Healthy;
        healthy.attempt = 0;
        app.manage(StdMutex::new(healthy));

        for state in [
            CollectorLifecycleState::Healthy,
            CollectorLifecycleState::Starting,
            CollectorLifecycleState::Recovering,
            CollectorLifecycleState::Stopping,
        ] {
            {
                let status_state = app.state::<SafeCollectorStatus>();
                let mut guard = lock_status(&status_state);
                guard.state = state;
            }
            let answer = retry_collection(
                app.state::<RetryRequest>(),
                app.state::<SafeCollectorStatus>(),
            );
            assert_eq!(answer, state, "coalesced click echoes the current state");
            assert!(
                !app.state::<RetryRequest>().0.load(Ordering::Relaxed),
                "{state:?} must not be signaled"
            );
            assert!(!stop.load(), "{state:?} must not touch the stop flag");
        }
    }

    // Scripted runner for the end-to-end supervision seam: generations 1..=N
    // panic instantly (driving escalation into Failed); the generation started
    // by a manual retry emits data and stays alive until stopped.
    struct RetryScriptRunner {
        fail_generations: u32,
        generations_seen: SharedLog<u32>,
        replacement_started: Arc<AtomicUsize>,
    }

    impl SessionRunner for RetryScriptRunner {
        fn start(
            &mut self,
            generation: u32,
            signals: SessionSignals,
        ) -> std::thread::JoinHandle<super::LoopOutcome> {
            self.generations_seen
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(generation);
            let panics = generation <= self.fail_generations;
            let replacement_started = Arc::clone(&self.replacement_started);
            std::thread::Builder::new()
                .name("scripted-session".to_string())
                .spawn(move || {
                    if panics {
                        return super::LoopOutcome::Panicked(format!(
                            "synthetic panic gen {generation}"
                        ));
                    }
                    replacement_started.fetch_add(1, Ordering::SeqCst);
                    // First successful emission → supervisor reports Healthy.
                    signals.first_emit.store(true, Ordering::Relaxed);
                    // Replacement session stays alive until cooperative stop.
                    while !signals.stop.load(Ordering::Relaxed) {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    super::LoopOutcome::Stopped
                })
                .expect("scripted session spawn must not fail")
        }
    }

    impl RetryScriptRunner {
        fn new(
            fail_generations: u32,
        ) -> (Self, SharedLog<u32>, SharedLog<CollectorLifecycleState>) {
            let generations = Arc::new(StdMutex::new(Vec::new()));
            let statuses = Arc::new(StdMutex::new(Vec::new()));
            (
                Self {
                    fail_generations,
                    generations_seen: Arc::clone(&generations),
                    replacement_started: Arc::new(AtomicUsize::new(0)),
                },
                generations,
                statuses,
            )
        }
    }

    fn wait_for_status(
        statuses: &StdMutex<Vec<CollectorLifecycleState>>,
        want: CollectorLifecycleState,
        timeout: Duration,
    ) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if statuses.lock().unwrap_or_else(|e| e.into_inner()).last() == Some(&want) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        false
    }

    #[test]
    fn manual_retry_from_failed_starts_exactly_one_replacement_generation_without_stopping() {
        let app = tauri::test::mock_app();
        // The supervisor thread consumes EXACTLY the instances registered as
        // managed state — the same seam production setup wires.
        let flags = register_lifecycle_flags(&app);
        let stop_flag = flags.stop;
        let retry_request = flags.retry;
        app.manage(StdMutex::new(CollectorStatus::initial(2)));

        // 3 failing sessions exhaust the 2-attempt budget → Failed.
        let (mut runner, generations, statuses) = RetryScriptRunner::new(3);
        let policy = RecoveryPolicy {
            max_attempts: 2,
            base_backoff: Duration::from_millis(1),
            max_backoff: Duration::from_millis(2),
            healthy_reset_after: Duration::from_secs(3600),
        };
        let statuses_cb = Arc::clone(&statuses);
        let supervisor_stop = stop_flag.signal_arc();
        let supervisor_retry = retry_request.signal_arc();
        let supervisor_handle = app.handle().clone();
        let supervisor = std::thread::Builder::new()
            .name("test-supervisor".to_string())
            .spawn(move || {
                supervise(
                    &mut runner,
                    supervisor_stop,
                    supervisor_retry,
                    policy,
                    |status| {
                        // Mirror production wiring: transitions land in the
                        // MANAGED status store the command reads.
                        {
                            let store = supervisor_handle.state::<SafeCollectorStatus>();
                            let mut guard = lock_status(&store);
                            *guard = status.clone();
                        }
                        statuses_cb
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .push(status.state);
                    },
                );
            });

        assert!(
            wait_for_status(
                &statuses,
                CollectorLifecycleState::Failed,
                Duration::from_secs(10)
            ),
            "supervision must reach Failed after exhausting the budget"
        );

        // THE REGRESSION: from Failed, a user Retry click goes through the real
        // managed-state/command seam. It must signal the supervisor's retry
        // path — never the stop flag — and produce exactly one replacement
        // generation whose first data makes it Healthy, with no Stopping in
        // between.
        let answer = retry_collection(
            app.state::<RetryRequest>(),
            app.state::<SafeCollectorStatus>(),
        );
        assert_eq!(
            answer,
            CollectorLifecycleState::Failed,
            "honored retry answers Failed"
        );
        assert!(
            !app.state::<StopFlag>().load(),
            "stop flag must stay false across the retry click"
        );

        assert!(
            wait_for_status(
                &statuses,
                CollectorLifecycleState::Healthy,
                Duration::from_secs(10)
            ),
            "replacement session must become Healthy after its first data"
        );

        let seen = generations
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        assert_eq!(
            seen,
            vec![1, 2, 3, 4],
            "exactly one replacement generation may start"
        );

        let history = statuses.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let failed_idx = history
            .iter()
            .rposition(|s| *s == CollectorLifecycleState::Failed)
            .unwrap();
        let healthy_idx = history
            .iter()
            .rposition(|s| *s == CollectorLifecycleState::Healthy)
            .unwrap();
        assert!(healthy_idx > failed_idx);
        assert!(
            !history[failed_idx..=healthy_idx].contains(&CollectorLifecycleState::Stopping),
            "no Stopping transition may appear between Failed and post-retry Healthy: {history:?}"
        );

        // Cooperative shutdown ends the test cleanly.
        app.state::<StopFlag>().set();
        supervisor
            .expect("test supervisor thread must spawn")
            .join()
            .expect("supervisor thread must not panic");
    }

    #[test]
    fn all_lifecycle_flags_are_distinct_managed_types() {
        let app = tauri::test::mock_app();
        let _flags = register_lifecycle_flags(&app);

        assert!(!app.state::<StopFlag>().load());
        assert!(!app.state::<UserPaused>().load());
        assert!(app.state::<MinimizeToTray>().load());
        assert!(app.state::<WindowVisible>().load());
        assert!(!app.state::<QuittingFlag>().load());

        app.state::<UserPaused>().store(true);
        assert!(!app.state::<StopFlag>().load());
        assert!(!app.state::<QuittingFlag>().load());

        set_minimize_to_tray(false, app.state::<MinimizeToTray>());
        assert!(!app.state::<MinimizeToTray>().load());
        assert!(app.state::<WindowVisible>().load());

        app.state::<QuittingFlag>().set();
        assert!(app.state::<QuittingFlag>().load());
        assert!(!app.state::<StopFlag>().load());
    }

    #[test]
    fn set_monitoring_paused_updates_state_and_emits_event() {
        let app = tauri::test::mock_app();
        let _flags = register_lifecycle_flags(&app);
        let events: Arc<StdMutex<Vec<String>>> = Arc::new(StdMutex::new(Vec::new()));
        let events_cb = Arc::clone(&events);
        app.listen("monitoring-paused", move |ev| {
            events_cb
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(ev.payload().to_string());
        });

        assert!(!get_monitoring_paused(app.state::<UserPaused>()));
        assert!(apply_monitoring_paused(
            app.handle(),
            &app.state::<UserPaused>(),
            true
        ));
        assert!(get_monitoring_paused(app.state::<UserPaused>()));
        assert!(!apply_monitoring_paused(
            app.handle(),
            &app.state::<UserPaused>(),
            false
        ));
        assert!(!get_monitoring_paused(app.state::<UserPaused>()));
        assert!(!app.state::<StopFlag>().load());

        let recorded = events.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(recorded.len(), 2);
        assert_eq!(recorded[0], r#"{"paused":true}"#);
        assert_eq!(recorded[1], r#"{"paused":false}"#);
    }

    #[test]
    fn window_visibility_transition_emits_window_restored_only_on_false_to_true() {
        let app = tauri::test::mock_app();
        let _flags = register_lifecycle_flags(&app);
        let visibility = Arc::new(StdMutex::new(Vec::new()));
        let visibility_cb = Arc::clone(&visibility);
        app.listen("window-visibility", move |ev| {
            visibility_cb.lock().unwrap().push(ev.payload().to_owned());
        });
        let restore_count = Arc::new(AtomicUsize::new(0));
        let restore_cb = Arc::clone(&restore_count);
        app.listen("window-restored", move |_| {
            restore_cb.fetch_add(1, Ordering::SeqCst);
        });

        // Initially true -> true: no event
        sync_window_visibility(app.handle(), true);
        assert_eq!(restore_count.load(Ordering::SeqCst), 0);

        // Hide and a subsequent focus event must produce only one notification.
        sync_window_visibility(app.handle(), false);
        sync_window_visibility(app.handle(), false);
        assert!(!app.state::<WindowVisible>().load());
        assert!(!get_monitoring_paused(app.state::<UserPaused>()));
        assert_eq!(restore_count.load(Ordering::SeqCst), 0);

        // false -> true: emits once
        sync_window_visibility(app.handle(), true);
        assert!(app.state::<WindowVisible>().load());
        assert_eq!(restore_count.load(Ordering::SeqCst), 1);

        // true -> true again: no duplicate emit
        sync_window_visibility(app.handle(), true);
        assert_eq!(restore_count.load(Ordering::SeqCst), 1);
        assert_eq!(*visibility.lock().unwrap(), ["false", "true"]);
    }

    #[test]
    fn live_cadence_command_validates_allowed_values_and_updates_state() {
        use super::{
            apply_monitoring_paused, get_live_cadence, set_live_cadence, sync_window_visibility,
            CollectorWake, ForceNextEmit, LiveCadenceMs, UserPaused,
        };

        let app = tauri::test::mock_app();
        let _flags = register_lifecycle_flags(&app);

        assert_eq!(get_live_cadence(app.state::<LiveCadenceMs>()), 250);

        for valid in [1000u64, 2000, 5000, 250] {
            let confirmed = set_live_cadence(
                valid,
                app.state::<LiveCadenceMs>(),
                app.state::<CollectorWake>(),
                app.state::<ForceNextEmit>(),
            );
            assert_eq!(confirmed, valid);
            assert_eq!(get_live_cadence(app.state::<LiveCadenceMs>()), valid);
            assert!(app.state::<ForceNextEmit>().take());
        }

        // Invalid values must safely clamp/fallback to 250 ms.
        for invalid in [0u64, 100, 500, 9999] {
            let confirmed = set_live_cadence(
                invalid,
                app.state::<LiveCadenceMs>(),
                app.state::<CollectorWake>(),
                app.state::<ForceNextEmit>(),
            );
            assert_eq!(confirmed, 250);
            assert_eq!(get_live_cadence(app.state::<LiveCadenceMs>()), 250);
            assert!(app.state::<ForceNextEmit>().take());
        }

        // Resuming from pause arms ForceNextEmit; pausing does not.
        apply_monitoring_paused(app.handle(), &app.state::<UserPaused>(), true);
        assert!(!app.state::<ForceNextEmit>().take());
        apply_monitoring_paused(app.handle(), &app.state::<UserPaused>(), false);
        assert!(app.state::<ForceNextEmit>().take());

        // Restoring visibility arms ForceNextEmit; hiding does not.
        sync_window_visibility(app.handle(), false);
        assert!(!app.state::<ForceNextEmit>().take());
        sync_window_visibility(app.handle(), true);
        assert!(app.state::<ForceNextEmit>().take());
    }
}
