import { memo, useMemo, type ReactNode } from 'react';
import type { ViewMode } from '../utils';
import { historyMinMax } from '../utils';
import type { SlicedHistory } from '../hooks/useMetrics';
import { useLiveCpu, useLiveGpu, useLiveMemory } from '../hooks/liveScalarStore';
import type { MetricValue, NvidiaTelemetry } from '../types/metrics';
import { SortableCard } from '../components/SortableCard';
import {
  badgeStyle,
  formatPercent,
  formatGigabytes,
  formatCompactTempC,
  formatFanPercent,
  formatMegabytes,
  formatMegabytesPerSecond,
  formatMegahertz,
  formatResponseMs,
  formatTempC,
  formatThroughput,
  formatWatts,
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
  textMuted,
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
  history,
  timestamps,
}: CpuCardProps) {
  const liveCpu = useLiveCpu(latestCpu);
  const badge = useMemo(
    () => <span style={badgeStyle}>{formatTempC(cpuTempC)}</span>,
    [cpuTempC],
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
  timestamps: number[];
}

const MemoryCard = memo(function MemoryCard({
  id,
  index,
  viewMode,
  history,
  memUsedGb,
  memTotalGb,
  timestamps,
}: MemoryCardProps) {
  const { used, total } = useLiveMemory(memUsedGb, memTotalGb);
  const badge = useMemo(
    () => (
      <span style={badgeStyle}>
        {`${formatGigabytes(used)} / ${formatGigabytes(total)} GB`}
      </span>
    ),
    [used, total],
  );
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
  color,
  timestamps,
}: DiskCardProps) {
  const latestActive = values.at(-1);
  const { badge, listViewValue } = useMemo(() => {
    const avgStr = formatResponseMs(avgResponseMs);
    return {
      listViewValue: (
        <>
          <span>Active Time {formatPercent(latestActive)}</span>
          <span style={{ color: textMuted, marginLeft: 4 }}>{avgStr}</span>
        </>
      ),
      badge: (
        <>
          <span style={badgeStyle}>
            R: {formatMegabytesPerSecond(readMbS)} MB/s · W: {formatMegabytesPerSecond(writeMbS)} MB/s
          </span>
          <span style={badgeStyle}>{avgStr}</span>
        </>
      ),
    };
  }, [latestActive, readMbS, writeMbS, avgResponseMs]);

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
      listViewValue={listViewValue}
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
  const { value, rangeCaption, badge, listViewValue, listViewMinMax } = useMemo(() => {
    const recv = netRecv.at(-1);
    const sent = netSent.at(-1);
    const { min: rawMinR, max: rawMaxR } = historyMinMax(netRecv);
    const hasDown = netRecv.some(Number.isFinite);
    const minR = hasDown ? Math.max(0, rawMinR) : Number.NaN;
    const maxR = hasDown ? Math.max(0, rawMaxR) : Number.NaN;
    const { min: rawMinS, max: rawMaxS } = historyMinMax(netSent);
    const hasUp = netSent.some(Number.isFinite);
    const minS = hasUp ? Math.max(0, rawMinS) : Number.NaN;
    const maxS = hasUp ? Math.max(0, rawMaxS) : Number.NaN;
    const rates = (
      <>
        <span style={{ ...badgeStyle, border: `1px solid ${netDownSeries}66` }}>↓ {formatThroughput(recv)}</span>
        <span style={{ ...badgeStyle, border: `1px solid ${netUpSeries}66` }}>↑ {formatThroughput(sent)}</span>
      </>
    );
    return {
      value: formatThroughput(recv),
      rangeCaption: buildNetworkScaleCaption(maxR, maxS),
      badge: rates,
      listViewValue: rates,
      listViewMinMax: (
        <>
          <span style={{ ...badgeStyle, border: `1px solid ${netDownSeries}66` }}>
            ↓ {formatThroughput(minR)} – {formatThroughput(maxR)}
          </span>
          <span style={{ ...badgeStyle, border: `1px solid ${netUpSeries}66` }}>
            ↑ {formatThroughput(minS)} – {formatThroughput(maxS)}
          </span>
        </>
      ),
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
      listViewValue={listViewValue}
      listViewMinMax={listViewMinMax}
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
  nvidia: NvidiaTelemetry | null;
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
  nvidia,
  hasNvidiaData,
  color,
  timestamps,
}: GpuCardProps) {
  const liveLatest = useLiveGpu(gpuKey, latest);
  const gpuTitle = name || (vendor === 'unknown' ? 'Unknown GPU' : 'GPU');
  const badge = useMemo(() => {
    const showNvmlForThisCard = hasNvidiaData && vendor === 'nvidia' && nvidia != null;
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
        <span style={badgeStyle}>
          {formatCompactTempC(tempC)}
        </span>
        {showNvmlForThisCard && (
          <>
            <span style={badgeStyle}>{powerText}</span>
            <span style={badgeStyle}>{vramText}</span>
            <span style={badgeStyle}>{fanText}</span>
            <span style={badgeStyle}>{clockText}</span>
          </>
        )}
      </>
    );
  }, [vendor, tempC, hasNvidiaData, nvidia]);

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
        nvidia={gpu.nvidia ?? null}
        hasNvidiaData={hasNvidiaData}
        color={gpuSeries[gpuIdx % gpuSeries.length]}
        timestamps={metrics.timestamps}
      />
    );
  }

  return null;
}
