import React, { act, type ReactElement } from 'react';
import { describe, it, expect, afterEach, vi } from 'vitest';
import { createRoot, type Root } from 'react-dom/client';
import { DndContext } from '@dnd-kit/core';
import { renderCardContent } from './renderCardContent';
import type { SlicedHistory } from '../hooks/useMetrics';

// These tests mount real Recharts trees under jsdom; on a heavily loaded
// machine (parallel cargo/vite builds) a full mount can exceed Vitest's 5s
// default. This extends only the wall-clock allowance — assertions are
// unchanged and still fail on genuinely broken rendering.
vi.setConfig({ testTimeout: 20_000 });

function sliced(overrides: Partial<SlicedHistory> = {}): SlicedHistory {
  return {
    timestamps: [1000, 2000],
    cpu: [10, 20],
    latestCpu: 12.345,
    cpu_name: 'Intel Core i7',
    cpu_temp_c: 52,
    mem: [80, 81],
    mem_used_gb: 8.4,
    mem_total_gb: 16,
    disks: [],
    net_recv: [0, 1229],
    net_sent: [0, 500],
    gpus: [],
    degradedSensors: [],
    unavailableSensors: [],
    selfCpuPct: 0.4,
    selfRamMb: 48,
    selfWebviewCpuPct: null,
    selfWebviewRamMb: null,
    collectorError: null,
    collectorState: null,
    ...overrides,
  };
}

