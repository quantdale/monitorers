import { memo, useMemo, type ReactNode } from 'react';
import type { ViewMode } from '../utils';
import { historyMinMax } from '../utils';
import type { SlicedHistory } from '../hooks/useMetrics';
import { useLiveCpu, useLiveGpu, useLiveMemory } from '../hooks/liveScalarStore';
import type { GpuTelemetry, MetricValue, NvidiaTelemetry } from '../types/metrics';
import { SortableCard } from '../components/SortableCard';
import {
  badgeStyle,
  formatCompactCount,
  formatPercent,
  formatGigabytes,
  formatGigahertz,
  formatGpuMemRatioGb,
  formatCompactTempC,
  formatFanPercent,
  formatFanRpm,
  formatIops,
  formatMegabytes,
  formatMegabytesPerSecond,
  formatMegahertz,
  formatMemMbAsGb,
  formatResponseMs,
  formatStorageCapacity,
  formatTempC,
  formatThroughput,
  formatWatts,
  formatWholePercent,
  gpuVendorBadgeStyle,
  gpuVendorLabel,
} from './formatters';
import { buildNetworkScaleCaption } from './chartLabels';
import {
  cpuSeries,
  diskSeries,
  gpuSeries,
  memorySeries,
  netDownSeries,
  netUpSeries,
} from '../design/tokens';

/** Hoisted so the network card passes an identity-stable yDomain to the
 * memoized MetricChart (see MetricChart.tsx for why this matters). */
const Y_DOMAIN_AUTO: [number, 'auto'] = [0, 'auto'];

interface CpuCardProps {
  id: string;
  index?: number;
  viewMode: ViewMode;
  cpuName: string;
  latestCpu: number;
  cpuTempC: number | null;
  cpuFreqGhz: number | null;
  cpuKernelPct: number | null;
  cpuProcesses: number | null;
  cpuThreads: number | null;
  cpuCtxSwitchesPerSec: number | null;
  history: number[];
  timestamps: number[];
}

const CpuCard = memo(function CpuCard({
  id,
  index,
  viewMode,
  cpuName,
  latestCpu,
  cpuTempC,
  cpuFreqGhz,
  cpuKernelPct,
  cpuProcesses,
  cpuThreads,
  cpuCtxSwitchesPerSec,
  history,
  timestamps,
}: CpuCardProps) {
  const liveCpu = useLiveCpu(latestCpu);
  const badge = useMemo(
    () => (
      <>
        <span title="CPU temperature" style={{ ...badgeStyle, minWidth: 'calc(6ch + 16px)', textAlign: 'center' }}>
          {formatTempC(cpuTempC)}
        </span>
        {cpuFreqGhz != null && Number.isFinite(cpuFreqGhz) && cpuFreqGhz > 0 && (
          <span title="Effective CPU clock speed" style={{ ...badgeStyle, minWidth: 'calc(8ch + 16px)', textAlign: 'center' }}>
            {formatGigahertz(cpuFreqGhz)}
          </span>
        )}
        {cpuKernelPct != null && Number.isFinite(cpuKernelPct) && (
          <span title="Kernel (privileged) CPU time" style={{ ...badgeStyle, minWidth: 'calc(12ch + 16px)', textAlign: 'center' }}>
            {`Kernel ${formatPercent(cpuKernelPct)}`}
          </span>
        )}
        {cpuProcesses != null && Number.isFinite(cpuProcesses) && (
          <span title="Active OS processes" style={badgeStyle}>
            {`${formatCompactCount(cpuProcesses)} procs`}
          </span>
        )}
        {cpuThreads != null && Number.isFinite(cpuThreads) && (
          <span title="Active OS threads" style={badgeStyle}>
            {`${formatCompactCount(cpuThreads)} thr`}
          </span>
        )}
        {cpuCtxSwitchesPerSec != null && Number.isFinite(cpuCtxSwitchesPerSec) && (
          <span title="Context switches per second" style={badgeStyle}>
            {`${formatCompactCount(cpuCtxSwitchesPerSec)} ctx/s`}
          </span>
        )}
      </>
    ),
    [cpuTempC, cpuFreqGhz, cpuKernelPct, cpuProcesses, cpuThreads, cpuCtxSwitchesPerSec],
  );
  return (
    <SortableCard
      id={id}
      index={index}
      title={cpuName || 'CPU'}
      subtitle="Logical % across cores"
      value={formatPercent(liveCpu)}
      history={history}
      timestamps={timestamps}
      color={cpuSeries}
      badge={badge}
      viewMode={viewMode}
    />
  );
});

