/**
 * Scriptable mock backend for browser (non-Tauri) mode.
 *
 * Replaces the hardcoded sine mock that used to live in `useMetrics.ts` with
 * a scenario-driven backend: identical default behavior (sine metrics, 250 ms
 * ticks, 4:1 history cadence, two disks, two GPUs, current metrics schema) plus a
 * timeline/fault-injection surface for simulation journeys (`window.__SIM__`).
 *
 * Active only when `isTauri()` is false. In a real Tauri context no module in
 * `src/sim/` executes — the production IPC paths in `useMetrics.ts` /
 * `useSettings.ts` are untouched (they branch on `isTauri()` before any sim
 * call). This module MUST NOT import from `useMetrics.ts` (would create an
 * import cycle at bundle-evaluation time).
 *
 * Run handoff protocol (used by e2e/sim journeys, implemented here so the
 * page side is the single source of truth):
 *   1. The journey assigns a run id and writes the scenario JSON to
 *      localStorage under `sysmon_sim_session_<runId>` (see
 *      `simSessionKey()`), then navigates to `/?__sim_run=<runId>`.
 *   2. On load, `getSimBackend()` reads the scenario and installs
 *      `window.__SIM__` (runId, scenario, backend controls, settings shim).
 *   3. Live faults are injected via `window.__SIM__.backend.injectFault()`.
 *   4. Mock-mode persistence lives in the per-run localStorage namespace
 *      `sysmon_sim_settings_<runId>` (see `simSettingsKey()`), so settings
 *      survive page reloads within a run and parallel runs never share state.
 *
 * Determinism: all waveforms are tick-based (tick 0 = simulation second 0,
 * each tick advances the simulated clock by 250 ms). Speed changes wall-clock
 * timer frequency only, so speed=N means N simulated seconds per wall second.
 * A scenario
 * produces the same snapshot sequence regardless of wall clock.
 */

import type {
  CollectorLifecycleState,
  CollectorStatus,
  GpuTelemetry,
  HistoryPayload,
  MetricValue,
  MetricsSnapshot,
  NvidiaTelemetry,
} from '../types/metrics';

export type GpuVendor = 'nvidia' | 'intel' | 'amd' | 'unknown';

export interface SimDiskSpec {
  key: string;
  active?: MetricValue;
  read_mb_s?: MetricValue;
  write_mb_s?: MetricValue;
  avg_response_ms?: MetricValue;
}

export interface SimGpuSpec {
  /** Stable fixture identity; required for duplicate display-name scenarios. */
  key?: string;
  name: string;
  vendor?: GpuVendor;
  util?: MetricValue;
  temp_c?: number | null;
  nvidia?: NvidiaTelemetry;
  telemetry?: GpuTelemetry | null;
}

export type SimFault =
  | { kind: 'collector-error'; message: string }
  /** Session-panic simulation with bounded automatic recovery. */
  | { kind: 'collector-crash'; reason?: string; recoverAfterMs?: number }
  /** Repeated failures exhaust the budget; stays failed until retryCollection(). */
  | { kind: 'collector-crash-permanent'; reason?: string; attempts?: number; stageMs?: number }
  | { kind: 'disk-remove'; key: string }
  | { kind: 'disk-add'; key: string }
  | { kind: 'gpu-remove'; name?: string; key?: string }
  | { kind: 'gpu-add'; name: string; vendor?: GpuVendor; key?: string; nvidia?: NvidiaTelemetry; telemetry?: GpuTelemetry | null }
  | { kind: 'schema-version'; version: number }
  /** Hold all live values for `ticks` further emissions. */
  | { kind: 'freeze'; ticks: number }
  /** Override reported degraded sensor tags (e.g. ['gpu_pdh', 'nvml']). */
  | { kind: 'degraded-sensors'; sensors: string[] }
  /** Override reported expected-unavailable sensor tags (e.g. ['cpu_temp', 'nvidia_standby']). */
  | { kind: 'unavailable-sensors'; sensors: string[] };

export type SimTimelineEvent = SimFault & { at: number };

export type HistoryLoadFault = { mode: 'fail' } | { mode: 'slow'; delayMs: number };

/** Declarative scenario for a mock-mode simulation run. */
export interface SimScenario {
  /** Scenario shape version (bump on incompatible changes). */
  version: 1;
  /** Emitted `schema_version` in snapshots/history. Defaults to the production value. */
  schema_version?: number;
  /** Mock clock speed factor (1 = real-time 250 ms ticks). */
  speed?: number;
  /** Active disks. Default two: C: and D:. */
  disks?: SimDiskSpec[];
  /** Active GPUs. Default two: UHD Graphics (intel), RTX 4050 (nvidia). */
  gpus?: SimGpuSpec[];
  /** Failing/slow initial `get_history`, applied on load. */
  history_fault?: HistoryLoadFault;
  /** When true the settings shim returns garbage for every field. */
  corrupt_settings?: boolean;
  /** Ordered timeline of faults, keyed by tick number (0-based). */
  timeline?: SimTimelineEvent[];
  /** Initial degraded sensor diagnostic tags. */
  degraded_sensors?: string[];
  /** Initial expected-unavailable sensor note tags. */
  unavailable_sensors?: string[];
  /** Initial CPU model name override (e.g. 'AMD Ryzen 9 7950X'). */
  cpu_name?: string;
  /** Initial CPU temperature override (or null). */
  cpu_temp_c?: number | null;
  /** Initial self CPU usage percentage override. */
  self_cpu_pct?: number | null;
  /** Initial self RAM usage (MB) override. */
  self_ram_mb?: number | null;
  /** Initial WebView2 child CPU usage percentage override. */
  self_webview_cpu_pct?: number | null;
  /** Initial WebView2 child RAM usage (MB) override. */
  self_webview_ram_mb?: number | null;
}

/**
 * Supported mock-clock range. At the upper bound the timer's 10 ms safety
 * floor is not reached, so the meaning of speed remains stable: N simulated
 * seconds per wall-clock second.
 */
export const MIN_SIM_SPEED = 0.25;
export const MAX_SIM_SPEED = 16;
export const MIN_TIMER_PERIOD_MS = 10;

export function validateSimSpeed(value: number): number {
  if (!Number.isFinite(value) || value < MIN_SIM_SPEED || value > MAX_SIM_SPEED) {
    throw new Error(
      `simulation speed must be finite and between ${MIN_SIM_SPEED} and ${MAX_SIM_SPEED} (got ${String(value)})`
    );
  }
  return value;
}

export function timerPeriodMs(speed: number): number {
  return Math.max(MIN_TIMER_PERIOD_MS, 250 / validateSimSpeed(speed));
}

/** A sin-basis waveform generator for one metric. */
interface Wave {
  base: number;
  amp: number;
  periodFactor: number;
  phase: number;
}

function sinAt(wave: Wave, t: number): number {
  return wave.base + wave.amp * Math.sin(t * wave.periodFactor + wave.phase);
}

/**
 * Clamp a synthetic utilization to the range the production collector can
 * report. PDH-derived percentage counters never go below 0 and never above 100,
 * so a mock that lets a sine dip negative (CPU was `30 + 40*sin` → −10) or
 * exceed 100 (the GPU wave spans base±amp) advertises values the real backend
 * cannot produce — the mock lane would "pass" on a defect production cannot
 * have, and the UI would render a negative percentage. Every utilization the
 * mock emits goes through here.
 */
function clampUtilization(value: number): number {
  return Math.min(100, Math.max(0, value));
}

/** Small deterministic string hash — gives hotplug-added hardware stable identities. */
function hashKey(s: string): number {
  let h = 0;
  for (let i = 0; i < s.length; i += 1) {
    h = (h * 31 + s.charCodeAt(i)) >>> 0;
  }
  return h;
}

/** Per-key disk waveform so disks added mid-session get plausibly distinct motion. */
function diskWave(key: string): Wave {
  const h = hashKey(key);
  return {
    base: 8 + (h % 40),
    amp: 20 + (h % 15),
    periodFactor: 0.15 + (h % 10) / 100,
    phase: (h % 8) / 2,
  };
}