describe('renderCardContent', () => {
  let container: HTMLDivElement;
  let root: Root;

  afterEach(() => {
    if (root) act(() => root.unmount());
    container?.remove();
  });

  async function mount(node: React.ReactNode): Promise<HTMLDivElement> {
    container = document.createElement('div');
    document.body.appendChild(container);
    await act(async () => {
      root = createRoot(container);
      root.render(<DndContext>{node}</DndContext>);
      // Flush the lazily-imported chart module so Suspense resolves inside
      // act instead of updating after the test finished rendering.
      await Promise.resolve();
    });
    return container;
  }

  it('cpu card — title, subtitle, live %, temperature and extended telemetry badges', async () => {
    const c = await mount(
      renderCardContent({
        id: 'cpu',
        metrics: sliced({
          cpu_freq_ghz: 3.45,
          cpu_kernel_pct: 12.5,
          cpu_processes: 736,
          cpu_threads: 11_484,
          cpu_ctx_switches_per_sec: 29_100,
        }),
        viewMode: 'default',
        hasNvidiaData: false,
      })
    );
    expect(c.textContent).toContain('Intel Core i7');
    expect(c.textContent).toContain('Logical % across cores');
    expect(c.textContent).toContain('12.3%');
    expect(c.textContent).toContain('52 °C');
    expect(c.textContent).toContain('3.45 GHz');
    expect(c.textContent).toContain('Kernel 12.5%');
    expect(c.textContent).toContain('736 procs');
    expect(c.textContent).toContain('11k thr');
    expect(c.textContent).toContain('29k ctx/s');
  });

  it('memory card — title, %, used/total GB, commit, avail, cache, pool badges', async () => {
    const c = await mount(
      renderCardContent({
        id: 'memory',
        metrics: sliced({
          mem_avail_gb: 7.6,
          mem_commit_used_gb: 14.2,
          mem_commit_limit_gb: 24.0,
          mem_cached_gb: 2.3,
          mem_pool_paged_gb: 1.1,
          mem_pool_nonpaged_gb: 0.7,
        }),
        viewMode: 'default',
        hasNvidiaData: false,
      })
    );
    expect(c.textContent).toContain('Memory');
    expect(c.textContent).toContain('81.0%');
    expect(c.textContent).toContain('8.4 / 16.0 GB');
    expect(c.textContent).toContain('Commit 14.2/24.0G');
    expect(c.textContent).toContain('Avail 7.6G');
    expect(c.textContent).toContain('Cache 2.3G');
    expect(c.textContent).toContain('Pool 1.8G');
  });

  it('memory card — non-finite capacity values render as unavailable', async () => {
    const c = await mount(
      renderCardContent({
        id: 'memory',
        metrics: sliced({ mem_used_gb: Number.NaN, mem_total_gb: Number.POSITIVE_INFINITY }),
        viewMode: 'default',
        hasNvidiaData: false,
      })
    );
    expect(c.textContent).toContain('— / —');
    expect(c.textContent).not.toContain('NaN');
    expect(c.textContent).not.toContain('Infinity');
  });

  it('disk card — key, active time, throughput, temp, IOPS, capacity, and response', async () => {
    const m = sliced({
      disks: [{
        key: 'C:',
        values: [10, 42],
        read_mb_s: 10,
        write_mb_s: 5,
        avg_response_ms: 3.2,
        iops: 270,
        temp_c: 51,
        used_gb: 895,
        total_gb: 930,
      }],
    });
    const c = await mount(
      renderCardContent({ id: 'disk_C:', metrics: m, viewMode: 'default', hasNvidiaData: false })
    );
    expect(c.textContent).toContain('Disk C:');
    expect(c.textContent).toContain('Min: 10.0%');
    expect(c.textContent).toContain('Active Time 42.0%');
    expect(c.textContent).toContain('R: 10.0 MB/s · W: 5.0 MB/s');
    expect(c.textContent).toContain('51 °C');
    expect(c.textContent).toContain('Avg: 3.2 ms');
    expect(c.textContent).toContain('270 IOPS');
    expect(c.textContent).toContain('895/930 GB');
  });

  it('disk card preserves unavailable activity and throughput as dashes', async () => {
    const c = await mount(
      renderCardContent({
        id: 'disk_C:',
        metrics: sliced({
          disks: [{ key: 'C:', values: [null], read_mb_s: null, write_mb_s: null, avg_response_ms: null }],
        }),
        viewMode: 'default',
        hasNvidiaData: false,
      })
    );
    expect(c.textContent).toContain('Active Time —');
    expect(c.textContent).toContain('R: — MB/s · W: — MB/s');
    expect(c.textContent).toContain('Avg: —');
    expect(c.textContent).not.toContain('0.0');
  });

  it('network card — dual throughput badges', async () => {
    const c = await mount(
      renderCardContent({ id: 'network', metrics: sliced(), viewMode: 'default', hasNvidiaData: false })
    );
    expect(c.textContent).toContain('Network');
    expect(c.textContent).toContain('Down');
    expect(c.textContent).toContain('1.2 MiB/s');
    expect(c.textContent).toContain('↓ 1.2 MiB/s');
    expect(c.textContent).toContain('↑ 500 KiB/s');
    expect(c.textContent).toContain('Peak down 1.2 MiB/s, peak up 500 KiB/s');
  });

  it('disk card shows the profile model without replacing the stable key', async () => {
    const m = sliced({
      disks: [{ key: 'C:', values: [10, 42], read_mb_s: 10, write_mb_s: 5, avg_response_ms: 3.2 }],
    });
    const c = await mount(
      renderCardContent({
        id: 'disk_C:',
        metrics: m,
        viewMode: 'default',
        hasNvidiaData: false,
        diskNames: new Map([['C:', 'Samsung SSD 970']]),
      })
    );
    expect(c.textContent).toContain('Disk C:');
    expect(c.textContent).toContain('Samsung SSD 970');
  });

  it('gpu card with nvidia data — vendor badge, temp, power/vram/fan/clock', async () => {
    const m = sliced({
      gpus: [{ key: 'gpu-a', name: 'GeForce RTX 4050', vendor: 'nvidia', values: [40, 45], temp_c: 65, nvidia: { power_w: 250, mem_used_mb: 2048, mem_total_mb: 8192, fan_speed_pct: 55, clock_mhz: 1600 }, latest: 45 }],
    });
    const c = await mount(
      renderCardContent({ id: 'gpu_gpu-a', metrics: m, viewMode: 'default', hasNvidiaData: true })
    );
    expect(c.textContent).toContain('GeForce RTX 4050');
    expect(c.textContent).toContain('45.0%');
    expect(c.textContent).toContain('NVIDIA');
    expect(c.textContent).toContain('65.0°C');
    expect(c.textContent).toContain('250.0 W');
    expect(c.textContent).toContain('2048 / 8192 MB');
    expect(c.textContent).toContain('55%');
    expect(c.textContent).toContain('1600 MHz');
  });

  it('gpu card without nvidia data — shows engine breakdown and shared/committed memory, no NVML badges', async () => {
    const m = sliced({
      gpus: [{
        key: 'gpu-intel',
        name: 'Intel(R) Iris Xe Graphics',
        vendor: 'intel',
        values: [5],
        temp_c: null,
        engine_3d_pct: 31,
        engine_video_pct: 4,
        engine_copy_pct: 1,
        shared_mem_used_mb: 2662,
        shared_mem_total_mb: 16179,
        committed_mem_mb: 4096,
        nvidia: null,
        latest: 5,
      }],
    });
    const c = await mount(
      renderCardContent({ id: 'gpu_gpu-intel', metrics: m, viewMode: 'default', hasNvidiaData: false })
    );
    expect(c.textContent).toContain('Iris Xe Graphics');
    expect(c.textContent).toContain('Intel');
    expect(c.textContent).toContain('3D 31%');
    expect(c.textContent).toContain('Vid 4%');
    expect(c.textContent).toContain('Copy 1%');
    expect(c.textContent).toContain('Shared 2.6/15.8 GB');
    expect(c.textContent).toContain('Commit 4.0 GB');
    expect(c.textContent).not.toContain('MHz');
    expect(c.textContent).not.toContain('MB');
  });

  it('amd gpu card with extended telemetry — renders AMD badge, temp, power, clock, fan %, VRAM, and engines', async () => {
    const m = sliced({
      cpu_name: 'AMD Ryzen 9 7950X 16-Core Processor',
      gpus: [{
        key: 'gpu-amd',
        name: 'Radeon RX 7900 XTX',
        vendor: 'amd',
        values: [60, 72],
        temp_c: 68.5,
        engine_3d_pct: 72,
        engine_video_pct: 6,
        engine_copy_pct: 2,
        dedicated_mem_used_mb: 8192,
        dedicated_mem_total_mb: 24576,
        nvidia: null,
        telemetry: {
          temp_c: 68.5,
          power_w: 245.5,
          clock_mhz: 2490,
          fan_speed_pct: 44,
          fan_rpm: 1420,
        },
        latest: 72,
      }],
    });
    const c = await mount(
      renderCardContent({ id: 'gpu_gpu-amd', metrics: m, viewMode: 'default', hasNvidiaData: false })
    );
    expect(c.textContent).toContain('Radeon RX 7900 XTX');
    expect(c.textContent).toContain('AMD');
    expect(c.textContent).toContain('68.5°C');
    expect(c.textContent).toContain('245.5 W');
    expect(c.textContent).toContain('2490 MHz');
    expect(c.textContent).toContain('44%');
    expect(c.textContent).toContain('3D 72%');
    expect(c.textContent).toContain('VRAM 8.0/24.0 GB');
  });

  it('intel arc gpu card with IGCL/WDDM telemetry — renders Intel badge, temp, power, clock, and RPM fan fallback', async () => {
    const m = sliced({
      gpus: [{
        key: 'gpu-arc',
        name: 'Arc B580',
        vendor: 'intel',
        values: [41],
        temp_c: 54,
        dedicated_mem_used_mb: 4096,
        dedicated_mem_total_mb: 12288,
        nvidia: null,
        telemetry: {
          temp_c: 54,
          power_w: 82.5,
          clock_mhz: 2670,
          fan_speed_pct: null,
          fan_rpm: 1100,
        },
        latest: 41,
      }],
    });
    const c = await mount(
      renderCardContent({ id: 'gpu_gpu-arc', metrics: m, viewMode: 'default', hasNvidiaData: false })
    );
    expect(c.textContent).toContain('Arc B580');
    expect(c.textContent).toContain('Intel');
    expect(c.textContent).toContain('54.0°C');
    expect(c.textContent).toContain('82.5 W');
    expect(c.textContent).toContain('2670 MHz');
    expect(c.textContent).toContain('1100 RPM');
    expect(c.textContent).toContain('VRAM 4.0/12.0 GB');
  });

  it('list view — min/max line from history', async () => {
    const c = await mount(
      renderCardContent({ id: 'cpu', metrics: sliced(), viewMode: 'list', hasNvidiaData: false })
    );
    expect(c.textContent).toContain('Min: 10.0%  Max: 20.0%');
  });

  for (const viewMode of ['default', 'list'] as const) {
    it(`keeps missing network rates and peaks unavailable in ${viewMode}`, async () => {
      const c = await mount(renderCardContent({
        id: 'network', metrics: sliced({ net_recv: [], net_sent: [] }),
        viewMode, hasNvidiaData: false,
      }));
      expect(c.textContent).not.toContain('0 KiB/s');
      expect(c.textContent).toContain('↓ —');
      expect(c.textContent).toContain('↑ —');
    });

    it(`keeps an empty utilization range unavailable in ${viewMode}`, async () => {
      const c = await mount(renderCardContent({
        id: 'cpu', metrics: sliced({ cpu: [], latestCpu: Number.NaN }),
        viewMode, hasNvidiaData: false,
      }));
      expect(c.textContent).toContain('Min: —%');
      expect(c.textContent).not.toContain('Min: 0.0%');
    });
  }

  it('unknown id → null', () => {
    expect(renderCardContent({ id: 'bogus', metrics: sliced(), viewMode: 'default', hasNvidiaData: false })).toBeNull();
  });

  it('disk id not in current metrics → null', () => {
    expect(renderCardContent({ id: 'disk_D:', metrics: sliced(), viewMode: 'default', hasNvidiaData: false })).toBeNull();
  });

  it('gpu id not in current metrics → null', () => {
    expect(renderCardContent({ id: 'gpu_missing', metrics: sliced(), viewMode: 'default', hasNvidiaData: false })).toBeNull();
  });

  it('skips re-rendering unaffected domain cards on 250 ms CPU scalar ticks', () => {
    const REACT_MEMO_TYPE = Symbol.for('react.memo');
    const base = sliced({
      disks: [{ key: 'C:', values: [10, 42], read_mb_s: 10, write_mb_s: 5, avg_response_ms: 3.2 }],
      gpus: [{ key: 'gpu-a', name: 'RTX 4050', vendor: 'nvidia', values: [40, 45], temp_c: 65, nvidia: null, latest: 45 }],
    });
    const next: SlicedHistory = {
      ...base,
      latestCpu: 66.6,
      gpus: base.gpus.map((g) => ({ ...g })),
    };

    for (const id of ['cpu', 'memory', 'disk_C:', 'network', 'gpu_gpu-a'] as const) {
      const a = renderCardContent({ id, metrics: base, viewMode: 'default', hasNvidiaData: false }) as ReactElement<Record<string, unknown>>;
      const b = renderCardContent({ id, metrics: next, viewMode: 'default', hasNvidiaData: false }) as ReactElement<Record<string, unknown>>;
      expect((a.type as { $$typeof?: symbol }).$$typeof).toBe(REACT_MEMO_TYPE);
      const allPropsIdentical = Object.keys(a.props).every((k) => Object.is(a.props[k], b.props[k]));
      if (id === 'cpu') {
        expect(allPropsIdentical).toBe(false);
      } else {
        expect(allPropsIdentical).toBe(true);
      }
    }
  });
});
