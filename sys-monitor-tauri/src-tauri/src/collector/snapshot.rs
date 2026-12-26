// ── SNAPSHOT & PAYLOAD TYPES ──────────────────────────────────────────────────
// Moved out of main.rs (see lib.rs) so the headless cadence probe can build real
// snapshots. SCHEMA_VERSION must stay in sync with EXPECTED_SCHEMA_VERSION in the
// frontend (src/hooks/useMetrics.ts) whenever the payload shape changes.

use std::collections::VecDeque;

use crate::hardware::{classify_gpu, GpuVendor};
use crate::state::HistoryStore;

/// Bump in lockstep with `EXPECTED_SCHEMA_VERSION` in the frontend
/// (`src/hooks/useMetrics.ts`) when `MetricsSnapshot`'s shape changes.
pub const SCHEMA_VERSION: u32 = 11;

/// Every 4th tick is a full poll (fresh CPU/mem/net/disk/GPU I/O, history committed).
/// The other 3 ticks are registry-only (CPU + GPU scalar refresh, no history write).
/// Extracted as a pure function so the 1Hz history-commit cadence is unit-testable
/// in isolation from the I/O it gates (TEST-001).
pub fn is_full_poll_tick(tick: u32) -> bool {
    tick.is_multiple_of(4)
}

#[derive(serde::Serialize, Clone)]
pub struct MetricsSnapshot {
    pub schema_version: u32,
    /// True when this snapshot was emitted on a full (history-committing) tick.
    /// The frontend only appends to its charting history arrays when this is true;
    /// it still updates live scalar readouts (e.g. CPU/GPU %) on every event.
    pub on_tick: bool,
    /// Epoch-milliseconds timestamp for THIS tick, produced by the same
    /// monotonic projection that produced the value pushed into the history
    /// ring.
    ///
    /// The backend has exactly one clock for the history ring: `run_loop`'s
    /// `monotonic_timestamp_ms(wall_origin_ms, clock_epoch, …)`, which fixes a
    /// wall-clock origin once per history-store lifetime and advances it with `Instant`. The
    /// frontend previously stamped live samples with `Date.now()` — a SECOND
    /// clock. Any wall-clock adjustment mid-session (NTP step, user change,
    /// suspend/resume) therefore made live samples disagree with the ring they
    /// get appended to.
    ///
    /// On a full tick this is, by construction, the identical `u64` passed to
    /// `push_timestamp` for that tick: the loop computes it once and hands the
    /// same value to both. On a registry-only tick it is that tick's own
    /// timestamp — a legitimate time to read the scalar snapshot at — but it
    /// MUST NOT cause a history append; `on_tick` remains the sole growth gate.
    pub timestamp_ms: u64,
    pub cpu: f64,
    pub cpu_name: String,
    pub cpu_temp_c: Option<f64>,
    pub cpu_freq_ghz: Option<f64>,
    pub cpu_kernel_pct: Option<f64>,
    pub cpu_processes: Option<u32>,
    pub cpu_threads: Option<u32>,
    pub cpu_ctx_switches_per_sec: Option<f64>,
    pub mem: f64,
    pub mem_used_gb: f64,
    pub mem_total_gb: f64,
    pub mem_avail_gb: Option<f64>,
    pub mem_commit_used_gb: Option<f64>,
    pub mem_commit_limit_gb: Option<f64>,
    pub mem_cached_gb: Option<f64>,
    pub mem_pool_paged_gb: Option<f64>,
    pub mem_pool_nonpaged_gb: Option<f64>,
    pub disks: Vec<DiskSnapshot>,
    pub net_recv_kib_s: f64,
    pub net_sent_kib_s: f64,
    pub gpus: Vec<GpuSnapshot>,
    pub degraded_sensors: Vec<String>,
    pub unavailable_sensors: Vec<String>,
    pub self_cpu_pct: Option<f64>,
    pub self_ram_mb: Option<f64>,
    pub self_webview_cpu_pct: Option<f64>,
    pub self_webview_ram_mb: Option<f64>,
}

#[derive(serde::Serialize, Clone)]
pub struct NvidiaTelemetrySnapshot {
    pub temp_c: Option<f64>,
    pub power_w: Option<f64>,
    pub mem_used_mb: Option<u64>,
    pub mem_total_mb: Option<u64>,
    pub fan_speed_pct: Option<u32>,
    pub clock_mhz: Option<u32>,
}

/// Vendor-agnostic GPU telemetry snapshot carried for NVIDIA, AMD, Intel, and
/// generic WDDM adapters whenever extended sensors are available.
#[derive(serde::Serialize, Clone)]
pub struct GpuTelemetrySnapshot {
    pub temp_c: Option<f64>,
    pub power_w: Option<f64>,
    pub mem_used_mb: Option<u64>,
    pub mem_total_mb: Option<u64>,
    pub fan_speed_pct: Option<u32>,
    pub fan_rpm: Option<u32>,
    pub clock_mhz: Option<u32>,
    pub mem_clock_mhz: Option<u32>,
}

#[derive(serde::Serialize, Clone)]
pub struct GpuSnapshot {
    pub key: String,
    pub name: String,
    pub vendor: String,
    pub util: Option<f64>,
    pub temp_c: Option<f64>,
    pub engine_3d_pct: Option<f64>,
    pub engine_video_pct: Option<f64>,
    pub engine_copy_pct: Option<f64>,
    pub dedicated_mem_used_mb: Option<u64>,
    pub dedicated_mem_total_mb: Option<u64>,
    pub shared_mem_used_mb: Option<u64>,
    pub shared_mem_total_mb: Option<u64>,
    pub committed_mem_mb: Option<u64>,
    pub nvidia: Option<NvidiaTelemetrySnapshot>,
    pub telemetry: Option<GpuTelemetrySnapshot>,
}

#[derive(serde::Serialize, Clone)]
pub struct DiskSnapshot {
    pub key: String,
    pub active: Option<f64>,
    pub read_mb_s: Option<f64>,
    pub write_mb_s: Option<f64>,
    pub avg_response_ms: Option<f64>,
    pub iops: Option<f64>,
    pub temp_c: Option<f64>,
    pub used_gb: Option<f64>,
    pub total_gb: Option<f64>,
}

