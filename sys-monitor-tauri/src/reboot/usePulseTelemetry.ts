import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { useMetrics } from '../hooks/useMetrics';
import { useHardwareProfile, type HardwareProfile } from '../hooks/useHardwareProfile';
import { isTauri } from '../utils';

export type WorkloadPreset = 'breeze' | 'creative' | 'turbo' | 'spike';
export type TelemetrySourceMode = 'live' | 'sim';

export interface PulseDiskTelemetry {
  key: string;
  name: string;
  kind: string;
  activePct: number;
  readMbS: number;
  writeMbS: number;
  latencyMs: number;
}

export interface PulseGpuTelemetry {
  key: string;
  name: string;
  vendor: string;
  utilPct: number;
  tempC: number;
  powerW: number | null;
  clockMhz: number | null;
  vramUsedGb: number | null;
  vramTotalGb: number | null;
  fanPct: number | null;
}

export interface PulseHistoryBuffers {
  cpu: number[];
  gpu: number[];
  ram: number[];
  thermal: number[];
  netDownMbps: number[];
  netUpMbps: number[];
  diskPct: number[];
}

export interface PulseTelemetryState {
  isNativeTauri: boolean;
  sourceMode: TelemetrySourceMode;
  setSourceMode: (mode: TelemetrySourceMode) => void;
  workload: WorkloadPreset;
  setWorkload: (preset: WorkloadPreset) => void;
  triggerSpike: () => void;
  paused: boolean;
  setPaused: (paused: boolean) => void;
  cpuPct: number;
  cpuTempC: number;
  cpuName: string;
  cpuVendor: string;
  cores: number[];
  gpuPct: number;
  gpuTempC: number;
  gpuName: string;
  gpus: PulseGpuTelemetry[];
  ramPct: number;
  ramUsedGb: number;
  ramTotalGb: number;
  disks: PulseDiskTelemetry[];
  netDownMbps: number;
  netUpMbps: number;
  history: PulseHistoryBuffers;
  hardwareProfile: HardwareProfile | null;
  collectorState: string;
  uptimeSeconds: number;
}

const HISTORY_LEN = 60;
const CORE_COUNT = 16;

interface PresetTargets {
  cpu: number;
  gpu: number;
  ram: number;
  cpuTemp: number;
  gpuTemp: number;
  disk: number;
  netDown: number;
  netUp: number;
  jitter: number;
}

const PRESET_TARGETS: Record<WorkloadPreset, PresetTargets> = {
  breeze: {
    cpu: 18,
    gpu: 12,
    ram: 38,
    cpuTemp: 41,
    gpuTemp: 37,
    disk: 6,
    netDown: 14,
    netUp: 3.5,
    jitter: 5.5,
  },
  creative: {
    cpu: 54,
    gpu: 61,
    ram: 63,
    cpuTemp: 61,
    gpuTemp: 58,
    disk: 34,
    netDown: 88,
    netUp: 24,
    jitter: 9.5,
  },
  turbo: {
    cpu: 83,
    gpu: 88,
    ram: 78,
    cpuTemp: 77,
    gpuTemp: 75,
    disk: 68,
    netDown: 260,
    netUp: 74,
    jitter: 8.0,
  },
  spike: {
    cpu: 96,
    gpu: 95,
    ram: 87,
    cpuTemp: 89,
    gpuTemp: 85,
    disk: 89,
    netDown: 480,
    netUp: 145,
    jitter: 6.5,
  },
};

function clamp(v: number, min: number, max: number): number {
  return Math.max(min, Math.min(max, v));
}

function pushRolling(arr: number[], next: number): number[] {
  if (arr.length < HISTORY_LEN) return [...arr, next];
  return [...arr.slice(arr.length - HISTORY_LEN + 1), next];
}

function seedSeries(base: number, spread: number): number[] {
  const out: number[] = [];
  for (let i = 0; i < HISTORY_LEN; i += 1) {
    const wave = Math.sin(i * 0.24) * spread * 0.6 + Math.cos(i * 0.11) * spread * 0.4;
    out.push(clamp(Number((base + wave).toFixed(1)), 2, 99));
  }
  return out;
}

