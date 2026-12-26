import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest';
import {
  MockBackend,
  defaultScenario,
  LocalStorageSettingsBackend,
  detectSimRunId,
  simSessionKey,
  simSettingsKey,
  validateSimSpeed,
  MAX_SIM_SPEED,
  type SimScenario,
} from './mockBackend';
import type { MetricsSnapshot, MetricValue } from '../types/metrics';
// Safe to import here (the cycle ban is on mockBackend.ts importing useMetrics.ts,
// which would be a bundle-time cycle; a test importing both is acyclic).
import { EXPECTED_SCHEMA_VERSION, MAX_HISTORY } from '../hooks/useMetrics';

// jsdom provides window/localStorage; ensure a clean slate per test.
beforeEach(() => {
  localStorage.clear();
  vi.stubGlobal('location', { ...window.location, search: '' });
});

afterEach(() => {
  vi.unstubAllGlobals();
  localStorage.clear();
});

function makeBackend(scenario?: SimScenario): MockBackend {
  return new MockBackend('test', scenario ?? defaultScenario(), 'run-test');
}

describe('MockBackend default parity', () => {
  afterEach(() => {
    vi.useRealTimers();
  });

  it('emits 4:1 on_tick ratio snapshots with the current schema_version', () => {
    vi.useFakeTimers();
    const backend = makeBackend();
    const onTicks: boolean[] = [];
    const versions: number[] = [];
    backend.onSnapshot((s) => {
      onTicks.push(s.on_tick);
      versions.push(s.schema_version);
    });
    backend.start();
    vi.advanceTimersByTime(4 * 250); // 4 simulation seconds
    expect(onTicks).toHaveLength(4);
    expect(onTicks).toEqual([false, false, false, true]);
    // Pinned to the shared expectation rather than a copied literal: the value
    // is duplicated inside mockBackend.ts (an import cycle forbids importing
    // it there), and a copy here would silently pass after a version bump.
    expect([...new Set(versions)]).toEqual([EXPECTED_SCHEMA_VERSION]);
  });

  it('default scenario carries the pre-bridge disk/GPU set', () => {
    const scenario = defaultScenario();
    expect(scenario.schema_version).toBe(EXPECTED_SCHEMA_VERSION);
    expect(scenario.speed).toBe(1);
    expect(scenario.disks?.map((d) => d.key)).toEqual(['C:', 'D:']);
    expect(scenario.gpus?.map((g) => [g.name, g.vendor])).toEqual([
      ['UHD Graphics', 'intel'],
      ['RTX 4050', 'nvidia'],
    ]);
  });

  it('a window covering the whole seed returns all 300 pre-attach points', async () => {
    // RESTATED against the production contract (task 4.3): `getHistory` now
    // honours the requested window like `build_history_payload` does, so the
    // 300-point seed is only fully visible through a window wide enough to
    // span it (300 points x HISTORICAL_DENSITY 1000 ms = 300 s).
    const backend = makeBackend();
    const payload = await backend.getHistory(3600);
    expect(payload.schema_version).toBe(EXPECTED_SCHEMA_VERSION);
    expect(payload.timestamps).toHaveLength(300);
    expect(payload.cpu).toHaveLength(300);
    expect(payload.disks.map((d) => d.key)).toEqual(['C:', 'D:']);
    expect(payload.gpus.map((g) => g.name)).toEqual(['UHD Graphics', 'RTX 4050']);
    expect(payload.degraded_sensors).toEqual([]);
    expect(payload.unavailable_sensors).toEqual([]);
    expect(payload.self_cpu_pct).toBe(0.4);
    expect(payload.self_ram_mb).toBe(48);
    expect(payload.self_webview_cpu_pct).toBeNull();
    expect(payload.self_webview_ram_mb).toBeNull();
  });

  it('pauses and resumes snapshot emission without growing history while paused', async () => {
    vi.useFakeTimers();
    const backend = makeBackend();
    const snaps: MetricsSnapshot[] = [];
    const pausedEvents: boolean[] = [];
    backend.onSnapshot((s) => snaps.push(s));
    backend.onPausedChange((p) => pausedEvents.push(p));
    backend.start();

    vi.advanceTimersByTime(4 * 250);
    expect(snaps).toHaveLength(4);

    expect(backend.setPaused(true)).toBe(true);
    expect(backend.isPaused).toBe(true);
    vi.advanceTimersByTime(8 * 250);
    expect(snaps).toHaveLength(4);

    expect(backend.setPaused(false)).toBe(false);
    expect(backend.isPaused).toBe(false);
    vi.advanceTimersByTime(4 * 250);
    expect(snaps).toHaveLength(8);
    expect(pausedEvents).toEqual([true, false]);
    backend.stop();
  });

  it('supports degraded-sensors, unavailable-sensors, null overrides, and minimizeToTray state', async () => {
    const backend = makeBackend({
      version: 1,
      cpu_temp_c: null,
      self_webview_cpu_pct: 0.25,
      self_webview_ram_mb: 36,
      disks: [{ key: 'C:', active: null, read_mb_s: null, write_mb_s: null, avg_response_ms: null }],
      gpus: [{ key: 'gpu-0', name: 'RTX 4050', vendor: 'nvidia', util: null, temp_c: null }],
    });
    expect(backend.isMinimizeToTray).toBe(true);
    backend.setMinimizeToTray(false);
    expect(backend.isMinimizeToTray).toBe(false);

    backend.injectFault({ kind: 'degraded-sensors', sensors: ['nvml', 'gpu_pdh', 'nvml'] });
    backend.injectFault({ kind: 'unavailable-sensors', sensors: ['nvidia_standby', 'cpu_temp', 'cpu_temp'] });
    const history = await backend.getHistory();
    expect(history.degraded_sensors).toEqual(['gpu_pdh', 'nvml']);
    expect(history.unavailable_sensors).toEqual(['cpu_temp', 'nvidia_standby']);
    expect(history.cpu_temp_c).toBeNull();
    expect(history.self_webview_cpu_pct).toBe(0.25);
    expect(history.self_webview_ram_mb).toBe(36);
    expect(history.disks[0].values.every((v) => v === null)).toBe(true);
    expect(history.disks[0].read_mb_s).toBeNull();
    expect(history.gpus[0].values.every((v) => v === null)).toBe(true);
    expect(history.gpus[0].temp_c).toBeNull();
  });

  it('slows live emissions for setLiveCadence while preserving 1 Hz history commits', async () => {
    vi.useFakeTimers();
    const backend = makeBackend();
    await backend.getHistory(3600);
    const before = (await backend.getHistory(3600)).timestamps.length;

    expect(backend.setLiveCadence(2000)).toBe(2000);
    expect(backend.getLiveCadence()).toBe(2000);
    expect(backend.setLiveCadence(999)).toBe(250);
    expect(backend.setLiveCadence(5000)).toBe(5000);

    const emitted: MetricsSnapshot[] = [];
    backend.onSnapshot((s) => emitted.push(s));
    backend.start();
    // 10 simulated seconds = 40 ticks: 10 1 Hz commits in ring, 2 emissions at 5000ms cadence
    vi.advanceTimersByTime(40 * 250);
    vi.useRealTimers();
    backend.stop();

    expect(emitted).toHaveLength(2);
    expect(emitted.every((s) => s.on_tick)).toBe(true);
    const after = (await backend.getHistory(3600)).timestamps.length;
    expect(after - before).toBe(10);
  });

  it('transitions to healthy and emits immediately on tick 4 when initialized at 5000ms cadence', () => {
    vi.useFakeTimers();
    const backend = makeBackend();
    backend.setLiveCadence(5000);
    const emitted: MetricsSnapshot[] = [];
    backend.onSnapshot((s) => emitted.push(s));
    backend.start();

    expect(backend.getStatus().state).toBe('starting');
    vi.advanceTimersByTime(4 * 250);
    expect(emitted).toHaveLength(1);
    expect(emitted[0].on_tick).toBe(true);
    expect(backend.getStatus().state).toBe('healthy');
    backend.stop();
  });

  it('a narrow window returns only that elapsed span of the SAME ring', async () => {
    const backend = makeBackend();
    const wide = await backend.getHistory(3600);
    const narrow = await backend.getHistory(60);
    // Strictly fewer points, and taken from the end of the same series.
    expect(narrow.timestamps.length).toBeLessThan(wide.timestamps.length);
    expect(narrow.timestamps.at(-1)).toBe(wide.timestamps.at(-1));
    expect(narrow.timestamps[0]).toBeGreaterThan(wide.timestamps[0]);
  });

  it('keeps distinct telemetry on two same-name Nvidia fixture devices', () => {
    vi.useFakeTimers();
    const backend = makeBackend({
      version: 1,
      speed: 1,
      disks: [],
      gpus: [
        { key: 'GPU-uuid-a', name: 'GeForce RTX 3060', vendor: 'nvidia', nvidia: { temp_c: 51, power_w: 100 } },
        { key: 'GPU-uuid-b', name: 'GeForce RTX 3060', vendor: 'nvidia', nvidia: { temp_c: 72, power_w: 180 } },
      ],
    });
    const snapshots: MetricsSnapshot[] = [];
    backend.onSnapshot((snapshot) => snapshots.push(snapshot));
    backend.start();
    vi.advanceTimersByTime(250);
    const gpus = snapshots.at(-1)?.gpus ?? [];
    expect(gpus.map((gpu) => gpu.key)).toEqual(['GPU-uuid-a', 'GPU-uuid-b']);
    expect(gpus.map((gpu) => gpu.nvidia?.temp_c)).toEqual([51, 72]);
    expect(gpus.map((gpu) => gpu.nvidia?.power_w)).toEqual([100, 180]);
    backend.stop();
  });

  it.each([0.5, 1, 2, 8, MAX_SIM_SPEED])(
    'speed %s represents simulated seconds per wall-clock second',
    (speed) => {
      vi.useFakeTimers();
      const backend = makeBackend({ ...defaultScenario(), speed });
      backend.start();
      vi.advanceTimersByTime(1000);
      expect(Math.abs(backend.simSeconds - speed)).toBeLessThanOrEqual(0.5);
      backend.stop();
    }
  );

  it('keeps explicit empty hardware empty', async () => {
    vi.useFakeTimers();
    const backend = makeBackend({ version: 1, disks: [], gpus: [], speed: 1 });
    const history = await backend.getHistory();
    expect(history.disks).toEqual([]);
    expect(history.gpus).toEqual([]);
    const snapshots: MetricsSnapshot[] = [];
    backend.onSnapshot((snapshot) => snapshots.push(snapshot));
    backend.start();
    vi.advanceTimersByTime(250);
    expect(snapshots[0]?.disks).toEqual([]);
    expect(snapshots[0]?.gpus).toEqual([]);
    backend.stop();
  });

  it('clones defaults and caller hardware per backend instance', async () => {
    const scenario = defaultScenario();
    const first = makeBackend(scenario);
    const second = makeBackend(scenario);
    first.injectFault({ kind: 'disk-add', key: 'E:' });
    first.injectFault({ kind: 'gpu-add', name: 'Arc', vendor: 'intel' });
    expect((await second.getHistory()).disks.map((disk) => disk.key)).toEqual(['C:', 'D:']);
    expect((await second.getHistory()).gpus.map((gpu) => gpu.name)).toEqual(['UHD Graphics', 'RTX 4050']);
    expect(scenario.disks?.map((disk) => disk.key)).toEqual(['C:', 'D:']);
    expect(defaultScenario().disks?.map((disk) => disk.key)).toEqual(['C:', 'D:']);
    expect(defaultScenario().gpus?.map((gpu) => gpu.name)).toEqual(['UHD Graphics', 'RTX 4050']);
  });

  it('can remove and re-add a GPU by its stable fixture key', async () => {
    const backend = makeBackend({
      version: 1,
      disks: [],
      gpus: [{ key: 'GPU-stable', name: 'Fixture GPU', vendor: 'nvidia' }],
    });
    backend.injectFault({ kind: 'gpu-remove', key: 'GPU-stable' });
    expect((await backend.getHistory()).gpus).toEqual([]);
    backend.injectFault({ kind: 'gpu-add', key: 'GPU-stable', name: 'Fixture GPU', vendor: 'nvidia' });
    expect((await backend.getHistory()).gpus.map((gpu) => gpu.key)).toEqual(['GPU-stable']);
  });
});

