import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { listen } from '@tauri-apps/api/event';
import { invoke } from '@tauri-apps/api/core';
import type {
  CollectorLifecycleState,
  CollectorStatus,
  DiskHistory,
  GpuHistory,
  HistoryPayload,
  MetricValue,
  MetricsSnapshot,
} from '../types/metrics';
import { isTauri } from '../utils';
import { LiveScalarStore, shallowStringArrayEqual } from './liveScalarStore';

// Keep in sync with `HISTORY_CAPACITY` in src-tauri/src/state.rs.
export const MAX_HISTORY = 3600;

/**
 * How long a dynamic card is retained after it disappears from a live
 * snapshot. The backend uses the same four-full-tick grace period; this small
 * monotonic-time cushion prevents a late browser event from dropping a card.
 */
const PRUNE_GRACE_MS = 5000;
const EMPTY_STRING_ARRAY: string[] = [];

export const EXPECTED_SCHEMA_VERSION = 11;

export const SCHEMA_MISMATCH_MESSAGE =
  'Frontend/backend metrics schema mismatch. Rebuild the application so both sides use the same version.';

/**
 * Lifecycle contract version — mirrors `LIFECYCLE_SCHEMA_VERSION`
 * (src-tauri/src/collector/supervisor.rs). Independent of EXPECTED_SCHEMA_VERSION.
 */
export const EXPECTED_LIFECYCLE_SCHEMA_VERSION = 1;

export const LIFECYCLE_SCHEMA_MISMATCH_MESSAGE =
  'Frontend/backend collector lifecycle schema mismatch. Rebuild the application so both sides use the same version.';

export class SchemaMismatchError extends Error {
  readonly code = 'IPC_SCHEMA_MISMATCH';
  readonly expected: number;
  readonly actual: unknown;
  readonly payloadName: string;

  constructor(actual: unknown, payloadName: string) {
    super(
      `${SCHEMA_MISMATCH_MESSAGE} Expected ${payloadName} schema ${EXPECTED_SCHEMA_VERSION}, received ${String(actual)}.`
    );
    this.name = 'SchemaMismatchError';
    this.expected = EXPECTED_SCHEMA_VERSION;
    this.actual = actual;
    this.payloadName = payloadName;
  }
}

/** Validate and reject incompatible IPC payloads before any state is touched. */
export function assertSchemaVersion(actual: unknown, payloadName: string): void {
  if (actual !== EXPECTED_SCHEMA_VERSION) {
    const error = new SchemaMismatchError(actual, payloadName);
    console.error(`[IPC] ${error.message}`);
    throw error;
  }
}

export class LifecycleSchemaMismatchError extends Error {
  readonly code = 'IPC_LIFECYCLE_SCHEMA_MISMATCH';
  readonly expected: number;
  readonly actual: unknown;

  constructor(actual: unknown) {
    super(
      `${LIFECYCLE_SCHEMA_MISMATCH_MESSAGE} Expected collector-status schema ${EXPECTED_LIFECYCLE_SCHEMA_VERSION}, received ${String(actual)}.`
    );
    this.name = 'LifecycleSchemaMismatchError';
    this.expected = EXPECTED_LIFECYCLE_SCHEMA_VERSION;
    this.actual = actual;
  }
}

/**
 * Validate and reject incompatible lifecycle payloads before any lifecycle
 * state is touched. The listener stays attached so a compatible rebuild can
 * recover without restarting the hook (same discipline as metric payloads).
 */
export function assertLifecycleSchemaVersion(status: CollectorStatus): void {
  if (status?.schema_version !== EXPECTED_LIFECYCLE_SCHEMA_VERSION) {
    const error = new LifecycleSchemaMismatchError(status?.schema_version);
    console.error(`[IPC] ${error.message}`);
    throw error;
  }
}

export function appendToHistory<T>(arr: T[], value: T, maxLen: number): T[] {
  if (maxLen <= 0) return [];
  if (maxLen === 1) return [value];
  if (arr.length < maxLen) return [...arr, value];
  return [...arr.slice(-(maxLen - 1)), value];
}

function alignedValuesBeforeAppend(values: MetricValue[], timestampsLength: number): MetricValue[] {
  const targetLength = Math.min(MAX_HISTORY, Math.max(0, timestampsLength - 1));
  if (targetLength === 0) return [];
  const tail = values.slice(-targetLength);
  if (tail.length >= targetLength) return tail;
  return [...Array<null>(targetLength - tail.length).fill(null), ...tail];
}

function normalizeMetricValue(value: MetricValue): MetricValue {
  return typeof value === 'number' && Number.isFinite(value) ? value : null;
}

export function mergeDiskHistory(
  prev: DiskHistory[],
  snapshotDisks: MetricsSnapshot['disks'],
  timestampsLength: number,
  pruneGraceMs = PRUNE_GRACE_MS
): DiskHistory[] {
  const now = performance.now();
  const updated: DiskHistory[] = [];

  for (const disk of prev) {
    const update = snapshotDisks.find((candidate) => candidate.key === disk.key);
    const aligned = alignedValuesBeforeAppend(disk.values, timestampsLength);
    if (update) {
      updated.push({
        key: disk.key,
        values: appendToHistory(aligned, normalizeMetricValue(update.active), MAX_HISTORY),
        read_mb_s: update.read_mb_s,
        write_mb_s: update.write_mb_s,
        avg_response_ms: update.avg_response_ms,
        iops: update.iops ?? null,
        temp_c: update.temp_c ?? null,
        used_gb: update.used_gb ?? null,
        total_gb: update.total_gb ?? null,
        last_seen_ts: now,
      });
    } else if (now - (disk.last_seen_ts ?? now) <= pruneGraceMs) {
      // Keep the card identity during the grace period, but add a real gap so
      // the missing sample cannot be mistaken for a frozen or zero reading.
      updated.push({
        ...disk,
        values: appendToHistory(aligned, null, MAX_HISTORY),
      });
    }
  }

  for (const snapshot of snapshotDisks) {
    if (updated.some((disk) => disk.key === snapshot.key)) continue;
    updated.push({
      key: snapshot.key,
      values: appendToHistory(
        Array<null>(Math.max(0, timestampsLength - 1)).fill(null),
        normalizeMetricValue(snapshot.active),
        MAX_HISTORY
      ),
      read_mb_s: snapshot.read_mb_s,
      write_mb_s: snapshot.write_mb_s,
      avg_response_ms: snapshot.avg_response_ms,
      iops: snapshot.iops ?? null,
      temp_c: snapshot.temp_c ?? null,
      used_gb: snapshot.used_gb ?? null,
      total_gb: snapshot.total_gb ?? null,
      last_seen_ts: now,
    });
  }

  return updated;
}