function gpuWave(name: string): Wave {
  const h = hashKey(name);
  return {
    base: 10 + (h % 50),
    amp: 25 + (h % 20),
    periodFactor: 0.25 + (h % 10) / 100,
    phase: (h % 6) / 2,
  };
}

/** Default disk specs — byte-for-byte the values of the pre-bridge mock. */
const DEFAULT_DISKS: SimDiskSpec[] = [
  { key: 'C:', read_mb_s: 12.5, write_mb_s: 8.2, avg_response_ms: 3.2 },
  { key: 'D:', read_mb_s: 3.1, write_mb_s: 1.8, avg_response_ms: 1.7 },
];

const DEFAULT_GPUS: SimGpuSpec[] = [
  { name: 'UHD Graphics', vendor: 'intel' },
  { name: 'RTX 4050', vendor: 'nvidia' },
];

export function defaultScenario(): SimScenario {
  return {
    version: 1,
    schema_version: MOCK_SCHEMA_VERSION,
    speed: 1,
    disks: DEFAULT_DISKS.map((disk) => ({ ...disk })),
    gpus: DEFAULT_GPUS.map((gpu) => ({ ...gpu })),
  };
}

function cloneScenario(scenario: SimScenario): SimScenario {
  const speed = scenario.speed === undefined ? 1 : validateSimSpeed(scenario.speed);
  return {
    ...scenario,
    speed,
    disks: scenario.disks?.map((disk) => ({ ...disk })),
    gpus: scenario.gpus?.map((gpu) => ({ ...gpu })),
    timeline: scenario.timeline?.map((event) => ({ ...event })),
  };
}

function gpuKey(gpu: SimGpuSpec, index: number): string {
  return gpu.key ?? `sim_gpu_${hashKey(`${gpu.name}:${index}`).toString(16)}`;
}

/**
 * Deterministic Nvidia telemetry for a GPU fixture, honoring explicit
 * scenario overrides; non-Nvidia fixtures report no Nvidia stats.
 */
function nvidiaStatsFor(gpu: SimGpuSpec, index: number): NvidiaTelemetry | null {
  if (gpu.vendor !== 'nvidia') return null;
  const id = hashKey(gpuKey(gpu, index));
  return {
    temp_c: gpu.nvidia?.temp_c !== undefined ? gpu.nvidia.temp_c : (id % 20) + 50,
    power_w: gpu.nvidia?.power_w !== undefined ? gpu.nvidia.power_w : (id % 80) + 40,
    mem_used_mb: gpu.nvidia?.mem_used_mb !== undefined ? gpu.nvidia.mem_used_mb : 2048,
    mem_total_mb: gpu.nvidia?.mem_total_mb !== undefined ? gpu.nvidia.mem_total_mb : 6144,
    fan_speed_pct: gpu.nvidia?.fan_speed_pct !== undefined ? gpu.nvidia.fan_speed_pct : 35,
    clock_mhz: gpu.nvidia?.clock_mhz !== undefined ? gpu.nvidia.clock_mhz : 2100,
  };
}

function gpuTelemetryFor(gpu: SimGpuSpec, index: number): GpuTelemetry | null {
  if (gpu.telemetry !== undefined) return gpu.telemetry;
  const nv = nvidiaStatsFor(gpu, index);
  if (nv) {
    return {
      temp_c: nv.temp_c ?? null,
      power_w: nv.power_w ?? null,
      mem_used_mb: nv.mem_used_mb ?? null,
      mem_total_mb: nv.mem_total_mb ?? null,
      fan_speed_pct: nv.fan_speed_pct ?? null,
      fan_rpm: null,
      clock_mhz: nv.clock_mhz ?? null,
      mem_clock_mhz: null,
    };
  }
  return null;
}

/**
 * The mock mirrors the production metrics schema. Kept as a local constant
 * rather than importing `EXPECTED_SCHEMA_VERSION` because this module MUST NOT
 * import from `useMetrics.ts` (import cycle at bundle-evaluation time). The
 * production `SCHEMA_VERSION` in `collector/snapshot.rs` is the third value and
 * must always match; the equality is pinned by `src/sim/mockBackend.test.ts`.
 */
const MOCK_SCHEMA_VERSION = 11;

/**
 * Production ring capacity. `MAX_HISTORY` lives in `useMetrics.ts`, which this
 * module must not import (bundle-time import cycle), so the value is mirrored
 * here; equality is pinned by `src/sim/mockBackend.test.ts`.
 */
const MAX_SIM_HISTORY = 3600;

/** 300-point seed kept identical to the pre-bridge mock (chart cap parity). */
const MOCK_SEED_POINTS = 300;

export function simSessionKey(runId: string): string {
  return `sysmon_sim_session_${runId}`;
}

export function simSettingsKey(runId: string): string {
  return `sysmon_sim_settings_${runId}`;
}

export function detectSimRunId(): string | null {
  try {
    return new URLSearchParams(window.location.search).get('__sim_run');
  } catch {
    return null;
  }
}

/**
 * Reads the handoff scenario for `runId` from localStorage.
 *
 * The entry is deliberately KEPT (never removed on load) so an app-restart
 * step that reloads the page resumes the same run with the same scripted
 * state. Nothing needs to clear it afterwards: every run is launched with a
 * unique run id into a fresh browser context, so entries cannot accumulate
 * across runs and cannot leak into a later one.
 */
export function readSimScenario(runId: string): SimScenario | null {
  try {
    const raw = localStorage.getItem(simSessionKey(runId));
    if (!raw) return null;
    const parsed = JSON.parse(raw) as SimScenario;
    if (parsed && typeof parsed === 'object' && parsed.version === 1) return parsed;
    return null;
  } catch {
    return null;
  }
}

const HISTORICAL_DENSITY = 1000; // ms per history point in mock seeds

export const LIFECYCLE_SCHEMA_VERSION = 1;

/** Default wall-clock stage duration for synthesized recovery sequences. */
const RECOVERY_STAGE_MS = 500;

/**
 * Mirrors the production supervisor's lifecycle constants for journey realism:
 * three automatic attempts per streak (matching RecoveryPolicy::production).
 */
const SIM_MAX_ATTEMPTS = 3;

export class MockBackend {
  readonly runId: string;
  readonly scenario: SimScenario;

  /** Display title of the scenario this backend runs (for logs/reports). */
  readonly title: string;

  private tick = 0;
  private timer: ReturnType<typeof setInterval> | null = null;
  private snapListeners = new Set<(snap: MetricsSnapshot) => void>();
  private errorListeners = new Set<(message: string) => void>();
  private statusListeners = new Set<(status: CollectorStatus) => void>();
  private pausedListeners = new Set<(paused: boolean) => void>();
  /** Supervised-lifecycle mirror for journey realism (browser mode only). */
  private lifecycle: CollectorStatus = {
    schema_version: LIFECYCLE_SCHEMA_VERSION,
    state: 'starting',
    generation: 0,
    attempt: 0,
    max_attempts: SIM_MAX_ATTEMPTS,
    reason: null,
    timestamp_ms: Date.now(),
  };
  private generation = 0;
  private crashTimeouts: ReturnType<typeof setTimeout>[] = [];
  /**
   * Bumped by `stop()` and by every (re)start so scheduled crash/recovery
   * callbacks can detect they belong to a superseded run. A stale callback
   * must never mutate or resurrect the singleton — the module-level backend
   * outlives individual mounts, so an uncancelled timeout could otherwise
   * restart emission after unmount and contaminate the next run.
   */
  private runToken = 0;
  /** True from a replacement generation's start until its FIRST snapshot emission. */
  private awaitingFirstEmit = false;