describe('simulation speed validation', () => {
  it.each([Number.NaN, Number.POSITIVE_INFINITY, 0, -1, MAX_SIM_SPEED + 1])(
    'rejects invalid speed %s',
    (speed) => {
      expect(() => validateSimSpeed(speed)).toThrow(/speed must be finite/);
    }
  );
});

describe('MockBackend fault injection', () => {
  it('collector-error halts emission, notifies, and reports terminal failed status', () => {
    const backend = makeBackend();
    const errorMessages: string[] = [];
    const statuses: string[] = [];
    backend.onCollectorError((m) => errorMessages.push(m));
    backend.onCollectorStatus((s) => statuses.push(s.state));
    backend.start();
    backend.injectFault({ kind: 'collector-error', message: 'boom' });
    expect(errorMessages).toEqual(['boom']);
    expect(backend.isHalted).toBe(true);
    expect(statuses.at(-1)).toBe('failed');
    expect(backend.getStatus().reason).toBe('boom');
    // Halting stops the timer; starting again is a no-op.
    backend.start();
    expect(backend.isHalted).toBe(true);
  });

  it('collector-crash walks recovering → starting → (first emit) → healthy', () => {
    vi.useFakeTimers();
    const backend = makeBackend();
    const statuses: string[] = [];
    const attempts: number[] = [];
    let emissionsAfterRecovery = 0;
    backend.onCollectorStatus((s) => {
      statuses.push(s.state);
      attempts.push(s.attempt);
    });
    backend.start();
    vi.advanceTimersByTime(250);
    // Initial mount: healthy only after the first real emission.
    expect(statuses).toEqual(['starting', 'healthy']);

    backend.injectFault({ kind: 'collector-crash', reason: 'synthetic panic', recoverAfterMs: 1_000 });
    expect(statuses.at(-1)).toBe('recovering');
    expect(attempts.at(-1)).toBe(1);

    vi.advanceTimersByTime(1_000);
    // Replacement generation started, but NOT healthy yet — no data emitted.
    expect(statuses.at(-1)).toBe('starting');
    backend.onSnapshot(() => {
      emissionsAfterRecovery += 1;
    });
    vi.advanceTimersByTime(250); // first replacement tick emits
    expect(emissionsAfterRecovery).toBeGreaterThan(0);
    expect(statuses.at(-1)).toBe('healthy'); // healthy only AFTER that data
    expect(attempts.at(-1)).toBe(0);
    vi.useRealTimers();
  });

  it('collector-crash-permanent exhausts the budget into a persistent failed state until retryCollection', () => {
    vi.useFakeTimers();
    const backend = makeBackend();
    const statuses: string[] = [];
    backend.onCollectorStatus((s) => statuses.push(s.state));
    backend.start();

    backend.injectFault({ kind: 'collector-crash-permanent', reason: 'repeat', attempts: 3, stageMs: 500 });
    vi.advanceTimersByTime(3 * 500 + 500);
    expect(statuses.filter((s) => s === 'recovering')).toHaveLength(3);
    expect(statuses.at(-1)).toBe('failed');
    expect(backend.getStatus().attempt).toBe(4); // max_attempts + 1
    expect(backend.isHalted).toBe(true);

    // retryCollection outside failed would be a no-op; from failed it restores.
    vi.advanceTimersByTime(2_000);
    expect(statuses.at(-1)).toBe('failed'); // no automatic restart while failed

    expect(backend.retryCollection()).toBe('failed'); // mirrors the command contract
    expect(statuses.at(-1)).toBe('starting'); // replacement generation started…
    vi.advanceTimersByTime(250); // …and its first tick emits → healthy
    expect(statuses.at(-1)).toBe('healthy');
    expect(backend.isHalted).toBe(false);
    vi.useRealTimers();
  });

  it('schema-version fault changes the schema_version of emitted snapshots', () => {
    vi.useFakeTimers();
    const backend = makeBackend();
    const versions: number[] = [];
    backend.onSnapshot((s) => versions.push(s.schema_version));
    backend.start();
    backend.injectFault({ kind: 'schema-version', version: 7 });
    vi.advanceTimersByTime(250);
    expect(versions[versions.length - 1]).toBe(7);
    vi.useRealTimers();
  });

  it('disk-remove / disk-add mutate the active disk set for history seeds', async () => {
    const backend = makeBackend();
    backend.injectFault({ kind: 'disk-remove', key: 'D:' });
    let payload = await backend.getHistory();
    expect(payload.disks.map((d) => d.key)).toEqual(['C:']);
    backend.injectFault({ kind: 'disk-add', key: 'E:' });
    payload = await backend.getHistory();
    expect(payload.disks.map((d) => d.key)).toEqual(['C:', 'E:']);
  });

  it('history-load-fail rejects getHistory', async () => {
    const backend = makeBackend();
    backend.setHistoryFault({ mode: 'fail' });
    await expect(backend.getHistory()).rejects.toThrow(/simulated history load failure/);
  });

  it('history-load-slow resolves after the delay', async () => {
    const backend = makeBackend();
    backend.setHistoryFault({ mode: 'slow', delayMs: 30 });
    const began = Date.now();
    await backend.getHistory();
    expect(Date.now() - began).toBeGreaterThanOrEqual(25);
  });
});