/** History arrays advance only on history-committing snapshots. */
export function shouldCommitHistory(onTick: boolean): boolean {
  return onTick;
}

/** Merge live GPU scalars by stable key, never by display name.
 *
 * Returns `prev` unchanged (same reference) when no util actually differed,
 * so scalar-only ticks without GPU movement don't invalidate downstream
 * memos keyed on the latest-GPU map.
 */
export function mergeLatestGpu(
  prev: Record<string, number>,
  gpus: Pick<MetricsSnapshot['gpus'][number], 'key' | 'util'>[]
): Record<string, number> {
  let changed = false;
  const next = { ...prev };
  for (const gpu of gpus) {
    if (gpu.util === null || !Number.isFinite(gpu.util)) continue;
    if (next[gpu.key] !== gpu.util) {
      next[gpu.key] = gpu.util;
      changed = true;
    }
  }
  return changed ? next : prev;
}

export function mergeGpuHistory(
  prev: GpuHistory[],
  snapshotGpus: MetricsSnapshot['gpus'],
  timestampsLength: number,
  pruneGraceMs = PRUNE_GRACE_MS
): GpuHistory[] {
  const now = performance.now();
  const updated: GpuHistory[] = [];

  for (const gpu of prev) {
    const update = snapshotGpus.find((candidate) => candidate.key === gpu.key);
    const aligned = alignedValuesBeforeAppend(gpu.values, timestampsLength);
    if (update) {
      updated.push({
        key: gpu.key,
        name: update.name,
        vendor: update.vendor ?? gpu.vendor ?? 'unknown',
        values: appendToHistory(aligned, normalizeMetricValue(update.util), MAX_HISTORY),
        temp_c: update.temp_c === undefined ? gpu.temp_c ?? null : update.temp_c,
        engine_3d_pct: update.engine_3d_pct === undefined ? gpu.engine_3d_pct ?? null : update.engine_3d_pct,
        engine_video_pct: update.engine_video_pct === undefined ? gpu.engine_video_pct ?? null : update.engine_video_pct,
        engine_copy_pct: update.engine_copy_pct === undefined ? gpu.engine_copy_pct ?? null : update.engine_copy_pct,
        dedicated_mem_used_mb: update.dedicated_mem_used_mb === undefined ? gpu.dedicated_mem_used_mb ?? null : update.dedicated_mem_used_mb,
        dedicated_mem_total_mb: update.dedicated_mem_total_mb === undefined ? gpu.dedicated_mem_total_mb ?? null : update.dedicated_mem_total_mb,
        shared_mem_used_mb: update.shared_mem_used_mb === undefined ? gpu.shared_mem_used_mb ?? null : update.shared_mem_used_mb,
        shared_mem_total_mb: update.shared_mem_total_mb === undefined ? gpu.shared_mem_total_mb ?? null : update.shared_mem_total_mb,
        committed_mem_mb: update.committed_mem_mb === undefined ? gpu.committed_mem_mb ?? null : update.committed_mem_mb,
        nvidia: update.nvidia ?? null,
        telemetry: update.telemetry === undefined ? gpu.telemetry ?? null : update.telemetry,
        last_seen_ts: now,
      });
    } else if (now - (gpu.last_seen_ts ?? now) <= pruneGraceMs) {
      updated.push({
        ...gpu,
        values: appendToHistory(aligned, null, MAX_HISTORY),
      });
    }
  }

  for (const snapshot of snapshotGpus) {
    if (updated.some((gpu) => gpu.key === snapshot.key)) continue;
    updated.push({
      key: snapshot.key,
      name: snapshot.name,
      vendor: snapshot.vendor ?? 'unknown',
      values: appendToHistory(
        Array<null>(Math.max(0, timestampsLength - 1)).fill(null),
        normalizeMetricValue(snapshot.util),
        MAX_HISTORY
      ),
      temp_c: snapshot.temp_c ?? null,
      engine_3d_pct: snapshot.engine_3d_pct ?? null,
      engine_video_pct: snapshot.engine_video_pct ?? null,
      engine_copy_pct: snapshot.engine_copy_pct ?? null,
      dedicated_mem_used_mb: snapshot.dedicated_mem_used_mb ?? null,
      dedicated_mem_total_mb: snapshot.dedicated_mem_total_mb ?? null,
      shared_mem_used_mb: snapshot.shared_mem_used_mb ?? null,
      shared_mem_total_mb: snapshot.shared_mem_total_mb ?? null,
      committed_mem_mb: snapshot.committed_mem_mb ?? null,
      nvidia: snapshot.nvidia ?? null,
      telemetry: snapshot.telemetry ?? null,
      last_seen_ts: now,
    });
  }

  return updated;
}

/** Return the global timestamp range for a real elapsed-time window. */
export function timestampWindowRange(timestamps: number[], windowSeconds: number): [number, number] {
  if (timestamps.length === 0 || !Number.isFinite(windowSeconds) || windowSeconds <= 0) {
    return [0, timestamps.length];
  }
  const newest = timestamps[timestamps.length - 1];
  const cutoff = newest - windowSeconds * 1000;
  const start = timestamps.findIndex((timestamp) => timestamp >= cutoff);
  return [start < 0 ? Math.max(0, timestamps.length - 1) : start, timestamps.length];
}

/**
 * Slice a channel against a range that `timestampWindowRange` derived ONCE for
 * the whole payload (see the windowed-channels memo below). The tail alignment
 * handles a channel whose history is shorter than the global ring without
 * turning a 60-second request into 60 arbitrary samples; an empty channel stays
 * empty, and a payload with no recorded timestamps (`range === null`) returns
 * the channel untouched.
 */
export function sliceByRange<T>(
  arr: T[],
  timestampCount: number,
  range: [number, number] | null
): T[] {
  if (arr.length === 0) return [];
  if (range === null) return arr;
  const offset = timestampCount - arr.length;
  const localStart = Math.max(0, range[0] - offset);
  const localEnd = Math.min(arr.length, range[1] - offset);
  return localStart < localEnd ? arr.slice(localStart, localEnd) : [];
}

export interface SlicedGpuHistory extends GpuHistory {
  /** Latest util%, refreshed on every event (~250ms), independent of history. */
  latest: number;
}