function synthesizeCores(avgCpu: number, tick: number): number[] {
  const cores: number[] = [];
  for (let i = 0; i < CORE_COUNT; i += 1) {
    // Performance cores (0-7) run slightly hotter than efficiency cores (8-15)
    const pCoreBias = i < 8 ? 5.5 : -4.5;
    const harmonic =
      Math.sin(tick * 0.45 + i * 0.72) * 11 +
      Math.cos(tick * 0.27 + i * 1.31) * 7.5;
    const burst = ((tick + i * 3) % 17 === 0 ? 14 : 0);
    const val = clamp(avgCpu + pCoreBias + harmonic + burst, 3, 100);
    cores.push(Math.round(val));
  }
  return cores;
}

interface SimSnapshot {
  tick: number;
  cpuPct: number;
  cpuTempC: number;
  gpuPct: number;
  gpuTempC: number;
  ramPct: number;
  ramUsedGb: number;
  ramTotalGb: number;
  diskPct: number;
  diskReadMbS: number;
  diskWriteMbS: number;
  netDownMbps: number;
  netUpMbps: number;
  cores: number[];
  history: PulseHistoryBuffers;
}

function createInitialSim(): SimSnapshot {
  const base = PRESET_TARGETS.creative;
  return {
    tick: 0,
    cpuPct: base.cpu,
    cpuTempC: base.cpuTemp,
    gpuPct: base.gpu,
    gpuTempC: base.gpuTemp,
    ramPct: base.ram,
    ramUsedGb: Number(((base.ram / 100) * 32).toFixed(1)),
    ramTotalGb: 32,
    diskPct: base.disk,
    diskReadMbS: 412,
    diskWriteMbS: 188,
    netDownMbps: base.netDown,
    netUpMbps: base.netUp,
    cores: synthesizeCores(base.cpu, 0),
    history: {
      cpu: seedSeries(base.cpu, 9),
      gpu: seedSeries(base.gpu, 11),
      ram: seedSeries(base.ram, 4),
      thermal: seedSeries(base.cpuTemp, 5),
      netDownMbps: seedSeries(base.netDown, 28),
      netUpMbps: seedSeries(base.netUp, 10),
      diskPct: seedSeries(base.disk, 12),
    },
  };
}