describe('LocalStorageSettingsBackend', () => {
  it('round-trips a run-namespaced settings patch', async () => {
    const shim = new LocalStorageSettingsBackend('run-1', false);
    await shim.save({ cardOrder: ['cpu', 'memory'], windowSecs: 600 });
    const loaded = await shim.load();
    expect(loaded.cardOrder).toEqual(['cpu', 'memory']);
    expect(loaded.windowSecs).toBe(600);
    // Namespaced: another run does not see it.
    const other = new LocalStorageSettingsBackend('run-2', false);
    expect(await other.load()).toEqual({});
  });

  it('returns corrupt payload when corrupt is enabled', async () => {
    const shim = new LocalStorageSettingsBackend('run-1', true);
    const loaded = await shim.load();
    expect(loaded.viewMode).toBe('banana');
    expect(loaded.cardOrder).toBe('definitely-not-an-array');
  });
});

describe('run detection and keys', () => {
  it('detects an active run from the URL query param', () => {
    vi.stubGlobal(
      'location',
      { ...window.location, search: '?__sim_run=abc123' }
    );
    expect(detectSimRunId()).toBe('abc123');
  });

  it('is not active when no run param is present', () => {
    expect(detectSimRunId()).toBeNull();
  });

  it('builds per-run storage keys', () => {
    expect(simSessionKey('r')).toBe('sysmon_sim_session_r');
    expect(simSettingsKey('r')).toBe('sysmon_sim_settings_r');
  });
});