  private disks: SimDiskSpec[];
  private gpus: SimGpuSpec[];
  private schemaVersion: number;
  private speed: number;
  private historyFault: HistoryLoadFault | null;
  private corruptSettings: boolean;
  private freezeRemaining = 0;
  private halted = false;
  private paused = false;
  private minimizeToTray = true;
  private liveCadenceMs: 250 | 1000 | 2000 | 5000 = 250;
  private emittedFullTicks = 0;
  private degradedSensors: string[];
  private unavailableSensors: string[];
  private cpuName: string;
  private cpuTempC: number | null;
  private selfCpuPct: number | null;
  private selfRamMb: number | null;
  private selfWebviewCpuPct: number | null;
  private selfWebviewRamMb: number | null;
  private lastSnapshot: MetricsSnapshot | null = null;
  /**
   * Epoch-ms origin for the mock's SINGLE clock. Mirrors the real backend's
   * `wall_origin_ms`: fixed once per session, then advanced by elapsed SIM
   * time. Both the seeded history and every emitted snapshot are stamped from
   * it, so the mock cannot reintroduce the two-clock seam the production
   * timestamp channel exists to remove.
   */
  private readonly historyAnchorMs = Date.now();
  /**
   * The mock's own accumulating history ring — the analog of the Rust
   * `HistoryStore`. Advanced only on history-committing ticks (1 Hz), capped at
   * `MAX_SIM_HISTORY`, and sliced by elapsed time on request.
   */
  private readonly history: {
    timestamps: number[];
    cpu: number[];
    cpu_name: string;
    cpu_temp_c: number | null;
    cpu_freq_ghz: number | null;
    cpu_kernel_pct: number | null;
    cpu_processes: number | null;
    cpu_threads: number | null;
    cpu_ctx_switches_per_sec: number | null;
    mem: number[];
    mem_avail_gb: number | null;
    mem_commit_used_gb: number | null;
    mem_commit_limit_gb: number | null;
    mem_cached_gb: number | null;
    mem_pool_paged_gb: number | null;
    mem_pool_nonpaged_gb: number | null;
    net_recv: number[];
    net_sent: number[];
    disks: Map<
      string,
      {
        values: MetricValue[];
        read_mb_s: MetricValue;
        write_mb_s: MetricValue;
        avg_response_ms: MetricValue;
        iops: MetricValue;
        temp_c: MetricValue;
        used_gb: MetricValue;
        total_gb: MetricValue;
      }
    >;
    gpus: Map<
      string,
      {
        values: MetricValue[];
        name: string;
        vendor: string;
        temp_c: number | null;
        engine_3d_pct: MetricValue;
        engine_video_pct: MetricValue;
        engine_copy_pct: MetricValue;
        dedicated_mem_used_mb: number | null;
        dedicated_mem_total_mb: number | null;
        shared_mem_used_mb: number | null;
        shared_mem_total_mb: number | null;
        committed_mem_mb: number | null;
        nvidia: NvidiaTelemetry | null;
        telemetry: GpuTelemetry | null;
      }
    >;
    degraded_sensors: string[];
    unavailable_sensors: string[];
    self_cpu_pct: number | null;
    self_ram_mb: number | null;
    self_webview_cpu_pct: number | null;
    self_webview_ram_mb: number | null;
  } = {
    timestamps: [],
    cpu: [],
    cpu_name: 'CPU',
    cpu_temp_c: null,
    cpu_freq_ghz: null,
    cpu_kernel_pct: null,
    cpu_processes: null,
    cpu_threads: null,
    cpu_ctx_switches_per_sec: null,
    mem: [],
    mem_avail_gb: null,
    mem_commit_used_gb: null,
    mem_commit_limit_gb: null,
    mem_cached_gb: null,
    mem_pool_paged_gb: null,
    mem_pool_nonpaged_gb: null,
    net_recv: [],
    net_sent: [],
    disks: new Map(),
    gpus: new Map(),
    degraded_sensors: [],
    unavailable_sensors: [],
    self_cpu_pct: null,
    self_ram_mb: null,
    self_webview_cpu_pct: null,
    self_webview_ram_mb: null,
  };
  private pendingTimeline: SimTimelineEvent[];
  private firedTimeline = 0;

  constructor(title: string, scenario: SimScenario, runId: string) {
    this.title = title;
    this.scenario = cloneScenario(scenario);
    this.runId = runId;
    this.disks = this.scenario.disks === undefined
      ? DEFAULT_DISKS.map((disk) => ({ ...disk }))
      : this.scenario.disks.map((disk) => ({ ...disk }));
    this.gpus = this.scenario.gpus === undefined
      ? DEFAULT_GPUS.map((gpu) => ({ ...gpu }))
      : this.scenario.gpus.map((gpu) => ({ ...gpu }));
    this.schemaVersion = this.scenario.schema_version ?? MOCK_SCHEMA_VERSION;
    this.speed = this.scenario.speed ?? 1;
    this.historyFault = this.scenario.history_fault ?? null;
    this.corruptSettings = this.scenario.corrupt_settings ?? false;
    this.degradedSensors = [...new Set(this.scenario.degraded_sensors ?? [])].sort();
    this.unavailableSensors = [...new Set(this.scenario.unavailable_sensors ?? [])].sort();
    this.cpuName = this.scenario.cpu_name ?? 'CPU';
    this.cpuTempC = this.scenario.cpu_temp_c === undefined ? 52 : this.scenario.cpu_temp_c;
    this.selfCpuPct = this.scenario.self_cpu_pct === undefined ? 0.4 : this.scenario.self_cpu_pct;
    this.selfRamMb = this.scenario.self_ram_mb === undefined ? 48 : this.scenario.self_ram_mb;
    this.selfWebviewCpuPct =
      this.scenario.self_webview_cpu_pct === undefined ? null : this.scenario.self_webview_cpu_pct;
    this.selfWebviewRamMb =
      this.scenario.self_webview_ram_mb === undefined ? null : this.scenario.self_webview_ram_mb;
    this.pendingTimeline = [...(this.scenario.timeline ?? [])].sort((a, b) => a.at - b.at);
  }

  get speedFactor(): number {
    return this.speed;
  }

  get isHalted(): boolean {
    return this.halted;
  }

  get isFrozen(): boolean {
    return this.freezeRemaining > 0;
  }

  get isPaused(): boolean {
    return this.paused;
  }

  get isMinimizeToTray(): boolean {
    return this.minimizeToTray;
  }

  setPaused(paused: boolean): boolean {
    const next = Boolean(paused);
    if (this.paused === next) return this.paused;
    this.paused = next;
    if (!next) {
      this.emittedFullTicks = 0;
    }
    for (const listener of this.pausedListeners) {
      listener(next);
    }
    return next;
  }

  setMinimizeToTray(enabled: boolean): void {
    this.minimizeToTray = Boolean(enabled);
  }

  setLiveCadence(ms: number): number {
    this.liveCadenceMs = ms === 250 || ms === 1000 || ms === 2000 || ms === 5000 ? ms : 250;
    this.emittedFullTicks = 0;
    return this.liveCadenceMs;
  }

  getLiveCadence(): number {
    return this.liveCadenceMs;
  }

  onPausedChange(listener: (paused: boolean) => void): void {
    this.pausedListeners.add(listener);
  }

  offPausedChange(listener: (paused: boolean) => void): void {
    this.pausedListeners.delete(listener);
  }

  /** Starts the emission loop as a NEW generation. Idempotent; halted backends stay halted. */
  start(): void {
    if (this.halted || this.timer !== null) return;
    this.runToken += 1;
    this.generation += 1;
    this.emittedFullTicks = 0;
    this.awaitingFirstEmit = true;
    this.emitStatus({
      schema_version: LIFECYCLE_SCHEMA_VERSION,
      state: 'starting',
      generation: this.generation,
      attempt: 0,
      max_attempts: SIM_MAX_ATTEMPTS,
      reason: null,
      timestamp_ms: Date.now(),
    });
    this.armTimer();
  }

  /** (Re)arms the interval clock only — no lifecycle transitions. */
  private armTimer(): void {
    if (this.timer !== null) return;
    const period = timerPeriodMs(this.speed);
    this.timer = setInterval(() => this.advance(), period);
  }

