import { createContext, useContext, useMemo, useSyncExternalStore } from 'react';
import type { HistoryPayload, MetricsSnapshot } from '../types/metrics';

const EMPTY_STRINGS: string[] = [];

export function shallowStringArrayEqual(a: readonly string[], b: readonly string[]): boolean {
  if (a === b) return true;
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i += 1) {
    if (a[i] !== b[i]) return false;
  }
  return true;
}

export interface LiveMemoryScalars {
  used: number;
  total: number;
}

export interface LiveStatusScalars {
  degradedSensors: string[];
  unavailableSensors: string[];
  selfCpuPct: number | null;
  selfRamMb: number | null;
  selfWebviewCpuPct: number | null;
  selfWebviewRamMb: number | null;
}

export class LiveScalarStore {
  private listeners = new Set<() => void>();
  private latestCpu: number | null = null;
  private memGb: LiveMemoryScalars = { used: Number.NaN, total: Number.NaN };
  private latestGpu: Record<string, number> = {};
  private statusScalars: LiveStatusScalars = {
    degradedSensors: EMPTY_STRINGS,
    unavailableSensors: EMPTY_STRINGS,
    selfCpuPct: null,
    selfRamMb: null,
    selfWebviewCpuPct: null,
    selfWebviewRamMb: null,
  };

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  };

  getLatestCpu = (): number | null => this.latestCpu;

  getMemGb = (): LiveMemoryScalars => this.memGb;

  getLatestGpu = (gpuKey: string): number | undefined => this.latestGpu[gpuKey];

  getStatusScalars = (): LiveStatusScalars => this.statusScalars;

  private updateStatusScalars(
    degradedRaw: readonly string[] | undefined,
    unavailableRaw: readonly string[] | undefined,
    selfCpuRaw: number | null | undefined,
    selfRamRaw: number | null | undefined,
    selfWebviewCpuRaw: number | null | undefined,
    selfWebviewRamRaw: number | null | undefined,
  ): boolean {
    const prev = this.statusScalars;
    const nextDegradedInput = degradedRaw ?? EMPTY_STRINGS;
    const nextUnavailableInput = unavailableRaw ?? EMPTY_STRINGS;
    const degradedSensors = shallowStringArrayEqual(prev.degradedSensors, nextDegradedInput)
      ? prev.degradedSensors
      : nextDegradedInput.length === 0
        ? EMPTY_STRINGS
        : [...nextDegradedInput];
    const unavailableSensors = shallowStringArrayEqual(prev.unavailableSensors, nextUnavailableInput)
      ? prev.unavailableSensors
      : nextUnavailableInput.length === 0
        ? EMPTY_STRINGS
        : [...nextUnavailableInput];
    const selfCpuPct = selfCpuRaw ?? null;
    const selfRamMb = selfRamRaw ?? null;
    const selfWebviewCpuPct = selfWebviewCpuRaw ?? null;
    const selfWebviewRamMb = selfWebviewRamRaw ?? null;

    if (
      degradedSensors === prev.degradedSensors &&
      unavailableSensors === prev.unavailableSensors &&
      Object.is(prev.selfCpuPct, selfCpuPct) &&
      Object.is(prev.selfRamMb, selfRamMb) &&
      Object.is(prev.selfWebviewCpuPct, selfWebviewCpuPct) &&
      Object.is(prev.selfWebviewRamMb, selfWebviewRamMb)
    ) {
      return false;
    }

    this.statusScalars = {
      degradedSensors,
      unavailableSensors,
      selfCpuPct,
      selfRamMb,
      selfWebviewCpuPct,
      selfWebviewRamMb,
    };
    return true;
  }

  applySnapshot(snap: MetricsSnapshot): void {
    let changed = false;

    if (!Object.is(this.latestCpu, snap.cpu)) {
      this.latestCpu = snap.cpu;
      changed = true;
    }

    if (!Object.is(this.memGb.used, snap.mem_used_gb) || !Object.is(this.memGb.total, snap.mem_total_gb)) {
      this.memGb = { used: snap.mem_used_gb, total: snap.mem_total_gb };
      changed = true;
    }

    let gpuChanged = false;
    const nextGpu = { ...this.latestGpu };
    for (const gpu of snap.gpus) {
      if (gpu.util === null || !Number.isFinite(gpu.util)) continue;
      if (!Object.is(nextGpu[gpu.key], gpu.util)) {
        nextGpu[gpu.key] = gpu.util;
        gpuChanged = true;
      }
    }
    if (gpuChanged) {
      this.latestGpu = nextGpu;
      changed = true;
    }

    if (
      this.updateStatusScalars(
        snap.degraded_sensors,
        snap.unavailable_sensors,
        snap.self_cpu_pct,
        snap.self_ram_mb,
        snap.self_webview_cpu_pct,
        snap.self_webview_ram_mb,
      )
    ) {
      changed = true;
    }

    if (changed) {
      for (const listener of this.listeners) {
        listener();
      }
    }
  }

  applyHistory(payload: HistoryPayload, resetScalars: boolean): void {
    let changed = false;

    if (resetScalars) {
      if (this.latestCpu !== null) {
        this.latestCpu = null;
        changed = true;
      }
      if (Object.keys(this.latestGpu).length > 0) {
        this.latestGpu = {};
        changed = true;
      }
    }

    if (
      this.updateStatusScalars(
        payload.degraded_sensors,
        payload.unavailable_sensors,
        payload.self_cpu_pct,
        payload.self_ram_mb,
        payload.self_webview_cpu_pct,
        payload.self_webview_ram_mb,
      )
    ) {
      changed = true;
    }

    if (changed) {
      for (const listener of this.listeners) {
        listener();
      }
    }
  }
}

export const LiveScalarStoreContext = createContext<LiveScalarStore | null>(null);

const noopSubscribe = () => () => {};
const getNull = () => null;
const getUndefined = () => undefined;

export function useLiveCpu(fallback: number): number {
  const store = useContext(LiveScalarStoreContext);
  const live = useSyncExternalStore(
    store ? store.subscribe : noopSubscribe,
    store ? store.getLatestCpu : getNull,
  );
  return live ?? fallback;
}

export function useLiveGpu(gpuKey: string, fallback: number): number {
  const store = useContext(LiveScalarStoreContext);
  const live = useSyncExternalStore(
    store ? store.subscribe : noopSubscribe,
    store ? () => store.getLatestGpu(gpuKey) : getUndefined,
  );
  return live ?? fallback;
}

export function useLiveMemory(fallbackUsed: number, fallbackTotal: number): LiveMemoryScalars {
  const store = useContext(LiveScalarStoreContext);
  const live = useSyncExternalStore(
    store ? store.subscribe : noopSubscribe,
    store ? store.getMemGb : getNull,
  );
  return useMemo(
    () => live ?? { used: fallbackUsed, total: fallbackTotal },
    [live, fallbackUsed, fallbackTotal],
  );
}

export function useLiveStatusScalars(fallback: LiveStatusScalars): LiveStatusScalars {
  const store = useContext(LiveScalarStoreContext);
  const live = useSyncExternalStore(
    store ? store.subscribe : noopSubscribe,
    store ? store.getStatusScalars : getNull,
  );
  return live ?? fallback;
}