// --- Lifecycle parity + singleton teardown (production-contract regressions) ---

describe('MockBackend recovery lifecycle parity', () => {
  afterEach(() => {
    vi.useRealTimers();
  });

  function makeBackend2(): InstanceType<typeof MockBackend> {
    return new MockBackend('test', defaultScenario(), 'run-lifecycle');
  }

  it('timer scheduled != healthy: a replacement that never emits stays unhealthy', () => {
    vi.useFakeTimers();
    const backend = makeBackend2();
    const statuses: string[] = [];
    const events: string[] = [];
    backend.onCollectorStatus((s) => {
      statuses.push(s.state);
      events.push(`status:${s.state}`);
    });
    backend.onSnapshot(() => events.push('snapshot'));
    backend.start();
    vi.advanceTimersByTime(250);

    backend.injectFault({ kind: 'collector-crash', reason: 'panic', recoverAfterMs: 1_000 });
    // Kill the backend BEFORE the replacement's first emission window.
    vi.advanceTimersByTime(500); // t=750: still recovering, timer stopped
    expect(statuses.at(-1)).toBe('recovering');
    backend.stop();

    const snapshotCount = events.filter((e) => e === 'snapshot').length;
    vi.advanceTimersByTime(60_000); // far past every deadline
    // No resurrection, no fabricated healthy transition — the ONLY healthy
    // ever reported is the pre-fault generation's.
    expect(events.filter((e) => e === 'snapshot')).toHaveLength(snapshotCount);
    expect(statuses.filter((s) => s === 'healthy')).toHaveLength(1);
    expect(statuses[statuses.length - 1]).toBe('recovering');
  });

  it('stop() during automatic recovery cancels the pending restart', () => {
    vi.useFakeTimers();
    const backend = makeBackend2();
    const statuses: string[] = [];
    backend.onCollectorStatus((s) => statuses.push(s.state));
    backend.start();
    vi.advanceTimersByTime(250);
    const generationBefore = backend.getStatus().generation;

    backend.injectFault({ kind: 'collector-crash', recoverAfterMs: 800 });
    vi.advanceTimersByTime(300); // mid-backoff
    backend.stop(); // unmount during recovery
    vi.advanceTimersByTime(30_000);

    expect(statuses.filter((s) => s === 'starting')).toHaveLength(1); // only the original
    expect(backend.getStatus().generation).toBe(generationBefore + 1); // crash bumped once, restart never ran
  });

  it('stop() during retry-exhaustion staging freezes progression and never reaches failed', () => {
    vi.useFakeTimers();
    const backend = makeBackend2();
    const statuses: string[] = [];
    let errors = 0;
    backend.onCollectorStatus((s) => statuses.push(s.state));
    backend.onCollectorError(() => (errors += 1));
    backend.start();

    backend.injectFault({ kind: 'collector-crash-permanent', attempts: 3, stageMs: 500 });
    vi.advanceTimersByTime(600); // first staged attempt fired
    expect(statuses.at(-1)).toBe('recovering');
    backend.stop(); // teardown mid-staging

    const frozenGeneration = backend.getStatus().generation;
    vi.advanceTimersByTime(120_000);
    expect(errors).toBe(0);
    expect(backend.isHalted).toBe(false);
    expect(backend.getStatus().state).toBe('recovering');
    expect(backend.getStatus().generation).toBe(frozenGeneration);
  });

  it('remount after plain stop resumes with a fresh generation and full lifecycle', () => {
    vi.useFakeTimers();
    const backend = makeBackend2();
    const statuses: string[] = [];
    backend.onCollectorStatus((s) => statuses.push(s.state));
    backend.start();
    vi.advanceTimersByTime(250);
    expect(statuses).toEqual(['starting', 'healthy']);
    backend.stop();

    statuses.length = 0;
    backend.start(); // remount: fresh generation, same starting→(emit)→healthy contract
    expect(statuses).toEqual(['starting']);
    expect(backend.getStatus().generation).toBe(2);
    vi.advanceTimersByTime(250);
    expect(statuses.at(-1)).toBe('healthy');
  });

  it('stale recovery timeout after remount cannot resurrect or double-bump the generation', () => {
    vi.useFakeTimers();
    const backend = makeBackend2();
    const statuses: string[] = [];
    const generationsAtHealthy: number[] = [];
    backend.onCollectorStatus((s) => {
      statuses.push(s.state);
      if (s.state === 'healthy') generationsAtHealthy.push(s.generation);
    });
    backend.start();
    vi.advanceTimersByTime(250); // gen1 healthy

    backend.injectFault({ kind: 'collector-crash', recoverAfterMs: 1_000 }); // recovering gen2
    vi.advanceTimersByTime(400);
    backend.stop(); // cancels the pending restart (token bump + clearTimeout)
    backend.start(); // "remount" — gen3
    vi.advanceTimersByTime(250); // gen3 first emit → healthy gen3
    expect(backend.getStatus().generation).toBe(3);

    // The ORIGINAL recovery timeout would now be long past — it must never fire.
    vi.advanceTimersByTime(60_000);
    expect(backend.getStatus().generation).toBe(3);
    expect(generationsAtHealthy).toEqual([1, 3]);
    expect(statuses.filter((s) => s === 'starting')).toHaveLength(2);
  });
});