export interface SlicedHistory {
  timestamps: number[];
  cpu: number[];
  latestCpu: number;
  cpu_name: string;
  cpu_temp_c: number | null;
  cpu_freq_ghz?: number | null;
  cpu_kernel_pct?: number | null;
  cpu_processes?: number | null;
  cpu_threads?: number | null;
  cpu_ctx_switches_per_sec?: number | null;
  mem: number[];
  mem_used_gb: number;
  mem_total_gb: number;
  mem_avail_gb?: number | null;
  mem_commit_used_gb?: number | null;
  mem_commit_limit_gb?: number | null;
  mem_cached_gb?: number | null;
  mem_pool_paged_gb?: number | null;
  mem_pool_nonpaged_gb?: number | null;
  disks: DiskHistory[];
  net_recv: number[];
  net_sent: number[];
  gpus: SlicedGpuHistory[];
  degradedSensors: string[];
  unavailableSensors: string[];
  selfCpuPct: number | null;
  selfRamMb: number | null;
  selfWebviewCpuPct: number | null;
  selfWebviewRamMb: number | null;
  collectorError: string | null;
  /** Supervised-collector lifecycle state (null until first status arrives). */
  collectorState: CollectorLifecycleState | null;
}

/**
 * Resolve the timestamp a live snapshot must be appended at.
 *
 * The backend owns exactly ONE clock for the history ring: a wall-clock origin
 * fixed once per history-store lifetime (retained across collector recovery), advanced by a monotonic `Instant`
 * (`monotonic_timestamp_ms` in `collector/run_loop.rs`). The IPC snapshot
 * carries that same value as `timestamp_ms`, so a live sample and the ring it
 * is appended to can never disagree after a mid-session wall-clock adjustment
 * (NTP step, user change, suspend/resume). Calling `Date.now()` here would
 * reintroduce the second clock this replaced.
 *
 * Fallback rule when the payload timestamp is missing or unusable: warn ONCE
 * and append at the newest timestamp already known, so the sample is preserved
 * in order rather than dropped and never jumps to an unrelated wall clock.
 */
let warnedMissingSnapshotTimestamp = false;
/** Test seam: lets a suite assert the "warn once" contract repeatedly. */
export function resetMissingSnapshotTimestampWarning(): void {
  warnedMissingSnapshotTimestamp = false;
}

export function resolveSnapshotTimestamp(
  snapshot: MetricsSnapshot,
  fallbackTimestamp: number
): number {
  const raw = snapshot?.timestamp_ms;
  if (typeof raw === 'number' && Number.isFinite(raw) && raw >= 0) return raw;
  if (!warnedMissingSnapshotTimestamp) {
    warnedMissingSnapshotTimestamp = true;
    console.warn(
      '[useMetrics] metrics-update payload has no usable timestamp_ms; falling back to ' +
        'the newest known history timestamp. This indicates a backend/frontend schema mismatch.'
    );
  }
  return fallbackTimestamp;
}

/** Append a validated full-tick snapshot to a history payload. */
export function appendSnapshotToHistory(
  previous: HistoryPayload | null,
  snapshot: MetricsSnapshot,
  timestamp = resolveSnapshotTimestamp(snapshot, previous?.timestamps.at(-1) ?? 0),
  pruneGraceMs = PRUNE_GRACE_MS
): HistoryPayload | null {
  if (!shouldCommitHistory(snapshot.on_tick)) return previous;
  if (!previous) return seedHistoryFromSnapshot(snapshot, timestamp);

  const timestamps = appendToHistory(previous.timestamps, timestamp, MAX_HISTORY);
  const timestampLength = timestamps.length;
  const prevDegraded = previous.degraded_sensors ?? EMPTY_STRING_ARRAY;
  const nextDegraded = snapshot.degraded_sensors ?? prevDegraded;
  const degraded_sensors = shallowStringArrayEqual(prevDegraded, nextDegraded)
    ? prevDegraded
    : nextDegraded.length === 0
      ? EMPTY_STRING_ARRAY
      : nextDegraded;
  const prevUnavailable = previous.unavailable_sensors ?? EMPTY_STRING_ARRAY;
  const nextUnavailable = snapshot.unavailable_sensors ?? prevUnavailable;
  const unavailable_sensors = shallowStringArrayEqual(prevUnavailable, nextUnavailable)
    ? prevUnavailable
    : nextUnavailable.length === 0
      ? EMPTY_STRING_ARRAY
      : nextUnavailable;
  return {
    schema_version: EXPECTED_SCHEMA_VERSION,
    timestamps,
    cpu: appendToHistory(previous.cpu, snapshot.cpu, MAX_HISTORY),
    cpu_name: snapshot.cpu_name ?? previous.cpu_name,
    cpu_temp_c: snapshot.cpu_temp_c === undefined ? previous.cpu_temp_c ?? null : snapshot.cpu_temp_c,
    cpu_freq_ghz: snapshot.cpu_freq_ghz === undefined ? previous.cpu_freq_ghz ?? null : snapshot.cpu_freq_ghz,
    cpu_kernel_pct: snapshot.cpu_kernel_pct === undefined ? previous.cpu_kernel_pct ?? null : snapshot.cpu_kernel_pct,
    cpu_processes: snapshot.cpu_processes === undefined ? previous.cpu_processes ?? null : snapshot.cpu_processes,
    cpu_threads: snapshot.cpu_threads === undefined ? previous.cpu_threads ?? null : snapshot.cpu_threads,
    cpu_ctx_switches_per_sec:
      snapshot.cpu_ctx_switches_per_sec === undefined
        ? previous.cpu_ctx_switches_per_sec ?? null
        : snapshot.cpu_ctx_switches_per_sec,
    mem: appendToHistory(previous.mem, snapshot.mem, MAX_HISTORY),
    mem_avail_gb: snapshot.mem_avail_gb === undefined ? previous.mem_avail_gb ?? null : snapshot.mem_avail_gb,
    mem_commit_used_gb:
      snapshot.mem_commit_used_gb === undefined ? previous.mem_commit_used_gb ?? null : snapshot.mem_commit_used_gb,
    mem_commit_limit_gb:
      snapshot.mem_commit_limit_gb === undefined ? previous.mem_commit_limit_gb ?? null : snapshot.mem_commit_limit_gb,
    mem_cached_gb: snapshot.mem_cached_gb === undefined ? previous.mem_cached_gb ?? null : snapshot.mem_cached_gb,
    mem_pool_paged_gb:
      snapshot.mem_pool_paged_gb === undefined ? previous.mem_pool_paged_gb ?? null : snapshot.mem_pool_paged_gb,
    mem_pool_nonpaged_gb:
      snapshot.mem_pool_nonpaged_gb === undefined
        ? previous.mem_pool_nonpaged_gb ?? null
        : snapshot.mem_pool_nonpaged_gb,
    disks: mergeDiskHistory(previous.disks, snapshot.disks, timestampLength, pruneGraceMs),
    net_recv: appendToHistory(previous.net_recv, snapshot.net_recv_kib_s, MAX_HISTORY),
    net_sent: appendToHistory(previous.net_sent, snapshot.net_sent_kib_s, MAX_HISTORY),
    gpus: mergeGpuHistory(previous.gpus, snapshot.gpus, timestampLength, pruneGraceMs),
    degraded_sensors,
    unavailable_sensors,
    self_cpu_pct: snapshot.self_cpu_pct === undefined ? previous.self_cpu_pct ?? null : snapshot.self_cpu_pct,
    self_ram_mb: snapshot.self_ram_mb === undefined ? previous.self_ram_mb ?? null : snapshot.self_ram_mb,
    self_webview_cpu_pct:
      snapshot.self_webview_cpu_pct === undefined ? previous.self_webview_cpu_pct ?? null : snapshot.self_webview_cpu_pct,
    self_webview_ram_mb:
      snapshot.self_webview_ram_mb === undefined ? previous.self_webview_ram_mb ?? null : snapshot.self_webview_ram_mb,
  };
}