interface MemoryCardProps {
  id: string;
  index?: number;
  viewMode: ViewMode;
  history: number[];
  memUsedGb: number;
  memTotalGb: number;
  memAvailGb: number | null;
  memCommitUsedGb: number | null;
  memCommitLimitGb: number | null;
  memCachedGb: number | null;
  memPoolPagedGb: number | null;
  memPoolNonpagedGb: number | null;
  timestamps: number[];
}

const MemoryCard = memo(function MemoryCard({
  id,
  index,
  viewMode,
  history,
  memUsedGb,
  memTotalGb,
  memAvailGb,
  memCommitUsedGb,
  memCommitLimitGb,
  memCachedGb,
  memPoolPagedGb,
  memPoolNonpagedGb,
  timestamps,
}: MemoryCardProps) {
  const { used, total } = useLiveMemory(memUsedGb, memTotalGb);
  const badge = useMemo(() => {
    const hasCommit =
      memCommitUsedGb != null && memCommitLimitGb != null &&
      Number.isFinite(memCommitUsedGb) && Number.isFinite(memCommitLimitGb) &&
      memCommitLimitGb > 0;
    const hasPool =
      memPoolPagedGb != null && memPoolNonpagedGb != null &&
      Number.isFinite(memPoolPagedGb) && Number.isFinite(memPoolNonpagedGb);
    const poolTotalGb = hasPool ? memPoolPagedGb + memPoolNonpagedGb : null;
    return (
      <>
        <span title="Physical RAM used / total" style={badgeStyle}>
          {`${formatGigabytes(used)} / ${formatGigabytes(total)} GB`}
        </span>
        {hasCommit && (
          <span title="Committed memory / commit limit" style={badgeStyle}>
            {`Commit ${formatGigabytes(memCommitUsedGb)}/${formatGigabytes(memCommitLimitGb)}G`}
          </span>
        )}
        {memAvailGb != null && Number.isFinite(memAvailGb) && memAvailGb >= 0 && (
          <span title="Available physical RAM (including standby)" style={badgeStyle}>
            {`Avail ${formatGigabytes(memAvailGb)}G`}
          </span>
        )}
        {memCachedGb != null && Number.isFinite(memCachedGb) && memCachedGb >= 0 && (
          <span title="Standby & modified memory cache" style={badgeStyle}>
            {`Cache ${formatGigabytes(memCachedGb)}G`}
          </span>
        )}
        {poolTotalGb != null && (
          <span
            title={`Kernel pool: ${formatGigabytes(memPoolPagedGb)} GB paged · ${formatGigabytes(memPoolNonpagedGb)} GB non-paged`}
            style={badgeStyle}
          >
            {`Pool ${formatGigabytes(poolTotalGb)}G`}
          </span>
        )}
      </>
    );
  }, [used, total, memAvailGb, memCommitUsedGb, memCommitLimitGb, memCachedGb, memPoolPagedGb, memPoolNonpagedGb]);
  return (
    <SortableCard
      id={id}
      index={index}
      title="Memory"
      value={formatPercent(history.at(-1))}
      history={history}
      timestamps={timestamps}
      color={memorySeries}
      badge={badge}
      viewMode={viewMode}
    />
  );
});

interface DiskCardProps {
  id: string;
  index?: number;
  viewMode: ViewMode;
  diskKey: string;
  diskModel?: string;
  values: MetricValue[];
  readMbS: MetricValue;
  writeMbS: MetricValue;
  avgResponseMs: MetricValue;
  iops: MetricValue;
  tempC: MetricValue;
  usedGb: MetricValue;
  totalGb: MetricValue;
  color: string;
  timestamps: number[];
}