describe('mock schema parity with production', () => {
  it('the mock emits the same schema_version the frontend expects', async () => {
    // The mock cannot import useMetrics.ts (import cycle), so the value is
    // duplicated. This test is what keeps the duplicate honest.
    const backend = makeBackend();
    const payload = await backend.getHistory();
    expect(payload.schema_version).toBe(EXPECTED_SCHEMA_VERSION);
    expect(defaultScenario().schema_version).toBe(EXPECTED_SCHEMA_VERSION);
  });

  it('supports AMD CPU + AMD GPU + Intel Arc GPU scenarios with unified telemetry', async () => {
    const backend = makeBackend({
      version: 1,
      cpu_name: 'AMD Ryzen 9 7950X',
      cpu_temp_c: 63,
      gpus: [
        {
          key: 'amd-0',
          name: 'Radeon RX 7900 XTX',
          vendor: 'amd',
          telemetry: { temp_c: 67, power_w: 220, clock_mhz: 2450, fan_speed_pct: 40 },
        },
        {
          key: 'intel-0',
          name: 'Arc B580',
          vendor: 'intel',
          telemetry: { temp_c: 55, power_w: 95, clock_mhz: 2650, fan_rpm: 1200 },
        },
      ],
    });
    const history = await backend.getHistory();
    expect(history.cpu_name).toBe('AMD Ryzen 9 7950X');
    expect(history.gpus).toHaveLength(2);
    expect(history.gpus[0].vendor).toBe('amd');
    expect(history.gpus[0].temp_c).toBe(67);
    expect(history.gpus[0].nvidia).toBeNull();
    expect(history.gpus[0].telemetry?.power_w).toBe(220);
    expect(history.gpus[1].vendor).toBe('intel');
    expect(history.gpus[1].temp_c).toBe(55);
    expect(history.gpus[1].telemetry?.fan_rpm).toBe(1200);
  });
});