export function usePulseTelemetry(): PulseTelemetryState {
  const isNativeTauri = isTauri();
  const { metrics, lifecycle } = useMetrics(60);
  const { profile: hardwareProfile } = useHardwareProfile();

  const [sourceMode, setSourceMode] = useState<TelemetrySourceMode>(
    isNativeTauri ? 'live' : 'sim',
  );
  const [workload, setWorkloadState] = useState<WorkloadPreset>('creative');
  const [paused, setPaused] = useState(false);
  const [uptimeSeconds, setUptimeSeconds] = useState(14_820);
  const [sim, setSim] = useState<SimSnapshot>(() => createInitialSim());

  const workloadRef = useRef<WorkloadPreset>(workload);
  workloadRef.current = workload;

  const spikeCountdownRef = useRef<number>(0);

  // Rolling history for live Tauri ticks so the oscilloscope stays 60-points smooth
  const [liveHistory, setLiveHistory] = useState<PulseHistoryBuffers>(() => ({
    cpu: seedSeries(24, 6),
    gpu: seedSeries(18, 6),
    ram: seedSeries(44, 3),
    thermal: seedSeries(48, 3),
    netDownMbps: seedSeries(12, 6),
    netUpMbps: seedSeries(4, 2),
    diskPct: seedSeries(10, 5),
  }));
  const liveTickRef = useRef(0);

  const setWorkload = useCallback((preset: WorkloadPreset) => {
    setWorkloadState(preset);
    if (preset === 'spike') {
      spikeCountdownRef.current = 18;
    } else {
      spikeCountdownRef.current = 0;
    }
  }, []);

  const triggerSpike = useCallback(() => {
    setSourceMode('sim');
    setWorkload('spike');
  }, [setWorkload]);

  // Lively 450ms Machine Simulator heartbeat
  useEffect(() => {
    const timer = window.setInterval(() => {
      setUptimeSeconds((u) => u + 1);
      if (paused) return;

      setSim((prev) => {
        const nextTick = prev.tick + 1;
        let activePreset = workloadRef.current;

        if (activePreset === 'spike' && spikeCountdownRef.current > 0) {
          spikeCountdownRef.current -= 1;
          if (spikeCountdownRef.current === 0) {
            setWorkloadState('turbo');
            activePreset = 'turbo';
          }
        }

        const target = PRESET_TARGETS[activePreset];
        const wave = Math.sin(nextTick * 0.35) * target.jitter * 0.65;
        const micro = (Math.random() - 0.5) * target.jitter * 1.1;

        const lerp = (curr: number, goal: number, factor: number) =>
          curr + (goal - curr) * factor;

        const cpuPct = clamp(
          Number((lerp(prev.cpuPct, target.cpu + wave + micro, 0.32)).toFixed(1)),
          4,
          100,
        );
        const gpuPct = clamp(
          Number(
            (
              lerp(
                prev.gpuPct,
                target.gpu + Math.cos(nextTick * 0.28) * target.jitter + (Math.random() - 0.5) * 6,
                0.28,
              )
            ).toFixed(1),
          ),
          2,
          100,
        );
        const ramPct = clamp(
          Number((lerp(prev.ramPct, target.ram + Math.sin(nextTick * 0.12) * 3, 0.18)).toFixed(1)),
          14,
          98,
        );
        const cpuTempC = clamp(
          Number((lerp(prev.cpuTempC, target.cpuTemp + (cpuPct - target.cpu) * 0.16, 0.22)).toFixed(1)),
          31,
          98,
        );
        const gpuTempC = clamp(
          Number((lerp(prev.gpuTempC, target.gpuTemp + (gpuPct - target.gpu) * 0.15, 0.20)).toFixed(1)),
          30,
          94,
        );
        const diskPct = clamp(
          Number((lerp(prev.diskPct, target.disk + (Math.random() - 0.45) * 14, 0.35)).toFixed(1)),
          1,
          100,
        );
        const netDownMbps = clamp(
          Number((lerp(prev.netDownMbps, target.netDown + (Math.random() - 0.45) * target.netDown * 0.35, 0.34)).toFixed(1)),
          0.4,
          980,
        );
        const netUpMbps = clamp(
          Number((lerp(prev.netUpMbps, target.netUp + (Math.random() - 0.45) * target.netUp * 0.35, 0.34)).toFixed(1)),
          0.2,
          420,
        );

        const diskReadMbS = Math.round(diskPct * 12.4 + Math.random() * 45);
        const diskWriteMbS = Math.round(diskPct * 5.8 + Math.random() * 24);
        const ramUsedGb = Number(((ramPct / 100) * prev.ramTotalGb).toFixed(1));

        return {
          tick: nextTick,
          cpuPct,
          cpuTempC,
          gpuPct,
          gpuTempC,
          ramPct,
          ramUsedGb,
          ramTotalGb: prev.ramTotalGb,
          diskPct,
          diskReadMbS,
          diskWriteMbS,
          netDownMbps,
          netUpMbps,
          cores: synthesizeCores(cpuPct, nextTick),
          history: {
            cpu: pushRolling(prev.history.cpu, cpuPct),
            gpu: pushRolling(prev.history.gpu, gpuPct),
            ram: pushRolling(prev.history.ram, ramPct),
            thermal: pushRolling(prev.history.thermal, cpuTempC),
            netDownMbps: pushRolling(prev.history.netDownMbps, netDownMbps),
            netUpMbps: pushRolling(prev.history.netUpMbps, netUpMbps),
            diskPct: pushRolling(prev.history.diskPct, diskPct),
          },
        };
      });
    }, 450);

    return () => window.clearInterval(timer);
  }, [paused]);

  // Mirror real Tauri metrics into the 60-point rolling history when live
  useEffect(() => {
    if (!metrics || paused) return;
    liveTickRef.current += 1;

    const latestCpu = Number.isFinite(metrics.latestCpu)
      ? clamp(metrics.latestCpu, 0, 100)
      : 0;
    const latestMem = metrics.mem.at(-1) ?? 0;
    const primaryGpu = metrics.gpus[0];
    const latestGpu =
      primaryGpu && Number.isFinite(primaryGpu.latest)
        ? clamp(primaryGpu.latest, 0, 100)
        : 0;
    const latestTemp =
      typeof metrics.cpu_temp_c === 'number' && Number.isFinite(metrics.cpu_temp_c)
        ? metrics.cpu_temp_c
        : primaryGpu?.temp_c ?? Math.round(38 + latestCpu * 0.42);
    const recvKib = metrics.net_recv.at(-1) ?? 0;
    const sentKib = metrics.net_sent.at(-1) ?? 0;
    const diskAct = metrics.disks[0]?.values.at(-1) ?? 0;

    setLiveHistory((prev) => ({
      cpu: pushRolling(prev.cpu, Number(latestCpu.toFixed(1))),
      gpu: pushRolling(prev.gpu, Number(latestGpu.toFixed(1))),
      ram: pushRolling(prev.ram, Number(latestMem.toFixed(1))),
      thermal: pushRolling(prev.thermal, Number(latestTemp.toFixed(1))),
      netDownMbps: pushRolling(prev.netDownMbps, Number(((recvKib * 8) / 1024).toFixed(1))),
      netUpMbps: pushRolling(prev.netUpMbps, Number(((sentKib * 8) / 1024).toFixed(1))),
      diskPct: pushRolling(prev.diskPct, Number((diskAct ?? 0).toFixed(1))),
    }));
  }, [metrics, paused]);

  const useLive = sourceMode === 'live' && isNativeTauri && metrics !== null;

  return useMemo<PulseTelemetryState>(() => {
    if (useLive && metrics) {
      const cpuPct = clamp(Number((metrics.latestCpu ?? 0).toFixed(1)), 0, 100);
      const ramPct = clamp(Number((metrics.mem.at(-1) ?? 0).toFixed(1)), 0, 100);
      const ramUsedGb = Number.isFinite(metrics.mem_used_gb)
        ? Number(metrics.mem_used_gb.toFixed(1))
        : Number(((ramPct / 100) * 32).toFixed(1));
      const ramTotalGb = Number.isFinite(metrics.mem_total_gb) && metrics.mem_total_gb > 0
        ? Number(metrics.mem_total_gb.toFixed(1))
        : 32;

      const gpus: PulseGpuTelemetry[] = metrics.gpus.map((g) => ({
        key: g.key,
        name: g.name,
        vendor: g.vendor,
        utilPct: clamp(Number((Number.isFinite(g.latest) ? g.latest : 0).toFixed(1)), 0, 100),
        tempC:
          typeof g.temp_c === 'number' && Number.isFinite(g.temp_c)
            ? Number(g.temp_c.toFixed(1))
            : Math.round(36 + (Number.isFinite(g.latest) ? g.latest : 0) * 0.4),
        powerW: g.nvidia?.power_w ?? null,
        clockMhz: g.nvidia?.clock_mhz ?? null,
        vramUsedGb:
          typeof g.nvidia?.mem_used_mb === 'number'
            ? Number((g.nvidia.mem_used_mb / 1024).toFixed(1))
            : null,
        vramTotalGb:
          typeof g.nvidia?.mem_total_mb === 'number'
            ? Number((g.nvidia.mem_total_mb / 1024).toFixed(1))
            : null,
        fanPct: g.nvidia?.fan_speed_pct ?? null,
      }));

      const primaryGpu = gpus[0];
      const cpuTempC =
        typeof metrics.cpu_temp_c === 'number' && Number.isFinite(metrics.cpu_temp_c)
          ? Number(metrics.cpu_temp_c.toFixed(1))
          : primaryGpu?.tempC ?? Math.round(39 + cpuPct * 0.44);

      const disks: PulseDiskTelemetry[] = metrics.disks.map((d) => {
        const prof = hardwareProfile?.disks.find((p) => p.key === d.key);
        return {
          key: d.key,
          name: prof?.name ?? d.key,
          kind: prof?.kind ?? 'NVMe SSD',
          activePct: clamp(Number((d.values.at(-1) ?? 0).toFixed(1)), 0, 100),
          readMbS: Number((d.read_mb_s ?? 0).toFixed(1)),
          writeMbS: Number((d.write_mb_s ?? 0).toFixed(1)),
          latencyMs: Number((d.avg_response_ms ?? 0).toFixed(2)),
        };
      });

      const recvKib = metrics.net_recv.at(-1) ?? 0;
      const sentKib = metrics.net_sent.at(-1) ?? 0;

      return {
        isNativeTauri,
        sourceMode,
        setSourceMode,
        workload,
        setWorkload,
        triggerSpike,
        paused,
        setPaused,
        cpuPct,
        cpuTempC,
        cpuName: hardwareProfile?.cpu_name || metrics.cpu_name || 'Host Processor',
        cpuVendor: hardwareProfile?.cpu_vendor || 'Native Host',
        cores: synthesizeCores(cpuPct, liveTickRef.current),
        gpuPct: primaryGpu?.utilPct ?? 0,
        gpuTempC: primaryGpu?.tempC ?? cpuTempC,
        gpuName: primaryGpu?.name ?? hardwareProfile?.gpus[0]?.name ?? 'Integrated Graphics',
        gpus,
        ramPct,
        ramUsedGb,
        ramTotalGb,
        disks,
        netDownMbps: Number(((recvKib * 8) / 1024).toFixed(1)),
        netUpMbps: Number(((sentKib * 8) / 1024).toFixed(1)),
        history: liveHistory,
        hardwareProfile,
        collectorState: lifecycle?.state ?? metrics.collectorState ?? 'healthy',
        uptimeSeconds,
      };
    }

    // Lab Simulator mode (rich interactive workshop machine)
    const simGpus: PulseGpuTelemetry[] = [
      {
        key: 'sim-gpu-0',
        name: 'Pulse Forge RTX 5090 Atelier',
        vendor: 'nvidia',
        utilPct: sim.gpuPct,
        tempC: sim.gpuTempC,
        powerW: Math.round(48 + sim.gpuPct * 3.4),
        clockMhz: Math.round(1420 + sim.gpuPct * 14.5),
        vramUsedGb: Number((3.4 + (sim.gpuPct / 100) * 18.2).toFixed(1)),
        vramTotalGb: 24,
        fanPct: Math.round(clamp(22 + (sim.gpuTempC - 35) * 1.4, 20, 100)),
      },
    ];

    const simDisks: PulseDiskTelemetry[] = [
      {
        key: 'nvme-0',
        name: 'Studio NVMe Gen5 Primary',
        kind: 'NVMe PCIe 5.0',
        activePct: sim.diskPct,
        readMbS: sim.diskReadMbS,
        writeMbS: sim.diskWriteMbS,
        latencyMs: Number((0.18 + sim.diskPct * 0.015).toFixed(2)),
      },
      {
        key: 'nvme-1',
        name: 'Render Scratch Vault',
        kind: 'NVMe PCIe 4.0',
        activePct: clamp(Math.round(sim.diskPct * 0.42), 2, 100),
        readMbS: Math.round(sim.diskReadMbS * 0.35),
        writeMbS: Math.round(sim.diskWriteMbS * 0.48),
        latencyMs: Number((0.24 + sim.diskPct * 0.01).toFixed(2)),
      },
    ];

    return {
      isNativeTauri,
      sourceMode,
      setSourceMode,
      workload,
      setWorkload,
      triggerSpike,
      paused,
      setPaused,
      cpuPct: sim.cpuPct,
      cpuTempC: sim.cpuTempC,
      cpuName: 'Pulse Lab Ryzen 9 9950X · 16-Core',
      cpuVendor: 'AMD Workshop Edition',
      cores: sim.cores,
      gpuPct: sim.gpuPct,
      gpuTempC: sim.gpuTempC,
      gpuName: simGpus[0].name,
      gpus: simGpus,
      ramPct: sim.ramPct,
      ramUsedGb: sim.ramUsedGb,
      ramTotalGb: sim.ramTotalGb,
      disks: simDisks,
      netDownMbps: sim.netDownMbps,
      netUpMbps: sim.netUpMbps,
      history: sim.history,
      hardwareProfile,
      collectorState: 'simulated',
      uptimeSeconds,
    };
  }, [
    useLive,
    metrics,
    hardwareProfile,
    isNativeTauri,
    sourceMode,
    workload,
    setWorkload,
    triggerSpike,
    paused,
    liveHistory,
    lifecycle,
    uptimeSeconds,
    sim,
  ]);
}
