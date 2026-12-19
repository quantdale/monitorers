import React, { act } from 'react';
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { createRoot, type Root } from 'react-dom/client';
import { listen } from '@tauri-apps/api/event';
import { invoke } from '@tauri-apps/api/core';
import type { HistoryPayload, MetricsSnapshot } from '../types/metrics';
import { getSimBackend } from '../sim/mockBackend';

// Fakes the Tauri event/invoke surface so the hook's real "metrics-update" /
// "collector-error" listener wiring can be exercised end-to-end, the same way
// it would run against a live backend — without a real Tauri runtime.
const listeners = new Map<string, (event: { payload: unknown }) => void>();
let deferredHistory = false;
let retryInvocations = 0;
let retryResult: string | null = null;
// get_collector_status bootstrap controls (null = reject, 'defer' = park).
type StatusAnswer = { status: CollectorStatus } | { error: Error } | 'defer' | 'unset';
let collectorStatusAnswer: StatusAnswer = 'unset';
let collectorStatusRequests: Array<{ resolve: (s: CollectorStatus) => void; reject: (e: Error) => void }> = [];
let collectorStatusInvokeCount = 0;
let monitoringPausedAnswer = false;
let windowVisibleAnswer = true;
const historyRequests: Array<{ resolve: (payload: HistoryPayload) => void; reject: (error: Error) => void }> = [];

vi.mock('@tauri-apps/api/event', () => ({
  listen: vi.fn((eventName: string, cb: (event: { payload: unknown }) => void) => {
    listeners.set(eventName, cb);
    return Promise.resolve(() => {
      if (listeners.get(eventName) === cb) listeners.delete(eventName);
    });
  }),
}));

function emptyHistoryPayload(): HistoryPayload {
  return {
    schema_version: EXPECTED_SCHEMA_VERSION,
    timestamps: [],
    cpu: [],
    cpu_name: 'CPU',
    cpu_temp_c: null,
    mem: [],
    disks: [],
    net_recv: [],
    net_sent: [],
    gpus: [],
    degraded_sensors: [],
    unavailable_sensors: [],
    self_cpu_pct: null,
    self_ram_mb: null,
    self_webview_cpu_pct: null,
    self_webview_ram_mb: null,
  };
}

let historyInvokeError: Error | null = null;
let historySchemaVersion: number | null = null;

vi.mock('@tauri-apps/api/core', () => ({
  invoke: vi.fn((command: string, args?: { paused?: boolean }) => {
    if (command === 'retry_collection') {
      retryInvocations += 1;
      if (retryResult !== null) return Promise.resolve(retryResult);
      return Promise.resolve('failed');
    }
    if (command === 'get_monitoring_paused') {
      return Promise.resolve(monitoringPausedAnswer);
    }
    if (command === 'get_window_visible') return Promise.resolve(windowVisibleAnswer);
    if (command === 'set_monitoring_paused') {
      monitoringPausedAnswer = Boolean(args?.paused);
      return Promise.resolve(monitoringPausedAnswer);
    }
    if (command === 'get_collector_status') {
      collectorStatusInvokeCount += 1;
      if (collectorStatusAnswer === 'unset') {
        return Promise.reject(new Error('collector status not configured by test'));
      }
      if (collectorStatusAnswer === 'defer') {
        return new Promise<CollectorStatus>((resolve, reject) =>
          collectorStatusRequests.push({ resolve, reject })
        );
      }
      if ('error' in collectorStatusAnswer) return Promise.reject(collectorStatusAnswer.error);
      return Promise.resolve(collectorStatusAnswer.status);
    }
    if (deferredHistory) {
      return new Promise<HistoryPayload>((resolve, reject) => historyRequests.push({ resolve, reject }));
    }
    if (historyInvokeError) return Promise.reject(historyInvokeError);
    const payload = emptyHistoryPayload();
    if (historySchemaVersion !== null) payload.schema_version = historySchemaVersion;
    return Promise.resolve(payload);
  }),
}));

import {
  EXPECTED_SCHEMA_VERSION,
  useMetrics,
  type SlicedHistory,
} from './useMetrics';
import type { CollectorStatus } from '../types/metrics';

/**
 * Simulated backend clock. Monotonically increasing across the whole suite so
 * every emitted snapshot advances the history ring exactly as the real
 * backend's monotonic projection does.
 */
let nextBackendTimestamp = 1_700_000_000_000;
function advanceBackendClock(ms = 250): number {
  nextBackendTimestamp += ms;
  return nextBackendTimestamp;
}

function baseSnapshot(onTick: boolean): MetricsSnapshot {
  return {
    schema_version: EXPECTED_SCHEMA_VERSION,
    on_tick: onTick,
    timestamp_ms: advanceBackendClock(),
    cpu: 42,
    cpu_name: 'CPU',
    cpu_temp_c: 50,
    mem: 60,
    mem_used_gb: 8,
    mem_total_gb: 16,
    disks: [],
    net_recv_kib_s: 0,
    net_sent_kib_s: 0,
    gpus: [],
    degraded_sensors: [],
    unavailable_sensors: [],
    self_cpu_pct: null,
    self_ram_mb: null,
    self_webview_cpu_pct: null,
    self_webview_ram_mb: null,
  };
}

function emit(eventName: string, payload: unknown) {
  const cb = listeners.get(eventName);
  if (!cb) throw new Error(`no listener registered for ${eventName}`);
  cb({ payload });
}

function status(state: CollectorStatus['state'], overrides: Partial<CollectorStatus> = {}): CollectorStatus {
  return {
    schema_version: 1,
    state,
    generation: 1,
    attempt: 0,
    max_attempts: 3,
    reason: null,
    timestamp_ms: Date.now(),
    ...overrides,
  };
}

interface RenderResult {
  result: () => SlicedHistory;
  historyLoadError: () => string | null;
  lifecycle: () => CollectorStatus | null;
  paused: () => boolean;
  setPaused: (paused: boolean) => Promise<boolean>;
  retryMetrics: () => Promise<CollectorStatus['state'] | null>;
  reloadConnection: () => void;
  connectionPending: () => boolean;
  unmount: () => void;
  rerender: (windowSecs: number, enabled?: boolean) => void;
}