#[derive(serde::Serialize, Clone)]
pub struct HistoryPayload {
    pub schema_version: u32,
    pub timestamps: Vec<u64>,
    pub cpu: Vec<f64>,
    pub cpu_name: String,
    pub cpu_temp_c: Option<f64>,
    pub cpu_freq_ghz: Option<f64>,
    pub cpu_kernel_pct: Option<f64>,
    pub cpu_processes: Option<u32>,
    pub cpu_threads: Option<u32>,
    pub cpu_ctx_switches_per_sec: Option<f64>,
    pub mem: Vec<f64>,
    pub mem_avail_gb: Option<f64>,
    pub mem_commit_used_gb: Option<f64>,
    pub mem_commit_limit_gb: Option<f64>,
    pub mem_cached_gb: Option<f64>,
    pub mem_pool_paged_gb: Option<f64>,
    pub mem_pool_nonpaged_gb: Option<f64>,
    pub disks: Vec<DiskHistory>,
    pub net_recv: Vec<f64>,
    pub net_sent: Vec<f64>,
    pub gpus: Vec<GpuHistory>,
    pub degraded_sensors: Vec<String>,
    pub unavailable_sensors: Vec<String>,
    pub self_cpu_pct: Option<f64>,
    pub self_ram_mb: Option<f64>,
    pub self_webview_cpu_pct: Option<f64>,
    pub self_webview_ram_mb: Option<f64>,
}

#[derive(serde::Serialize, Clone)]
pub struct GpuHistory {
    pub key: String,
    pub name: String,
    pub vendor: String,
    /// Aligned to `HistoryPayload::timestamps`; null is a genuine missing
    /// sample (for example before a hot-plugged GPU was discovered).
    pub values: Vec<Option<f64>>,
    pub temp_c: Option<f64>,
    pub engine_3d_pct: Option<f64>,
    pub engine_video_pct: Option<f64>,
    pub engine_copy_pct: Option<f64>,
    pub dedicated_mem_used_mb: Option<u64>,
    pub dedicated_mem_total_mb: Option<u64>,
    pub shared_mem_used_mb: Option<u64>,
    pub shared_mem_total_mb: Option<u64>,
    pub committed_mem_mb: Option<u64>,
    pub nvidia: Option<NvidiaTelemetrySnapshot>,
    pub telemetry: Option<GpuTelemetrySnapshot>,
}

#[derive(serde::Serialize, Clone)]
pub struct DiskHistory {
    pub key: String,
    /// Aligned to `HistoryPayload::timestamps`; null means the disk was not
    /// present at that timestamp and must not be rendered as 0% activity.
    pub values: Vec<Option<f64>>,
    pub read_mb_s: Option<f64>,
    pub write_mb_s: Option<f64>,
    pub avg_response_ms: Option<f64>,
    pub iops: Option<f64>,
    pub temp_c: Option<f64>,
    pub used_gb: Option<f64>,
    pub total_gb: Option<f64>,
}

/// Returns the index range whose recorded timestamps fall within the real
/// elapsed-time window ending at the newest timestamp. The range is shared by
/// every channel so a request for 60 seconds is not silently interpreted as
/// 60 samples when the collector is late or early.
pub fn timestamp_window_range(timestamps: &VecDeque<u64>, window_secs: u64) -> (usize, usize) {
    let len = timestamps.len();
    if len == 0 || window_secs == 0 {
        return (0, len);
    }
    let newest = *timestamps.back().unwrap_or(&0);
    let window_ms = window_secs.saturating_mul(1_000);
    let cutoff = newest.saturating_sub(window_ms);
    let start = timestamps
        .iter()
        .position(|timestamp| *timestamp >= cutoff)
        .unwrap_or(len.saturating_sub(1));
    (start, len)
}

/// Slices a scalar history whose samples are aligned to the global timestamp
/// ring. If a caller gives a shorter history, it is treated as a tail-aligned
/// history rather than being shifted to the beginning of the requested window.
pub fn slice_history(
    deque: &VecDeque<f64>,
    timestamps: &VecDeque<u64>,
    window_secs: u64,
) -> Vec<f64> {
    let (start, end) = timestamp_window_range(timestamps, window_secs);
    let offset = timestamps.len().saturating_sub(deque.len());
    let excess = deque.len().saturating_sub(timestamps.len());
    let local_start = start.saturating_sub(offset) + excess;
    let local_end = (end.saturating_sub(offset) + excess).min(deque.len());
    if local_start >= local_end {
        Vec::new()
    } else {
        deque
            .iter()
            .skip(local_start)
            .take(local_end - local_start)
            .copied()
            .collect()
    }
}

/// Returns a timestamp-aligned dynamic-device history. Values before the
/// device's first recorded sample are `None`, preserving a visible chart gap.
pub fn slice_aligned_history<T: Copy + Into<Option<f64>>>(
    deque: &VecDeque<T>,
    timestamps: &VecDeque<u64>,
    window_secs: u64,
) -> Vec<Option<f64>> {
    let (start, end) = timestamp_window_range(timestamps, window_secs);
    let offset = timestamps.len().saturating_sub(deque.len());
    let excess = deque.len().saturating_sub(timestamps.len());
    (start..end)
        .map(|global_index| {
            global_index
                .checked_sub(offset)
                .and_then(|local_index| deque.get(local_index + excess).copied())
                .and_then(Into::into)
        })
        .collect()
}

pub fn slice_timestamps(deque: &VecDeque<u64>, window_secs: u64) -> Vec<u64> {
    let (start, end) = timestamp_window_range(deque, window_secs);
    deque
        .iter()
        .skip(start)
        .take(end - start)
        .copied()
        .collect()
}

/// Clamp an IPC-supplied history window (seconds) to the valid range `[1, MAX_HISTORY]`.
///
/// `window_secs` crosses the IPC boundary as an unvalidated u64. Values below 1
/// (notably 0, `slice_history`'s "everything" sentinel) are clamped up to 1 (the
/// most recent point), and values above `MAX_HISTORY` are clamped down to the
/// history capacity. The frontend always passes an explicit window, so these
/// bounds only matter for malformed/abusive calls — this keeps the request
/// explicit and bounded instead of letting an arbitrary u64 mean
/// "entire history" or worse.
pub fn clamp_window_secs(window_secs: u64) -> u64 {
    window_secs.clamp(1, crate::state::HISTORY_CAPACITY as u64)
}

// ── SHARED PAYLOAD PROJECTION HELPERS ────────────────────────────────────────

/// Map a `GpuVendor` to the lowercase vendor tag carried in IPC payloads.
fn vendor_to_tag(vendor: &GpuVendor) -> &'static str {
    match vendor {
        GpuVendor::Nvidia => "nvidia",
        GpuVendor::Intel => "intel",
        GpuVendor::Amd => "amd",
        GpuVendor::Unknown => "unknown",
    }
}

/// Map a GPU key/display name to the lowercase vendor tag carried in IPC payloads.
/// Prefers the DXGI-resolved `GpuVendor` in `HistoryStore::gpu_vendors`, falling
/// back to `classify_gpu(name).0` only when no resolved vendor is recorded.
fn gpu_vendor_tag(s: &HistoryStore, key: &str, name: &str) -> &'static str {
    if let Some(vendor) = s.gpu_vendors.get(key) {
        vendor_to_tag(vendor)
    } else {
        vendor_to_tag(&classify_gpu(name).0)
    }
}