  stop(): void {
    // Invalidate every pending crash/recovery callback BEFORE clearing them,
    // then clear both the active interval and all staged timers: teardown must
    // cancel anything capable of restarting the backend.
    this.runToken += 1;
    if (this.timer !== null) {
      clearInterval(this.timer);
      this.timer = null;
    }
    this.clearCrashTimeouts();
    this.awaitingFirstEmit = false;
  }

  onSnapshot(listener: (snap: MetricsSnapshot) => void): void {
    this.snapListeners.add(listener);
  }

  offSnapshot(listener: (snap: MetricsSnapshot) => void): void {
    this.snapListeners.delete(listener);
  }

  onCollectorError(listener: (message: string) => void): void {
    this.errorListeners.add(listener);
  }

  offCollectorError(listener: (message: string) => void): void {
    this.errorListeners.delete(listener);
  }

  onCollectorStatus(listener: (status: CollectorStatus) => void): void {
    this.statusListeners.add(listener);
  }

  offCollectorStatus(listener: (status: CollectorStatus) => void): void {
    this.statusListeners.delete(listener);
  }

  /** Latest synthesized lifecycle status (`get_collector_status` analog). */
  getStatus(): CollectorStatus {
    return { ...this.lifecycle };
  }

  /**
   * Manual-retry analog of the `retry_collection` command. Honored only while
   * the synthesized supervisor is `failed`; otherwise a coalesced no-op.
   * Returns the lifecycle state observed at call time, mirroring the backend
   * command contract.
   */
  retryCollection(): CollectorLifecycleState {
    const observed = this.lifecycle.state;
    if (observed !== 'failed') return observed;
    this.clearCrashTimeouts();
    this.halted = false;
    this.start();
    return observed;
  }

  private emitStatus(status: CollectorStatus): void {
    this.lifecycle = status;
    for (const listener of this.statusListeners) {
      listener(status);
    }
  }

  private clearCrashTimeouts(): void {
    for (const timeout of this.crashTimeouts.splice(0)) clearTimeout(timeout);
  }

  /**
   * Schedules a crash/recovery callback bound to the current run token. If
   * `stop()`/`start()` supersedes the run before the delay elapses, the
   * callback is a verified no-op even if it somehow still fires.
   */
  private scheduleCrashCallback(callback: () => void, delayMs: number): void {
    const token = this.runToken;
    this.crashTimeouts.push(
      setTimeout(() => {
        if (token !== this.runToken) return; // stale callback from a dead run
        callback();
      }, delayMs)
    );
  }

  /**
   * Synthesizes a session panic with bounded automatic recovery: emissions
   * stop, status walks recovering → healthy, then ticks resume truthfully
   * (the gap between remains a real gap — no fabricated samples).
   */
  private simulateCrashRecovery(reason: string, recoverAfterMs: number): void {
    if (this.lifecycle.state === 'recovering' || this.lifecycle.state === 'failed') return;
    this.stop();
    this.generation += 1;
    this.emitStatus({
      schema_version: LIFECYCLE_SCHEMA_VERSION,
      state: 'recovering',
      generation: this.generation,
      attempt: 1,
      max_attempts: SIM_MAX_ATTEMPTS,
      reason,
      timestamp_ms: Date.now(),
    });
    this.scheduleCrashCallback(
      () => {
        this.halted = false;
        // The replacement generation reports healthy only after its first
        // successful snapshot (start() arms awaitingFirstEmit), exactly like
        // the production supervisor's first-emit transition.
        this.start();
      },
      recoverAfterMs
    );
  }

  /**
   * Synthesizes repeated failures exhausting the recovery budget: staged
   * recovering statuses then a persistent failed state. Only retryCollection()
   * (or a new run) restores emission afterwards.
   */
  private simulateCrashExhaustion(reason: string, attempts: number, stageMs: number): void {
    if (this.lifecycle.state === 'recovering' || this.lifecycle.state === 'failed') return;
    this.stop();
    this.generation += 1;
    this.emitStatus({
      schema_version: LIFECYCLE_SCHEMA_VERSION,
      state: 'recovering',
      generation: this.generation,
      attempt: 1,
      max_attempts: SIM_MAX_ATTEMPTS,
      reason,
      timestamp_ms: Date.now(),
    });
    for (let i = 2; i <= attempts; i += 1) {
      this.scheduleCrashCallback(
        () => {
          this.generation += 1;
          this.emitStatus({
            schema_version: LIFECYCLE_SCHEMA_VERSION,
            state: 'recovering',
            generation: this.generation,
            attempt: i,
            max_attempts: SIM_MAX_ATTEMPTS,
            reason,
            timestamp_ms: Date.now(),
          });
        },
        stageMs * (i - 1)
      );
    }
    this.scheduleCrashCallback(
      () => {
        this.halted = true;
        this.generation += 1;
          this.emitStatus({
            schema_version: LIFECYCLE_SCHEMA_VERSION,
            state: 'failed',
            generation: this.generation,
            attempt: attempts + 1,
            max_attempts: SIM_MAX_ATTEMPTS,
            reason,
            timestamp_ms: Date.now(),
          });
          for (const listener of [...this.errorListeners]) {
            listener(`metrics collection failed after ${attempts} recovery attempts — ${reason}`);
          }
      },
      stageMs * attempts
    );
  }

  /**
   * `get_history` analog. Honors the configured history fault (fail/slow).
   *
   * The returned payload is an ELAPSED-TIME WINDOW SLICE of the backend's own
   * accumulating ring, matching production `build_history_payload` →
   * `timestamp_window_range`. Widening the window therefore reveals more of the
   * SAME accumulated session rather than fabricating an unrelated series, which
   * is what the previous re-seed implementation did.
   */
  getHistory(windowSeconds = 60): Promise<HistoryPayload> {
    this.ensureSeededHistory();
    const payload = this.sliceHistoryWindow(windowSeconds);
    const fault = this.historyFault;
    if (!fault) return Promise.resolve(payload);
    if (fault.mode === 'fail') {
      return Promise.reject(new Error('simulated history load failure'));
    }
    return new Promise((resolve) => {
      setTimeout(() => resolve(payload), fault.delayMs);
    });
  }

  /** Injects a fault immediately (runtime handle / timeline both reach here). */
  injectFault(fault: SimFault): void {
    switch (fault.kind) {
      case 'collector-error':
        this.haltWithError(fault.message);
        break;
      case 'collector-crash':
        this.simulateCrashRecovery(
          fault.reason ?? 'synthetic session panic',
          fault.recoverAfterMs ?? RECOVERY_STAGE_MS * 2
        );
        break;
      case 'collector-crash-permanent':
        this.simulateCrashExhaustion(
          fault.reason ?? 'synthetic repeated session panics',
          fault.attempts ?? SIM_MAX_ATTEMPTS,
          fault.stageMs ?? RECOVERY_STAGE_MS
        );
        break;
      case 'disk-remove':
        this.disks = this.disks.filter((d) => d.key !== fault.key);
        break;
      case 'disk-add':
        if (!this.disks.some((d) => d.key === fault.key)) {
          this.disks.push({ key: fault.key });
        }
        break;
      case 'gpu-remove':
        this.gpus = this.gpus.filter((g, index) => {
          const key = fault.key;
          return key !== undefined ? gpuKey(g, index) !== key : g.name !== fault.name;
        });
        break;
      case 'gpu-add':
        if (!this.gpus.some((g) => g.name === fault.name)) {
          this.gpus.push({
            key: fault.key ?? `sim_gpu_${hashKey(`${fault.name}:${this.gpus.length}`).toString(16)}`,
            name: fault.name,
            vendor: fault.vendor ?? 'unknown',
            nvidia: fault.nvidia,
            telemetry: fault.telemetry,
          });
        }
        break;
      case 'schema-version':
        this.schemaVersion = fault.version;
        break;
      case 'freeze':
        this.freezeRemaining = Math.max(this.freezeRemaining, fault.ticks);
        break;
      case 'degraded-sensors':
        this.degradedSensors = [...new Set(fault.sensors)].sort();
        break;
      case 'unavailable-sensors':
        this.unavailableSensors = [...new Set(fault.sensors)].sort();
        break;
    }
  }

