export type MetricValue = number | null;

/**
 * Mirrors `CollectorLifecycleState` (src-tauri/src/collector/supervisor.rs).
 * Serde serializes the Rust enum as snake_case via `rename_all`.
 */
export type CollectorLifecycleState =
  | 'starting'
  | 'healthy'
  | 'recovering'
  | 'failed'
  | 'stopping';

/**
 * Mirrors `CollectorStatus` (src-tauri/src/collector/supervisor.rs) — the typed
 * lifecycle contract delivered via the `collector-status` event and the
 * `get_collector_status` command. Keep in sync by hand; its schema version is
 * independent of the metrics snapshot version.
 */
export interface CollectorStatus {
  schema_version: number;
  state: CollectorLifecycleState;
  /** Monotonically increasing supervised-session counter (starts at 1). */
  generation: number;
  /** Consecutive failed sessions in the current streak (0 while healthy). */
  attempt: number;
  max_attempts: number;
  reason: string | null;
  timestamp_ms: number;
}

export interface NvidiaTelemetry {
  temp_c?: number | null;
  power_w?: number | null;
  mem_used_mb?: number | null;
  mem_total_mb?: number | null;
  fan_speed_pct?: number | null;
  clock_mhz?: number | null;
}

export interface GpuTelemetry {
  temp_c?: number | null;
  power_w?: number | null;
  mem_used_mb?: number | null;
  mem_total_mb?: number | null;
  fan_speed_pct?: number | null;
  fan_rpm?: number | null;
  clock_mhz?: number | null;
  mem_clock_mhz?: number | null;
}

export interface DiskSnapshot {
  key: string;
  active: MetricValue;
  read_mb_s: MetricValue;
  write_mb_s: MetricValue;
  avg_response_ms: MetricValue;
  iops?: MetricValue;
  temp_c?: MetricValue;
  used_gb?: MetricValue;
  total_gb?: MetricValue;
}

export interface GpuSnapshot {
  /** Stable collector identity; display name is presentation-only. */
  key: string;
  name: string;
  vendor: string;   // "nvidia" | "intel" | "amd" | "unknown"
  util: MetricValue;
  temp_c?: number | null;
  engine_3d_pct?: MetricValue;
  engine_video_pct?: MetricValue;
  engine_copy_pct?: MetricValue;
  dedicated_mem_used_mb?: number | null;
  dedicated_mem_total_mb?: number | null;
  shared_mem_used_mb?: number | null;
  shared_mem_total_mb?: number | null;
  committed_mem_mb?: number | null;
  nvidia?: NvidiaTelemetry | null;
  telemetry?: GpuTelemetry | null;
}

export interface MetricsSnapshot {
  schema_version: number;
  /** True when this snapshot was emitted on a full (history-committing) tick. */
  on_tick: boolean;
  /**
   * Epoch-milliseconds timestamp for this tick, from the backend's single
   * monotonic projection — the same `u64` pushed into the history ring on a
   * full tick. Mirrors `MetricsSnapshot::timestamp_ms` in
   * `src-tauri/src/collector/snapshot.rs`.
   *
   * Declared required (not optional) because the backend always sets it. The
   * runtime defensiveness in `resolveSnapshotTimestamp` exists for payloads
   * that bypass this type, not to make the field legitimately absent.
   */
  timestamp_ms: number;
  cpu: number;
  cpu_name: string;
  cpu_temp_c?: number | null;
  cpu_freq_ghz?: number | null;
  cpu_kernel_pct?: number | null;
  cpu_processes?: number | null;
  cpu_threads?: number | null;
  cpu_ctx_switches_per_sec?: number | null;
  mem: number;
  mem_used_gb: number;
  mem_total_gb: number;
  mem_avail_gb?: number | null;
  mem_commit_used_gb?: number | null;
  mem_commit_limit_gb?: number | null;
  mem_cached_gb?: number | null;
  mem_pool_paged_gb?: number | null;
  mem_pool_nonpaged_gb?: number | null;
  disks: DiskSnapshot[];
  net_recv_kib_s: number;
  net_sent_kib_s: number;
  gpus: GpuSnapshot[];
  degraded_sensors: string[];
  unavailable_sensors: string[];
  self_cpu_pct: number | null;
  self_ram_mb: number | null;
  self_webview_cpu_pct: number | null;
  self_webview_ram_mb: number | null;
}

export interface DiskHistory {
  key: string;
  values: MetricValue[];
  read_mb_s: MetricValue;
  write_mb_s: MetricValue;
  avg_response_ms: MetricValue;
  iops?: MetricValue;
  temp_c?: MetricValue;
  used_gb?: MetricValue;
  total_gb?: MetricValue;
  /**
   * Frontend-only ghost-pruning bookkeeping: monotonic timestamp (ms) when
   * this disk was last seen in a live snapshot. Not part of the Rust IPC
   * payload (which has no such field); seeded on load and updated by the
   * merge functions. Optional so backend payloads remain valid.
   */
  last_seen_ts?: number;
}

export interface GpuHistory {
  key: string;
  name: string;
  vendor: string;
  values: MetricValue[];
  temp_c?: number | null;
  engine_3d_pct?: MetricValue;
  engine_video_pct?: MetricValue;
  engine_copy_pct?: MetricValue;
  dedicated_mem_used_mb?: number | null;
  dedicated_mem_total_mb?: number | null;
  shared_mem_used_mb?: number | null;
  shared_mem_total_mb?: number | null;
  committed_mem_mb?: number | null;
  nvidia?: NvidiaTelemetry | null;
  telemetry?: GpuTelemetry | null;
  /**
   * Frontend-only ghost-pruning bookkeeping: monotonic timestamp (ms) when
   * this GPU was last seen in a live snapshot. Not part of the Rust IPC
   * payload (which has no such field); seeded on load and updated by the
   * merge functions. Optional so backend payloads remain valid.
   */
  last_seen_ts?: number;
}

export interface HistoryPayload {
  schema_version: number;
  timestamps: number[];
  cpu: number[];
  cpu_name: string;
  cpu_temp_c?: number | null;
  cpu_freq_ghz?: number | null;
  cpu_kernel_pct?: number | null;
  cpu_processes?: number | null;
  cpu_threads?: number | null;
  cpu_ctx_switches_per_sec?: number | null;
  mem: number[];
  mem_avail_gb?: number | null;
  mem_commit_used_gb?: number | null;
  mem_commit_limit_gb?: number | null;
  mem_cached_gb?: number | null;
  mem_pool_paged_gb?: number | null;
  mem_pool_nonpaged_gb?: number | null;
  disks: DiskHistory[];
  net_recv: number[];
  net_sent: number[];
  gpus: GpuHistory[];
  degraded_sensors: string[];
  unavailable_sensors: string[];
  self_cpu_pct: number | null;
  self_ram_mb: number | null;
  self_webview_cpu_pct: number | null;
  self_webview_ram_mb: number | null;
}