/// Domain health signals distilled into operational `degraded_sensors` and
/// expected user-mode `unavailable_sensors` tags.
#[derive(Clone, Copy, Debug, Default)]
pub struct DegradedSensorInputs {
    pub pdh_ok: bool,
    pub gpu_read_failed: bool,
    pub disk_read_failed: bool,
    pub wmi_connected: bool,
    pub wmi_exhausted: bool,
    pub cpu_temp_available: bool,
    pub has_nvidia_gpu: bool,
    pub nvidia_standby: bool,
    pub nvml_expected_unavailable: bool,
    pub nvml_runtime_error: bool,
}

/// Compute sorted, deduplicated `(degraded_sensors, unavailable_sensors)` lists.
pub fn compute_sensor_health(inputs: &DegradedSensorInputs) -> (Vec<String>, Vec<String>) {
    let mut degraded = Vec::new();
    if !inputs.pdh_ok {
        degraded.push("pdh_query".to_string());
    }
    if inputs.gpu_read_failed {
        degraded.push("gpu_pdh".to_string());
    }
    if inputs.disk_read_failed {
        degraded.push("disk_pdh".to_string());
    }
    if inputs.wmi_exhausted {
        degraded.push("wmi_enrichment".to_string());
    }
    if inputs.has_nvidia_gpu && inputs.nvml_runtime_error {
        degraded.push("nvml".to_string());
    }
    degraded.sort();
    degraded.dedup();

    let mut unavailable = Vec::new();
    if (inputs.wmi_connected || inputs.wmi_exhausted) && !inputs.cpu_temp_available {
        unavailable.push("cpu_temp".to_string());
    }
    if inputs.has_nvidia_gpu && inputs.nvidia_standby {
        unavailable.push("nvidia_standby".to_string());
    }
    if inputs.has_nvidia_gpu && inputs.nvml_expected_unavailable {
        unavailable.push("nvml_unavailable".to_string());
    }
    unavailable.sort();
    unavailable.dedup();

    (degraded, unavailable)
}

/// Project stored Nvidia enrichment into its IPC shape. Shared by the snapshot
/// and history builders so neither can drift from the payload contract.
fn telemetry_snapshot(telemetry: &crate::state::NvidiaTelemetry) -> NvidiaTelemetrySnapshot {
    NvidiaTelemetrySnapshot {
        temp_c: telemetry.temp_c,
        power_w: telemetry.power_w,
        mem_used_mb: telemetry.mem_used_mb,
        mem_total_mb: telemetry.mem_total_mb,
        fan_speed_pct: telemetry.fan_speed_pct,
        clock_mhz: telemetry.clock_mhz,
    }
}

fn gpu_telemetry_snapshot(telemetry: &crate::state::GpuTelemetry) -> GpuTelemetrySnapshot {
    GpuTelemetrySnapshot {
        temp_c: telemetry.temp_c,
        power_w: telemetry.power_w,
        mem_used_mb: telemetry.mem_used_mb,
        mem_total_mb: telemetry.mem_total_mb,
        fan_speed_pct: telemetry.fan_speed_pct,
        fan_rpm: telemetry.fan_rpm,
        clock_mhz: telemetry.clock_mhz,
        mem_clock_mhz: telemetry.mem_clock_mhz,
    }
}

// ── SNAPSHOT BUILDER ─────────────────────────────────────────────────────────

pub fn build_snapshot(s: &HistoryStore, on_tick: bool, timestamp_ms: u64) -> MetricsSnapshot {
    let cpu = s
        .cpu_latest
        .unwrap_or_else(|| s.cpu_history.back().copied().unwrap_or(0.0));
    let mem = s.mem_history.back().copied().unwrap_or(0.0);

    let disks = s
        .disk_display_order
        .iter()
        .map(|k| DiskSnapshot {
            key: k.clone(),
            active: s
                .disk_active_histories
                .get(k)
                .and_then(|h| h.back().copied().flatten()),
            read_mb_s: s.disk_read_mb_s.get(k).copied(),
            write_mb_s: s.disk_write_mb_s.get(k).copied(),
            avg_response_ms: s.disk_avg_response_ms.get(k).copied(),
            iops: s.disk_iops.get(k).copied(),
            temp_c: s.disk_temp_c.get(k).copied(),
            used_gb: s.disk_used_gb.get(k).copied(),
            total_gb: s.disk_total_gb.get(k).copied(),
        })
        .collect();

    let gpus = s
        .gpu_entries
        .iter()
        .map(|(key, name, hist)| {
            let vendor = gpu_vendor_tag(s, key, name).to_string();
            let nvidia = s.nvidia_telemetry.get(key).map(telemetry_snapshot);
            let telemetry = s
                .gpu_telemetry
                .get(key)
                .map(gpu_telemetry_snapshot)
                .or_else(|| {
                    s.nvidia_telemetry
                        .get(key)
                        .map(|nv| gpu_telemetry_snapshot(&crate::state::GpuTelemetry::from(nv)))
                });
            let temp_c = telemetry
                .as_ref()
                .and_then(|t| t.temp_c)
                .or_else(|| nvidia.as_ref().and_then(|t| t.temp_c));
            let mem = s.gpu_memory.get(key).copied().unwrap_or_default();
            GpuSnapshot {
                key: key.clone(),
                name: name.clone(),
                vendor,
                util: if on_tick {
                    hist.back().copied().flatten()
                } else {
                    s.gpu_latest
                        .get(key)
                        .copied()
                        .or_else(|| hist.back().copied().flatten())
                },
                engine_3d_pct: s.gpu_engine_3d_pct.get(key).copied(),
                engine_video_pct: s.gpu_engine_video_pct.get(key).copied(),
                engine_copy_pct: s.gpu_engine_copy_pct.get(key).copied(),
                dedicated_mem_used_mb: mem.dedicated_used_mb,
                dedicated_mem_total_mb: mem.dedicated_total_mb,
                shared_mem_used_mb: mem.shared_used_mb,
                shared_mem_total_mb: mem.shared_total_mb,
                committed_mem_mb: mem.committed_mb,
                nvidia,
                telemetry,
                temp_c,
            }
        })
        .collect();

    MetricsSnapshot {
        schema_version: SCHEMA_VERSION,
        on_tick,
        timestamp_ms,
        cpu,
        cpu_name: s.cpu_name.clone(),
        cpu_temp_c: s.cpu_temp_c,
        cpu_freq_ghz: s.cpu_freq_ghz,
        cpu_kernel_pct: s.cpu_kernel_pct,
        cpu_processes: s.cpu_processes,
        cpu_threads: s.cpu_threads,
        cpu_ctx_switches_per_sec: s.cpu_ctx_switches_per_sec,
        mem,
        mem_used_gb: s.mem_used_gb,
        mem_total_gb: s.mem_total_gb,
        mem_avail_gb: s.mem_avail_gb,
        mem_commit_used_gb: s.mem_commit_used_gb,
        mem_commit_limit_gb: s.mem_commit_limit_gb,
        mem_cached_gb: s.mem_cached_gb,
        mem_pool_paged_gb: s.mem_pool_paged_gb,
        mem_pool_nonpaged_gb: s.mem_pool_nonpaged_gb,
        disks,
        net_recv_kib_s: s.net_recv_history.back().copied().unwrap_or(0.0),
        net_sent_kib_s: s.net_sent_history.back().copied().unwrap_or(0.0),
        gpus,
        degraded_sensors: s.degraded_sensors.clone(),
        unavailable_sensors: s.unavailable_sensors.clone(),
        self_cpu_pct: s.self_cpu_pct,
        self_ram_mb: s.self_ram_mb,
        self_webview_cpu_pct: s.self_webview_cpu_pct,
        self_webview_ram_mb: s.self_webview_ram_mb,
    }
}