  /** Sets the clock speed factor without churning lifecycle state. */
  setSpeed(factor: number): void {
    this.speed = validateSimSpeed(factor);
    if (this.timer !== null) {
      clearInterval(this.timer);
      this.timer = null;
      this.armTimer();
    }
  }

  /** Switches the history-load fault for the current run (runtime control). */
  setHistoryFault(fault: HistoryLoadFault | null): void {
    this.historyFault = fault;
  }

  get corruptSettingsEnabled(): boolean {
    return this.corruptSettings;
  }

  /** Simulated clock seconds elapsed (tick × 0.25). Timer frequency carries speed. */
  get simSeconds(): number {
    return this.tick * 0.25;
  }

  /**
   * The mock's current history timestamp, in epoch ms, from the single anchor
   * captured at construction plus elapsed SIM time. The production equivalent
   * is `monotonic_timestamp_ms(wall_origin_ms, loop_epoch, Instant::now())`.
   *
   * Advancing it on EVERY emission (not only on history commits) matches the
   * real backend: a registry-only tick still reports a truthful "read at" time
   * for its scalars, while `on_tick` remains the only thing that grows history.
   */
  currentHistoryTimestamp(): number {
    return this.historyAnchorMs + Math.round(this.simSeconds * 1000);
  }

  private advance(): void {
    if (this.halted) {
      this.stop();
      return;
    }
    if (this.paused) return;
    this.tick += 1;
    this.applyTimeline(this.tick);
    // A timeline fault may have stopped/halted the loop mid-tick; emitting a
    // frame afterwards would fake data flowing through a dead session.
    if (this.halted || this.timer === null) return;
    const emitted = this.emitSnapshot();
    if (emitted && this.awaitingFirstEmit) {
      // First successful snapshot of this generation → Healthy. A replacement
      // that never emits never becomes healthy (timer-scheduled != Healthy).
      this.awaitingFirstEmit = false;
      this.emitStatus({
        schema_version: LIFECYCLE_SCHEMA_VERSION,
        state: 'healthy',
        generation: this.generation,
        attempt: 0,
        max_attempts: SIM_MAX_ATTEMPTS,
        reason: null,
        timestamp_ms: Date.now(),
      });
    }
  }

  private applyTimeline(tick: number): void {
    while (this.firedTimeline < this.pendingTimeline.length) {
      const event = this.pendingTimeline[this.firedTimeline];
      if (event.at > tick) break;
      this.firedTimeline += 1;
      this.injectFault(event);
    }
  }

  private emitSnapshot(): boolean {
    const snap = this.composeSnapshot();
    this.lastSnapshot = snap;
    // Advance the history ring ONLY on history-committing emissions
    // (`on_tick`, the same 1-of-4 cadence the real backend commits at), so the
    // mock's 4:1 emission ratio keeps producing a 1 Hz history even when
    // `liveCadenceMs` slows live UI emissions.
    if (snap.on_tick) this.appendToRing(this.snapshotToHistorySample(snap));
    let shouldEmit: boolean;
    if (this.liveCadenceMs === 250) {
      shouldEmit = true;
    } else if (snap.on_tick) {
      shouldEmit = (this.emittedFullTicks * 1000) % this.liveCadenceMs === 0;
      this.emittedFullTicks += 1;
    } else {
      shouldEmit = false;
    }
    if (!shouldEmit) return false;
    for (const listener of this.snapListeners) {
      listener(snap);
    }
    return true;
  }

  /** Project one full-tick snapshot into a single-sample HistoryPayload. */
  private snapshotToHistorySample(snap: MetricsSnapshot): HistoryPayload {
    return {
      schema_version: snap.schema_version,
      timestamps: [snap.timestamp_ms],
      cpu: [snap.cpu],
      cpu_name: snap.cpu_name,
      cpu_temp_c: snap.cpu_temp_c ?? null,
      mem: [snap.mem],
      disks: snap.disks.map((d) => ({
        key: d.key,
        values: [d.active],
        read_mb_s: d.read_mb_s,
        write_mb_s: d.write_mb_s,
        avg_response_ms: d.avg_response_ms,
        iops: d.iops ?? null,
        temp_c: d.temp_c ?? null,
        used_gb: d.used_gb ?? null,
        total_gb: d.total_gb ?? null,
      })),
      net_recv: [snap.net_recv_kib_s],
      net_sent: [snap.net_sent_kib_s],
      gpus: snap.gpus.map((g) => ({
        key: g.key,
        name: g.name,
        vendor: g.vendor,
        values: [g.util],
        temp_c: g.temp_c ?? null,
        engine_3d_pct: g.engine_3d_pct ?? null,
        engine_video_pct: g.engine_video_pct ?? null,
        engine_copy_pct: g.engine_copy_pct ?? null,
        dedicated_mem_used_mb: g.dedicated_mem_used_mb ?? null,
        dedicated_mem_total_mb: g.dedicated_mem_total_mb ?? null,
        shared_mem_used_mb: g.shared_mem_used_mb ?? null,
        shared_mem_total_mb: g.shared_mem_total_mb ?? null,
        committed_mem_mb: g.committed_mem_mb ?? null,
        nvidia: g.nvidia ?? null,
        telemetry: g.telemetry ?? null,
      })),
      cpu_freq_ghz: snap.cpu_freq_ghz ?? null,
      cpu_kernel_pct: snap.cpu_kernel_pct ?? null,
      cpu_processes: snap.cpu_processes ?? null,
      cpu_threads: snap.cpu_threads ?? null,
      cpu_ctx_switches_per_sec: snap.cpu_ctx_switches_per_sec ?? null,
      mem_avail_gb: snap.mem_avail_gb ?? null,
      mem_commit_used_gb: snap.mem_commit_used_gb ?? null,
      mem_commit_limit_gb: snap.mem_commit_limit_gb ?? null,
      mem_cached_gb: snap.mem_cached_gb ?? null,
      mem_pool_paged_gb: snap.mem_pool_paged_gb ?? null,
      mem_pool_nonpaged_gb: snap.mem_pool_nonpaged_gb ?? null,
      degraded_sensors: [...snap.degraded_sensors],
      unavailable_sensors: [...snap.unavailable_sensors],
      self_cpu_pct: snap.self_cpu_pct,
      self_ram_mb: snap.self_ram_mb,
      self_webview_cpu_pct: snap.self_webview_cpu_pct,
      self_webview_ram_mb: snap.self_webview_ram_mb,
    };
  }