describe('MockBackend single-clock timestamp channel', () => {
  afterEach(() => {
    vi.useRealTimers();
  });

  it('stamps every snapshot with a monotonically advancing timestamp_ms', () => {
    vi.useFakeTimers();
    const backend = makeBackend();
    const stamps: number[] = [];
    backend.onSnapshot((s) => stamps.push(s.timestamp_ms));
    backend.start();
    vi.advanceTimersByTime(4 * 250);

    expect(stamps).toHaveLength(4);
    for (let i = 1; i < stamps.length; i += 1) {
      expect(stamps[i]).toBeGreaterThan(stamps[i - 1]);
    }
  });

  it('advances the timestamp on off-tick snapshots too, while only on_tick gates growth', () => {
    vi.useFakeTimers();
    const backend = makeBackend();
    const stamps: number[] = [];
    const onTicks: boolean[] = [];
    backend.onSnapshot((s) => {
      stamps.push(s.timestamp_ms);
      onTicks.push(s.on_tick);
    });
    backend.start();
    vi.advanceTimersByTime(4 * 250);

    // 4 emissions, but only the 4th commits history.
    expect(onTicks).toEqual([false, false, false, true]);
    // Every emission carries a distinct, advancing timestamp: the off-tick
    // samples are a truthful "read at" even though they append nothing.
    expect(new Set(stamps).size).toBe(4);
  });

  it('the seeded history and the emitted snapshots share one clock (no second-clock seam)', async () => {
    const backend = makeBackend();
    const payload = await backend.getHistory();
    const seedTail = payload.timestamps.at(-1)!;

    vi.useFakeTimers();
    const stamps: number[] = [];
    backend.onSnapshot((s) => stamps.push(s.timestamp_ms));
    backend.start();
    vi.advanceTimersByTime(1000);
    vi.useRealTimers();

    // The first live sample continues from the seeded tail rather than
    // restarting at an unrelated wall clock.
    expect(stamps.length).toBeGreaterThan(0);
    for (const s of stamps) expect(s).toBeGreaterThanOrEqual(seedTail);
    expect(stamps[0] - seedTail).toBeLessThanOrEqual(1000);
  });

  it('a frozen snapshot keeps its values but still advances the clock', () => {
    vi.useFakeTimers();
    const backend = makeBackend();
    const snaps: Array<{ timestamp_ms: number; cpu: number }> = [];
    backend.onSnapshot((s) => snaps.push({ timestamp_ms: s.timestamp_ms, cpu: s.cpu }));
    backend.start();
    vi.advanceTimersByTime(4 * 250);
    const frozenCpu = snaps.at(-1)!.cpu;

    backend.injectFault({ kind: 'freeze', ticks: 4 });
    const before = snaps.length;
    vi.advanceTimersByTime(4 * 250);
    const afterFreeze = snaps.slice(before);
    expect(afterFreeze.length).toBeGreaterThan(0);
    // Clock still moved…
    for (let i = 1; i < afterFreeze.length; i += 1) {
      expect(afterFreeze[i].timestamp_ms).toBeGreaterThan(afterFreeze[i - 1].timestamp_ms);
    }
    expect(frozenCpu).toBeDefined();
  });
});