// ── HISTORY PAYLOAD BUILDER (SLICED) ─────────────────────────────────────────

pub fn build_history_payload(s: &HistoryStore, window_secs: u64) -> HistoryPayload {
    // Sliced once and reused for the timestamps channel and for padding disks
    // that have no history yet (both must align to the same sample count).
    let sliced_timestamps = slice_timestamps(&s.timestamps, window_secs);
    HistoryPayload {
        schema_version: SCHEMA_VERSION,
        timestamps: sliced_timestamps.clone(),
        cpu: slice_history(&s.cpu_history, &s.timestamps, window_secs),
        cpu_name: s.cpu_name.clone(),
        cpu_temp_c: s.cpu_temp_c,
        cpu_freq_ghz: s.cpu_freq_ghz,
        cpu_kernel_pct: s.cpu_kernel_pct,
        cpu_processes: s.cpu_processes,
        cpu_threads: s.cpu_threads,
        cpu_ctx_switches_per_sec: s.cpu_ctx_switches_per_sec,
        mem: slice_history(&s.mem_history, &s.timestamps, window_secs),
        mem_avail_gb: s.mem_avail_gb,
        mem_commit_used_gb: s.mem_commit_used_gb,
        mem_commit_limit_gb: s.mem_commit_limit_gb,
        mem_cached_gb: s.mem_cached_gb,
        mem_pool_paged_gb: s.mem_pool_paged_gb,
        mem_pool_nonpaged_gb: s.mem_pool_nonpaged_gb,
        disks: s
            .disk_display_order
            .iter()
            .map(|k| DiskHistory {
                key: k.clone(),
                values: s
                    .disk_active_histories
                    .get(k)
                    .map(|h| slice_aligned_history(h, &s.timestamps, window_secs))
                    .unwrap_or_else(|| vec![None; sliced_timestamps.len()]),
                read_mb_s: s.disk_read_mb_s.get(k).copied(),
                write_mb_s: s.disk_write_mb_s.get(k).copied(),
                avg_response_ms: s.disk_avg_response_ms.get(k).copied(),
                iops: s.disk_iops.get(k).copied(),
                temp_c: s.disk_temp_c.get(k).copied(),
                used_gb: s.disk_used_gb.get(k).copied(),
                total_gb: s.disk_total_gb.get(k).copied(),
            })
            .collect(),
        net_recv: slice_history(&s.net_recv_history, &s.timestamps, window_secs),
        net_sent: slice_history(&s.net_sent_history, &s.timestamps, window_secs),
        gpus: s
            .gpu_entries
            .iter()
            .map(|(key, name, hist)| {
                let nvidia = s.nvidia_telemetry.get(key).map(telemetry_snapshot);
                let telemetry = s
                    .gpu_telemetry
                    .get(key)
                    .map(gpu_telemetry_snapshot)
                    .or_else(|| {
                        s.nvidia_telemetry
                            .get(key)
                            .map(|nv| gpu_telemetry_snapshot(&crate::state::GpuTelemetry::from(nv)))
                    });
                let temp_c = telemetry
                    .as_ref()
                    .and_then(|t| t.temp_c)
                    .or_else(|| nvidia.as_ref().and_then(|t| t.temp_c));
                let mem = s.gpu_memory.get(key).copied().unwrap_or_default();
                GpuHistory {
                    key: key.clone(),
                    name: name.clone(),
                    vendor: gpu_vendor_tag(s, key, name).to_string(),
                    values: slice_aligned_history(hist, &s.timestamps, window_secs),
                    temp_c,
                    engine_3d_pct: s.gpu_engine_3d_pct.get(key).copied(),
                    engine_video_pct: s.gpu_engine_video_pct.get(key).copied(),
                    engine_copy_pct: s.gpu_engine_copy_pct.get(key).copied(),
                    dedicated_mem_used_mb: mem.dedicated_used_mb,
                    dedicated_mem_total_mb: mem.dedicated_total_mb,
                    shared_mem_used_mb: mem.shared_used_mb,
                    shared_mem_total_mb: mem.shared_total_mb,
                    committed_mem_mb: mem.committed_mb,
                    nvidia,
                    telemetry,
                }
            })
            .collect(),
        degraded_sensors: s.degraded_sensors.clone(),
        unavailable_sensors: s.unavailable_sensors.clone(),
        self_cpu_pct: s.self_cpu_pct,
        self_ram_mb: s.self_ram_mb,
        self_webview_cpu_pct: s.self_webview_cpu_pct,
        self_webview_ram_mb: s.self_webview_ram_mb,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    fn deque(vals: &[f64]) -> VecDeque<f64> {
        vals.iter().copied().collect()
    }

    fn ts(vals: &[u64]) -> VecDeque<u64> {
        vals.iter().copied().collect()
    }

    // --- slice_history ---

    #[test]
    fn test_slice_history_window_smaller_than_len() {
        let d = deque(&[1.0, 2.0, 3.0, 4.0, 5.0]);
        assert_eq!(
            slice_history(&d, &ts(&[0, 500, 2_000, 3_000, 5_000]), 3),
            vec![3.0, 4.0, 5.0]
        );
    }

    #[test]
    fn test_slice_history_window_equals_len() {
        let d = deque(&[1.0, 2.0, 3.0]);
        assert_eq!(
            slice_history(&d, &ts(&[1_000, 2_000, 3_000]), 3),
            vec![1.0, 2.0, 3.0]
        );
    }

    #[test]
    fn test_slice_history_window_larger_than_len_returns_all() {
        let d = deque(&[10.0, 20.0]);
        assert_eq!(
            slice_history(&d, &ts(&[1_000, 2_000]), 100),
            vec![10.0, 20.0]
        );
    }

    #[test]
    fn test_slice_history_window_zero_returns_all() {
        let d = deque(&[1.0, 2.0, 3.0]);
        assert_eq!(
            slice_history(&d, &ts(&[1_000, 2_000, 3_000]), 0),
            vec![1.0, 2.0, 3.0]
        );
    }

    #[test]
    fn test_slice_history_empty_deque() {
        let d: VecDeque<f64> = VecDeque::new();
        assert_eq!(slice_history(&d, &VecDeque::new(), 10), Vec::<f64>::new());
    }

    #[test]
    fn test_slice_history_window_one() {
        let d = deque(&[7.0, 8.0, 9.0]);
        assert_eq!(
            slice_history(&d, &ts(&[1_000, 2_000, 3_000]), 1),
            vec![8.0, 9.0]
        );
    }

    #[test]
    fn test_timestamp_window_uses_elapsed_time_for_irregular_samples() {
        let timestamps = ts(&[0, 900, 2_100, 3_100, 4_700, 5_100]);
        let values = deque(&[0.0, 1.0, 2.0, 3.0, 4.0, 5.0]);
        assert_eq!(slice_timestamps(&timestamps, 2), vec![3_100, 4_700, 5_100]);
        assert_eq!(slice_history(&values, &timestamps, 2), vec![3.0, 4.0, 5.0]);
    }

    #[test]
    fn test_dynamic_history_preserves_pre_discovery_gaps() {
        let timestamps = ts(&[0, 1_000, 2_000, 3_000]);
        let values = deque(&[40.0, 50.0]);
        assert_eq!(
            slice_aligned_history(&values, &timestamps, 10),
            vec![None, None, Some(40.0), Some(50.0)]
        );
    }

    // --- is_full_poll_tick cadence gate (TEST-001) ---

    #[test]
    fn test_is_full_poll_tick_true_on_multiples_of_four() {
        for tick in [0u32, 4, 8, 12, 100] {
            assert!(is_full_poll_tick(tick), "tick {tick} should be a full poll");
        }
    }

    #[test]
    fn test_is_full_poll_tick_false_on_non_multiples_of_four() {
        for tick in [1u32, 2, 3, 5, 6, 7, 101] {
            assert!(
                !is_full_poll_tick(tick),
                "tick {tick} should not be a full poll"
            );
        }
    }

    #[test]
    fn test_is_full_poll_tick_pattern_over_range() {
        let results: Vec<bool> = (0..9).map(is_full_poll_tick).collect();
        assert_eq!(
            results,
            vec![true, false, false, false, true, false, false, false, true]
        );
    }

    #[test]
    fn test_is_full_poll_tick_cadence_holds_over_sustained_range() {
        let full_poll_count = (0u32..400).filter(|&t| is_full_poll_tick(t)).count();
        assert_eq!(
            full_poll_count, 100,
            "exactly 1/4 of 400 ticks must be full polls"
        );

        for tick in 0u32..400 {
            assert_eq!(
                is_full_poll_tick(tick),
                tick.is_multiple_of(4),
                "tick {tick} cadence mismatch"
            );
        }
    }

    // --- build_snapshot on_tick pass-through ---

    #[test]
    fn test_build_snapshot_on_tick_true() {
        let s = HistoryStore::new("test");
        let snap = build_snapshot(&s, true, 1_700_000_000_000);
        assert!(snap.on_tick);
    }

    #[test]
    fn test_build_snapshot_on_tick_false() {
        let s = HistoryStore::new("test");
        let snap = build_snapshot(&s, false, 1_700_000_000_001);
        assert!(!snap.on_tick);
    }

    // --- build_snapshot latest-value preference ---

    #[test]
    fn test_build_snapshot_prefers_cpu_latest() {
        let mut s = HistoryStore::new("test");
        s.cpu_latest = Some(42.0);
        s.cpu_history = deque(&[10.0, 20.0, 30.0]);
        let snap = build_snapshot(&s, true, 1_700_000_000_002);
        assert_eq!(snap.cpu, 42.0);
    }

    #[test]
    fn test_build_snapshot_prefers_gpu_latest() {
        let mut s = HistoryStore::new("test");
        s.gpu_entries = vec![(
            "gpu0".to_string(),
            "NVIDIA GeForce".to_string(),
            VecDeque::from([Some(10.0), Some(20.0)]),
        )];
        s.gpu_latest.insert("gpu0".to_string(), 75.0);
        let snap = build_snapshot(&s, false, 1_700_000_000_002);
        assert_eq!(snap.gpus.len(), 1);
        assert_eq!(snap.gpus[0].util, Some(75.0));
    }

    #[test]
    fn test_build_snapshot_cpu_fallback_without_latest() {
        let mut s = HistoryStore::new("test");
        s.cpu_history = deque(&[10.0, 20.0, 30.0]);
        let snap = build_snapshot(&s, true, 1_700_000_000_002);
        assert_eq!(snap.cpu, 30.0);
    }

    #[test]
    fn test_build_snapshot_gpu_fallback_without_latest() {
        let mut s = HistoryStore::new("test");
        s.gpu_entries = vec![(
            "gpu0".to_string(),
            "NVIDIA GeForce".to_string(),
            VecDeque::from([Some(10.0), Some(25.0)]),
        )];
        let snap = build_snapshot(&s, true, 1_700_000_000_002);
        assert_eq!(snap.gpus[0].util, Some(25.0));
    }

    // --- build_snapshot timestamp channel ---

    #[test]
    fn test_build_snapshot_carries_the_exact_timestamp_it_was_given() {
        let s = HistoryStore::new("test");
        let snap = build_snapshot(&s, true, 1_700_000_123_456);
        assert_eq!(snap.timestamp_ms, 1_700_000_123_456);
    }

    /// The loop computes the tick timestamp ONCE and pushes that same value
    /// into the ring; this pins the property that matters — the timestamp the
    /// frontend appends against the payload is the ring's newest entry for that
    /// tick, not a value recomputed from a second clock.
    #[test]
    fn test_snapshot_timestamp_equals_ring_timestamp_for_the_same_tick() {
        let mut s = HistoryStore::new("test");
        let ts = 1_700_000_123_456u64;
        s.push_timestamp(ts);
        let snap = build_snapshot(&s, true, ts);
        assert_eq!(
            snap.timestamp_ms,
            *s.timestamps.back().expect("ring has one sample")
        );
        assert_eq!(snap.timestamp_ms, ts);
    }

    #[test]
    fn test_snapshot_timestamp_is_never_behind_the_newest_ring_timestamp() {
        let mut s = HistoryStore::new("test");
        let mut previous = 0u64;
        for step in 0..5u64 {
            let ts = 1_700_000_000_000 + step * 250;
            s.push_timestamp(ts);
            let snap = build_snapshot(&s, true, ts);
            // Monotonic across consecutive full ticks...
            assert!(
                snap.timestamp_ms >= previous,
                "timestamp went backwards: {} then {}",
                previous,
                snap.timestamp_ms
            );
            // ...and identical to what the ring now holds for this tick.
            assert_eq!(snap.timestamp_ms, *s.timestamps.back().unwrap());
            previous = snap.timestamp_ms;
        }
    }

    /// A registry-only tick carries a truthful timestamp for its scalars but
    /// must NOT grow any history channel. `on_tick` is the sole growth gate.
    #[test]
    fn test_off_tick_snapshot_carries_a_timestamp_but_grows_no_history() {
        let mut s = HistoryStore::new("test");
        s.cpu_history.push_back(1.0);
        s.mem_history.push_back(2.0);
        s.net_recv_history.push_back(3.0);
        s.net_sent_history.push_back(4.0);
        s.push_timestamp(1_700_000_000_000);

        let before = (
            s.cpu_history.len(),
            s.mem_history.len(),
            s.net_recv_history.len(),
            s.net_sent_history.len(),
            s.timestamps.len(),
        );

        let snap = build_snapshot(&s, false, 1_700_000_000_250);

        // The timestamp is present and strictly newer than the last ring entry…
        assert!(snap.timestamp_ms > 1_700_000_000_000);
        // …but nothing was appended, and the ring was not advanced.
        let after = (
            s.cpu_history.len(),
            s.mem_history.len(),
            s.net_recv_history.len(),
            s.net_sent_history.len(),
            s.timestamps.len(),
        );
        assert_eq!(before, after);
        assert!(!snap.on_tick);
        assert_eq!(*s.timestamps.back().unwrap(), 1_700_000_000_000);
    }

    // --- build_history_payload ---

    #[test]
    fn test_build_history_payload_slices_all_metric_arrays() {
        let mut s = HistoryStore::new("AMD Ryzen");
        // 5 points per ring buffer; window 3 must slice the last 3 of each.
        for tick in 0..5u64 {
            s.cpu_history.push_back(tick as f64 * 10.0);
            s.mem_history.push_back(tick as f64);
            s.net_recv_history.push_back(tick as f64 * 2.0);
            s.net_sent_history.push_back(tick as f64 * 3.0);
            s.push_timestamp([0, 100, 2_000, 3_000, 5_000][tick as usize]);
        }
        for key in ["C:", "D:"] {
            s.disk_display_order.push(key.to_string());
            let hist = s.disk_active_histories.entry(key.to_string()).or_default();
            for tick in 0..5u64 {
                hist.push_back(Some(100.0 + tick as f64));
            }
        }
        s.disk_read_mb_s.insert("C:".to_string(), 12.5);
        s.gpu_entries.push((
            "gpu0".to_string(),
            "GeForce RTX 4070".to_string(),
            VecDeque::from([Some(10.0), Some(20.0), Some(30.0), Some(40.0), Some(50.0)]),
        ));

        let payload = build_history_payload(&s, 3);

        assert_eq!(payload.schema_version, SCHEMA_VERSION);
        assert_eq!(payload.timestamps, vec![2_000, 3_000, 5_000]);
        assert_eq!(payload.cpu, vec![20.0, 30.0, 40.0]);
        assert_eq!(payload.cpu_name, "AMD Ryzen");
        assert_eq!(payload.mem, vec![2.0, 3.0, 4.0]);
        assert_eq!(payload.net_recv, vec![4.0, 6.0, 8.0]);
        assert_eq!(payload.net_sent, vec![6.0, 9.0, 12.0]);
        assert_eq!(payload.disks.len(), 2, "disk order follows display order");
        assert_eq!(payload.disks[0].key, "C:");
        assert_eq!(
            payload.disks[0].values,
            vec![Some(102.0), Some(103.0), Some(104.0)]
        );
        assert_eq!(payload.disks[0].read_mb_s, Some(12.5));
        assert_eq!(payload.disks[1].key, "D:");
        assert_eq!(payload.gpus.len(), 1);
        assert_eq!(payload.gpus[0].name, "GeForce RTX 4070");
        assert_eq!(
            payload.gpus[0].values,
            vec![Some(30.0), Some(40.0), Some(50.0)]
        );
    }

    #[test]
    fn test_build_history_payload_window_beyond_capacity_returns_all() {
        let mut s = HistoryStore::new("test");
        for tick in 0..3u64 {
            s.cpu_history.push_back(tick as f64);
            s.push_timestamp(2000 + tick);
        }
        let payload = build_history_payload(&s, 10_000);
        assert_eq!(payload.cpu, vec![0.0, 1.0, 2.0]);
        assert_eq!(payload.timestamps, vec![2000, 2001, 2002]);
    }

    #[test]
    fn test_build_history_payload_nvidia_temp_gating() {
        // temp_c is attached only to Nvidia GPUs and only when a reading exists.
        let mut s = HistoryStore::new("test");
        s.nvidia_telemetry.insert(
            "gpu0".to_string(),
            crate::state::NvidiaTelemetry {
                temp_c: Some(70.0),
                ..Default::default()
            },
        );
        s.gpu_entries.push((
            "gpu0".to_string(),
            "GeForce RTX 4070".to_string(),
            VecDeque::from([Some(33.0)]),
        ));
        s.gpu_entries.push((
            "gpu1".to_string(),
            "Radeon RX 6700".to_string(),
            VecDeque::from([Some(44.0)]),
        ));

        let payload = build_history_payload(&s, 10);
        assert_eq!(payload.gpus.len(), 2);
        assert_eq!(payload.gpus[0].temp_c, Some(70.0));
        assert_eq!(payload.gpus[1].temp_c, None, "non-Nvidia GPUs get no temp");
    }

    #[test]
    fn test_build_history_payload_nvidia_temp_none_when_unavailable() {
        let mut s = HistoryStore::new("test");
        s.gpu_entries.push((
            "gpu0".to_string(),
            "GeForce RTX 4070".to_string(),
            VecDeque::from([Some(33.0)]),
        ));

        let payload = build_history_payload(&s, 10);
        assert_eq!(payload.gpus[0].temp_c, None);
    }

    // --- clamp_window_secs (IPC boundary, F-9) ---

    #[test]
    fn test_clamp_window_secs_mid_range_passthrough() {
        assert_eq!(clamp_window_secs(60), 60);
        assert_eq!(
            clamp_window_secs(crate::state::HISTORY_CAPACITY as u64),
            crate::state::HISTORY_CAPACITY as u64
        );
    }

    #[test]
    fn test_clamp_window_secs_zero_clamped_up_to_one() {
        // 0 would mean "everything" in slice_history; at the IPC boundary it is
        // clamped to the most recent point so a malformed call is well-defined.
        assert_eq!(clamp_window_secs(0), 1);
    }

    #[test]
    fn test_clamp_window_secs_caps_at_history_capacity() {
        assert_eq!(
            clamp_window_secs(10_000),
            crate::state::HISTORY_CAPACITY as u64
        );
        assert_eq!(
            clamp_window_secs(u64::MAX),
            crate::state::HISTORY_CAPACITY as u64
        );
    }

    // --- gpu_vendor_tag (shared by both payload builders) ---

    #[test]
    fn test_vendor_tag_maps_display_names_to_payload_tags() {
        let mut s = HistoryStore::new("test");
        assert_eq!(gpu_vendor_tag(&s, "g0", "GeForce RTX 4070"), "nvidia");
        assert_eq!(gpu_vendor_tag(&s, "g1", "Radeon RX 6700 XT"), "amd");
        assert_eq!(gpu_vendor_tag(&s, "g2", "Iris Xe Graphics"), "intel");
        assert_eq!(gpu_vendor_tag(&s, "g3", "Mystery Adapter"), "unknown");
        assert_eq!(gpu_vendor_tag(&s, "g4", ""), "unknown");

        // Resolved DXGI PCI VendorId in gpu_vendors overrides stripped-name fallback
        s.gpu_vendors.insert("a100".to_string(), GpuVendor::Nvidia);
        s.gpu_vendors.insert("firepro".to_string(), GpuVendor::Amd);
        s.gpu_vendors.insert("igpu".to_string(), GpuVendor::Intel);
        assert_eq!(gpu_vendor_tag(&s, "a100", "A100"), "nvidia");
        assert_eq!(gpu_vendor_tag(&s, "firepro", "FirePro W7100"), "amd");
        assert_eq!(gpu_vendor_tag(&s, "igpu", "Graphics"), "intel");
    }

    #[test]
    fn test_schema_v11_fields_projected_in_snapshot_and_history() {
        assert_eq!(SCHEMA_VERSION, 11);
        let mut s = HistoryStore::new("test");
        s.cpu_freq_ghz = Some(3.45);
        s.cpu_kernel_pct = Some(12.5);
        s.cpu_processes = Some(420);
        s.cpu_threads = Some(6400);
        s.cpu_ctx_switches_per_sec = Some(28_500.0);
        s.mem_avail_gb = Some(9.5);
        s.mem_commit_used_gb = Some(42.0);
        s.mem_commit_limit_gb = Some(64.0);
        s.mem_cached_gb = Some(3.2);
        s.mem_pool_paged_gb = Some(1.8);
        s.mem_pool_nonpaged_gb = Some(1.1);
        s.disk_display_order.push("C:".to_string());
        s.disk_active_histories
            .insert("C:".to_string(), VecDeque::from([Some(12.0)]));
        s.disk_iops.insert("C:".to_string(), 320.0);
        s.disk_temp_c.insert("C:".to_string(), 49.0);
        s.disk_used_gb.insert("C:".to_string(), 600.0);
        s.disk_total_gb.insert("C:".to_string(), 930.0);
        s.degraded_sensors = vec!["nvml".to_string()];
        s.unavailable_sensors = vec!["cpu_temp".to_string(), "nvidia_standby".to_string()];
        s.self_cpu_pct = Some(1.25);
        s.self_ram_mb = Some(48.5);
        s.self_webview_cpu_pct = Some(0.75);
        s.self_webview_ram_mb = Some(120.5);
        s.gpu_vendors.insert("gpu0".to_string(), GpuVendor::Intel);
        s.gpu_engine_3d_pct.insert("gpu0".to_string(), 32.0);
        s.gpu_engine_video_pct.insert("gpu0".to_string(), 14.0);
        s.gpu_engine_copy_pct.insert("gpu0".to_string(), 2.0);
        s.gpu_memory.insert(
            "gpu0".to_string(),
            crate::collector::GpuMemoryTelemetry {
                dedicated_used_mb: Some(0),
                dedicated_total_mb: Some(128),
                shared_used_mb: Some(2048),
                shared_total_mb: Some(16384),
                committed_mb: Some(3072),
            },
        );
        s.gpu_entries.push((
            "gpu0".to_string(),
            "UHD Graphics".to_string(),
            VecDeque::from([Some(32.0)]),
        ));

        let snap = build_snapshot(&s, true, 1_700_000_000_000);
        assert_eq!(snap.schema_version, SCHEMA_VERSION);
        assert_eq!(snap.cpu_freq_ghz, Some(3.45));
        assert_eq!(snap.cpu_kernel_pct, Some(12.5));
        assert_eq!(snap.cpu_processes, Some(420));
        assert_eq!(snap.cpu_threads, Some(6400));
        assert_eq!(snap.cpu_ctx_switches_per_sec, Some(28_500.0));
        assert_eq!(snap.mem_avail_gb, Some(9.5));
        assert_eq!(snap.mem_commit_used_gb, Some(42.0));
        assert_eq!(snap.mem_commit_limit_gb, Some(64.0));
        assert_eq!(snap.mem_cached_gb, Some(3.2));
        assert_eq!(snap.mem_pool_paged_gb, Some(1.8));
        assert_eq!(snap.mem_pool_nonpaged_gb, Some(1.1));
        assert_eq!(snap.disks[0].iops, Some(320.0));
        assert_eq!(snap.disks[0].temp_c, Some(49.0));
        assert_eq!(snap.disks[0].used_gb, Some(600.0));
        assert_eq!(snap.disks[0].total_gb, Some(930.0));
        assert_eq!(snap.gpus[0].vendor, "intel");
        assert_eq!(snap.gpus[0].engine_3d_pct, Some(32.0));
        assert_eq!(snap.gpus[0].engine_video_pct, Some(14.0));
        assert_eq!(snap.gpus[0].engine_copy_pct, Some(2.0));
        assert_eq!(snap.gpus[0].shared_mem_used_mb, Some(2048));
        assert_eq!(snap.gpus[0].shared_mem_total_mb, Some(16384));
        assert_eq!(snap.gpus[0].committed_mem_mb, Some(3072));

        let history = build_history_payload(&s, 10);
        assert_eq!(history.schema_version, SCHEMA_VERSION);
        assert_eq!(history.cpu_freq_ghz, Some(3.45));
        assert_eq!(history.mem_cached_gb, Some(3.2));
        assert_eq!(history.disks[0].temp_c, Some(49.0));
        assert_eq!(history.disks[0].iops, Some(320.0));
        assert_eq!(history.gpus[0].shared_mem_used_mb, Some(2048));
        assert_eq!(history.gpus[0].engine_video_pct, Some(14.0));
        assert_eq!(history.degraded_sensors, vec!["nvml"]);
        assert_eq!(
            history.unavailable_sensors,
            vec!["cpu_temp", "nvidia_standby"]
        );
        assert_eq!(history.self_cpu_pct, Some(1.25));
        assert_eq!(history.self_ram_mb, Some(48.5));
        assert_eq!(history.self_webview_cpu_pct, Some(0.75));
        assert_eq!(history.self_webview_ram_mb, Some(120.5));
    }

    #[test]
    fn test_compute_sensor_health_separates_unavailable_from_degraded() {
        // Healthy host before WMI finishes connecting: cpu_temp must NOT emit yet.
        let healthy_pre_wmi = DegradedSensorInputs {
            pdh_ok: true,
            gpu_read_failed: false,
            disk_read_failed: false,
            wmi_connected: false,
            wmi_exhausted: false,
            cpu_temp_available: false,
            has_nvidia_gpu: false,
            nvidia_standby: true,
            nvml_expected_unavailable: true,
            nvml_runtime_error: false,
        };
        assert_eq!(
            compute_sensor_health(&healthy_pre_wmi),
            (Vec::<String>::new(), Vec::<String>::new())
        );

        // User-mode laptop with WMI connected (no thermal zone) + parked RTX 4050:
        // degraded_sensors MUST stay empty (pill stays green Live), while
        // unavailable_sensors records cpu_temp & nvidia_standby calmly.
        let healthy_laptop = DegradedSensorInputs {
            wmi_connected: true,
            has_nvidia_gpu: true,
            nvidia_standby: true,
            nvml_expected_unavailable: false,
            ..healthy_pre_wmi
        };
        assert_eq!(
            compute_sensor_health(&healthy_laptop),
            (
                Vec::<String>::new(),
                vec!["cpu_temp".to_string(), "nvidia_standby".to_string()]
            )
        );

        // Operational failures + expected unavailable tags -> separated cleanly.
        let all_degraded = DegradedSensorInputs {
            pdh_ok: false,
            gpu_read_failed: true,
            disk_read_failed: true,
            wmi_connected: false,
            wmi_exhausted: true,
            cpu_temp_available: false,
            has_nvidia_gpu: true,
            nvidia_standby: false,
            nvml_expected_unavailable: true,
            nvml_runtime_error: true,
        };
        assert_eq!(
            compute_sensor_health(&all_degraded),
            (
                vec![
                    "disk_pdh".to_string(),
                    "gpu_pdh".to_string(),
                    "nvml".to_string(),
                    "pdh_query".to_string(),
                    "wmi_enrichment".to_string(),
                ],
                vec!["cpu_temp".to_string(), "nvml_unavailable".to_string()],
            )
        );
    }

    #[test]
    fn test_snapshot_and_history_payload_agree_on_vendor() {
        let mut s = HistoryStore::new("test");
        s.gpu_entries.push((
            "gpu0".to_string(),
            "GeForce RTX 4070".to_string(),
            VecDeque::from([Some(10.0)]),
        ));
        let snap = build_snapshot(&s, true, 1_700_000_000_002);
        let payload = build_history_payload(&s, 10);
        assert_eq!(snap.gpus[0].vendor, "nvidia");
        assert_eq!(payload.gpus[0].vendor, snap.gpus[0].vendor);
    }

    #[test]
    fn test_snapshot_and_history_carry_amd_and_intel_unified_telemetry() {
        let mut s = HistoryStore::new("AMD Ryzen 9 7950X");
        s.gpu_entries.push((
            "0x0001AAA1".to_string(),
            "Radeon RX 7900 XTX".to_string(),
            VecDeque::from([Some(62.0)]),
        ));
        s.gpu_vendors
            .insert("0x0001AAA1".to_string(), GpuVendor::Amd);
        s.gpu_telemetry.insert(
            "0x0001AAA1".to_string(),
            crate::state::GpuTelemetry {
                temp_c: Some(68.5),
                power_w: Some(245.0),
                mem_used_mb: None,
                mem_total_mb: None,
                fan_speed_pct: Some(44),
                fan_rpm: Some(1420),
                clock_mhz: Some(2490),
                mem_clock_mhz: Some(2500),
            },
        );
        s.gpu_entries.push((
            "0x0001BBB2".to_string(),
            "Arc B580".to_string(),
            VecDeque::from([Some(31.0)]),
        ));
        s.gpu_vendors
            .insert("0x0001BBB2".to_string(), GpuVendor::Intel);
        s.gpu_telemetry.insert(
            "0x0001BBB2".to_string(),
            crate::state::GpuTelemetry {
                temp_c: Some(54.0),
                power_w: Some(82.5),
                mem_used_mb: None,
                mem_total_mb: None,
                fan_speed_pct: None,
                fan_rpm: Some(1100),
                clock_mhz: Some(2670),
                mem_clock_mhz: None,
            },
        );
        s.push_timestamp(1_700_000_000_000);

        let snap = build_snapshot(&s, true, 1_700_000_000_000);
        let hist = build_history_payload(&s, 10);

        assert_eq!(snap.cpu_name, "AMD Ryzen 9 7950X");
        assert_eq!(snap.gpus[0].vendor, "amd");
        assert_eq!(snap.gpus[0].temp_c, Some(68.5));
        assert!(snap.gpus[0].nvidia.is_none());
        let amd_t = snap.gpus[0].telemetry.as_ref().unwrap();
        assert_eq!(amd_t.power_w, Some(245.0));
        assert_eq!(amd_t.clock_mhz, Some(2490));
        assert_eq!(amd_t.fan_speed_pct, Some(44));
        assert_eq!(hist.gpus[0].temp_c, Some(68.5));
        assert_eq!(
            hist.gpus[0].telemetry.as_ref().unwrap().power_w,
            Some(245.0)
        );

        assert_eq!(snap.gpus[1].vendor, "intel");
        assert_eq!(snap.gpus[1].temp_c, Some(54.0));
        assert!(snap.gpus[1].nvidia.is_none());
        let intel_t = snap.gpus[1].telemetry.as_ref().unwrap();
        assert_eq!(intel_t.power_w, Some(82.5));
        assert_eq!(intel_t.fan_rpm, Some(1100));
        assert_eq!(intel_t.clock_mhz, Some(2670));
        assert_eq!(hist.gpus[1].temp_c, Some(54.0));
    }

    // --- build_history_payload: disk without history (padding path) ---

    #[test]
    fn test_build_history_payload_pads_disk_without_history_with_nulls() {
        let mut s = HistoryStore::new("test");
        s.disk_display_order.push("Q:".to_string());
        for tick in 0..2u64 {
            s.cpu_history.push_back(tick as f64);
            s.push_timestamp(1_000 + tick * 1_000);
        }
        let payload = build_history_payload(&s, 10);
        assert_eq!(payload.disks.len(), 1);
        assert_eq!(
            payload.disks[0].values,
            vec![None, None],
            "a disk with no history must align to the timestamp slice, not render 0%"
        );
        assert_eq!(payload.disks[0].read_mb_s, None);
    }

    // --- slice functions when a history ring outlives its timestamp ring ---
    // The collector keeps these in lockstep; a commit desync must degrade to a
    // tail-aligned read, never panic or shift the older head onto newer times.

    #[test]
    fn test_slice_history_longer_than_timestamps_is_tail_aligned() {
        let d = deque(&[1.0, 2.0, 3.0, 4.0]);
        assert_eq!(slice_history(&d, &ts(&[1_000, 2_000]), 10), vec![3.0, 4.0]);
    }

    #[test]
    fn test_slice_aligned_history_longer_than_timestamps_stays_aligned() {
        let d = deque(&[5.0, 6.0, 7.0, 8.0]);
        assert_eq!(
            slice_aligned_history(&d, &ts(&[1_000, 2_000]), 10),
            vec![Some(7.0), Some(8.0)]
        );
    }
}