const DiskCard = memo(function DiskCard({
  id,
  index,
  viewMode,
  diskKey,
  diskModel,
  values,
  readMbS,
  writeMbS,
  avgResponseMs,
  iops,
  tempC,
  usedGb,
  totalGb,
  color,
  timestamps,
}: DiskCardProps) {
  const latestActive = values.at(-1);
  const badge = useMemo(() => {
    const avgStr = formatResponseMs(avgResponseMs);
    const capStr = formatStorageCapacity(usedGb, totalGb);
    return (
      <>
        <span title="Read / Write throughput" style={badgeStyle}>
          R: {formatMegabytesPerSecond(readMbS)} MB/s · W: {formatMegabytesPerSecond(writeMbS)} MB/s
        </span>
        {tempC != null && Number.isFinite(tempC) && (
          <span title="Drive temperature" style={{ ...badgeStyle, minWidth: 'calc(5ch + 16px)', textAlign: 'center' }}>
            {formatTempC(tempC)}
          </span>
        )}
        <span title="Average disk response latency" style={{ ...badgeStyle, minWidth: 'calc(11ch + 16px)', textAlign: 'center' }}>
          {avgStr}
        </span>
        {iops != null && Number.isFinite(iops) && iops >= 0 && (
          <span title="Disk transfers per second (IOPS)" style={badgeStyle}>
            {formatIops(iops)}
          </span>
        )}
        {capStr !== null && (
          <span title="Used / total volume capacity" style={badgeStyle}>
            {capStr}
          </span>
        )}
      </>
    );
  }, [readMbS, writeMbS, avgResponseMs, iops, tempC, usedGb, totalGb]);

  return (
    <SortableCard
      id={id}
      index={index}
      title={`Disk ${diskKey}`}
      subtitle={diskModel !== diskKey && diskModel !== `Disk ${diskKey}` ? diskModel : undefined}
      valueLabel="Active Time"
      value={formatPercent(latestActive)}
      history={values}
      timestamps={timestamps}
      color={color}
      badge={badge}
      viewMode={viewMode}
    />
  );
});

interface NetworkCardProps {
  id: string;
  index?: number;
  viewMode: ViewMode;
  netRecv: number[];
  netSent: number[];
  timestamps: number[];
}

const NetworkCard = memo(function NetworkCard({
  id,
  index,
  viewMode,
  netRecv,
  netSent,
  timestamps,
}: NetworkCardProps) {
  const { value, rangeCaption, badge } = useMemo(() => {
    const recv = netRecv.at(-1);
    const sent = netSent.at(-1);
    const { max: rawMaxR } = historyMinMax(netRecv);
    const hasDown = netRecv.some(Number.isFinite);
    const maxR = hasDown ? Math.max(0, rawMaxR) : Number.NaN;
    const { max: rawMaxS } = historyMinMax(netSent);
    const hasUp = netSent.some(Number.isFinite);
    const maxS = hasUp ? Math.max(0, rawMaxS) : Number.NaN;
    const rates = (
      <>
        <span style={{ ...badgeStyle, border: `1px solid ${netDownSeries}66`, minWidth: 'calc(13ch + 18px)' }}>↓ {formatThroughput(recv)}</span>
        <span style={{ ...badgeStyle, border: `1px solid ${netUpSeries}66`, minWidth: 'calc(13ch + 18px)' }}>↑ {formatThroughput(sent)}</span>
      </>
    );
    return {
      value: formatThroughput(recv),
      rangeCaption: buildNetworkScaleCaption(maxR, maxS),
      badge: rates,
    };
  }, [netRecv, netSent]);

  return (
    <SortableCard
      id={id}
      index={index}
      title="Network"
      // Download is the chart's primary series. An empty value left this
      // card as the only one without a glance numeral — the rates lived
      // only in corner badges. The label names the direction so the number
      // is not mistaken for a combined total; the colored badges stay as
      // the two-series legend.
      valueLabel="Down"
      value={value}
      history={netRecv}
      secondaryHistory={netSent}
      timestamps={timestamps}
      color={netDownSeries}
      secondaryColor={netUpSeries}
      yDomain={Y_DOMAIN_AUTO}
      rangeCaption={rangeCaption}
      badge={badge}
      viewMode={viewMode}
    />
  );
});