function renderUseMetrics(windowSecs: number, strictMode = false, enabled = true): RenderResult {
  let hookValue: ReturnType<typeof useMetrics> | undefined;
  const container = document.createElement('div');
  let root: Root;

  function TestComponent({ w, en }: { w: number; en: boolean }) {
    hookValue = useMetrics(w, en);
    return null;
  }

  act(() => {
    root = createRoot(container);
    const component = React.createElement(TestComponent, { w: windowSecs, en: enabled });
    root.render(strictMode ? React.createElement(React.StrictMode, null, component) : component);
  });

  return {
    result: () => {
      if (!hookValue?.metrics) throw new Error('metrics not loaded yet');
      return hookValue.metrics;
    },
    historyLoadError: () => hookValue?.historyLoadError ?? null,
    lifecycle: () => hookValue?.lifecycle ?? null,
    paused: () => hookValue?.paused ?? false,
    setPaused: (next: boolean) => (hookValue ? hookValue.setPaused(next) : Promise.resolve(false)),
    retryMetrics: () => (hookValue ? hookValue.retryMetrics() : Promise.resolve(null)),
    reloadConnection: () => hookValue?.reloadConnection(),
    connectionPending: () => hookValue?.connectionPending ?? false,
    unmount: () => act(() => root.unmount()),
    rerender: (w: number, en = true) => act(() => root.render(React.createElement(TestComponent, { w, en }))),
  };
}