  /**
   * Computes the snapshot for the current tick. While a freeze is active the
   * previous snapshot's values are re-emitted verbatim; the
   * freeze counter decrements each emission.
   */
  private composeSnapshot(): MetricsSnapshot {
    const onTick = this.tick % 4 === 0;
    const timestamp = this.currentHistoryTimestamp();
    if (this.freezeRemaining > 0 && this.lastSnapshot) {
      this.freezeRemaining -= 1;
      return {
        ...this.lastSnapshot,
        schema_version: this.schemaVersion,
        on_tick: onTick,
        // This synthetic stale-values fault holds every channel while the
        // clock advances. Only `on_tick` gates history growth. Native PDH
        // failures instead preserve unavailable device samples as gaps.
        timestamp_ms: timestamp,
      };
    }
    this.freezeRemaining = 0;
    const t = this.simSeconds;

    const cpu = clampUtilization(sinAt({ base: 30, amp: 40, periodFactor: 0.3, phase: 0 }, t));
    const mem = clampUtilization(sinAt({ base: 50, amp: 35, periodFactor: 0.3, phase: 0.5 }, t));

    const disks = this.disks.map((d) => {
      const wave = diskWave(d.key);
      const isSystem = d.key === 'C:';
      return {
        key: d.key,
        active: d.active !== undefined ? d.active : clampUtilization(sinAt(wave, t)),
        read_mb_s: d.read_mb_s !== undefined ? d.read_mb_s : wave.base + 4,
        write_mb_s: d.write_mb_s !== undefined ? d.write_mb_s : (wave.base + 4) / 2,
        avg_response_ms: d.avg_response_ms !== undefined ? d.avg_response_ms : (wave.base % 40) / 10 + 0.5,
        iops: isSystem ? 245 : 42,
        temp_c: isSystem ? 48 : 41,
        used_gb: isSystem ? 612 : 1305,
        total_gb: isSystem ? 930 : 1908,
      };
    });

    const gpus = this.gpus.map((g, index) => {
      const wave = gpuWave(g.name);
      const util = g.util !== undefined ? g.util : clampUtilization(sinAt(wave, t));
      const utilNum = typeof util === 'number' ? util : 0;
      const isNvidia = g.vendor === 'nvidia';
      const telemetry = gpuTelemetryFor(g, index);
      return {
        key: gpuKey(g, index),
        name: g.name,
        vendor: g.vendor ?? ('unknown' as GpuVendor),
        util,
        temp_c: g.temp_c !== undefined ? g.temp_c : telemetry?.temp_c ?? (isNvidia ? (hashKey(g.name) % 25) + 40 : null),
        engine_3d_pct: utilNum,
        engine_video_pct: Math.round(utilNum * 0.25),
        engine_copy_pct: Math.round(utilNum * 0.08),
        dedicated_mem_used_mb: isNvidia ? 2048 : 0,
        dedicated_mem_total_mb: isNvidia ? 6144 : 128,
        shared_mem_used_mb: isNvidia ? 128 : 2672,
        shared_mem_total_mb: 16216,
        committed_mem_mb: isNvidia ? 2300 : 4135,
        nvidia: nvidiaStatsFor(g, index),
        telemetry,
      };
    });

    const memUsedGb = 6 + 2 * Math.sin(t * 0.1);
    return {
      schema_version: this.schemaVersion,
      on_tick: onTick,
      timestamp_ms: timestamp,
      cpu,
      cpu_name: this.cpuName,
      cpu_temp_c: this.cpuTempC,
      cpu_freq_ghz: 2.8 + 0.8 * Math.abs(Math.sin(t * 0.2)),
      cpu_kernel_pct: clampUtilization(cpu * 0.28),
      cpu_processes: 312,
      cpu_threads: 4820,
      cpu_ctx_switches_per_sec: 24_500,
      mem,
      mem_used_gb: memUsedGb,
      mem_total_gb: 16,
      mem_avail_gb: Math.max(0, 16 - memUsedGb),
      mem_commit_used_gb: memUsedGb + 5.4,
      mem_commit_limit_gb: 24,
      mem_cached_gb: 2.4,
      mem_pool_paged_gb: 0.9,
      mem_pool_nonpaged_gb: 0.6,
      disks,
      net_recv_kib_s: Math.max(0, sinAt({ base: 100, amp: 200, periodFactor: 0.4, phase: 2.5 }, t)),
      net_sent_kib_s: Math.max(0, sinAt({ base: 50, amp: 150, periodFactor: 0.4, phase: 3 }, t)),
      gpus,
      degraded_sensors: [...this.degradedSensors],
      unavailable_sensors: [...this.unavailableSensors],
      self_cpu_pct: this.selfCpuPct,
      self_ram_mb: this.selfRamMb,
      self_webview_cpu_pct: this.selfWebviewCpuPct,
      self_webview_ram_mb: this.selfWebviewRamMb,
    };
  }

  /**
   * Seed the ring ONCE, the first time history is requested and before any
   * commit has occurred. Subsequent calls never regenerate: the buffer is the
   * session's history, not a per-request fixture.
   */
  private ensureSeededHistory(): void {
    // `timestamps.length > 0` IS the seeded flag: once anything has been
    // committed the ring is never re-seeded, so a second request cannot swap
    // the accumulated session for a fresh series.
    if (this.history.timestamps.length > 0) return;
    this.appendToRing(this.generateHistory());
  }

  /**
   * Append one full-tick sample to the ring, enforcing the production
   * `MAX_HISTORY` cap.
   *
   * Only `values` is a per-timestamp series in `HistoryPayload`; a disk's
   * read/write/response and a GPU's temp are SCALAR latest-readings, exactly
   * as the production payload defines them, so they are carried forward from
   * the newest sample rather than accumulated.
   */
  private appendToRing(sample: HistoryPayload): void {
    // A payload may carry many points (the 300-point pre-attach seed) or
    // exactly one (a full tick), so append EVERY point it holds rather than
    // assuming a single sample.
    const points = sample.timestamps.length;
    for (let i = 0; i < points; i += 1) {
      const before = this.history.timestamps.length;
      const h = this.history;
      h.timestamps.push(sample.timestamps[i]);
      h.cpu.push(sample.cpu[i]);
      h.mem.push(sample.mem[i]);
      h.net_recv.push(sample.net_recv[i]);
      h.net_sent.push(sample.net_sent[i]);
      h.cpu_name = sample.cpu_name;
      h.cpu_temp_c = sample.cpu_temp_c ?? null;
      h.cpu_freq_ghz = sample.cpu_freq_ghz ?? null;
      h.cpu_kernel_pct = sample.cpu_kernel_pct ?? null;
      h.cpu_processes = sample.cpu_processes ?? null;
      h.cpu_threads = sample.cpu_threads ?? null;
      h.cpu_ctx_switches_per_sec = sample.cpu_ctx_switches_per_sec ?? null;
      h.mem_avail_gb = sample.mem_avail_gb ?? null;
      h.mem_commit_used_gb = sample.mem_commit_used_gb ?? null;
      h.mem_commit_limit_gb = sample.mem_commit_limit_gb ?? null;
      h.mem_cached_gb = sample.mem_cached_gb ?? null;
      h.mem_pool_paged_gb = sample.mem_pool_paged_gb ?? null;
      h.mem_pool_nonpaged_gb = sample.mem_pool_nonpaged_gb ?? null;
      h.degraded_sensors = [...sample.degraded_sensors];
      h.unavailable_sensors = [...sample.unavailable_sensors];
      h.self_cpu_pct = sample.self_cpu_pct;
      h.self_ram_mb = sample.self_ram_mb;
      h.self_webview_cpu_pct = sample.self_webview_cpu_pct;
      h.self_webview_ram_mb = sample.self_webview_ram_mb;

      for (const disk of sample.disks) {
        let entry = h.disks.get(disk.key);
        if (!entry) {
          entry = {
            values: new Array<MetricValue>(before).fill(null),
            read_mb_s: disk.read_mb_s,
            write_mb_s: disk.write_mb_s,
            avg_response_ms: disk.avg_response_ms,
            iops: disk.iops ?? null,
            temp_c: disk.temp_c ?? null,
            used_gb: disk.used_gb ?? null,
            total_gb: disk.total_gb ?? null,
          };
          h.disks.set(disk.key, entry);
        } else {
          entry.read_mb_s = disk.read_mb_s;
          entry.write_mb_s = disk.write_mb_s;
          entry.avg_response_ms = disk.avg_response_ms;
          entry.iops = disk.iops ?? null;
          entry.temp_c = disk.temp_c ?? null;
          entry.used_gb = disk.used_gb ?? null;
          entry.total_gb = disk.total_gb ?? null;
        }
        const v = disk.values[i];
        entry.values.push(v === undefined ? null : v);
      }
      for (const key of [...h.disks.keys()]) {
        if (!sample.disks.some((d) => d.key === key)) h.disks.delete(key);
      }

      for (const gpu of sample.gpus) {
        let entry = h.gpus.get(gpu.key);
        if (!entry) {
          entry = {
            values: new Array<MetricValue>(before).fill(null),
            name: gpu.name,
            vendor: gpu.vendor,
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
            telemetry: gpu.telemetry ?? null,
          };
          h.gpus.set(gpu.key, entry);
        } else {
          entry.name = gpu.name;
          entry.vendor = gpu.vendor;
          entry.temp_c = gpu.temp_c ?? null;
          entry.engine_3d_pct = gpu.engine_3d_pct ?? null;
          entry.engine_video_pct = gpu.engine_video_pct ?? null;
          entry.engine_copy_pct = gpu.engine_copy_pct ?? null;
          entry.dedicated_mem_used_mb = gpu.dedicated_mem_used_mb ?? null;
          entry.dedicated_mem_total_mb = gpu.dedicated_mem_total_mb ?? null;
          entry.shared_mem_used_mb = gpu.shared_mem_used_mb ?? null;
          entry.shared_mem_total_mb = gpu.shared_mem_total_mb ?? null;
          entry.committed_mem_mb = gpu.committed_mem_mb ?? null;
          entry.nvidia = gpu.nvidia ?? null;
          entry.telemetry = gpu.telemetry ?? null;
        }
        const v = gpu.values[i];
        entry.values.push(v === undefined ? null : v);
      }
      for (const key of [...h.gpus.keys()]) {
        if (!sample.gpus.some((g) => g.key === key)) h.gpus.delete(key);
      }
    }

    // Production `push_history` caps every channel at MAX_HISTORY.
    const h = this.history;
    const trim = <T,>(arr: T[]): void => {
      if (arr.length > MAX_SIM_HISTORY) arr.splice(0, arr.length - MAX_SIM_HISTORY);
    };
    trim(h.timestamps);
    trim(h.cpu);
    trim(h.mem);
    trim(h.net_recv);
    trim(h.net_sent);
    for (const entry of h.disks.values()) trim(entry.values);
    for (const entry of h.gpus.values()) trim(entry.values);
  }