/**
 * Replays live full-tick events that arrived while a history request was in
 * flight. This is intentionally pure so stale-response and no-rollback
 * behavior can be tested without React or a Tauri runtime.
 */
export function reconcileHistoryWithLiveEvents(
  payload: HistoryPayload,
  events: readonly { snapshot: MetricsSnapshot; timestamp: number }[],
  pruneGraceMs = PRUNE_GRACE_MS
): HistoryPayload {
  return events.reduce(
    (current, event) => {
      // get_history can race an emitted event. If the backend already
      // included that event in its response, replaying it would duplicate a
      // point. A monotonic timestamp is the shared identity available at this
      // boundary; events at or before the response tail are already covered.
      const newest = current.timestamps.at(-1);
      if (newest !== undefined && event.timestamp <= newest) return current;
      return appendSnapshotToHistory(current, event.snapshot, event.timestamp, pruneGraceMs) ?? current;
    },
    payload
  );
}

export function seedHistoryFromSnapshot(snapshot: MetricsSnapshot, timestamp = resolveSnapshotTimestamp(snapshot, 0)): HistoryPayload {
  return {
    schema_version: EXPECTED_SCHEMA_VERSION,
    timestamps: [timestamp],
    cpu: [snapshot.cpu],
    cpu_name: snapshot.cpu_name ?? 'CPU',
    cpu_temp_c: snapshot.cpu_temp_c ?? null,
    cpu_freq_ghz: snapshot.cpu_freq_ghz ?? null,
    cpu_kernel_pct: snapshot.cpu_kernel_pct ?? null,
    cpu_processes: snapshot.cpu_processes ?? null,
    cpu_threads: snapshot.cpu_threads ?? null,
    cpu_ctx_switches_per_sec: snapshot.cpu_ctx_switches_per_sec ?? null,
    mem: [snapshot.mem],
    mem_avail_gb: snapshot.mem_avail_gb ?? null,
    mem_commit_used_gb: snapshot.mem_commit_used_gb ?? null,
    mem_commit_limit_gb: snapshot.mem_commit_limit_gb ?? null,
    mem_cached_gb: snapshot.mem_cached_gb ?? null,
    mem_pool_paged_gb: snapshot.mem_pool_paged_gb ?? null,
    mem_pool_nonpaged_gb: snapshot.mem_pool_nonpaged_gb ?? null,
    disks: mergeDiskHistory([], snapshot.disks, 1),
    net_recv: [snapshot.net_recv_kib_s],
    net_sent: [snapshot.net_sent_kib_s],
    gpus: mergeGpuHistory([], snapshot.gpus, 1),
    degraded_sensors: snapshot.degraded_sensors ?? EMPTY_STRING_ARRAY,
    unavailable_sensors: snapshot.unavailable_sensors ?? EMPTY_STRING_ARRAY,
    self_cpu_pct: snapshot.self_cpu_pct ?? null,
    self_ram_mb: snapshot.self_ram_mb ?? null,
    self_webview_cpu_pct: snapshot.self_webview_cpu_pct ?? null,
    self_webview_ram_mb: snapshot.self_webview_ram_mb ?? null,
  };
}

function normalizeHistoryPayload(payload: HistoryPayload): HistoryPayload {
  const now = performance.now();
  return {
    ...payload,
    timestamps: payload.timestamps ?? [],
    cpu: payload.cpu ?? [],
    mem: payload.mem ?? [],
    net_recv: payload.net_recv ?? [],
    net_sent: payload.net_sent ?? [],
    degraded_sensors: payload.degraded_sensors ?? EMPTY_STRING_ARRAY,
    unavailable_sensors: payload.unavailable_sensors ?? EMPTY_STRING_ARRAY,
    self_cpu_pct: payload.self_cpu_pct ?? null,
    self_ram_mb: payload.self_ram_mb ?? null,
    self_webview_cpu_pct: payload.self_webview_cpu_pct ?? null,
    self_webview_ram_mb: payload.self_webview_ram_mb ?? null,
    disks: (payload.disks ?? []).map((disk) => ({
      ...disk,
      values: (disk.values ?? []).map(normalizeMetricValue),
      last_seen_ts: now,
    })),
    gpus: (payload.gpus ?? []).map((gpu) => ({
      ...gpu,
      vendor: gpu.vendor ?? 'unknown',
      values: (gpu.values ?? []).map(normalizeMetricValue),
      temp_c: gpu.temp_c ?? null,
      nvidia: gpu.nvidia ?? null,
      telemetry: gpu.telemetry ?? null,
      last_seen_ts: now,
    })),
  };
}

/**
 * Live events are replayed into a history response that was in flight while
 * they arrived. Retention is capped well beyond any plausible get_history
 * round trip (~2 minutes of 4 Hz ticks): capping bounds worst-case memory
 * (previously up to MAX_HISTORY retained snapshots when history requests kept
 * failing) and keeps the buffer append amortized O(1) instead of copying the
 * whole retained array on every event.
 */
const MAX_LIVE_EVENT_RETENTION = 512;

interface LiveEvent {
  sequence: number;
  snapshot: MetricsSnapshot;
  timestamp: number;
}

/** Append one event with amortized O(1) cost; exposed pure for regression tests. */
export function appendLiveEvent(buffer: LiveEvent[], event: LiveEvent): LiveEvent[] {
  buffer.push(event);
  if (buffer.length >= MAX_LIVE_EVENT_RETENTION * 2) {
    return buffer.slice(-MAX_LIVE_EVENT_RETENTION);
  }
  return buffer;
}

/** Bound IPC waits without losing ownership of late listener registrations.
 * The caller still disposes raw listeners; late request results cannot win a
 * promise that has already timed out. Cleanup cancels its own timer. */
function metricsRequest<T>(work: Promise<T>, operation: string) {
  let timer: number | undefined;
  const promise = new Promise<T>((resolve, reject) => {
    timer = window.setTimeout(() => reject(new Error(`${operation} timed out after 10 seconds.`)), 10_000);
    work.then(
      (value) => { window.clearTimeout(timer); resolve(value); },
      (error: unknown) => { window.clearTimeout(timer); reject(error); },
    );
  });
  return { promise, cancel: () => window.clearTimeout(timer) };
}