/** Resets every harness knob so a test starts from a pristine IPC mock. */
function freshIpcMock(): void {
  vi.mocked(listen).mockClear();
  (window as unknown as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__ = {};
  listeners.clear();
  historyInvokeError = null;
  historySchemaVersion = null;
  deferredHistory = false;
  retryInvocations = 0;
  retryResult = null;
  historyRequests.length = 0;
  collectorStatusAnswer = 'unset';
  collectorStatusRequests = [];
  collectorStatusInvokeCount = 0;
  monitoringPausedAnswer = false;
  windowVisibleAnswer = true;
}

describe('useMetrics (Tauri event wiring)', () => {
  beforeEach(freshIpcMock);

  it('keeps a newly discovered GPU unavailable until its first valid utilization', async () => {
    const hook = renderUseMetrics(60);
    try {
      await act(async () => { await Promise.resolve(); });
      act(() => emit('metrics-update', {
        ...baseSnapshot(true),
        gpus: [{ key: 'new-gpu', name: 'GPU', vendor: 'unknown', util: null }],
      }));
      expect(hook.result().gpus[0].values).toEqual([null]);
      expect(Number.isNaN(hook.result().gpus[0].latest)).toBe(true);
      act(() => emit('metrics-update', {
        ...baseSnapshot(false),
        gpus: [{ key: 'new-gpu', name: 'GPU', vendor: 'unknown', util: 0 }],
      }));
      expect(hook.result().gpus[0].latest).toBe(0);
    } finally {
      hook.unmount();
    }
  });

  it('waits for initial listener registration before reading the history ring', async () => {
    let attach: (() => void) | undefined;
    vi.mocked(listen).mockImplementationOnce((_name, callback) => new Promise((resolve) => {
      attach = () => {
        listeners.set('metrics-update', callback as (event: { payload: unknown }) => void);
        resolve(() => listeners.delete('metrics-update'));
      };
    }));
    const invokeMock = vi.mocked(invoke);
    invokeMock.mockClear();
    const hook = renderUseMetrics(60);
    try {
      await act(async () => { await Promise.resolve(); });
      expect(invokeMock.mock.calls.filter(([command]) => command === 'get_history')).toHaveLength(0);
      await act(async () => { attach?.(); });
      expect(invokeMock.mock.calls.filter(([command]) => command === 'get_history')).toHaveLength(1);
      expect(hook.connectionPending()).toBe(false);
    } finally {
      hook.unmount();
    }
  });

  afterEach(() => {
    delete (window as unknown as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__;
  });

  // --- 4.3: get_history rejection surfaces historyLoadError (ERR-006) ---

  it('sets historyLoadError instead of only warning when get_history rejects', async () => {
    historyInvokeError = new Error('IPC channel closed');
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {});

    const { historyLoadError, unmount } = renderUseMetrics(60);
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });

    expect(historyLoadError()).toBe('IPC channel closed');
    expect(warnSpy).toHaveBeenCalled();

    warnSpy.mockRestore();
    unmount();
  });

  // --- METRICS-001: a failed initial get_history is recovered by live events ---

  it('seeds charts from the first on_tick snapshot after get_history failed, and clears the error', async () => {
    historyInvokeError = new Error('IPC channel closed');
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {});

    const { result, historyLoadError, unmount } = renderUseMetrics(60);
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });

    expect(historyLoadError()).toBe('IPC channel closed');
    expect(() => result()).toThrow('metrics not loaded yet'); // still null

    // A live snapshot with on_tick lands: the error is moot, history seeds.
    act(() => {
      emit('metrics-update', {
        ...baseSnapshot(true),
        disks: [{ key: 'C:', active: 12, read_mb_s: 1, write_mb_s: 2, avg_response_ms: 3 }],
        gpus: [{ key: 'gpu-a', name: 'GeForce RTX 4050', vendor: 'nvidia', util: 33, temp_c: 55 }],
      });
    });

    expect(historyLoadError()).toBeNull();
    expect(result().cpu).toEqual([42]);
    expect(result().disks).toHaveLength(1);
    expect(result().disks[0].key).toBe('C:');
    expect(result().gpus).toHaveLength(1);
    expect(result().gpus[0].latest).toBe(33);

    // Subsequent on_tick snapshots keep appending normally.
    act(() => {
      emit('metrics-update', baseSnapshot(true));
    });
    expect(result().cpu).toEqual([42, 42]);

    warnSpy.mockRestore();
    unmount();
  });

  it('does not seed history from non-on_tick snapshots when get_history failed', async () => {
    historyInvokeError = new Error('IPC channel closed');
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {});

    const { result, historyLoadError, unmount } = renderUseMetrics(60);
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });

    act(() => {
      emit('metrics-update', baseSnapshot(false));
    });

    // A non-on_tick event proves liveness, but does not prove that the failed
    // history request for the selected window recovered.
    expect(historyLoadError()).toBe('IPC channel closed');
    expect(() => result()).toThrow('metrics not loaded yet');

    act(() => {
      emit('metrics-update', baseSnapshot(true));
    });
    expect(result().cpu).toEqual([42]); // exactly one point: the non-on_tick event seeded nothing

    warnSpy.mockRestore();
    unmount();
  });

  // --- 5.2 (updated for supervision): collectorError survives unrelated live
  // events and clears only on actual recovery proof (a healthy status) ---

  it('collectorError stays set across metrics-update events and clears on recovering, starting, and healthy statuses', async () => {
    const { result, unmount } = renderUseMetrics(60);
    await act(async () => {
      await Promise.resolve();
    });

    expect(result().collectorError).toBeNull();

    act(() => {
      emit('collector-error', 'metrics collection stopped — restart the app');
    });
    expect(result().collectorError).toBe('metrics collection stopped — restart the app');

    // Further live snapshots and terminal failed status must not clear it.
    act(() => {
      emit('metrics-update', baseSnapshot(true));
      emit('metrics-update', baseSnapshot(false));
      emit('collector-status', status('failed', { generation: 1, attempt: 3, reason: 'exhausted' }));
    });
    expect(result().collectorError).toBe('metrics collection stopped — restart the app');

    // Recovering clears stale error so the UI transitions cleanly to recovery.
    act(() => {
      emit('collector-status', status('recovering', { generation: 2, attempt: 1, reason: 'tick panicked' }));
    });
    expect(result().collectorError).toBeNull();
    expect(result().collectorState).toBe('recovering');

    // Starting also clears any lingering collectorError.
    act(() => {
      emit('collector-error', 'transient startup warning');
    });
    expect(result().collectorError).toBe('transient startup warning');
    act(() => {
      emit('collector-status', status('starting', { generation: 3 }));
    });
    expect(result().collectorError).toBeNull();
    expect(result().collectorState).toBe('starting');

    // Healthy status clears collectorError as well.
    act(() => {
      emit('collector-error', 'stale error');
      emit('collector-status', status('healthy', { generation: 3 }));
    });
    expect(result().collectorError).toBeNull();
    expect(result().collectorState).toBe('healthy');

    unmount();
  });

  // --- supervised lifecycle transitions ---

  it('tracks healthy → recovering → healthy with last-known metrics retained', async () => {
    const { result, lifecycle, unmount } = renderUseMetrics(60);
    await act(async () => { await Promise.resolve(); });

    act(() => emit('collector-status', status('starting', { generation: 1 })));
    act(() => emit('collector-status', status('healthy', { generation: 1 })));
    expect(lifecycle()?.state).toBe('healthy');

    act(() => emit('metrics-update', baseSnapshot(true)));
    const beforeFailure = result().cpu.length;

    act(() => emit('collector-status', status('recovering', { generation: 2, attempt: 1, reason: 'synthetic panic' })));
    expect(lifecycle()?.attempt).toBe(1);
    expect(lifecycle()?.reason).toBe('synthetic panic');
    expect(result().collectorState).toBe('recovering');
    // Last-known history is untouched during recovery (no zeros, no blanks).
    expect(result().cpu.length).toBe(beforeFailure);
    expect(result().cpu.every((v) => v === 42)).toBe(true);

    // Replacement session becomes healthy; metrics resume appending.
    act(() => emit('collector-status', status('healthy', { generation: 2 })));
    expect(result().collectorState).toBe('healthy');
    act(() => emit('metrics-update', baseSnapshot(true)));
    expect(result().cpu.length).toBe(beforeFailure + 1);

    unmount();
  });

  it('tracks healthy → recovering → failed and exposes the failure reason', async () => {
    const { result, lifecycle, unmount } = renderUseMetrics(60);
    await act(async () => { await Promise.resolve(); });

    act(() => emit('collector-status', status('recovering', { generation: 2, attempt: 1, reason: 'crash one' })));
    act(() => emit('collector-status', status('failed', { generation: 4, attempt: 4, reason: 'budget exhausted' })));
    expect(lifecycle()?.state).toBe('failed');
    expect(lifecycle()?.reason).toBe('budget exhausted');
    expect(result().collectorState).toBe('failed');
    unmount();
  });

  it('manual retry invokes retry_collection once and reports the backend answer', async () => {
    const { retryMetrics, lifecycle, unmount } = renderUseMetrics(60);
    await act(async () => { await Promise.resolve(); });

    act(() => emit('collector-status', status('failed', { generation: 4, attempt: 4, reason: 'exhausted' })));
    let answered: string | null = null;
    await act(async () => {
      retryResult = 'failed';
      answered = await retryMetrics();
    });
    expect(retryInvocations).toBe(1);
    expect(answered).toBe('failed');

    // Backend accepted the retry and transitioned.
    await act(async () => {
      retryResult = 'starting';
      answered = await retryMetrics();
    });
    expect(retryInvocations).toBe(2);
    expect(answered).toBe('starting');

    act(() => emit('collector-status', status('starting', { generation: 5, attempt: 0 })));
    act(() => emit('collector-status', status('healthy', { generation: 5 })));
    expect(lifecycle()?.state).toBe('healthy');
    unmount();
  });

  it('rejects an incompatible lifecycle payload without mutating lifecycle state and recovers on a valid one', async () => {
    const errorSpy = vi.spyOn(console, 'error').mockImplementation(() => {});
    const { lifecycle, historyLoadError, unmount } = renderUseMetrics(60);
    await act(async () => { await Promise.resolve(); });

    act(() => emit('collector-status', status('healthy')));
    expect(lifecycle()?.state).toBe('healthy');

    act(() => emit('collector-status', { ...status('recovering'), schema_version: 99 }));
    // Fail closed: state unchanged, actionable mismatch surfaced.
    expect(lifecycle()?.state).toBe('healthy');
    expect(historyLoadError()).toMatch(/lifecycle schema mismatch/i);
    expect(errorSpy).toHaveBeenCalled();

    // The listener remains attached: a compatible payload recovers cleanly.
    act(() => emit('collector-status', status('recovering', { generation: 2, attempt: 1, reason: 'ok again' })));
    expect(lifecycle()?.state).toBe('recovering');
    expect(historyLoadError()).toBeNull();

    errorSpy.mockRestore();
    unmount();
  });

  it('history appends exactly once per full tick across a collector generation change', async () => {
    const { result, unmount } = renderUseMetrics(3600);
    await act(async () => { await Promise.resolve(); });

    act(() => emit('metrics-update', baseSnapshot(true)));   // gen1 full tick
    act(() => emit('metrics-update', baseSnapshot(false)));  // gen1 live tick
    expect(result().cpu.length).toBe(1);

    // Generation boundary: old session dies, replacement starts emitting.
    act(() => emit('collector-status', status('recovering', { generation: 2, attempt: 1, reason: 'panic' })));
    act(() => emit('collector-status', status('healthy', { generation: 2 })));
    act(() => emit('metrics-update', baseSnapshot(true)));   // gen2 first full tick
    act(() => emit('metrics-update', baseSnapshot(false)));  // gen2 live tick
    act(() => emit('metrics-update', baseSnapshot(true)));   // gen2 second full tick

    expect(result().cpu.length).toBe(3); // exactly one append per full tick, no duplicates
    expect(result().timestamps).toHaveLength(3);
    const ts = result().timestamps;
    expect(ts.every((t, i) => i === 0 || t >= ts[i - 1])).toBe(true);

    unmount();
  });

  // --- 5.4: history length tracks on_tick count, not event count ---

  it('history array length matches the number of on_tick events, not the total event count', async () => {
    const { result, unmount } = renderUseMetrics(3600);
    await act(async () => {
      await Promise.resolve();
    });

    const initialLen = result().cpu.length; // 0 (mocked empty history payload)
    expect(initialLen).toBe(0);

    // 40 events at the real 250ms cadence (10s), 1/4 of which are full-poll
    // (on_tick) ticks — mirrors is_full_poll_tick's 4-tick cadence in main.rs.
    let onTickCount = 0;
    act(() => {
      for (let tick = 0; tick < 40; tick++) {
        const onTick = tick % 4 === 0;
        if (onTick) onTickCount++;
        emit('metrics-update', baseSnapshot(onTick));
      }
    });

    expect(onTickCount).toBe(10); // 10 seconds of elapsed time
    expect(result().cpu.length).toBe(10); // history grew 1:1 with elapsed seconds
    expect(result().cpu.length).not.toBe(40); // not 1:1 with raw event count

    unmount();
  });

  it('rejects an incompatible history payload before it can seed state', async () => {
    historySchemaVersion = 3;
    const { result, historyLoadError, unmount } = renderUseMetrics(60);
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });

    expect(historyLoadError()).toMatch(/schema mismatch/i);
    expect(() => result()).toThrow('metrics not loaded yet');
    unmount();
  });

  it('rejects an incompatible live snapshot without mutating current state', async () => {
    const { result, historyLoadError, unmount } = renderUseMetrics(60);
    await act(async () => { await Promise.resolve(); });
    act(() => emit('metrics-update', baseSnapshot(true)));
    expect(result().latestCpu).toBe(42);

    act(() => emit('metrics-update', { ...baseSnapshot(true), schema_version: 3, cpu: 99 }));
    expect(result().latestCpu).toBe(42);
    expect(result().cpu).toEqual([42]);
    expect(historyLoadError()).toMatch(/schema mismatch/i);
    unmount();
  });

  it('keeps the newer history request when an older deferred request resolves last', async () => {
    deferredHistory = true;
    const { result, unmount, rerender } = renderUseMetrics(30);
    await act(async () => { await Promise.resolve(); });
    rerender(60);
    expect(historyRequests).toHaveLength(2);
    const newer = { ...emptyHistoryPayload(), timestamps: [2_000], cpu: [20], mem: [20], net_recv: [0], net_sent: [0] };
    const older = { ...emptyHistoryPayload(), timestamps: [1_000], cpu: [10], mem: [10], net_recv: [0], net_sent: [0] };
    await act(async () => { historyRequests[1].resolve(newer); await Promise.resolve(); });
    await act(async () => { historyRequests[0].resolve(older); await Promise.resolve(); });
    expect(result().cpu).toEqual([20]);
    unmount();
  });

  it('does not let compatible history hide an unresolved live-schema failure', async () => {
    const { historyLoadError, rerender, unmount } = renderUseMetrics(60);
    await act(async () => { await Promise.resolve(); });
    act(() => emit('metrics-update', { ...baseSnapshot(true), schema_version: 3 }));
    expect(historyLoadError()).toMatch(/schema mismatch.*MetricsSnapshot/i);
    rerender(300);
    await act(async () => { await Promise.resolve(); });
    expect(historyLoadError()).toMatch(/schema mismatch.*MetricsSnapshot/i);
    act(() => emit('metrics-update', baseSnapshot(true)));
    expect(historyLoadError()).toBeNull();
    unmount();
  });

  it('keeps the metrics object referentially stable across unrelated re-renders', async () => {
    const { result, rerender, unmount } = renderUseMetrics(60);
    await act(async () => {
      await Promise.resolve();
    });
    act(() => emit('metrics-update', baseSnapshot(true)));
    const first = result();

    // A re-render with unchanged inputs must not rebuild the sliced payload…
    rerender(60);
    expect(result()).toBe(first);

    // …but a new on_tick snapshot must produce a fresh object.
    act(() => emit('metrics-update', baseSnapshot(true)));
    expect(result()).not.toBe(first);
    expect(result().cpu).toEqual([42, 42]);

    unmount();
  });

  it('replays a live full-tick received during a deferred refetch instead of rolling back', async () => {
    deferredHistory = true;
    const { result, unmount } = renderUseMetrics(60);
    await act(async () => { await Promise.resolve(); });
    act(() => emit('metrics-update', { ...baseSnapshot(true), cpu: 42 }));
    await act(async () => {
      historyRequests[0].resolve({ ...emptyHistoryPayload(), timestamps: [1_000], cpu: [10], mem: [10], net_recv: [0], net_sent: [0] });
      await Promise.resolve();
    });
    expect(result().cpu.at(-1)).toBe(42);
    unmount();
  });
});