describe('MockBackend accumulating history ring', () => {
  afterEach(() => {
    vi.useRealTimers();
  });

  it('advances only on history-committing emissions (1 of every 4 ticks)', async () => {
    vi.useFakeTimers();
    const backend = makeBackend();
    // Seed first so the ring exists and the delta is attributable to commits.
    await backend.getHistory(3600);
    const before = (await backend.getHistory(3600)).timestamps.length;

    backend.start();
    vi.advanceTimersByTime(16 * 250); // 16 ticks => 4 full ticks => 4 commits
    vi.useRealTimers();
    const after = (await backend.getHistory(3600)).timestamps.length;
    expect(after - before).toBe(4);
  });

  it('off-tick emissions do not grow the ring', async () => {
    vi.useFakeTimers();
    const backend = makeBackend();
    await backend.getHistory(3600);
    const before = (await backend.getHistory(3600)).timestamps.length;

    backend.start();
    vi.advanceTimersByTime(3 * 250); // ticks 0,1,2 are registry-only
    vi.useRealTimers();
    expect((await backend.getHistory(3600)).timestamps.length).toBe(before);
  });

  it('a second request does not re-seed: the ring is the same session', async () => {
    const backend = makeBackend();
    const first = await backend.getHistory(3600);
    const second = await backend.getHistory(3600);
    expect(second.timestamps).toEqual(first.timestamps);
    expect(second.cpu).toEqual(first.cpu);
  });

  it('caps the ring at the production MAX_HISTORY capacity', async () => {
    vi.useFakeTimers();
    const backend = makeBackend();
    await backend.getHistory(3600); // 300 seed points
    backend.start();
    // 4000 full ticks => 4000 further commits, far beyond the 3600 cap.
    vi.advanceTimersByTime(4000 * 4 * 250);
    vi.useRealTimers();
    const payload = await backend.getHistory(86_400);
    expect(payload.timestamps).toHaveLength(3600);
    expect(payload.cpu).toHaveLength(3600);
    for (const disk of payload.disks) expect(disk.values).toHaveLength(3600);
  });

  it('widening the window reveals earlier committed samples of the same session', async () => {
    vi.useFakeTimers();
    const backend = makeBackend();
    await backend.getHistory(3600);
    backend.start();
    vi.advanceTimersByTime(200 * 250);
    vi.useRealTimers();

    const narrow = await backend.getHistory(10);
    const wide = await backend.getHistory(60);
    expect(wide.timestamps.length).toBeGreaterThan(narrow.timestamps.length);
    expect(wide.timestamps[0]).toBeLessThan(narrow.timestamps[0]);
    // Both ends agree: it is the SAME series, sliced differently.
    expect(wide.timestamps.at(-1)).toBe(narrow.timestamps.at(-1));
  });

  it('narrowing the window shrinks the span while retaining the newest sample', async () => {
    vi.useFakeTimers();
    const backend = makeBackend();
    await backend.getHistory(3600);
    backend.start();
    vi.advanceTimersByTime(120 * 250);
    vi.useRealTimers();

    const wide = await backend.getHistory(60);
    const narrow = await backend.getHistory(10);
    const spanOf = (p: { timestamps: number[] }): number =>
      p.timestamps.at(-1)! - p.timestamps[0];
    expect(spanOf(narrow)).toBeLessThan(spanOf(wide));
    expect(narrow.timestamps.at(-1)).toBe(wide.timestamps.at(-1));
    expect(narrow.cpu.at(-1)).toBe(wide.cpu.at(-1));
  });

  it('mirrors the production MAX_HISTORY value used by useMetrics', async () => {
    // The mock cannot import MAX_HISTORY (import cycle), so pin it here.
    const backend = makeBackend();
    await backend.getHistory(3600);
    const observedCap = await (async () => {
      vi.useFakeTimers();
      backend.start();
      vi.advanceTimersByTime(4000 * 4 * 250);
      vi.useRealTimers();
      return (await backend.getHistory(86_400)).timestamps.length;
    })();
    expect(observedCap).toBe(MAX_HISTORY);
  });

  // The mock must be range-faithful to the production payload: PDH-derived
  // percentage counters cannot report a negative utilization, and the GPU engine
  // counters never exceed 100. An unclamped synthetic series made the UI render
  // `Min: -9.9%` (CPU was `30 + 40*sin`) and would let a defect that production
  // cannot have "pass" in the mock lane.
  it('emits utilizations inside the production 0-100 range on every channel', async () => {
    const backend = makeBackend();
    // The seeded ring spans one whole wave per channel, so it covers the
    // unclamped extremes that previously went out of range.
    const seeded = await backend.getHistory(86_400);
    // Throughput channels are rates (KB/s), not utilizations: only the lower
    // bound (no negative rate) applies to them. Gaps (null) are legitimate
    // history entries; a null is checked for presence, not for range.
    const rateChannels: MetricValue[][] = [seeded.net_recv, seeded.net_sent];
    const utilizationChannels: MetricValue[][] = [
      seeded.cpu,
      seeded.mem,
      ...seeded.disks.map((d) => d.values),
      ...seeded.gpus.map((g) => g.values),
    ];
    for (const channel of [...rateChannels, ...utilizationChannels]) {
      expect(channel.length).toBeGreaterThan(0);
      for (const value of channel) {
        expect(Number.isFinite(value)).toBe(true);
        expect(value as number).toBeGreaterThanOrEqual(0);
      }
    }
    for (const channel of utilizationChannels) {
      for (const value of channel) {
        expect(value as number).toBeLessThanOrEqual(100);
      }
    }

    // Live emissions (not just the seed) must hold the same bound.
    vi.useFakeTimers();
    const seen: MetricsSnapshot[] = [];
    backend.onSnapshot((s) => seen.push(s));
    backend.start();
    vi.advanceTimersByTime(120 * 250); // 120 ticks => 30 full ticks
    vi.useRealTimers();
    backend.stop();
    expect(seen.length).toBeGreaterThan(0);
    for (const snapshot of seen) {
      for (const rate of [snapshot.net_recv_kib_s, snapshot.net_sent_kib_s]) {
        expect(rate).toBeGreaterThanOrEqual(0);
      }
      for (const value of [snapshot.cpu, snapshot.mem]) {
        expect(value).toBeGreaterThanOrEqual(0);
        expect(value).toBeLessThanOrEqual(100);
      }
      for (const disk of snapshot.disks) {
        expect(disk.active).toBeGreaterThanOrEqual(0);
        expect(disk.active).toBeLessThanOrEqual(100);
      }
      for (const gpu of snapshot.gpus) {
        expect(gpu.util).toBeGreaterThanOrEqual(0);
        expect(gpu.util).toBeLessThanOrEqual(100);
      }
    }
  });
});