export interface UseMetricsResult {
  metrics: SlicedHistory | null;
  scalarStore?: LiveScalarStore;
  /** Includes actionable schema mismatch text when an incompatible payload is rejected. */
  historyLoadError: string | null;
  /** Latest supervised-lifecycle status (null until one arrives). */
  lifecycle: CollectorStatus | null;
  /** Reconnect listeners and reload the current history window in place. */
  reloadConnection: () => void;
  /** True while connection registration or the selected history read is pending. */
  connectionPending: boolean;
  /**
   * Manual retry for an exhausted recovery budget. Resolves to the resulting
   * lifecycle state — matching `retry_collection` exactly: `'failed'` means
   * the request WAS honored (supervision was failed; a replacement generation
   * was signaled), any other state means the click was coalesced into a no-op
   * because collection was not failed. `null` when no backend was reachable.
   */
  retryMetrics: () => Promise<CollectorLifecycleState | null>;
  paused: boolean;
  setPaused: (paused: boolean) => Promise<boolean>;
  togglePaused: () => Promise<boolean>;
}

export function useMetrics(
  windowSeconds: number,
  enabled = true,
  subscribeScalars = true,
  liveCadenceMs = 250
): UseMetricsResult {
  const scalarStore = useMemo(() => new LiveScalarStore(), []);
  const subscribeScalarsRef = useRef(subscribeScalars);
  subscribeScalarsRef.current = subscribeScalars;
  const pruneGraceMsRef = useRef(Math.max(PRUNE_GRACE_MS, liveCadenceMs * 4 + 1000));
  pruneGraceMsRef.current = Math.max(PRUNE_GRACE_MS, liveCadenceMs * 4 + 1000);
  const memTotalGbRef = useRef(Number.NaN);

  const [history, setHistory] = useState<HistoryPayload | null>(null);
  const [historyLoadError, setHistoryLoadError] = useState<string | null>(null);
  const [memGb, setMemGb] = useState({ used: Number.NaN, total: Number.NaN });
  const [collectorError, setCollectorError] = useState<string | null>(null);
  const [lifecycle, setLifecycle] = useState<CollectorStatus | null>(null);
  const [latestCpu, setLatestCpu] = useState<number | null>(null);
  const [latestGpu, setLatestGpu] = useState<Record<string, number>>({});
  const [paused, setPausedState] = useState(false);
  const [connectionRevision, setConnectionRevision] = useState(0);
  const [registeredRevision, setRegisteredRevision] = useState(-1);
  const [rehydrateRevision, setRehydrateRevision] = useState(0);
  const [historyPending, setHistoryPending] = useState(true);
  const [subscriptionPending, setSubscriptionPending] = useState(true);
  // Synchronous click fence: several activations in one task must still start
  // only one reconnect, before disabled state has reached the DOM.
  const reloadInFlight = useRef(false);
  const historyRef = useRef<HistoryPayload | null>(null);
  const historyRequestError = useRef<string | null>(null);
  const liveSchemaError = useRef<string | null>(null);
  const lifecycleSchemaError = useRef<string | null>(null);
  const subscriptionError = useRef<string | null>(null);
  const requestGeneration = useRef(0);
  const liveSequence = useRef(0);
  const pausedRef = useRef(false);
  const windowVisible = useRef(true);
  const pendingRehydrateReset = useRef(false);
  /**
   * Newest timestamp seen from the backend (the seed response, or a previous
   * snapshot). Used ONLY as the documented fallback when a payload arrives with
   * no usable `timestamp_ms`, so a degraded sample still lands at the end of
   * the existing series instead of jumping to an unrelated wall clock.
   */
  const lastBackendTimestamp = useRef<number | null>(null);
  const liveEvents = useRef<LiveEvent[]>([]);
  /**
   * Counts every VALID lifecycle status applied to hook state (listener or
   * bootstrap). The bootstrap fetch uses it as a fence: if any event landed
   * while the fetch was in flight, the fetched snapshot is necessarily older
   * than observed reality and is discarded.
   */
  const appliedStatusSequence = useRef(0);
  const appliedPausedSequence = useRef(0);

  const lastLoadError = useRef<string | null>(null);

  // Single composition point for the actionable error surface: a live metric
  // schema fault outranks a lifecycle contract fault, which outranks a failed
  // history request. Each clears only through its own recovery proof.
  const syncLoadError = () => {
    const next =
      liveSchemaError.current ?? lifecycleSchemaError.current ?? subscriptionError.current ?? historyRequestError.current;
    if (next !== lastLoadError.current) {
      lastLoadError.current = next;
      setHistoryLoadError(next);
    }
  };

  const triggerRehydrate = useCallback(() => {
    pendingRehydrateReset.current = true;
    setRehydrateRevision((rev) => rev + 1);
  }, []);

  const handlePausedChange = useCallback((nextPaused: boolean) => {
    appliedPausedSequence.current += 1;
    const wasPaused = pausedRef.current;
    if (wasPaused === nextPaused) return;
    pausedRef.current = nextPaused;
    setPausedState(nextPaused);
    if (wasPaused && !nextPaused && windowVisible.current) {
      if (typeof document === 'undefined' || document.visibilityState !== 'hidden') {
        triggerRehydrate();
      }
    }
  }, [triggerRehydrate]);

  /** Manual retry for an exhausted recovery budget (backend coalesces outside failed). */
  const retryMetrics = useCallback(async (): Promise<CollectorLifecycleState | null> => {
    if (isTauri()) {
      try {
        return await invoke<CollectorLifecycleState>('retry_collection');
      } catch (error) {
        console.warn('[useMetrics] retry_collection failed:', error);
        return null;
      }
    }
    const { getSimBackend } = await import('../sim/mockBackend');
    return getSimBackend().retryCollection();
  }, []);

  const setPaused = useCallback(async (nextPaused: boolean): Promise<boolean> => {
    if (isTauri()) {
      try {
        const confirmed = await invoke<boolean>('set_monitoring_paused', { paused: nextPaused });
        handlePausedChange(confirmed);
        return confirmed;
      } catch (error) {
        console.warn('[useMetrics] set_monitoring_paused failed:', error);
        return pausedRef.current;
      }
    }
    const { getSimBackend } = await import('../sim/mockBackend');
    const confirmed = getSimBackend().setPaused(nextPaused);
    handlePausedChange(confirmed);
    return confirmed;
  }, [handlePausedChange]);

  const togglePaused = useCallback(() => setPaused(!pausedRef.current), [setPaused]);

  const connectionPending = historyPending || subscriptionPending;
  useEffect(() => {
    if (!connectionPending) reloadInFlight.current = false;
  }, [connectionPending]);

  const reloadConnection = useCallback(() => {
    if (reloadInFlight.current) return;
    reloadInFlight.current = true;
    setHistoryPending(true);
    setSubscriptionPending(true);
    setConnectionRevision((revision) => revision + 1);
  }, []);

  useEffect(() => {
    if (typeof document === 'undefined') return;
    const onVisibilityChange = () => {
      if (windowVisible.current && document.visibilityState === 'visible' && !pausedRef.current) {
        triggerRehydrate();
      }
    };
    document.addEventListener('visibilitychange', onVisibilityChange);
    return () => document.removeEventListener('visibilitychange', onVisibilityChange);
  }, [triggerRehydrate]);

  useEffect(() => {
    // On an explicit reconnect, wait for listener registration attempts before
    // reading the ring. Events in that gap are recovered by the history read;
    // events during the read are reconciled by the existing sequence replay.
    // `enabled` gates ONLY this history invocation (not listener/mock startup).
    if (!enabled || registeredRevision !== connectionRevision) return;
    const generation = ++requestGeneration.current;
    const startSequence = liveSequence.current;
    let cancelled = false;
    setHistoryPending(true);

    const acceptHistory = (payload: HistoryPayload) => {
      if (cancelled || generation !== requestGeneration.current) return;
      try {
        assertSchemaVersion(payload?.schema_version, 'HistoryPayload');
        let next = normalizeHistoryPayload(payload);
        const replay = liveEvents.current
          .filter((event) => event.sequence > startSequence)
          .map(({ snapshot, timestamp }) => ({ snapshot, timestamp }));
        if (replay.length > 0) next = reconcileHistoryWithLiveEvents(next, replay, pruneGraceMsRef.current);
        const shouldResetScalars = pendingRehydrateReset.current;
        pendingRehydrateReset.current = false;
        const resetScalars = shouldResetScalars && replay.length === 0;
        scalarStore.applyHistory(next, resetScalars);
        if (subscribeScalarsRef.current && resetScalars) {
          setLatestCpu(null);
          setLatestGpu((prev) => (Object.keys(prev).length === 0 ? prev : {}));
        }
        historyRef.current = next;
        lastBackendTimestamp.current = Math.max(next.timestamps.at(-1) ?? 0, lastBackendTimestamp.current ?? 0);
        setHistory(next);
        historyRequestError.current = null;
        syncLoadError();
        // The accepted payload now includes every event recorded so far.
        liveEvents.current = liveEvents.current.filter((event) => event.sequence > liveSequence.current);
      } catch (error) {
        pendingRehydrateReset.current = false;
        historyRequestError.current = error instanceof SchemaMismatchError ? error.message : String(error);
        syncLoadError();
      }
      setHistoryPending(false);
    };

    const rejectHistory = (error: unknown) => {
      if (cancelled || generation !== requestGeneration.current) return;
      pendingRehydrateReset.current = false;
      console.warn('[useMetrics] get_history failed:', error);
      historyRequestError.current = error instanceof Error ? error.message : String(error);
      syncLoadError();
      setHistoryPending(false);
    };

    const work: Promise<HistoryPayload> = isTauri()
      ? invoke<HistoryPayload>('get_history', { windowSecs: windowSeconds })
      : // Pass the selected window, mirroring the Tauri branch's
        // `invoke('get_history', { windowSecs })`. The mock now answers with an
        // elapsed-time slice of its own accumulating ring, so the browser lane
        // exercises the same windowing semantics as production instead of
        // re-seeding an unrelated series on every request.
        import('../sim/mockBackend').then(({ getSimBackend }) =>
          getSimBackend().getHistory(windowSeconds)
        );
    const request = metricsRequest(work, 'Metrics history request');
    request.promise.then(acceptHistory).catch(rejectHistory);

    return () => {
      cancelled = true;
      request.cancel();
    };
  }, [enabled, windowSeconds, connectionRevision, registeredRevision, rehydrateRevision, scalarStore]);

  useEffect(() => {
    const handleSnapshot = (snap: MetricsSnapshot) => {
      if (!windowVisible.current || pausedRef.current || document.visibilityState === 'hidden') {
        return;
      }
      try {
        assertSchemaVersion(snap?.schema_version, 'MetricsSnapshot');
      } catch (error) {
        // Fail closed: do not update any scalar or history state from this
        // payload. The listener remains attached so a compatible rebuild can
        // recover without restarting the hook.
        liveSchemaError.current = error instanceof SchemaMismatchError ? error.message : String(error);
        syncLoadError();
        return;
      }

      const timestamp = resolveSnapshotTimestamp(
        snap,
        // Fallback: newest timestamp already known to the frontend, so the
        // sample is appended in order rather than dropped.
        Math.max(historyRef.current?.timestamps.at(-1) ?? 0, lastBackendTimestamp.current ?? 0)
      );
      lastBackendTimestamp.current = timestamp;
      // A compatible event proves the live IPC stream recovered from a live
      // schema fault. It does not, by itself, prove that a failed history
      // request for the selected window recovered, so keep that error until a
      // history response succeeds or a full tick seeds an empty history.
      liveSchemaError.current = null;
      if (snap.on_tick && historyRef.current === null) historyRequestError.current = null;
      syncLoadError();
      const sequence = ++liveSequence.current;
      liveEvents.current = appendLiveEvent(liveEvents.current, { sequence, snapshot: snap, timestamp });
      scalarStore.applySnapshot(snap);
      if (subscribeScalarsRef.current) {
        memTotalGbRef.current = snap.mem_total_gb;
        setMemGb((prev) =>
          prev.used === snap.mem_used_gb && prev.total === snap.mem_total_gb
            ? prev
            : { used: snap.mem_used_gb, total: snap.mem_total_gb }
        );
        setLatestCpu(snap.cpu);
        setLatestGpu((previous) => mergeLatestGpu(previous, snap.gpus));
      } else if (!Object.is(memTotalGbRef.current, snap.mem_total_gb)) {
        memTotalGbRef.current = snap.mem_total_gb;
        setMemGb((prev) =>
          Object.is(prev.total, snap.mem_total_gb) ? prev : { used: prev.used, total: snap.mem_total_gb }
        );
      }
      const base = historyRef.current;
      const next = appendSnapshotToHistory(base, snap, timestamp, pruneGraceMsRef.current);
      if (next !== base) {
        // Event callbacks own the authoritative history ref. React may replay
        // state updater functions in StrictMode; mutating this ref inside an
        // updater would append the same full tick twice during that replay.
        historyRef.current = next;
        setHistory(next);
      }
    };

    const handleCollectorStatus = (status: CollectorStatus) => {
      try {
        assertLifecycleSchemaVersion(status);
      } catch (error) {
        // Fail closed on incompatible lifecycle payloads without touching any
        // lifecycle state; the listener stays attached for a compatible rebuild.
        lifecycleSchemaError.current =
          error instanceof LifecycleSchemaMismatchError ? error.message : String(error);
        syncLoadError();
        return;
      }
      // A valid status proves the lifecycle contract recovered from any earlier
      // mismatch on this channel.
      lifecycleSchemaError.current = null;
      syncLoadError();
      appliedStatusSequence.current += 1;
      setLifecycle(status);
      if (status.state === 'healthy' || status.state === 'recovering' || status.state === 'starting') {
        setCollectorError(null);
      }
    };

    const handleCollectorError = (message: string) => setCollectorError(message);

    if (isTauri()) {
      let bootstrapCancelled = false;
      const unlistenMetricsPromise = listen<MetricsSnapshot>('metrics-update', (event) => {
        if (!bootstrapCancelled) handleSnapshot(event.payload);
      });
      const unlistenErrorPromise = listen<string>('collector-error', (event) => {
        if (!bootstrapCancelled) handleCollectorError(event.payload);
      });
      const unlistenStatusPromise = listen<CollectorStatus>('collector-status', (event) => {
        if (!bootstrapCancelled) handleCollectorStatus(event.payload);
      });
      const unlistenPausedPromise = listen<{ paused: boolean }>('monitoring-paused', (event) => {
        if (!bootstrapCancelled && typeof event.payload?.paused === 'boolean') {
          handlePausedChange(event.payload.paused);
        }
      });
      // WebView2 can keep reporting "visible" and compositing CSS animations
      // after the native window hides. Keep this independent of user pause.
      const applyVisibility = (visible: boolean) => {
        windowVisible.current = visible;
        document.documentElement.classList.toggle('app-hidden', !visible);
      };
      let receivedVisibility = false;
      const unlistenVisibilityPromise = listen<boolean>('window-visibility', ({ payload }) => {
        if (bootstrapCancelled || typeof payload !== 'boolean') return;
        receivedVisibility = true;
        applyVisibility(payload);
      });
      // Recover a hide during startup without overwriting a newer transition.
      void unlistenVisibilityPromise
        .then(() => bootstrapCancelled ? null : invoke<boolean>('get_window_visible'))
        .then((visible) => {
          if (!bootstrapCancelled && !receivedVisibility && typeof visible === 'boolean') applyVisibility(visible);
        })
        .catch((error) => {
          if (!bootstrapCancelled) console.warn('[useMetrics] get_window_visible failed:', error);
        });
      const unlistenRestoredPromise = listen('window-restored', () => {
        if (!bootstrapCancelled && !pausedRef.current) {
          triggerRehydrate();
        }
      });
      const failSubscription = (error: unknown) => {
        if (bootstrapCancelled) return;
        subscriptionError.current = `Live metrics subscription failed: ${error instanceof Error ? error.message : String(error)}`;
        syncLoadError();
      };
      const subscriptions = [
        unlistenMetricsPromise,
        unlistenErrorPromise,
        unlistenStatusPromise,
        unlistenPausedPromise,
        unlistenVisibilityPromise,
        unlistenRestoredPromise,
      ];
      // Report failures immediately even if a sibling registration is slow.
      for (const registration of subscriptions) {
        void registration.catch(failSubscription);
      }
      // Wait for every attempt, including late successful registrations after
      // another rejects. Each successful listener still needs proper cleanup.
      const registration = metricsRequest(
        Promise.allSettled(subscriptions),
        'Live metrics subscription',
      );
      void registration.promise
        .then((results) => {
          if (bootstrapCancelled) return;
          const failure = results.find((result) => result.status === 'rejected');
          const error: unknown = failure?.status === 'rejected' ? failure.reason : null;
          subscriptionError.current = failure
            ? `Live metrics subscription failed: ${error instanceof Error ? error.message : String(error)}`
            : null;
          syncLoadError();
          setSubscriptionPending(false);
          setRegisteredRevision(connectionRevision);
        })
        .catch((error: unknown) => {
          if (bootstrapCancelled) return;
          failSubscription(error);
          setSubscriptionPending(false);
          setRegisteredRevision(connectionRevision);
        });

      // Bootstrap the CURRENT managed status on mount/reload so an already-
      // failed supervisor surfaces its failed UX and Retry action without
      // waiting for a new transition event or restarting the app. Dispatched
      // only after the status listener is attached, so a transition racing the
      // mount can never fall into the gap between fetch and subscribe.
      const fenceAtDispatch = appliedStatusSequence.current;
      void unlistenStatusPromise
        .then(() => bootstrapCancelled ? null : invoke<CollectorStatus>('get_collector_status'))
        .then((bootstrapped) => {
          if (bootstrapCancelled || bootstrapped === null) return;
          // Race fence: a collector-status EVENT applied since dispatch means
          // the managed snapshot this response captured is older than what we
          // already rendered — discard it instead of regressing the UI.
          if (appliedStatusSequence.current !== fenceAtDispatch) return;
          handleCollectorStatus(bootstrapped);
        })
        .catch((error) => {
          if (bootstrapCancelled) return;
          console.warn('[useMetrics] get_collector_status failed:', error);
        });

      const pausedFenceAtDispatch = appliedPausedSequence.current;
      void unlistenPausedPromise
        .then(() => (bootstrapCancelled ? null : invoke<boolean>('get_monitoring_paused')))
        .then((initialPaused) => {
          if (bootstrapCancelled || typeof initialPaused !== 'boolean') return;
          if (appliedPausedSequence.current !== pausedFenceAtDispatch) return;
          pausedRef.current = initialPaused;
          setPausedState(initialPaused);
        })
        .catch((error) => {
          if (bootstrapCancelled) return;
          console.warn('[useMetrics] get_monitoring_paused failed:', error);
        });

      return () => {
        bootstrapCancelled = true;
        registration.cancel();
        applyVisibility(true);
        for (const subscription of subscriptions) {
          subscription.then((unlisten) => unlisten()).catch(() => undefined);
        }
      };
    }

    let simCancelled = false;
    let simCleanup: (() => void) | undefined;
    void import('../sim/mockBackend').then(({ getSimBackend }) => {
      if (simCancelled) return;
      const backend = getSimBackend();
      backend.onSnapshot(handleSnapshot);
      backend.onCollectorError(handleCollectorError);
      backend.onCollectorStatus(handleCollectorStatus);
      backend.onPausedChange(handlePausedChange);
      pausedRef.current = backend.isPaused;
      setPausedState(backend.isPaused);
      backend.start();
      subscriptionError.current = null;
      syncLoadError();
      setSubscriptionPending(false);
      setRegisteredRevision(connectionRevision);
      simCleanup = () => {
        backend.stop();
        backend.offSnapshot(handleSnapshot);
        backend.offCollectorError(handleCollectorError);
        backend.offCollectorStatus(handleCollectorStatus);
        backend.offPausedChange(handlePausedChange);
      };
    });
    return () => {
      simCancelled = true;
      simCleanup?.();
    };
  }, [connectionRevision, handlePausedChange, triggerRehydrate, scalarStore]);

  // Heavy windowing pass — recomputed ONLY when the committed history or the
  // selected window changes (1 Hz at most), never on the ~250ms scalar-only
  // live events. Derives the elapsed-time window range once instead of
  // re-scanning the timestamp ring per channel (the previous per-event path
  // re-derived the range nine+ times, each with its own linear cutoff scan), and
  // precomputes each GPU's newest recorded sample so the scalar merge below
  // never repeats an O(ring) reverse scan per live tick.
  const windowed = useMemo(() => {
    if (!history) return null;
    const window = Math.max(1, Math.min(MAX_HISTORY, Math.floor(windowSeconds)));
    const tsLen = history.timestamps.length;
    const range: [number, number] | null =
      tsLen > 0 && Number.isFinite(window) && window > 0
        ? timestampWindowRange(history.timestamps, window)
        : null;
    const slice = <T>(arr: T[]): T[] => sliceByRange(arr, tsLen, range);
    return {
      timestamps: slice(history.timestamps),
      cpu: slice(history.cpu),
      cpu_name: history.cpu_name,
      cpu_temp_c: history.cpu_temp_c ?? null,
      cpu_freq_ghz: history.cpu_freq_ghz ?? null,
      cpu_kernel_pct: history.cpu_kernel_pct ?? null,
      cpu_processes: history.cpu_processes ?? null,
      cpu_threads: history.cpu_threads ?? null,
      cpu_ctx_switches_per_sec: history.cpu_ctx_switches_per_sec ?? null,
      mem: slice(history.mem),
      mem_avail_gb: history.mem_avail_gb ?? null,
      mem_commit_used_gb: history.mem_commit_used_gb ?? null,
      mem_commit_limit_gb: history.mem_commit_limit_gb ?? null,
      mem_cached_gb: history.mem_cached_gb ?? null,
      mem_pool_paged_gb: history.mem_pool_paged_gb ?? null,
      mem_pool_nonpaged_gb: history.mem_pool_nonpaged_gb ?? null,
      disks: history.disks.map((disk) => ({ ...disk, values: slice(disk.values) })),
      net_recv: slice(history.net_recv),
      net_sent: slice(history.net_sent),
      gpus: history.gpus.map((gpu) => {
        let newest = Number.NaN;
        for (let i = gpu.values.length - 1; i >= 0; i -= 1) {
          const value = gpu.values[i];
          if (value != null) {
            newest = value;
            break;
          }
        }
        return {
          key: gpu.key,
          name: gpu.name,
          vendor: gpu.vendor,
          values: slice(gpu.values),
          temp_c: gpu.temp_c ?? null,
          engine_3d_pct: gpu.engine_3d_pct ?? null,
          engine_video_pct: gpu.engine_video_pct ?? null,
          engine_copy_pct: gpu.engine_copy_pct ?? null,
          dedicated_mem_used_mb: gpu.dedicated_mem_used_mb ?? null,
          dedicated_mem_total_mb: gpu.dedicated_mem_total_mb ?? null,
          shared_mem_used_mb: gpu.shared_mem_used_mb ?? null,
          shared_mem_total_mb: gpu.shared_mem_total_mb ?? null,
          committed_mem_mb: gpu.committed_mem_mb ?? null,
          nvidia: gpu.nvidia ?? null,
          newestRecorded: newest,
        };
      }),
      degradedSensors: history.degraded_sensors ?? EMPTY_STRING_ARRAY,
      unavailableSensors: history.unavailable_sensors ?? EMPTY_STRING_ARRAY,
      selfCpuPct: history.self_cpu_pct ?? null,
      selfRamMb: history.self_ram_mb ?? null,
      selfWebviewCpuPct: history.self_webview_cpu_pct ?? null,
      selfWebviewRamMb: history.self_webview_ram_mb ?? null,
    };
  }, [history, windowSeconds]);

  // Scalar merge — cheap object assembly over the stable windowed channels, so
  // live scalars (CPU/GPU %, memory GB, error/lifecycle banners) stay fresh at
  // ~250ms cadence while every heavy slice keeps its identity across the three
  // non-full ticks between history commits.
  const metrics = useMemo<SlicedHistory | null>(() => {
    if (!windowed) return null;
    return {
      timestamps: windowed.timestamps,
      cpu: windowed.cpu,
      latestCpu: latestCpu ?? windowed.cpu.at(-1) ?? Number.NaN,
      cpu_name: windowed.cpu_name,
      cpu_temp_c: windowed.cpu_temp_c,
      cpu_freq_ghz: windowed.cpu_freq_ghz,
      cpu_kernel_pct: windowed.cpu_kernel_pct,
      cpu_processes: windowed.cpu_processes,
      cpu_threads: windowed.cpu_threads,
      cpu_ctx_switches_per_sec: windowed.cpu_ctx_switches_per_sec,
      mem: windowed.mem,
      mem_used_gb: memGb.used,
      mem_total_gb: memGb.total,
      mem_avail_gb: windowed.mem_avail_gb,
      mem_commit_used_gb: windowed.mem_commit_used_gb,
      mem_commit_limit_gb: windowed.mem_commit_limit_gb,
      mem_cached_gb: windowed.mem_cached_gb,
      mem_pool_paged_gb: windowed.mem_pool_paged_gb,
      mem_pool_nonpaged_gb: windowed.mem_pool_nonpaged_gb,
      disks: windowed.disks,
      net_recv: windowed.net_recv,
      net_sent: windowed.net_sent,
      gpus: windowed.gpus.map(({ newestRecorded, ...channel }) => ({
        ...channel,
        latest: latestGpu[channel.key] ?? newestRecorded,
      })),
      degradedSensors: windowed.degradedSensors,
      unavailableSensors: windowed.unavailableSensors,
      selfCpuPct: windowed.selfCpuPct,
      selfRamMb: windowed.selfRamMb,
      selfWebviewCpuPct: windowed.selfWebviewCpuPct,
      selfWebviewRamMb: windowed.selfWebviewRamMb,
      collectorError,
      collectorState: lifecycle?.state ?? null,
    };
  }, [windowed, memGb, latestCpu, latestGpu, collectorError, lifecycle]);

  return {
    metrics,
    scalarStore,
    historyLoadError,
    lifecycle,
    retryMetrics,
    reloadConnection,
    connectionPending,
    paused,
    setPaused,
    togglePaused,
  };
}