describe('useMetrics in-place connection recovery', () => {
  beforeEach(freshIpcMock);
  afterEach(() => {
    delete (window as unknown as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__;
  });

  async function flush() {
    await act(async () => {
      for (let i = 0; i < 8; i += 1) await Promise.resolve();
    });
  }

  it('uses known history for startup CPU and leaves unknown memory sizes unavailable', async () => {
    deferredHistory = true;
    const hook = renderUseMetrics(60);
    await flush();
    await act(async () => {
      historyRequests[0].resolve({ ...emptyHistoryPayload(), timestamps: [1_000], cpu: [73], mem: [25], net_recv: [0], net_sent: [0] });
    });
    expect(hook.result().latestCpu).toBe(73);
    expect(Number.isNaN(hook.result().mem_used_gb)).toBe(true);
    expect(Number.isNaN(hook.result().mem_total_gb)).toBe(true);
    act(() => emit('metrics-update', { ...baseSnapshot(false), cpu: 0 }));
    expect(hook.result().latestCpu).toBe(0); // a genuine zero is still valid
    expect(hook.result().mem_used_gb).toBe(8);
    hook.unmount();
  });

  it('does not reset live memory sizes to fixture values on a browser history refresh', async () => {
    delete (window as unknown as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__;
    vi.useFakeTimers();
    const hook = renderUseMetrics(60);
    try {
      await flush();
      await act(async () => { await vi.advanceTimersByTimeAsync(1_000); });
      const knownUsed = hook.result().mem_used_gb;
      expect(knownUsed).not.toBe(8);
      hook.rerender(300);
      await flush();
      expect(hook.result().mem_used_gb).toBe(knownUsed);
      expect(hook.result().mem_total_gb).toBe(16);
    } finally {
      hook.unmount();
      getSimBackend().stop();
      vi.useRealTimers();
    }
  });

  it('coalesces retry clicks, retains metrics and replays live events during the selected-window read', async () => {
    const hook = renderUseMetrics(60);
    await flush();
    act(() => emit('metrics-update', { ...baseSnapshot(true), timestamp_ms: 1_000 }));
    historyInvokeError = new Error('history unavailable');
    hook.rerender(300);
    await flush();
    expect(hook.historyLoadError()).toBe('history unavailable');

    historyInvokeError = null;
    deferredHistory = true;
    act(() => {
      hook.reloadConnection();
      hook.reloadConnection();
      hook.reloadConnection();
    });
    expect(hook.result().cpu).toEqual([42]);
    expect(hook.connectionPending()).toBe(true);
    await flush();
    expect(vi.mocked(listen)).toHaveBeenCalledTimes(12);
    expect(historyRequests).toHaveLength(1);
    expect(vi.mocked(invoke)).toHaveBeenLastCalledWith('get_history', { windowSecs: 300 });
    expect(hook.historyLoadError()).toBe('history unavailable');
    act(() => emit('metrics-update', { ...baseSnapshot(true), timestamp_ms: 2_000, cpu: 55 }));
    await act(async () => {
      historyRequests[0].resolve({ ...emptyHistoryPayload(), timestamps: [1_000], cpu: [10], mem: [10], net_recv: [0], net_sent: [0] });
    });
    expect(hook.result().cpu).toEqual([10, 55]);
    expect(hook.connectionPending()).toBe(false);
    expect(hook.historyLoadError()).toBeNull();
    expect(retryInvocations).toBe(0);
    hook.unmount();
  });

  it('retries an initial failure repeatedly and eventually loads without a remount', async () => {
    historyInvokeError = new Error('history offline');
    const hook = renderUseMetrics(600);
    await flush();
    for (let attempt = 0; attempt < 2; attempt += 1) {
      act(hook.reloadConnection);
      await flush();
      expect(hook.historyLoadError()).toBe('history offline');
      expect(hook.connectionPending()).toBe(false);
      expect(() => hook.result()).toThrow('metrics not loaded yet');
    }
    historyInvokeError = null;
    act(hook.reloadConnection);
    await flush();
    expect(hook.result().cpu).toEqual([]);
    expect(hook.historyLoadError()).toBeNull();
    expect(hook.connectionPending()).toBe(false);
    hook.unmount();
  });

  it('reconnects a failed listener and fences callbacks from the disposed connection', async () => {
    vi.mocked(listen).mockRejectedValueOnce(new Error('listener unavailable'));
    collectorStatusAnswer = { status: status('healthy') };
    const hook = renderUseMetrics(60);
    await flush();
    expect(hook.historyLoadError()).toContain('listener unavailable');
    const oldCalls = [...vi.mocked(listen).mock.calls];
    act(hook.reloadConnection);
    await flush();
    expect(hook.historyLoadError()).toBeNull();
    act(() => {
      for (const [event, callback] of oldCalls) {
        const payload = event === 'metrics-update'
          ? { ...baseSnapshot(true), cpu: 99 }
          : event === 'collector-status' ? status('failed') : 'disposed error';
        callback({ event, id: 0, payload });
      }
      emit('metrics-update', baseSnapshot(true));
    });
    expect(hook.result().cpu).toEqual([42]);
    expect(hook.result().collectorError).toBeNull();
    expect(hook.lifecycle()?.state).toBe('healthy');
    hook.unmount();
    expect(listeners.size).toBe(6); // removal is asynchronous
    await flush();
    expect(listeners.size).toBe(0);
  });

  it('waits for reconnect registration before refetch and ignores an obsolete history response', async () => {
    deferredHistory = true;
    const hook = renderUseMetrics(30);
    await flush();
    expect(historyRequests).toHaveLength(1);
    let attach: (() => void) | undefined;
    vi.mocked(listen).mockImplementationOnce((event, callback) => {
      listeners.set(event, ({ payload }) => callback({ event, id: 0, payload }));
      return new Promise((resolve) => {
        attach = () => resolve(() => { listeners.delete(event); });
      });
    });
    act(hook.reloadConnection);
    await flush();
    expect(historyRequests).toHaveLength(1);
    expect(hook.connectionPending()).toBe(true);
    await act(async () => { historyRequests[0].reject(new Error('obsolete request')); });
    expect(hook.historyLoadError()).toBeNull();
    expect(hook.connectionPending()).toBe(true);
    act(() => attach?.());
    await flush();
    expect(historyRequests).toHaveLength(2);
    await act(async () => { historyRequests[1].resolve(emptyHistoryPayload()); });
    expect(hook.connectionPending()).toBe(false);
    expect(hook.historyLoadError()).toBeNull();
    hook.unmount();
    await flush();
    expect(listeners.size).toBe(0);
  });

  it('bounds an unanswered history read, rejects its late result and permits a fresh retry', async () => {
    vi.useFakeTimers();
    deferredHistory = true;
    const hook = renderUseMetrics(60);
    try {
      await flush();
      await act(async () => { await vi.advanceTimersByTimeAsync(10_000); });
      expect(hook.historyLoadError()).toContain('history request timed out');
      expect(hook.connectionPending()).toBe(false);
      await act(async () => { historyRequests[0].resolve(emptyHistoryPayload()); });
      expect(() => hook.result()).toThrow('metrics not loaded yet');
      expect(hook.historyLoadError()).toContain('timed out');
      deferredHistory = false;
      act(hook.reloadConnection);
      await flush();
      expect(hook.historyLoadError()).toBeNull();
      expect(hook.connectionPending()).toBe(false);
    } finally {
      hook.unmount();
      await flush();
      expect(vi.getTimerCount()).toBe(0);
      vi.useRealTimers();
    }
  });

  it('bounds unanswered registration and cleans up a late listener after retry', async () => {
    vi.useFakeTimers();
    let finishRegistration: ((dispose: () => void) => void) | undefined;
    vi.mocked(listen).mockImplementationOnce(() => new Promise((resolve) => { finishRegistration = resolve; }));
    const hook = renderUseMetrics(60);
    try {
      await flush();
      await act(async () => { await vi.advanceTimersByTimeAsync(10_000); });
      expect(hook.historyLoadError()).toContain('subscription timed out');
      expect(hook.connectionPending()).toBe(false);
      act(hook.reloadConnection);
      await flush();
      expect(hook.historyLoadError()).toBeNull();
      const disposeLate = vi.fn();
      await act(async () => { finishRegistration?.(disposeLate); });
      expect(disposeLate).toHaveBeenCalledOnce();
      act(() => emit('metrics-update', baseSnapshot(true)));
      expect(hook.result().cpu).toEqual([42]);
    } finally {
      hook.unmount();
      await flush();
      expect(vi.getTimerCount()).toBe(0);
      vi.useRealTimers();
    }
  });

  it('cancels request deadlines on unmount even if IPC never answers', async () => {
    vi.useFakeTimers();
    deferredHistory = true;
    vi.mocked(listen).mockImplementationOnce(() => new Promise(() => {}));
    const hook = renderUseMetrics(60);
    await flush();
    // History is fenced behind registration, so only its deadline exists.
    expect(vi.getTimerCount()).toBe(1);
    hook.unmount();
    expect(vi.getTimerCount()).toBe(0);
    vi.useRealTimers();
  });
});

// --- Lifecycle bootstrap (get_collector_status on mount/reload) ---
//
// Regression coverage for the P1 finding: the Tauri branch used to install
// listeners without ever fetching the CURRENT managed status, so a webview
// that mounted/reloaded while supervision was already `failed` showed nothing
// until the next transition event.

describe('useMetrics lifecycle bootstrap', () => {
  beforeEach(freshIpcMock);

  afterEach(() => {
    delete (window as unknown as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__;
  });

  /** Drain the microtask queue enough times for listen→invoke→apply chains. */
  async function flush(times = 6): Promise<void> {
    await act(async () => {
      for (let i = 0; i < times; i += 1) await Promise.resolve();
    });
  }

  it('ignores disposed StrictMode listeners while their asynchronous removal is pending', async () => {
    collectorStatusAnswer = { status: status('healthy') };
    const { result, lifecycle, unmount } = renderUseMetrics(60, true);
    await flush();
    const old = (name: string) => vi.mocked(listen).mock.calls.find(([event]) => event === name)![1];
    act(() => {
      emit('metrics-update', { ...baseSnapshot(true), cpu: 42 });
      emit('collector-status', status('healthy', { generation: 9 }));
      old('metrics-update')({ event: 'metrics-update', id: 0, payload: { ...baseSnapshot(true), cpu: 99 } });
      old('collector-status')({ event: 'collector-status', id: 0, payload: status('failed', { generation: 1 }) });
      old('collector-error')({ event: 'collector-error', id: 0, payload: 'disposed session error' });
    });
    expect(result().latestCpu).toBe(42);
    expect(result().cpu).toEqual([42]);
    expect(lifecycle()?.generation).toBe(9);
    expect(result().collectorError).toBeNull();
    unmount();
  });

  it('never invents a local timestamp when both initial history and payload time are unavailable', async () => {
    deferredHistory = true;
    const { result, unmount } = renderUseMetrics(60);
    await flush();
    act(() => emit('metrics-update', { ...baseSnapshot(true), timestamp_ms: undefined }));
    expect(result().timestamps).toEqual([0]);
    unmount();
  });

  it('uses the newest known live time when a missing full-tick timestamp follows a scalar tick', async () => {
    const { result, unmount } = renderUseMetrics(60);
    await flush();
    act(() => {
      emit('metrics-update', { ...baseSnapshot(true), timestamp_ms: 1_000 });
      emit('metrics-update', { ...baseSnapshot(false), timestamp_ms: 1_250 });
      emit('metrics-update', { ...baseSnapshot(true), timestamp_ms: undefined });
    });
    expect(result().timestamps).toEqual([1_000, 1_250]);
    unmount();
  });

  it('surfaces a failed live subscription even when history and other listeners succeed', async () => {
    vi.mocked(listen).mockRejectedValueOnce(new Error('metrics subscription unavailable'));
    collectorStatusAnswer = { status: status('healthy') };
    const { historyLoadError, result, unmount } = renderUseMetrics(60);
    await flush();
    expect(result().cpu).toEqual([]);
    expect(historyLoadError()).toContain('metrics subscription unavailable');
    act(() => emit('collector-status', status('healthy', { generation: 2 })));
    expect(historyLoadError()).toContain('metrics subscription unavailable');
    unmount();
  });

  it('bootstraps a healthy-before-mount supervisor without any event', async () => {
    collectorStatusAnswer = { status: status('healthy', { generation: 7 }) };
    const { lifecycle, unmount } = renderUseMetrics(60);
    await flush();
    expect(collectorStatusInvokeCount).toBe(1);
    expect(lifecycle()?.state).toBe('healthy');
    expect(lifecycle()?.generation).toBe(7);
    unmount();
  });

  it('bootstraps failed-before-mount so the Retry UX is available immediately', async () => {
    collectorStatusAnswer = {
      status: status('failed', { generation: 4, attempt: 4, reason: 'budget exhausted' }),
    };
    const { lifecycle, result, unmount } = renderUseMetrics(60);
    await flush();
    expect(lifecycle()?.state).toBe('failed');
    expect(lifecycle()?.reason).toBe('budget exhausted');
    expect(result().collectorState).toBe('failed');
    unmount();
  });

  it('bootstraps recovering-before-mount with attempt metadata intact', async () => {
    collectorStatusAnswer = {
      status: status('recovering', { generation: 2, attempt: 2, reason: 'tick panicked' }),
    };
    const { lifecycle, result, unmount } = renderUseMetrics(60);
    await flush();
    expect(lifecycle()?.state).toBe('recovering');
    expect(result().collectorState).toBe('recovering');
    unmount();
  });

  it('an event applied during bootstrap wins over the older fetched status', async () => {
    collectorStatusAnswer = 'defer';
    const { lifecycle, unmount } = renderUseMetrics(60);
    await flush();

    // A live transition lands while the fetch is still in flight.
    act(() => emit('collector-status', status('healthy', { generation: 9 })));
    expect(lifecycle()?.generation).toBe(9);

    // The slower fetch resolves with an OLDER managed snapshot — it must be
    // discarded, not overwrite the newer observed state.
    await act(async () => {
      collectorStatusRequests[0].resolve(status('starting', { generation: 8 }));
      await Promise.resolve();
    });
    expect(lifecycle()?.state).toBe('healthy');
    expect(lifecycle()?.generation).toBe(9);
    unmount();
  });

  it('applies the fetched status when no event raced the bootstrap', async () => {
    collectorStatusAnswer = 'defer';
    const { lifecycle, unmount } = renderUseMetrics(60);
    await flush();
    expect(lifecycle()).toBeNull(); // nothing applied yet
    await act(async () => {
      collectorStatusRequests[0].resolve(status('healthy', { generation: 3 }));
      await Promise.resolve();
    });
    expect(lifecycle()?.state).toBe('healthy');
    expect(lifecycle()?.generation).toBe(3);
    unmount();
  });

  it('a malformed bootstrapped lifecycle payload fails visibly and recovers on a valid event', async () => {
    const errorSpy = vi.spyOn(console, 'error').mockImplementation(() => {});
    collectorStatusAnswer = {
      status: { ...status('failed'), schema_version: 99 },
    };
    const { lifecycle, historyLoadError, unmount } = renderUseMetrics(60);
    await flush();

    // Fail closed: no lifecycle state, actionable mismatch surfaced.
    expect(lifecycle()).toBeNull();
    expect(historyLoadError()).toMatch(/lifecycle schema mismatch/i);

    // Later valid recovery through the still-attached listener.
    act(() => emit('collector-status', status('recovering', { generation: 5 })));
    expect(lifecycle()?.state).toBe('recovering');
    expect(historyLoadError()).toBeNull();

    errorSpy.mockRestore();
    unmount();
  });

  it('unmount during bootstrap never applies the late response', async () => {
    collectorStatusAnswer = 'defer';
    const { lifecycle, unmount } = renderUseMetrics(60);
    await flush();
    unmount();
    await flush(2);
    expect(listeners.size).toBe(0); // all listeners detached
    await act(async () => {
      collectorStatusRequests[0].resolve(status('failed', { generation: 4 }));
      await Promise.resolve();
    });
    // No crash, no state resurrection — the harness cannot observe stale
    // updates because the hook instance is gone; assert via listener teardown.
    expect(lifecycle()).toBeNull();
  });

  it('remount after failure re-bootstraps the current failed status', async () => {
    collectorStatusAnswer = {
      status: status('failed', { generation: 4, attempt: 4, reason: 'exhausted' }),
    };
    const first = renderUseMetrics(60);
    await flush();
    expect(first.lifecycle()?.state).toBe('failed');
    first.unmount();

    collectorStatusInvokeCount = 0;
    const second = renderUseMetrics(60);
    await flush();
    expect(collectorStatusInvokeCount).toBe(1); // fresh bootstrap per mount
    expect(second.lifecycle()?.state).toBe('failed');
    second.unmount();
  });

  it('a rejected bootstrap fetch degrades gracefully and events keep working', async () => {
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {});
    collectorStatusAnswer = { error: new Error('IPC channel closed') };
    const { lifecycle, unmount } = renderUseMetrics(60);
    await flush();
    expect(lifecycle()).toBeNull(); // no bogus state invented
    expect(warnSpy).toHaveBeenCalled();

    // The listener remains authoritative.
    act(() => emit('collector-status', status('healthy', { generation: 2 })));
    expect(lifecycle()?.state).toBe('healthy');

    warnSpy.mockRestore();
    unmount();
  });
});

describe('useMetrics M3 render diet, pause/resume & visibility suspension', () => {
  beforeEach(freshIpcMock);

  afterEach(() => {
    vi.restoreAllMocks();
    delete (window as unknown as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__;
  });

  async function flush(times = 6): Promise<void> {
    await act(async () => {
      for (let i = 0; i < times; i += 1) await Promise.resolve();
    });
  }

  it('gates only get_history on enabled while still registering listeners and bootstrapping status', async () => {
    collectorStatusAnswer = { status: status('healthy') };
    const invokeMock = vi.mocked(invoke);
    invokeMock.mockClear();

    const hook = renderUseMetrics(300, false, false);
    await flush();

    expect(listeners.has('metrics-update')).toBe(true);
    expect(listeners.has('monitoring-paused')).toBe(true);
    expect(listeners.has('window-restored')).toBe(true);
    expect(hook.lifecycle()?.state).toBe('healthy');
    expect(invokeMock.mock.calls.filter(([cmd]) => cmd === 'get_history')).toHaveLength(0);

    hook.rerender(300, true);
    await flush();
    expect(invokeMock.mock.calls.filter(([cmd]) => cmd === 'get_history')).toEqual([
      ['get_history', { windowSecs: 300 }],
    ]);
    hook.unmount();
  });

  it('propagates schema v9 degraded_sensors, unavailable_sensors, and self-overhead fields', async () => {
    const hook = renderUseMetrics(60);
    await flush();
    act(() => {
      emit('metrics-update', {
        ...baseSnapshot(true),
        degraded_sensors: ['gpu_pdh', 'nvml'],
        unavailable_sensors: ['cpu_temp', 'nvidia_standby'],
        self_cpu_pct: 0.4,
        self_ram_mb: 48.2,
        self_webview_cpu_pct: 0.15,
        self_webview_ram_mb: 32.0,
      });
    });
    expect(hook.result().degradedSensors).toEqual(['gpu_pdh', 'nvml']);
    expect(hook.result().unavailableSensors).toEqual(['cpu_temp', 'nvidia_standby']);
    expect(hook.result().selfCpuPct).toBe(0.4);
    expect(hook.result().selfRamMb).toBe(48.2);
    expect(hook.result().selfWebviewCpuPct).toBe(0.15);
    expect(hook.result().selfWebviewRamMb).toBe(32.0);
    hook.unmount();
  });

  it('keeps parent render count zero on off-tick 250ms updates when subscribeScalars is false while updating LiveScalarStore', async () => {
    let parentRenders = 0;
    let latestStore: ReturnType<typeof useMetrics>['scalarStore'];
    const container = document.createElement('div');
    let root: Root;

    function ParentComponent() {
      parentRenders += 1;
      const res = useMetrics(60, true, false);
      latestStore = res.scalarStore;
      return null;
    }

    act(() => {
      root = createRoot(container);
      root.render(React.createElement(ParentComponent));
    });
    try {
      await flush();
      await flush();
      act(() => emit('metrics-update', { ...baseSnapshot(true), cpu: 15, unavailable_sensors: ['cpu_temp'] }));
      const rendersAfterFirstTick = parentRenders;
      const firstStatus = latestStore!.getStatusScalars();

      // Off-tick 250ms updates must NOT re-render the parent component, while
      // updating scalarStore and keeping array references stable when unchanged.
      act(() => {
        emit('metrics-update', { ...baseSnapshot(false), cpu: 77, mem_used_gb: 9, unavailable_sensors: ['cpu_temp'] });
        emit('metrics-update', { ...baseSnapshot(false), cpu: 88, mem_used_gb: 10, unavailable_sensors: ['cpu_temp'] });
      });
      expect(parentRenders).toBe(rendersAfterFirstTick);
      expect(latestStore!.getLatestCpu()).toBe(88);
      expect(latestStore!.getMemGb()).toEqual({ used: 10, total: 16 });
      expect(latestStore!.getStatusScalars().unavailableSensors).toBe(firstStatus.unavailableSensors);
    } finally {
      act(() => root.unmount());
    }
  });

  it('bails out setMemGb when mem_used_gb and mem_total_gb are unchanged on identical scalar ticks', async () => {
    const hook = renderUseMetrics(60);
    await flush();
    act(() => emit('metrics-update', baseSnapshot(true)));
    const first = hook.result();

    act(() => emit('metrics-update', baseSnapshot(false)));
    expect(hook.result()).toBe(first);
    hook.unmount();
  });

  it('freezes chart/card updates while paused and re-hydrates on resume', async () => {
    deferredHistory = true;
    const invokeMock = vi.mocked(invoke);
    const hook = renderUseMetrics(60);
    await flush();
    await act(async () => {
      historyRequests[0].resolve({
        ...emptyHistoryPayload(),
        timestamps: [1_000],
        cpu: [15],
        mem: [40],
        net_recv: [1],
        net_sent: [1],
      });
      await Promise.resolve();
    });

    await act(async () => {
      await hook.setPaused(true);
    });
    expect(hook.paused()).toBe(true);
    expect(invokeMock).toHaveBeenCalledWith('set_monitoring_paused', { paused: true });

    // Incoming snapshot while paused must not mutate React state.
    act(() => emit('metrics-update', { ...baseSnapshot(true), cpu: 99 }));
    expect(hook.result().cpu).toEqual([15]);
    expect(hook.result().latestCpu).toBe(15);

    // Resuming triggers get_history re-hydration.
    const countBeforeResume = historyRequests.length;
    await act(async () => {
      await hook.setPaused(false);
    });
    expect(hook.paused()).toBe(false);
    expect(historyRequests.length).toBe(countBeforeResume + 1);
    await act(async () => {
      historyRequests[historyRequests.length - 1].resolve({
        ...emptyHistoryPayload(),
        timestamps: [1_000, 2_000],
        cpu: [15, 22],
        mem: [40, 42],
        net_recv: [1, 2],
        net_sent: [1, 2],
      });
      await Promise.resolve();
    });
    expect(hook.result().cpu).toEqual([15, 22]);
    expect(hook.result().latestCpu).toBe(22);
    hook.unmount();
  });

  it('suspends tray rendering even when WebView2 reports visible, then catches up once on restore', async () => {
    vi.spyOn(document, 'visibilityState', 'get').mockReturnValue('visible');
    const hook = renderUseMetrics(60);
    await flush();
    const historyReads = () => vi.mocked(invoke).mock.calls.filter(([cmd]) => cmd === 'get_history').length;
    const before = historyReads();
    act(() => {
      emit('metrics-update', baseSnapshot(true));
      emit('window-visibility', false);
      emit('metrics-update', { ...baseSnapshot(true), cpu: 99 });
      emit('monitoring-paused', { paused: true });
      emit('monitoring-paused', { paused: false });
      document.dispatchEvent(new Event('visibilitychange'));
    });
    expect(hook.result().cpu).toEqual([42]);
    expect(document.documentElement.classList.contains('app-hidden')).toBe(true);
    expect(historyReads()).toBe(before);
    act(() => {
      emit('window-visibility', true);
      emit('window-restored', undefined);
    });
    await flush();
    expect(historyReads()).toBe(before + 1);
    expect(document.documentElement.classList.contains('app-hidden')).toBe(false);
    act(() => emit('metrics-update', { ...baseSnapshot(true), cpu: 77 }));
    expect(hook.result().cpu).toEqual([77]);
    hook.unmount();
  });

  it('picks up a tray hide before listener registration and cleans up on unmount', async () => {
    windowVisibleAnswer = false;
    const hook = renderUseMetrics(60);
    await flush();
    expect(document.documentElement.classList.contains('app-hidden')).toBe(true);
    hook.unmount();
    expect(document.documentElement.classList.contains('app-hidden')).toBe(false);
  });

  it('suspends snapshot updates while hidden, rehydrates on visible/window-restored, and resets stale scalars when replay is empty', async () => {
    deferredHistory = true;
    let visState: DocumentVisibilityState = 'visible';
    vi.spyOn(document, 'visibilityState', 'get').mockImplementation(() => visState);

    const hook = renderUseMetrics(60);
    await flush();
    await act(async () => {
      historyRequests[0].resolve({
        ...emptyHistoryPayload(),
        timestamps: [1_000],
        cpu: [10],
        mem: [20],
        net_recv: [0],
        net_sent: [0],
        gpus: [{ key: 'gpu0', name: 'GPU', vendor: 'nvidia', values: [30], temp_c: 50, nvidia: null }],
      });
      await Promise.resolve();
    });

    // Live 250ms scalar tick pushes latestCpu/latestGpu overrides.
    act(() => {
      emit('metrics-update', {
        ...baseSnapshot(false),
        cpu: 88,
        gpus: [{ key: 'gpu0', name: 'GPU', vendor: 'nvidia', util: 77 }],
      });
    });
    expect(hook.result().latestCpu).toBe(88);
    expect(hook.result().gpus[0].latest).toBe(77);

    // Hide document: snapshots are suspended.
    visState = 'hidden';
    act(() => {
      document.dispatchEvent(new Event('visibilitychange'));
      emit('metrics-update', { ...baseSnapshot(true), cpu: 99 });
    });
    expect(hook.result().cpu).toEqual([10]);
    expect(hook.result().latestCpu).toBe(88);

    // Become visible again: re-hydrates and resets stale scalar overrides.
    const countBeforeShow = historyRequests.length;
    visState = 'visible';
    act(() => {
      document.dispatchEvent(new Event('visibilitychange'));
    });
    expect(historyRequests.length).toBe(countBeforeShow + 1);
    await act(async () => {
      historyRequests[historyRequests.length - 1].resolve({
        ...emptyHistoryPayload(),
        timestamps: [1_000, 5_000],
        cpu: [10, 12],
        mem: [20, 22],
        net_recv: [0, 0],
        net_sent: [0, 0],
        gpus: [{ key: 'gpu0', name: 'GPU', vendor: 'nvidia', values: [30, 14], temp_c: 50, nvidia: null }],
      });
      await Promise.resolve();
    });
    expect(hook.result().latestCpu).toBe(12);
    expect(hook.result().gpus[0].latest).toBe(14);

    // window-restored triggers re-hydration when not paused...
    const countBeforeRestore = historyRequests.length;
    act(() => emit('window-restored', undefined));
    expect(historyRequests.length).toBe(countBeforeRestore + 1);
    await act(async () => {
      historyRequests[historyRequests.length - 1].resolve(emptyHistoryPayload());
      await Promise.resolve();
    });

    // ...but skips re-hydration on both visibilitychange and window-restored when paused === true.
    act(() => emit('monitoring-paused', { paused: true }));
    expect(hook.paused()).toBe(true);
    const countWhilePaused = historyRequests.length;
    act(() => {
      document.dispatchEvent(new Event('visibilitychange'));
      emit('window-restored', undefined);
    });
    expect(historyRequests.length).toBe(countWhilePaused);
    hook.unmount();
  });
});