interface GpuCardProps {
  id: string;
  gpuKey: string;
  index?: number;
  viewMode: ViewMode;
  name: string;
  vendor: string;
  latest: number;
  values: MetricValue[];
  tempC: number | null;
  engine3dPct: MetricValue;
  engineVideoPct: MetricValue;
  engineCopyPct: MetricValue;
  dedicatedMemUsedMb: number | null;
  dedicatedMemTotalMb: number | null;
  sharedMemUsedMb: number | null;
  sharedMemTotalMb: number | null;
  committedMemMb: number | null;
  nvidia: NvidiaTelemetry | null;
  telemetry: GpuTelemetry | null;
  hasNvidiaData: boolean;
  color: string;
  timestamps: number[];
}

const GpuCard = memo(function GpuCard({
  id,
  gpuKey,
  index,
  viewMode,
  name,
  vendor,
  latest,
  values,
  tempC,
  engine3dPct,
  engineVideoPct,
  engineCopyPct,
  dedicatedMemUsedMb,
  dedicatedMemTotalMb,
  sharedMemUsedMb,
  sharedMemTotalMb,
  committedMemMb,
  nvidia,
  telemetry,
  hasNvidiaData,
  color,
  timestamps,
}: GpuCardProps) {
  const liveLatest = useLiveGpu(gpuKey, latest);
  const gpuTitle = name || (vendor === 'unknown' ? 'Unknown GPU' : 'GPU');
  const badge = useMemo(() => {
    const showNvmlForThisCard = hasNvidiaData && vendor === 'nvidia' && nvidia != null;
    if (showNvmlForThisCard) {
      const powerText = formatWatts(nvidia?.power_w);
      const vramText =
        nvidia?.mem_used_mb != null && nvidia.mem_total_mb != null &&
        Number.isFinite(nvidia.mem_used_mb) && Number.isFinite(nvidia.mem_total_mb) &&
        nvidia.mem_used_mb >= 0 && nvidia.mem_total_mb >= 0
          ? `${formatMegabytes(nvidia.mem_used_mb)} / ${formatMegabytes(nvidia.mem_total_mb)} MB`
          : '—';
      const fanText = formatFanPercent(nvidia?.fan_speed_pct);
      const clockText = formatMegahertz(nvidia?.clock_mhz);
      return (
        <>
          <span style={gpuVendorBadgeStyle(vendor)}>
            {gpuVendorLabel(vendor)}
          </span>
          <span style={{ ...badgeStyle, minWidth: 'calc(7ch + 16px)', textAlign: 'center' }}>
            {formatCompactTempC(tempC)}
          </span>
          <span style={{ ...badgeStyle, minWidth: 'calc(7ch + 16px)', textAlign: 'center' }}>{powerText}</span>
          <span style={{ ...badgeStyle, minWidth: 'calc(14ch + 16px)', textAlign: 'center' }}>{vramText}</span>
          <span style={{ ...badgeStyle, minWidth: 'calc(4ch + 16px)', textAlign: 'center' }}>{fanText}</span>
          <span style={{ ...badgeStyle, minWidth: 'calc(8ch + 16px)', textAlign: 'center' }}>{clockText}</span>
        </>
      );
    }

    const effectiveTempC = tempC ?? telemetry?.temp_c ?? null;
    const hasPower = telemetry?.power_w != null && Number.isFinite(telemetry.power_w) && telemetry.power_w >= 0;
    const hasClock = telemetry?.clock_mhz != null && Number.isFinite(telemetry.clock_mhz) && telemetry.clock_mhz > 0;
    const hasFanPct =
      telemetry?.fan_speed_pct != null && Number.isFinite(telemetry.fan_speed_pct) && telemetry.fan_speed_pct >= 0;
    const fanRpmText = !hasFanPct ? formatFanRpm(telemetry?.fan_rpm) : null;
    const eng3d = formatWholePercent(engine3dPct);
    const engVid = formatWholePercent(engineVideoPct);
    const engCopy = formatWholePercent(engineCopyPct);
    const showDedicated =
      dedicatedMemTotalMb != null && dedicatedMemTotalMb >= 512 && dedicatedMemUsedMb != null;
    const dedicatedText = showDedicated
      ? formatGpuMemRatioGb(dedicatedMemUsedMb, dedicatedMemTotalMb)
      : telemetry?.mem_used_mb != null && telemetry.mem_total_mb != null && telemetry.mem_total_mb >= 512
        ? formatGpuMemRatioGb(telemetry.mem_used_mb, telemetry.mem_total_mb)
        : null;
    const sharedText = formatGpuMemRatioGb(sharedMemUsedMb, sharedMemTotalMb);
    const committedText = formatMemMbAsGb(committedMemMb);

    return (
      <>
        <span style={gpuVendorBadgeStyle(vendor)}>
          {gpuVendorLabel(vendor)}
        </span>
        {effectiveTempC != null && Number.isFinite(effectiveTempC) && (
          <span title="GPU temperature" style={{ ...badgeStyle, minWidth: 'calc(7ch + 16px)', textAlign: 'center' }}>
            {formatCompactTempC(effectiveTempC)}
          </span>
        )}
        {hasPower && (
          <span title="GPU power draw" style={{ ...badgeStyle, minWidth: 'calc(7ch + 16px)', textAlign: 'center' }}>
            {formatWatts(telemetry?.power_w)}
          </span>
        )}
        {hasClock && (
          <span title="GPU core clock" style={{ ...badgeStyle, minWidth: 'calc(8ch + 16px)', textAlign: 'center' }}>
            {formatMegahertz(telemetry?.clock_mhz)}
          </span>
        )}
        {hasFanPct && (
          <span title="GPU fan speed" style={{ ...badgeStyle, minWidth: 'calc(4ch + 16px)', textAlign: 'center' }}>
            {formatFanPercent(telemetry?.fan_speed_pct)}
          </span>
        )}
        {fanRpmText !== null && (
          <span title="GPU fan speed (RPM)" style={badgeStyle}>
            {fanRpmText}
          </span>
        )}
        {eng3d !== null && (
          <span title="3D engine utilization" style={badgeStyle}>
            {`3D ${eng3d}`}
          </span>
        )}
        {engVid !== null && (
          <span title="Video decode / encode / processing engine" style={badgeStyle}>
            {`Vid ${engVid}`}
          </span>
        )}
        {engCopy !== null && (
          <span title="Copy engine utilization" style={badgeStyle}>
            {`Copy ${engCopy}`}
          </span>
        )}
        {dedicatedText !== null && (
          <span title="Dedicated GPU memory used / total" style={badgeStyle}>
            {`VRAM ${dedicatedText}`}
          </span>
        )}
        {sharedText !== null && (
          <span title="Shared system GPU memory used / total" style={badgeStyle}>
            {`Shared ${sharedText}`}
          </span>
        )}
        {committedText !== null && (
          <span title="Total GPU memory committed" style={badgeStyle}>
            {`Commit ${committedText}`}
          </span>
        )}
      </>
    );
  }, [
    vendor,
    tempC,
    hasNvidiaData,
    nvidia,
    telemetry,
    engine3dPct,
    engineVideoPct,
    engineCopyPct,
    dedicatedMemUsedMb,
    dedicatedMemTotalMb,
    sharedMemUsedMb,
    sharedMemTotalMb,
    committedMemMb,
  ]);

  return (
    <SortableCard
      id={id}
      index={index}
      title={gpuTitle}
      value={formatPercent(liveLatest)}
      history={values}
      timestamps={timestamps}
      color={color}
      badge={badge}
      viewMode={viewMode}
    />
  );
});

