use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use sysinfo::{Disks, Networks, System};
use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
};

pub use crate::pdh::PdhHandles;

use crate::hardware::{CpuIdentity, HardwareProfile};

/// RAII wrapper for Win32 `HANDLE` values returned by `CreateFileW` or `OpenProcess`.
pub(crate) struct OwnedHandle(pub(crate) HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` is a valid non-sentinel Win32 HANDLE owned solely
            // by this wrapper and closed exactly once on Drop.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

// ── SelfOverheadTracker ──────────────────────────────────────────────────────
// Lightweight Win32 footprint sampler for Monitorers + descendant WebView2
// processes, avoiding `sysinfo` full process-table enumeration.

const WEBVIEW_CHILD_REFRESH_INTERVAL: Duration = Duration::from_secs(10);

fn filetime_to_100ns(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

pub(crate) fn find_descendant_webview_pids(
    root_pid: u32,
    entries: &[(u32, u32, &str)],
) -> Vec<u32> {
    let mut by_parent: HashMap<u32, Vec<(u32, &str)>> = HashMap::new();
    for &(pid, parent_pid, exe_name) in entries {
        if pid != 0 {
            by_parent
                .entry(parent_pid)
                .or_default()
                .push((pid, exe_name));
        }
    }

    let mut visited = std::collections::HashSet::new();
    let mut queue = VecDeque::new();
    let mut webview_pids = Vec::new();
    visited.insert(root_pid);
    queue.push_back(root_pid);

    while let Some(parent) = queue.pop_front() {
        if let Some(children) = by_parent.get(&parent) {
            for &(child_pid, exe_name) in children {
                if !visited.insert(child_pid) {
                    continue;
                }
                queue.push_back(child_pid);
                if exe_name.eq_ignore_ascii_case("msedgewebview2.exe") {
                    webview_pids.push(child_pid);
                }
            }
        }
    }
    webview_pids.sort_unstable();
    webview_pids
}

pub(crate) fn compute_pid_cpu_delta(
    baselines: &mut HashMap<u32, (u64, u64)>,
    pid: u32,
    creation_100ns: u64,
    total_cpu_100ns: u64,
) -> u64 {
    let delta = match baselines.get(&pid) {
        Some(&(prev_creation, prev_cpu)) if prev_creation == creation_100ns => {
            total_cpu_100ns.saturating_sub(prev_cpu)
        }
        _ => 0,
    };
    baselines.insert(pid, (creation_100ns, total_cpu_100ns));
    delta
}

pub(crate) fn cpu_pct_from_100ns(delta_100ns: u64, elapsed_100ns: u128, num_cpus: usize) -> f64 {
    if elapsed_100ns == 0 {
        return 0.0;
    }
    let denom = (elapsed_100ns as f64) * (num_cpus.max(1) as f64);
    ((delta_100ns as f64 / denom) * 100.0).clamp(0.0, 100.0)
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SelfOverheadSample {
    pub self_cpu_pct: Option<f64>,
    pub self_ram_mb: Option<f64>,
    pub self_webview_cpu_pct: Option<f64>,
    pub self_webview_ram_mb: Option<f64>,
}

pub struct SelfOverheadTracker {
    current_pid: u32,
    num_cpus: usize,
    cached_webview_pids: Vec<u32>,
    last_pid_scan: Option<Instant>,
    last_sample_at: Option<Instant>,
    baselines: HashMap<u32, (u64, u64)>,
}

impl SelfOverheadTracker {
    pub fn new(num_cpus: usize) -> Self {
        let current_pid = std::process::id();
        let mut tracker = Self {
            current_pid,
            num_cpus: num_cpus.max(1),
            cached_webview_pids: Vec::new(),
            last_pid_scan: None,
            last_sample_at: None,
            baselines: HashMap::new(),
        };
        tracker.prime();
        tracker
    }

    fn prime(&mut self) {
        let now = Instant::now();
        // SAFETY: `GetCurrentProcess()` returns the constant pseudo-handle for
        // the calling process and never needs closing.
        let current_handle = unsafe { GetCurrentProcess() };
        if let Some((creation, cpu_100ns, _)) = Self::sample_handle(current_handle) {
            self.baselines
                .insert(self.current_pid, (creation, cpu_100ns));
        }
        self.last_sample_at = Some(now);
    }

    fn refresh_webview_pids_if_due(&mut self, now: Instant) {
        let due = self.last_pid_scan.is_none_or(|last| {
            now.saturating_duration_since(last) >= WEBVIEW_CHILD_REFRESH_INTERVAL
        });
        if !due {
            return;
        }
        self.last_pid_scan = Some(now);
        self.cached_webview_pids = Self::scan_webview_children(self.current_pid);
        self.baselines.retain(|&pid, _| {
            pid == self.current_pid || self.cached_webview_pids.binary_search(&pid).is_ok()
        });
    }

    fn scan_webview_children(root_pid: u32) -> Vec<u32> {
        // SAFETY: `CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)` returns a
        // snapshot handle owned by `OwnedHandle` and closed on Drop. `PROCESSENTRY32W`
        // is initialized with `dwSize = size_of::<PROCESSENTRY32W>()` before passing
        // to `Process32FirstW` / `Process32NextW`.
        let Ok(raw_snap) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
            return Vec::new();
        };
        if raw_snap.is_invalid() {
            return Vec::new();
        }
        let _snap = OwnedHandle(raw_snap);

        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        // SAFETY: `raw_snap` is valid and `entry.dwSize` is initialized.
        if unsafe { Process32FirstW(raw_snap, &mut entry) }.is_err() {
            return Vec::new();
        }

        let mut owned_entries: Vec<(u32, u32, String)> = Vec::new();
        loop {
            let len = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            let exe = String::from_utf16_lossy(&entry.szExeFile[..len]);
            owned_entries.push((entry.th32ProcessID, entry.th32ParentProcessID, exe));
            // SAFETY: `raw_snap` is valid and `entry` was initialized by Process32FirstW.
            if unsafe { Process32NextW(raw_snap, &mut entry) }.is_err() {
                break;
            }
        }

        let refs: Vec<(u32, u32, &str)> = owned_entries
            .iter()
            .map(|(pid, ppid, exe)| (*pid, *ppid, exe.as_str()))
            .collect();
        find_descendant_webview_pids(root_pid, &refs)
    }

    /// Returns `(creation_time_100ns, total_cpu_100ns, working_set_bytes)` for an open handle.
    fn sample_handle(handle: HANDLE) -> Option<(u64, u64, u64)> {
        let mut creation = FILETIME::default();
        let mut exit = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        // SAFETY: `handle` is a valid process handle with query-limited rights
        // and all output FILETIME structs are stack-allocated.
        if unsafe { GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user) }
            .is_err()
        {
            return None;
        }

        let mut pmc = PROCESS_MEMORY_COUNTERS {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
            ..Default::default()
        };
        // SAFETY: `handle` is valid and `pmc.cb` matches the struct size.
        if unsafe {
            GetProcessMemoryInfo(
                handle,
                &mut pmc,
                std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
            )
        }
        .is_err()
        {
            return None;
        }

        let creation_100ns = filetime_to_100ns(creation);
        let total_cpu_100ns = filetime_to_100ns(kernel).saturating_add(filetime_to_100ns(user));
        Some((creation_100ns, total_cpu_100ns, pmc.WorkingSetSize as u64))
    }

    pub fn sample(&mut self) -> SelfOverheadSample {
        let now = Instant::now();
        self.refresh_webview_pids_if_due(now);

        let elapsed_100ns = self
            .last_sample_at
            .map(|prev| now.saturating_duration_since(prev).as_nanos() / 100)
            .unwrap_or(0);
        self.last_sample_at = Some(now);

        // SAFETY: `GetCurrentProcess()` returns the calling process pseudo-handle.
        let main_handle = unsafe { GetCurrentProcess() };
        let main_sample = Self::sample_handle(main_handle);
        let (main_cpu_pct, main_ram_mb, main_ok) = match main_sample {
            Some((creation, cpu_100ns, ws_bytes)) => {
                let delta = compute_pid_cpu_delta(
                    &mut self.baselines,
                    self.current_pid,
                    creation,
                    cpu_100ns,
                );
                let cpu_pct = cpu_pct_from_100ns(delta, elapsed_100ns, self.num_cpus);
                let ram_mb = ws_bytes as f64 / (1024.0 * 1024.0);
                (cpu_pct, ram_mb, true)
            }
            None => (0.0, 0.0, false),
        };

        let mut webview_cpu_delta: u64 = 0;
        let mut webview_ram_bytes: u64 = 0;
        let mut webview_sampled_count: usize = 0;

        for &pid in &self.cached_webview_pids {
            // SAFETY: `OpenProcess` with `PROCESS_QUERY_LIMITED_INFORMATION`
            // opens a non-elevated query handle wrapped in `OwnedHandle` so it
            // closes deterministically on Drop.
            let Ok(raw_handle) =
                (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) })
            else {
                continue;
            };
            if raw_handle.is_invalid() {
                continue;
            }
            let handle = OwnedHandle(raw_handle);
            if let Some((creation, cpu_100ns, ws_bytes)) = Self::sample_handle(handle.0) {
                let delta = compute_pid_cpu_delta(&mut self.baselines, pid, creation, cpu_100ns);
                webview_cpu_delta = webview_cpu_delta.saturating_add(delta);
                webview_ram_bytes = webview_ram_bytes.saturating_add(ws_bytes);
                webview_sampled_count += 1;
            }
        }

        if webview_sampled_count > 0 {
            let webview_cpu_pct =
                cpu_pct_from_100ns(webview_cpu_delta, elapsed_100ns, self.num_cpus);
            let webview_ram_mb = webview_ram_bytes as f64 / (1024.0 * 1024.0);
            SelfOverheadSample {
                self_cpu_pct: main_ok
                    .then_some((main_cpu_pct + webview_cpu_pct).clamp(0.0, 100.0))
                    .or(Some(webview_cpu_pct)),
                self_ram_mb: main_ok
                    .then_some(main_ram_mb + webview_ram_mb)
                    .or(Some(webview_ram_mb)),
                self_webview_cpu_pct: Some(webview_cpu_pct),
                self_webview_ram_mb: Some(webview_ram_mb),
            }
        } else {
            SelfOverheadSample {
                self_cpu_pct: main_ok.then_some(main_cpu_pct),
                self_ram_mb: main_ok.then_some(main_ram_mb),
                self_webview_cpu_pct: None,
                self_webview_ram_mb: None,
            }
        }
    }
}

/// Per-device Nvidia enrichment. The map key is the collector's stable GPU
/// identity; a missing entry means telemetry was not safely reconciled to that
/// card and must be rendered unavailable rather than copied from another GPU.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NvidiaTelemetry {
    pub temp_c: Option<f64>,
    pub power_w: Option<f64>,
    pub mem_used_mb: Option<u64>,
    pub mem_total_mb: Option<u64>,
    pub fan_speed_pct: Option<u32>,
    pub clock_mhz: Option<u32>,
}

/// Vendor-agnostic per-GPU extended telemetry populated from NVML/NVAPI
/// (NVIDIA), ADL2 (AMD), IGCL (Intel), and/or Windows WDDM D3DKMT (all vendors).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GpuTelemetry {
    pub temp_c: Option<f64>,
    pub power_w: Option<f64>,
    pub mem_used_mb: Option<u64>,
    pub mem_total_mb: Option<u64>,
    pub fan_speed_pct: Option<u32>,
    pub fan_rpm: Option<u32>,
    pub clock_mhz: Option<u32>,
    pub mem_clock_mhz: Option<u32>,
}

impl GpuTelemetry {
    pub fn is_any_present(&self) -> bool {
        self.temp_c.is_some()
            || self.power_w.is_some()
            || self.mem_used_mb.is_some()
            || self.mem_total_mb.is_some()
            || self.fan_speed_pct.is_some()
            || self.fan_rpm.is_some()
            || self.clock_mhz.is_some()
            || self.mem_clock_mhz.is_some()
    }

    /// Fill any missing (`None`) fields from a lower-priority provider (e.g.
    /// WDDM D3DKMT complementing a vendor SDK).
    pub fn merge_fallback(&mut self, fallback: &Self) {
        if self.temp_c.is_none() {
            self.temp_c = fallback.temp_c;
        }
        if self.power_w.is_none() {
            self.power_w = fallback.power_w;
        }
        if self.mem_used_mb.is_none() {
            self.mem_used_mb = fallback.mem_used_mb;
        }
        if self.mem_total_mb.is_none() {
            self.mem_total_mb = fallback.mem_total_mb;
        }
        if self.fan_speed_pct.is_none() {
            self.fan_speed_pct = fallback.fan_speed_pct;
        }
        if self.fan_rpm.is_none() {
            self.fan_rpm = fallback.fan_rpm;
        }
        if self.clock_mhz.is_none() {
            self.clock_mhz = fallback.clock_mhz;
        }
        if self.mem_clock_mhz.is_none() {
            self.mem_clock_mhz = fallback.mem_clock_mhz;
        }
    }
}

impl From<&NvidiaTelemetry> for GpuTelemetry {
    fn from(nv: &NvidiaTelemetry) -> Self {
        Self {
            temp_c: nv.temp_c,
            power_w: nv.power_w,
            mem_used_mb: nv.mem_used_mb,
            mem_total_mb: nv.mem_total_mb,
            fan_speed_pct: nv.fan_speed_pct,
            fan_rpm: None,
            clock_mhz: nv.clock_mhz,
            mem_clock_mhz: None,
        }
    }
}

// ── RawPoll ──────────────────────────────────────────────────────────────────
// Intermediate result produced by the collector after all I/O completes.
// Passed to the history commit function without holding any lock.

#[derive(Default)]
pub struct RawPoll {
    pub cpu_usage: f64,
    pub cpu_temp_c: Option<f64>,
    pub cpu_freq_ghz: Option<f64>,
    pub cpu_kernel_pct: Option<f64>,
    pub cpu_processes: Option<u32>,
    pub cpu_threads: Option<u32>,
    pub cpu_ctx_switches_per_sec: Option<f64>,
    pub mem_used_gb: f64,
    pub mem_total_gb: f64,
    pub mem_avail_gb: Option<f64>,
    pub mem_commit_used_gb: Option<f64>,
    pub mem_commit_limit_gb: Option<f64>,
    pub mem_cached_gb: Option<f64>,
    pub mem_pool_paged_gb: Option<f64>,
    pub mem_pool_nonpaged_gb: Option<f64>,
    pub mem_pct: f64,
    pub gpu_updates: Vec<crate::collector::GpuPollEntry>,
    /// Collection can succeed while one domain's formatted read fails.
    pub gpu_read_failed: bool,
    pub disk_read_failed: bool,
    /// A successful adapter inventory distinguishes confirmed emptiness from
    /// missing metadata. PDH failure still prevents all GPU pruning.
    pub gpu_inventory_confirmed: bool,
    pub nvidia_telemetry: Option<HashMap<String, NvidiaTelemetry>>,
    pub gpu_telemetry: Option<HashMap<String, GpuTelemetry>>,
    pub disk_active: HashMap<String, Option<f64>>,
    pub disk_read_mb_s: HashMap<String, f64>,
    pub disk_write_mb_s: HashMap<String, f64>,
    pub disk_avg_response_ms: HashMap<String, f64>,
    pub disk_iops: HashMap<String, f64>,
    pub disk_temp_c: HashMap<String, f64>,
    pub disk_used_gb: HashMap<String, f64>,
    pub disk_total_gb: HashMap<String, f64>,
    pub disk_display_order: Vec<String>,
    /// True when the tick's `PdhCollectQueryData` succeeded. Commit functions
    /// gate ghost-pruning on this: an empty disk display order on a PDH-failed
    /// tick means "PDH unavailable", not "every disk vanished".
    pub pdh_ok: bool,
    pub net_recv_kib_s: f64,
    pub net_sent_kib_s: f64,
    pub self_cpu_pct: Option<f64>,
    pub self_ram_mb: Option<f64>,
    pub self_webview_cpu_pct: Option<f64>,
    pub self_webview_ram_mb: Option<f64>,
}

// ── CollectorState ───────────────────────────────────────────────────────────
// Owns all OS handles and sysinfo instances. Lives only on the background
// thread. Never wrapped in a Mutex.

pub const NVIDIA_IDLE_STANDBY_TICKS: u32 = 5;

pub struct CollectorState {
    /// Starts as a default (empty) profile. `CollectorState::new()` no longer
    /// builds a real profile: the very first thing `run_session_body` does is
    /// overwrite it with the PDH-resolved profile, so the old construction
    /// only ever produced a transiently WRONG profile (GPU-less, disk keys not
    /// yet joined) that could be read by a caller in between.
    pub profile: HardwareProfile,
    /// CPU identity resolved once from the already-refreshed `System` inside
    /// `new()`. Lives here, rather than being read back out of `profile`,
    /// because `profile` is replaced wholesale by each re-detection; this
    /// field is the stable carrier that lets every rebuild reuse the same CPU
    /// identity without a second OS enumeration.
    pub cpu_identity: CpuIdentity,
    pub pdh: PdhHandles,
    pub system: System,
    pub sysinfo_disks: Disks,
    pub sysinfo_networks: Networks,
    /// Monotonic timestamp of the last network refresh. `sysinfo` exposes
    /// `received()`/`transmitted()` as deltas since the previous refresh, so
    /// rates must be normalized against this interval rather than assuming a
    /// one-second cadence.
    pub network_last_refresh: Instant,
    /// Only exists in builds that use NVAPI for Nvidia temperatures (nvml has
    /// its own init path and never reads this flag).
    #[cfg(all(feature = "nvapi", not(feature = "nvml")))]
    pub nvapi_initialized: bool,
    pub gpu_unknown_vendor_lock: OnceLock<()>,
    pub gpu_dxgi_error_lock: OnceLock<()>,
    pub cpu_temp_error_lock: OnceLock<()>,
    pub self_overhead: SelfOverheadTracker,
    /// Exact DXGI physical captions/software keys, refreshed outside history locks.
    pub gpu_adapters: Option<crate::collector::GpuAdapterCatalog>,
    /// Bounded refresh time; enumeration is never performed on every poll.
    pub gpu_adapters_last_refresh: Instant,
    /// 5-second TTL cache for the CPU temperature WMI query — temps change
    /// slowly, and the raw query is ~2x the collector's per-tick budget.
    pub cpu_temp_cache: Option<(Instant, Option<f64>)>,
    /// 5-second TTL cache for non-admin NVMe/SSD physical drive temperature IOCTLs.
    pub disk_temp_cache: Option<(Instant, HashMap<u32, f64>)>,
    /// True when the discrete NVIDIA GPU is presumed parked in RTD3 `D3cold`
    /// or returned `NvmlError::GpuLost`. Initialized `true` so startup never
    /// wakes a sleeping dGPU.
    pub nvidia_standby: bool,
    pub nvidia_idle_streak: u32,
    pub nvidia_expected_unavailable: bool,
    pub nvidia_runtime_error: bool,
    /// Enrichment is intentionally slower than GPU utilization polling: NVML/NVAPI
    /// driver calls add cost without improving the 250ms live scalar cadence.
    pub nvidia_last_enrichment: Instant,
    #[cfg(feature = "nvml")]
    pub nvml: Option<nvml_wrapper::Nvml>,
    #[cfg(feature = "nvml")]
    /// Non-blocking one-shot receiver for background `init_nvml()` so cold
    /// `nvml.dll` / driver initialization never stalls the 250ms tick loop.
    pub nvml_init_rx: Option<
        std::sync::mpsc::Receiver<
            Result<nvml_wrapper::Nvml, crate::collector::nvidia::NvmlHealthStatus>,
        >,
    >,
    #[cfg(feature = "nvml")]
    /// Retry a failed NVML initialization at a bounded cadence so a driver or
    /// hot-plug recovery can become visible without reinitializing per tick.
    pub nvml_last_attempt: Option<Instant>,
    /// Universal Windows WDDM D3DKMT provider (`gdi32.dll`), works across AMD,
    /// Intel, NVIDIA, and generic WDDM adapters.
    pub d3dkmt: Option<crate::collector::d3dkmt::D3dkmtApi>,
    /// Lazy AMD ADL2 provider (`atiadlxx.dll`), initialized only when an AMD GPU is present.
    pub amd_adl: Option<crate::collector::amd_gpu::AmdAdlContext>,
    pub amd_adl_last_attempt: Option<Instant>,
    /// Lazy Intel IGCL provider (`ControlLib.dll`), initialized only when an Intel GPU is present.
    pub intel_igcl: Option<crate::collector::intel_gpu::IntelIgclContext>,
    pub intel_igcl_last_attempt: Option<Instant>,
    /// Per-adapter RTD3 standby tracking for non-NVIDIA discrete GPUs (AMD/Intel).
    /// Keyed by stable LUID key so an idle discrete GPU is never woken from D3cold.
    pub discrete_gpu_standby: HashMap<String, bool>,
    pub discrete_gpu_idle_streaks: HashMap<String, u32>,
    /// 1 Hz cadence gate for multi-vendor GPU telemetry enrichment.
    pub gpu_telemetry_last_enrichment: Instant,
}

impl CollectorState {
    pub fn new() -> Self {
        // PDH init
        let pdh = crate::collector::new_pdh_gpu_query().unwrap_or_default();

        // Targeted sysinfo init — avoid refresh_all() process-table enumeration.
        let mut system = System::new_with_specifics(
            sysinfo::RefreshKind::nothing()
                .with_cpu(sysinfo::CpuRefreshKind::everything())
                .with_memory(sysinfo::MemoryRefreshKind::everything()),
        );
        system.refresh_cpu_usage();
        system.refresh_memory();
        let num_cpus = system.cpus().len().max(1);
        let self_overhead = SelfOverheadTracker::new(num_cpus);
        std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
        system.refresh_cpu_usage();

        let mut disks = Disks::new_with_refreshed_list();
        disks.refresh(false);

        let mut networks = Networks::new_with_refreshed_list();
        networks.refresh(true);

        // NVAPI must be initialized once per process. Same reason as PDH query handle — stateful C API.
        // Only needed when nvml is absent — nvml is the sole consumer path for NVAPI-free
        // builds; see query_nvidia_gpu_temp's matching cfg in collector/nvidia.rs.
        #[cfg(all(feature = "nvapi", not(feature = "nvml")))]
        let nvapi_initialized = {
            // SAFETY: NVAPI is a stateful C API initialized exactly once per process
            // here; the return code is checked before nvapi_initialized is trusted.
            let status = unsafe { nvapi_sys::nvapi::NvAPI_Initialize() };
            status == nvapi_sys::status::NVAPI_OK
        };

        // CPU identity comes from the System refreshed above and the disk list
        // from the Disks enumerated above — no second OS enumeration. The
        // profile itself is NOT built here: run_session_body replaces it
        // immediately with the PDH-resolved profile (real GPU discovery, real
        // drive-letter-joined disk keys), so constructing one now would only
        // ever publish a transiently wrong profile. GPU discovery is empty
        // until that first rebuild.
        let cpu_identity = CpuIdentity::from_sysinfo(&system);

        CollectorState {
            profile: HardwareProfile::default(),
            cpu_identity,
            pdh,
            system,
            sysinfo_disks: disks,
            sysinfo_networks: networks,
            network_last_refresh: Instant::now(),
            #[cfg(all(feature = "nvapi", not(feature = "nvml")))]
            nvapi_initialized,
            gpu_unknown_vendor_lock: OnceLock::new(),
            gpu_dxgi_error_lock: OnceLock::new(),
            cpu_temp_error_lock: OnceLock::new(),
            self_overhead,
            gpu_adapters: None,
            gpu_adapters_last_refresh: Instant::now(),
            cpu_temp_cache: None,
            disk_temp_cache: None,
            // Defer init_nvml() out of startup so a parked RTD3 dGPU is never woken on launch.
            nvidia_standby: true,
            nvidia_idle_streak: 0,
            nvidia_expected_unavailable: false,
            nvidia_runtime_error: false,
            // checked_sub: a host with <1s uptime cannot rewind Instant; due-now
            // vs due-in-1s is immaterial, a panic at startup is not.
            nvidia_last_enrichment: Instant::now()
                .checked_sub(std::time::Duration::from_secs(1))
                .unwrap_or_else(Instant::now),
            #[cfg(feature = "nvml")]
            nvml: None,
            #[cfg(feature = "nvml")]
            nvml_init_rx: None,
            #[cfg(feature = "nvml")]
            nvml_last_attempt: None,
            d3dkmt: crate::collector::d3dkmt::D3dkmtApi::load(),
            amd_adl: None,
            amd_adl_last_attempt: None,
            intel_igcl: None,
            intel_igcl_last_attempt: None,
            discrete_gpu_standby: HashMap::new(),
            discrete_gpu_idle_streaks: HashMap::new(),
            gpu_telemetry_last_enrichment: Instant::now()
                .checked_sub(std::time::Duration::from_secs(1))
                .unwrap_or_else(Instant::now),
        }
    }

    pub fn gpu_telemetry_enrichment_due(&self) -> bool {
        self.gpu_telemetry_last_enrichment.elapsed() >= std::time::Duration::from_secs(1)
    }

    pub fn mark_gpu_telemetry_enrichment(&mut self) {
        self.gpu_telemetry_last_enrichment = Instant::now();
    }

    pub fn retry_amd_adl_if_due(&mut self) {
        const RETRY_INTERVAL: std::time::Duration = std::time::Duration::from_secs(30);
        if self.amd_adl.is_some() {
            return;
        }
        let due = self
            .amd_adl_last_attempt
            .is_none_or(|last| last.elapsed() >= RETRY_INTERVAL);
        if !due {
            return;
        }
        self.amd_adl_last_attempt = Some(Instant::now());
        if let Some(ctx) = crate::collector::amd_gpu::AmdAdlContext::init() {
            eprintln!("[AMD ADL] Initialized successfully");
            self.amd_adl = Some(ctx);
        }
    }

    pub fn retry_intel_igcl_if_due(&mut self) {
        const RETRY_INTERVAL: std::time::Duration = std::time::Duration::from_secs(30);
        if self.intel_igcl.is_some() {
            return;
        }
        let due = self
            .intel_igcl_last_attempt
            .is_none_or(|last| last.elapsed() >= RETRY_INTERVAL);
        if !due {
            return;
        }
        self.intel_igcl_last_attempt = Some(Instant::now());
        if let Some(ctx) = crate::collector::intel_gpu::IntelIgclContext::init() {
            eprintln!("[Intel IGCL] Initialized successfully");
            self.intel_igcl = Some(ctx);
        }
    }

    pub fn nvidia_enrichment_due(&self) -> bool {
        self.nvidia_last_enrichment.elapsed() >= std::time::Duration::from_secs(1)
    }

    pub fn mark_nvidia_enrichment(&mut self) {
        self.nvidia_last_enrichment = Instant::now();
    }

    #[cfg(feature = "nvml")]
    pub fn retry_nvml_if_due(&mut self) {
        use crate::collector::nvidia::{init_nvml, NvmlHealthStatus};
        use std::sync::mpsc::{self, TryRecvError};
        const RETRY_INTERVAL: std::time::Duration = std::time::Duration::from_secs(30);

        // Harvest any completed background NVML initialization without blocking.
        if let Some(ref rx) = self.nvml_init_rx {
            match rx.try_recv() {
                Ok(Ok(nvml)) => {
                    self.nvml = Some(nvml);
                    self.nvml_init_rx = None;
                    self.nvidia_expected_unavailable = false;
                    self.nvidia_runtime_error = false;
                }
                Ok(Err(NvmlHealthStatus::Standby)) => {
                    self.nvml_init_rx = None;
                    self.nvidia_standby = true;
                    self.nvidia_runtime_error = false;
                }
                Ok(Err(NvmlHealthStatus::Unavailable)) => {
                    self.nvml_init_rx = None;
                    self.nvidia_expected_unavailable = true;
                    self.nvidia_runtime_error = false;
                }
                Ok(Err(NvmlHealthStatus::UnexpectedError)) => {
                    self.nvml_init_rx = None;
                    self.nvidia_runtime_error = true;
                }
                Ok(Err(NvmlHealthStatus::Ok)) => {
                    self.nvml_init_rx = None;
                }
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {
                    self.nvml_init_rx = None;
                }
            }
        }

        if self.nvidia_standby || self.nvml.is_some() || self.nvml_init_rx.is_some() {
            return;
        }
        let due = self
            .nvml_last_attempt
            .is_none_or(|last| last.elapsed() >= RETRY_INTERVAL);
        if !due {
            return;
        }
        self.nvml_last_attempt = Some(Instant::now());
        let (tx, rx) = mpsc::channel();
        if std::thread::Builder::new()
            .name("nvml-init".to_string())
            .spawn(move || {
                let _ = tx.send(init_nvml());
            })
            .is_ok()
        {
            self.nvml_init_rx = Some(rx);
        }
    }
}

impl Default for CollectorState {
    fn default() -> Self {
        Self::new()
    }
}

// ── HistoryStore ─────────────────────────────────────────────────────────────
// Holds only history buffers and latest scalar readings. This is what goes
// behind the Mutex.

// Keep in sync with `useMetrics.ts`'s `MAX_HISTORY` (no shared-constant mechanism
// crosses the IPC boundary between Rust and TypeScript).
pub const HISTORY_CAPACITY: usize = 3600;

pub struct HistoryStore {
    /// Process-local timestamp origin retained across collector replacement.
    /// Scheduling deadlines and OS-facing rate baselines remain session-local.
    timestamp_clock: Option<(u64, Instant)>,
    pub cpu_history: VecDeque<f64>,
    pub cpu_name: String,
    pub cpu_temp_c: Option<f64>,
    pub cpu_freq_ghz: Option<f64>,
    pub cpu_kernel_pct: Option<f64>,
    pub cpu_processes: Option<u32>,
    pub cpu_threads: Option<u32>,
    pub cpu_ctx_switches_per_sec: Option<f64>,
    pub cpu_latest: Option<f64>,
    pub mem_history: VecDeque<f64>,
    pub mem_used_gb: f64,
    pub mem_total_gb: f64,
    pub mem_avail_gb: Option<f64>,
    pub mem_commit_used_gb: Option<f64>,
    pub mem_commit_limit_gb: Option<f64>,
    pub mem_cached_gb: Option<f64>,
    pub mem_pool_paged_gb: Option<f64>,
    pub mem_pool_nonpaged_gb: Option<f64>,
    pub gpu_entries: Vec<(String, String, VecDeque<Option<f64>>)>,
    pub gpu_vendors: HashMap<String, crate::hardware::GpuVendor>,
    pub gpu_latest: HashMap<String, f64>,
    pub gpu_engine_3d_pct: HashMap<String, f64>,
    pub gpu_engine_video_pct: HashMap<String, f64>,
    pub gpu_engine_copy_pct: HashMap<String, f64>,
    pub gpu_memory: HashMap<String, crate::collector::GpuMemoryTelemetry>,
    pub nvidia_telemetry: HashMap<String, NvidiaTelemetry>,
    pub gpu_telemetry: HashMap<String, GpuTelemetry>,
    pub disk_active_histories: HashMap<String, VecDeque<Option<f64>>>,
    pub disk_display_order: Vec<String>,
    pub disk_read_mb_s: HashMap<String, f64>,
    pub disk_write_mb_s: HashMap<String, f64>,
    pub disk_avg_response_ms: HashMap<String, f64>,
    pub disk_iops: HashMap<String, f64>,
    pub disk_temp_c: HashMap<String, f64>,
    pub disk_used_gb: HashMap<String, f64>,
    pub disk_total_gb: HashMap<String, f64>,
    /// Consecutive full ticks a disk key has been absent from the live PDH
    /// instance list. Drives grace-based ghost pruning (see
    /// `collector::commit_disk_network`): a disk is dropped only after
    /// `PRUNE_MISS_THRESHOLD` consecutive misses, so a transient PDH hiccup
    /// cannot clear hardware (and reshuffle card order) on its own.
    pub disk_miss_count: HashMap<String, u32>,
    /// Same role as `disk_miss_count`, for GPU history keys.
    pub gpu_miss_count: HashMap<String, u32>,
    pub net_recv_history: VecDeque<f64>,
    pub net_sent_history: VecDeque<f64>,
    pub timestamps: VecDeque<u64>,
    /// Copy of hardware profile for IPC; set by background thread once it has
    /// re-detected the profile (PDH GPUs + physical-disk list).
    pub profile: Option<HardwareProfile>,
    pub degraded_sensors: Vec<String>,
    pub unavailable_sensors: Vec<String>,
    pub self_cpu_pct: Option<f64>,
    pub self_ram_mb: Option<f64>,
    pub self_webview_cpu_pct: Option<f64>,
    pub self_webview_ram_mb: Option<f64>,
}

impl HistoryStore {
    pub fn new(cpu_name: &str) -> Self {
        let name = if cpu_name.is_empty() {
            "CPU".to_string()
        } else {
            cpu_name.to_string()
        };
        HistoryStore {
            timestamp_clock: None,
            cpu_history: VecDeque::with_capacity(HISTORY_CAPACITY),
            cpu_name: name,
            cpu_temp_c: None,
            cpu_freq_ghz: None,
            cpu_kernel_pct: None,
            cpu_processes: None,
            cpu_threads: None,
            cpu_ctx_switches_per_sec: None,
            cpu_latest: None,
            mem_history: VecDeque::with_capacity(HISTORY_CAPACITY),
            mem_used_gb: 0.0,
            mem_total_gb: 0.0,
            mem_avail_gb: None,
            mem_commit_used_gb: None,
            mem_commit_limit_gb: None,
            mem_cached_gb: None,
            mem_pool_paged_gb: None,
            mem_pool_nonpaged_gb: None,
            gpu_entries: Vec::new(),
            gpu_vendors: HashMap::new(),
            gpu_latest: HashMap::new(),
            gpu_engine_3d_pct: HashMap::new(),
            gpu_engine_video_pct: HashMap::new(),
            gpu_engine_copy_pct: HashMap::new(),
            gpu_memory: HashMap::new(),
            nvidia_telemetry: HashMap::new(),
            gpu_telemetry: HashMap::new(),
            disk_active_histories: HashMap::new(),
            disk_display_order: Vec::new(),
            disk_read_mb_s: HashMap::new(),
            disk_write_mb_s: HashMap::new(),
            disk_avg_response_ms: HashMap::new(),
            disk_iops: HashMap::new(),
            disk_temp_c: HashMap::new(),
            disk_used_gb: HashMap::new(),
            disk_total_gb: HashMap::new(),
            disk_miss_count: HashMap::new(),
            gpu_miss_count: HashMap::new(),
            net_recv_history: VecDeque::with_capacity(HISTORY_CAPACITY),
            net_sent_history: VecDeque::with_capacity(HISTORY_CAPACITY),
            timestamps: VecDeque::with_capacity(HISTORY_CAPACITY),
            profile: None,
            degraded_sensors: Vec::new(),
            unavailable_sensors: Vec::new(),
            self_cpu_pct: None,
            self_ram_mb: None,
            self_webview_cpu_pct: None,
            self_webview_ram_mb: None,
        }
    }

    pub fn push_timestamp(&mut self, ts: u64) {
        if self.timestamps.len() >= HISTORY_CAPACITY {
            self.timestamps.pop_front();
        }
        self.timestamps.push_back(ts);
    }

    pub(crate) fn timestamp_clock(
        &mut self,
        wall_origin_ms: u64,
        epoch: Instant,
    ) -> (u64, Instant) {
        *self.timestamp_clock.get_or_insert((wall_origin_ms, epoch))
    }
}

pub type SafeHistoryStore = Mutex<HistoryStore>;
pub type SafeAppState = SafeHistoryStore;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamp_clock_survives_replacement_and_wall_clock_adjustment() {
        let mut history = HistoryStore::new("test");
        let epoch = Instant::now();
        let original = history.timestamp_clock(1_000_000, epoch);
        let later = epoch + std::time::Duration::from_secs(10);
        assert_eq!(history.timestamp_clock(1, later), original);
        assert_eq!(history.timestamp_clock(9_000_000, later), original);
        assert_eq!(
            crate::collector::run_loop::monotonic_timestamp_ms(original.0, original.1, later),
            1_010_000
        );
        // A new process/ring establishes its own origin.
        let mut fresh = HistoryStore::new("test");
        assert_eq!(fresh.timestamp_clock(2_000_000, later), (2_000_000, later));
    }

    // Telemetry (HistoryStore) intentionally does not persist across process
    // restarts — only settings.json (frontend, via plugin-store) does. A
    // freshly constructed HistoryStore must always start empty regardless of
    // what a prior instance held, characterizing that persistence boundary (4.4).
    #[test]
    fn test_fresh_history_store_starts_with_empty_ring_buffers() {
        let mut prior = HistoryStore::new("Intel Core i7");
        prior.cpu_history.push_back(42.0);
        prior.mem_history.push_back(55.0);
        prior.push_timestamp(1234);
        prior.gpu_entries.push((
            "gpu0".to_string(),
            "GeForce RTX 4050".to_string(),
            VecDeque::from([Some(10.0)]),
        ));
        prior.disk_display_order.push("C:".to_string());

        let fresh = HistoryStore::new("Intel Core i7");

        assert!(fresh.cpu_history.is_empty());
        assert!(fresh.mem_history.is_empty());
        assert!(fresh.timestamps.is_empty());
        assert!(fresh.gpu_entries.is_empty());
        assert!(fresh.disk_display_order.is_empty());
        assert_eq!(fresh.cpu_latest, None);
        assert!(fresh.profile.is_none());
    }

    #[test]
    fn test_history_store_cpu_name_uses_provided_brand() {
        let store = HistoryStore::new("AMD Ryzen 9");
        assert_eq!(store.cpu_name, "AMD Ryzen 9");
    }

    #[test]
    fn test_history_store_cpu_name_falls_back_when_empty() {
        let store = HistoryStore::new("");
        assert_eq!(store.cpu_name, "CPU");
    }

    #[test]
    fn test_find_descendant_webview_pids_walks_tree_and_ignores_unrelated() {
        let entries = [
            (100, 1, "monitorers.exe"),
            (200, 100, "msedgewebview2.exe"),
            (201, 200, "MSEdgeWebView2.exe"),
            (202, 201, "conhost.exe"),
            (300, 1, "msedgewebview2.exe"), // unrelated app's WebView2
            (400, 100, "other.exe"),
            (401, 400, "msedgewebview2.exe"), // grandchild via non-webview parent
        ];
        assert_eq!(
            find_descendant_webview_pids(100, &entries),
            vec![200, 201, 401]
        );
    }

    #[test]
    fn test_pid_cpu_delta_guards_first_observation_and_pid_reuse() {
        let mut baselines = HashMap::new();
        // First observation of a newly spawned WebView2 child yields 0 delta (no 100% spike).
        assert_eq!(
            compute_pid_cpu_delta(&mut baselines, 42, 1000, 50_000_000),
            0
        );
        // Subsequent observation computes exact delta.
        assert_eq!(
            compute_pid_cpu_delta(&mut baselines, 42, 1000, 55_000_000),
            5_000_000
        );
        // Different creation time (PID reuse) resets baseline and yields 0 delta.
        assert_eq!(
            compute_pid_cpu_delta(&mut baselines, 42, 2000, 90_000_000),
            0
        );
        // 5_000_000 * 100ns = 0.5s over 1.0s (10_000_000 * 100ns) on 4 logical CPUs = 12.5%
        let pct = cpu_pct_from_100ns(5_000_000, 10_000_000, 4);
        assert!((pct - 12.5).abs() < 1e-9);
    }

    #[test]
    fn test_cpu_pct_from_100ns_handles_zero_elapsed_clock_wrap_and_clamping() {
        assert_eq!(cpu_pct_from_100ns(5_000_000, 0, 4), 0.0);
        assert_eq!(cpu_pct_from_100ns(u64::MAX, 10_000, 1), 100.0);

        let mut baselines = HashMap::new();
        assert_eq!(compute_pid_cpu_delta(&mut baselines, 99, 1000, 50_000), 0);
        // Clock wrap / backwards counter yields saturating 0 delta (never underflows)
        assert_eq!(compute_pid_cpu_delta(&mut baselines, 99, 1000, 40_000), 0);
    }

    #[test]
    fn test_collector_state_defers_nvml_and_starts_in_standby() {
        let state = CollectorState::new();
        assert!(state.nvidia_standby);
        assert_eq!(state.nvidia_idle_streak, 0);
        #[cfg(feature = "nvml")]
        assert!(state.nvml.is_none());
    }
}