  /**
   * Elapsed-time window slice using production `timestamp_window_range`
   * semantics: the window is measured BACK from the newest sample, so widening
   * it reveals earlier committed samples of the same session.
   */
  private sliceHistoryWindow(windowSeconds: number): HistoryPayload {
    const h = this.history;
    const all = h.timestamps;
    let start = 0;
    const end = all.length;
    if (all.length > 0 && Number.isFinite(windowSeconds) && windowSeconds > 0) {
      const newest = all[all.length - 1];
      const cutoff = newest - windowSeconds * 1000;
      const found = all.findIndex((timestamp: number) => timestamp >= cutoff);
      start = found < 0 ? Math.max(0, all.length - 1) : found;
    }
    const timestamps = all.slice(start, end);
    const pick = <T,>(arr: T[]): T[] => {
      const offset = all.length - arr.length;
      const localStart = Math.max(0, start - offset);
      const localEnd = Math.min(arr.length, end - offset);
      return localStart < localEnd ? arr.slice(localStart, localEnd) : [];
    };
    // A device whose series is shorter than the global ring keeps its
    // pre-discovery gap as leading nulls.
    const align = <T,>(arr: T[]): Array<T | null> => {
      const sliced = pick(arr);
      if (timestamps.length === sliced.length) return sliced;
      const offset = timestamps.length - sliced.length;
      const padded = new Array<T | null>(timestamps.length).fill(null);
      for (let i = 0; i < sliced.length; i += 1) padded[offset + i] = sliced[i];
      return padded;
    };
    return {
      schema_version: this.schemaVersion,
      timestamps,
      cpu: pick(h.cpu),
      cpu_name: h.cpu_name,
      cpu_temp_c: h.cpu_temp_c,
      cpu_freq_ghz: h.cpu_freq_ghz,
      cpu_kernel_pct: h.cpu_kernel_pct,
      cpu_processes: h.cpu_processes,
      cpu_threads: h.cpu_threads,
      cpu_ctx_switches_per_sec: h.cpu_ctx_switches_per_sec,
      mem: pick(h.mem),
      mem_avail_gb: h.mem_avail_gb,
      mem_commit_used_gb: h.mem_commit_used_gb,
      mem_commit_limit_gb: h.mem_commit_limit_gb,
      mem_cached_gb: h.mem_cached_gb,
      mem_pool_paged_gb: h.mem_pool_paged_gb,
      mem_pool_nonpaged_gb: h.mem_pool_nonpaged_gb,
      // Only devices in the CURRENT stable set are reported, mirroring the
      // backend's ghost-pruning: a device removed from the active set drops out
      // of the payload even while its earlier samples are still in the ring.
      // A device re-added later reappears immediately with its whole series
      // null — the same pre-discovery gap production `slice_aligned_history`
      // produces for a newly enumerated device.
      disks: this.disks.map((spec) => {
        const key = spec.key;
        const entry = h.disks.get(key);
        return {
          key,
          values: entry ? align(entry.values) : new Array(timestamps.length).fill(null),
          read_mb_s: entry ? entry.read_mb_s : spec.read_mb_s !== undefined ? spec.read_mb_s : null,
          write_mb_s: entry ? entry.write_mb_s : spec.write_mb_s !== undefined ? spec.write_mb_s : null,
          avg_response_ms: entry ? entry.avg_response_ms : spec.avg_response_ms !== undefined ? spec.avg_response_ms : null,
          iops: entry ? entry.iops : null,
          temp_c: entry ? entry.temp_c : null,
          used_gb: entry ? entry.used_gb : null,
          total_gb: entry ? entry.total_gb : null,
        };
      }),
      net_recv: pick(h.net_recv),
      net_sent: pick(h.net_sent),
      gpus: this.gpus.map((spec, index) => {
        const key = gpuKey(spec, index);
        const entry = h.gpus.get(key);
        return {
          key,
          name: entry?.name ?? spec.name,
          vendor: entry?.vendor ?? spec.vendor ?? 'unknown',
          values: entry ? align(entry.values) : new Array(timestamps.length).fill(null),
          temp_c: entry ? entry.temp_c : spec.temp_c !== undefined ? spec.temp_c : null,
          engine_3d_pct: entry ? entry.engine_3d_pct : null,
          engine_video_pct: entry ? entry.engine_video_pct : null,
          engine_copy_pct: entry ? entry.engine_copy_pct : null,
          dedicated_mem_used_mb: entry ? entry.dedicated_mem_used_mb : null,
          dedicated_mem_total_mb: entry ? entry.dedicated_mem_total_mb : null,
          shared_mem_used_mb: entry ? entry.shared_mem_used_mb : null,
          shared_mem_total_mb: entry ? entry.shared_mem_total_mb : null,
          committed_mem_mb: entry ? entry.committed_mem_mb : null,
          nvidia: entry ? entry.nvidia : nvidiaStatsFor(spec, index),
          telemetry: entry ? entry.telemetry : gpuTelemetryFor(spec, index),
        };
      }),
      degraded_sensors: [...this.degradedSensors],
      unavailable_sensors: [...this.unavailableSensors],
      self_cpu_pct: this.selfCpuPct,
      self_ram_mb: this.selfRamMb,
      self_webview_cpu_pct: this.selfWebviewCpuPct,
      self_webview_ram_mb: this.selfWebviewRamMb,
    };
  }