export interface RenderCardContentParams {
  id: string;
  metrics: SlicedHistory;
  viewMode: ViewMode;
  hasNvidiaData: boolean;
  /** Profile display names keyed by stable disk key. Presentation only. */
  diskNames?: ReadonlyMap<string, string>;
  /** Position in the visible dashboard, forwarded so the card can stagger its
   *  entrance. Optional: standalone/embedded renders pass no index. */
  index?: number;
}

// Maps a card ID back to its memoized per-domain card component.
export function renderCardContent({ id, metrics, viewMode, hasNvidiaData, diskNames, index }: RenderCardContentParams): ReactNode | null {
  if (id === 'cpu') {
    return (
      <CpuCard
        key={id}
        id={id}
        index={index}
        viewMode={viewMode}
        cpuName={metrics.cpu_name}
        latestCpu={metrics.latestCpu}
        cpuTempC={metrics.cpu_temp_c}
        cpuFreqGhz={metrics.cpu_freq_ghz ?? null}
        cpuKernelPct={metrics.cpu_kernel_pct ?? null}
        cpuProcesses={metrics.cpu_processes ?? null}
        cpuThreads={metrics.cpu_threads ?? null}
        cpuCtxSwitchesPerSec={metrics.cpu_ctx_switches_per_sec ?? null}
        history={metrics.cpu}
        timestamps={metrics.timestamps}
      />
    );
  }

  if (id === 'memory') {
    return (
      <MemoryCard
        key={id}
        id={id}
        index={index}
        viewMode={viewMode}
        history={metrics.mem}
        memUsedGb={metrics.mem_used_gb}
        memTotalGb={metrics.mem_total_gb}
        memAvailGb={metrics.mem_avail_gb ?? null}
        memCommitUsedGb={metrics.mem_commit_used_gb ?? null}
        memCommitLimitGb={metrics.mem_commit_limit_gb ?? null}
        memCachedGb={metrics.mem_cached_gb ?? null}
        memPoolPagedGb={metrics.mem_pool_paged_gb ?? null}
        memPoolNonpagedGb={metrics.mem_pool_nonpaged_gb ?? null}
        timestamps={metrics.timestamps}
      />
    );
  }

  if (id.startsWith('disk_')) {
    const diskKey = id.slice('disk_'.length);
    const diskIdx = metrics.disks.findIndex(d => d.key === diskKey);
    if (diskIdx === -1) return null;
    const disk = metrics.disks[diskIdx];
    return (
      <DiskCard
        key={id}
        id={id}
        index={index}
        viewMode={viewMode}
        diskKey={disk.key}
        diskModel={diskNames?.get(disk.key)}
        values={disk.values}
        readMbS={disk.read_mb_s}
        writeMbS={disk.write_mb_s}
        avgResponseMs={disk.avg_response_ms}
        iops={disk.iops ?? null}
        tempC={disk.temp_c ?? null}
        usedGb={disk.used_gb ?? null}
        totalGb={disk.total_gb ?? null}
        color={diskSeries[diskIdx % diskSeries.length]}
        timestamps={metrics.timestamps}
      />
    );
  }

  if (id === 'network') {
    return (
      <NetworkCard
        key={id}
        id={id}
        index={index}
        viewMode={viewMode}
        netRecv={metrics.net_recv}
        netSent={metrics.net_sent}
        timestamps={metrics.timestamps}
      />
    );
  }

  if (id.startsWith('gpu_')) {
    const gpuIdx = metrics.gpus.findIndex(g => `gpu_${g.key}` === id);
    if (gpuIdx === -1) return null;
    const gpu = metrics.gpus[gpuIdx];
    return (
      <GpuCard
        key={id}
        id={id}
        gpuKey={gpu.key}
        index={index}
        viewMode={viewMode}
        name={gpu.name}
        vendor={gpu.vendor}
        latest={gpu.latest}
        values={gpu.values}
        tempC={gpu.temp_c ?? null}
        engine3dPct={gpu.engine_3d_pct ?? null}
        engineVideoPct={gpu.engine_video_pct ?? null}
        engineCopyPct={gpu.engine_copy_pct ?? null}
        dedicatedMemUsedMb={gpu.dedicated_mem_used_mb ?? null}
        dedicatedMemTotalMb={gpu.dedicated_mem_total_mb ?? null}
        sharedMemUsedMb={gpu.shared_mem_used_mb ?? null}
        sharedMemTotalMb={gpu.shared_mem_total_mb ?? null}
        committedMemMb={gpu.committed_mem_mb ?? null}
        nvidia={gpu.nvidia ?? null}
        telemetry={gpu.telemetry ?? null}
        hasNvidiaData={hasNvidiaData}
        color={gpuSeries[gpuIdx % gpuSeries.length]}
        timestamps={metrics.timestamps}
      />
    );
  }

  return null;
}