  /** 300-point history seed mirroring the pre-bridge mock payload. */
  private generateHistory(): HistoryPayload {
    const n = MOCK_SEED_POINTS;
    const now = this.currentHistoryTimestamp();
    const cpu: number[] = [];
    const mem: number[] = [];
    const netRecv: number[] = [];
    const netSent: number[] = [];
    const timestamps: number[] = [];

    // Deterministic base phase so the seed's shape doesn't depend on the
    // current wall-clock second (unlike the pre-bridge mock); amplitude,
    // period and phase per metric are preserved.
    const t0 = 0;
    const dt = HISTORICAL_DENSITY / 1000 / n * 4; // one wave across ~300s in sim-time

    for (let i = 0; i < n; i += 1) {
      const t = t0 + i * dt;
      timestamps.push(now - (n - 1 - i) * HISTORICAL_DENSITY);
      cpu.push(clampUtilization(30 + 40 * Math.sin(t * 4)));
      mem.push(clampUtilization(50 + 35 * Math.sin(t * 4 + 0.5)));
      netRecv.push(Math.max(0, 100 + 200 * Math.sin(t * 4 + 2.5)));
      netSent.push(Math.max(0, 50 + 150 * Math.sin(t * 4 + 3)));
    }

    return {
      schema_version: this.schemaVersion,
      timestamps,
      cpu,
      cpu_name: this.cpuName,
      cpu_temp_c: this.cpuTempC,
      cpu_freq_ghz: 3.12,
      cpu_kernel_pct: 9.4,
      cpu_processes: 312,
      cpu_threads: 4820,
      cpu_ctx_switches_per_sec: 24_500,
      mem,
      mem_avail_gb: 9.9,
      mem_commit_used_gb: 11.5,
      mem_commit_limit_gb: 24.0,
      mem_cached_gb: 2.4,
      mem_pool_paged_gb: 0.9,
      mem_pool_nonpaged_gb: 0.6,
      disks: this.disks.map((d) => {
        const wave = diskWave(d.key);
        const isSystem = d.key === 'C:';
        return {
          key: d.key,
          values: Array.from({ length: n }, (_, i) =>
            d.active !== undefined ? d.active : clampUtilization(sinAt(wave, i * dt)),
          ),
          read_mb_s: d.read_mb_s !== undefined ? d.read_mb_s : wave.base + 4,
          write_mb_s: d.write_mb_s !== undefined ? d.write_mb_s : (wave.base + 4) / 2,
          avg_response_ms: d.avg_response_ms !== undefined ? d.avg_response_ms : (wave.base % 40) / 10 + 0.5,
          iops: isSystem ? 245 : 42,
          temp_c: isSystem ? 48 : 41,
          used_gb: isSystem ? 612 : 1305,
          total_gb: isSystem ? 930 : 1908,
        };
      }),
      net_recv: netRecv,
      net_sent: netSent,
      gpus: this.gpus.map((g, index) => {
        const wave = gpuWave(g.name);
        const isNvidia = g.vendor === 'nvidia';
        const telemetry = gpuTelemetryFor(g, index);
        return {
          key: gpuKey(g, index),
          name: g.name,
          vendor: g.vendor ?? 'unknown',
          values: Array.from({ length: n }, (_, i) =>
            g.util !== undefined ? g.util : clampUtilization(sinAt(wave, i * dt)),
          ),
          temp_c: g.temp_c !== undefined ? g.temp_c : telemetry?.temp_c ?? (isNvidia ? (hashKey(g.name) % 25) + 40 : null),
          engine_3d_pct: 32,
          engine_video_pct: 8,
          engine_copy_pct: 2,
          dedicated_mem_used_mb: isNvidia ? 2048 : 0,
          dedicated_mem_total_mb: isNvidia ? 6144 : 128,
          shared_mem_used_mb: isNvidia ? 128 : 2672,
          shared_mem_total_mb: 16216,
          committed_mem_mb: isNvidia ? 2300 : 4135,
          nvidia: nvidiaStatsFor(g, index),
          telemetry,
        };
      }),
      degraded_sensors: [...this.degradedSensors],
      unavailable_sensors: [...this.unavailableSensors],
      self_cpu_pct: this.selfCpuPct,
      self_ram_mb: this.selfRamMb,
      self_webview_cpu_pct: this.selfWebviewCpuPct,
      self_webview_ram_mb: this.selfWebviewRamMb,
    };
  }

  private haltWithError(message: string): void {
    // Legacy permanent-halt path: mirror the supervised contract by reporting
    // a terminal failed status (retryable via retryCollection) alongside the
    // historical collector-error listener notification.
    this.stop();
    this.generation += 1;
    this.emitStatus({
      schema_version: LIFECYCLE_SCHEMA_VERSION,
      state: 'failed',
      generation: this.generation,
      attempt: SIM_MAX_ATTEMPTS + 1,
      max_attempts: SIM_MAX_ATTEMPTS,
      reason: message,
      timestamp_ms: Date.now(),
    });
    this.halted = true;
    for (const listener of this.errorListeners) {
      listener(message);
    }
  }
}

/** Handles run isolation and persistence for mock-mode settings. */
export interface SimSettingsBackend {
  /** Loads the run's persisted settings (or garbage when corrupt settings are enabled). */
  load(): Promise<Record<string, unknown>>;
  /** Writes a partial settings patch into the run's namespace. */
  save(patch: Record<string, unknown>): Promise<void>;
}

const CORRUPT_PAYLOAD: Record<string, unknown> = {
  cardOrder: 'definitely-not-an-array',
  hiddenCardIds: 'oops',
  sidebarCardOrder: 42,
  viewMode: 'banana',
  windowSecs: 0, // not a legal WINDOW_SECS_OPTIONS value
};

export class LocalStorageSettingsBackend implements SimSettingsBackend {
  constructor(private readonly runId: string, private readonly corrupt: boolean) {}

  private key(): string {
    return simSettingsKey(this.runId);
  }

  private read(): Record<string, unknown> {
    try {
      const raw = localStorage.getItem(this.key());
      if (!raw) return {};
      const parsed = JSON.parse(raw) as Record<string, unknown>;
      return parsed && typeof parsed === 'object' ? parsed : {};
    } catch {
      return {};
    }
  }

  async load(): Promise<Record<string, unknown>> {
    if (this.corrupt) return { ...CORRUPT_PAYLOAD };
    return this.read();
  }

  async save(patch: Record<string, unknown>): Promise<void> {
    try {
      const next = { ...this.read(), ...patch, settingsVersion: 2 };
      localStorage.setItem(this.key(), JSON.stringify(next));
    } catch {
      // localStorage can hit quota/serialization errors in odd embedders;
      // persistence is best-effort in mock mode — keep the session alive.
      console.warn('[sim] failed to persist mock settings:', patch);
    }
  }
}

export interface SimHandle {
  runId: string;
  scenario: SimScenario;
  backend: MockBackend;
  settings: SimSettingsBackend;
  /** Mock clock speed factor (same as `backend.speedFactor`). */
  speed: number;
}

declare global {
  interface Window {
    /** Installed in browser mode only (never when `isTauri()` is true). */
    __SIM__?: SimHandle;
    /**
     * Journeys call this to preload a scenario under localStorage BEFORE the
     * page boots (see module docs for the handoff protocol). Provided on the
     * window for parity with __SIM__; implementation lives in this module.
     */
    __SIM_PREP__?: (runId: string, scenario: SimScenario) => void;
  }
}

let singleton: MockBackend | null = null;

/**
 * Returns (creating on first call) the mock backend for the current page.
 * A backend exists in every browser-mode page: default scenario + a generic
 * run id when no `__sim_run` session is active, or the handed-off run's
 * scenario otherwise. In a Tauri context callers must branch on `isTauri()`
 * first — this module never runs production paths.
 */
export function getSimBackend(): MockBackend {
  if (singleton) return singleton;
  const runId = detectSimRunId();
  const scenario = runId ? (readSimScenario(runId) ?? defaultScenario()) : defaultScenario();
  const title = runId ? `scenario:${runId}` : 'default-mock';
  const backend = new MockBackend(title, scenario, runId ?? 'dev');
  singleton = backend;
  window.__SIM__ = {
    runId: backend.runId,
    scenario,
    backend,
    settings: new LocalStorageSettingsBackend(backend.runId, backend.corruptSettingsEnabled),
    speed: backend.speedFactor,
  };
  window.__SIM_PREP__ = (id, scn) => {
    try {
      localStorage.setItem(simSessionKey(id), JSON.stringify(scn));
    } catch {
      // best-effort handoff; the journey will surface a harness error instead
    }
  };
  return backend;
}

export function getSimHandle(): SimHandle | null {
  return typeof window !== 'undefined' && window.__SIM__ ? window.__SIM__ : null;
}
