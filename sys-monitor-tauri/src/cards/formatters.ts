import type { CSSProperties } from 'react';
import {
  fontMono,
  radius,
  textPrimary,
  textSecondary,
  type,
} from '../design/tokens';

export function formatThroughput(kb: number | null | undefined): string {
  if (kb == null || !Number.isFinite(kb) || kb < 0) return '—';
  if (kb >= 1024 * 1024) return `${(kb / (1024 * 1024)).toFixed(1)} GiB/s`;
  if (kb >= 1024) return `${(kb / 1024).toFixed(1)} MiB/s`;
  return `${kb.toFixed(0)} KiB/s`;
}

export function formatPercent(v: number | null | undefined): string {
  if (v == null || !Number.isFinite(v)) return '—%';
  const x = Math.min(100, Math.max(0, v));
  return `${x.toFixed(1)}%`;
}

/** Percentages are 0-100 by definition: the production collector's rate
 * counters cannot report a negative utilization, so neither can the UI. One
 * formatter owns the rule for every card (see the range formatter below). */
export function clampPercent(value: number): number {
  return Math.min(100, Math.max(0, value));
}

/**
 * `Min: 0.0%  Max: 69.9%` for the List view's window statistics.
 *
 * Both bounds are clamped by `clampPercent`: the min/max scan reads the raw
 * windowed history slice, and a single out-of-range sample would otherwise
 * advertise an impossible value (observed: `Min: -9.9%`).
 */
export function formatPercentRange(min: number, max: number): string {
  if (!Number.isFinite(min) || !Number.isFinite(max)) return 'Min: —%  Max: —%';
  return `Min: ${clampPercent(min).toFixed(1)}%  Max: ${clampPercent(max).toFixed(1)}%`;
}

export function formatTempC(temp: number | null | undefined): string {
  if (temp == null || !Number.isFinite(temp)) return '— °C';
  return `${Math.round(temp)} °C`;
}

/** Fixed-point temperature for compact GPU badges; finite negative values are
 * retained because below-zero temperatures are physically meaningful. */
export function formatCompactTempC(temp: number | null | undefined): string {
  if (temp == null || !Number.isFinite(temp)) return '—';
  return `${temp.toFixed(1)}°C`;
}

export function formatMegabytesPerSecond(value: number | null | undefined): string {
  if (value == null || !Number.isFinite(value) || value < 0) return '—';
  return value.toFixed(1);
}

export function formatWatts(value: number | null | undefined): string {
  if (value == null || !Number.isFinite(value) || value < 0) return '—';
  return `${value.toFixed(1)} W`;
}

export function formatMegabytes(value: number | null | undefined): string {
  if (value == null || !Number.isFinite(value) || value < 0) return '—';
  return value.toFixed(0);
}

export function formatFanPercent(value: number | null | undefined): string {
  if (value == null || !Number.isFinite(value) || value < 0) return '—';
  return `${Math.min(100, value).toFixed(0)}%`;
}

export function formatFanRpm(value: number | null | undefined): string | null {
  if (value == null || !Number.isFinite(value) || value <= 0) return null;
  return `${Math.round(value)} RPM`;
}

export function formatMegahertz(value: number | null | undefined): string {
  if (value == null || !Number.isFinite(value) || value < 0) return '—';
  return `${value.toFixed(0)} MHz`;
}

export function formatResponseMs(ms: number | null | undefined): string {
  if (ms == null || !Number.isFinite(ms) || ms < 0) return 'Avg: —';
  if (ms < 10) return `Avg: ${ms.toFixed(1)} ms`;
  return `Avg: ${Math.round(ms)} ms`;
}

export function formatGigabytes(value: number | null | undefined): string {
  return value != null && Number.isFinite(value) && value >= 0 ? value.toFixed(1) : '—';
}

export function formatGigahertz(ghz: number | null | undefined): string {
  if (ghz == null || !Number.isFinite(ghz) || ghz <= 0) return '— GHz';
  return `${ghz.toFixed(2)} GHz`;
}

export function formatCompactCount(n: number | null | undefined): string {
  if (n == null || !Number.isFinite(n) || n < 0) return '—';
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)}M`;
  if (n >= 10_000) return `${Math.round(n / 1_000)}k`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}k`;
  return `${Math.round(n)}`;
}

export function formatIops(iops: number | null | undefined): string {
  if (iops == null || !Number.isFinite(iops) || iops < 0) return '— IOPS';
  return `${formatCompactCount(iops)} IOPS`;
}

export function formatStorageCapacity(
  usedGb: number | null | undefined,
  totalGb: number | null | undefined,
): string | null {
  if (
    usedGb == null || totalGb == null ||
    !Number.isFinite(usedGb) || !Number.isFinite(totalGb) ||
    usedGb < 0 || totalGb <= 0
  ) {
    return null;
  }
  if (totalGb >= 1000) {
    return `${(usedGb / 1024).toFixed(1)}/${(totalGb / 1024).toFixed(1)} TB`;
  }
  return `${Math.round(usedGb)}/${Math.round(totalGb)} GB`;
}

export function formatGpuMemRatioGb(
  usedMb: number | null | undefined,
  totalMb: number | null | undefined,
): string | null {
  if (
    usedMb == null || totalMb == null ||
    !Number.isFinite(usedMb) || !Number.isFinite(totalMb) ||
    usedMb < 0 || totalMb <= 0
  ) {
    return null;
  }
  return `${(usedMb / 1024).toFixed(1)}/${(totalMb / 1024).toFixed(1)} GB`;
}

export function formatMemMbAsGb(mb: number | null | undefined): string | null {
  if (mb == null || !Number.isFinite(mb) || mb < 0) return null;
  return `${(mb / 1024).toFixed(1)} GB`;
}

export function formatWholePercent(pct: number | null | undefined): string | null {
  if (pct == null || !Number.isFinite(pct)) return null;
  return `${Math.round(clampPercent(pct))}%`;
}

/** Human-readable label for card ids that do not resolve to a known metric. */
export function fallbackCardLabel(id: string): string {
  return id
    .replace(/^(gpu|disk|net)_/, '')
    .replace(/_/g, ' ')
    .replace(/\b\w/g, (c) => c.toUpperCase());
}

export function gpuVendorLabel(vendor: string): string {
  if (vendor === 'nvidia') return 'NVIDIA';
  if (vendor === 'intel') return 'Intel';
  if (vendor === 'amd') return 'AMD';
  return 'GPU';
}

/** Quiet metadata chip: telemetry readings sit on the card as small mono
 *  pills, never as bordered form fields. Rounded to a full pill so a row of
 *  them reads as one instrument strip rather than a stack of boxes. */
export const badgeStyle: CSSProperties = {
  background: 'rgba(255, 255, 255, 0.05)',
  border: '1px solid rgba(255, 255, 255, 0.09)',
  padding: '2px 7px',
  lineHeight: '16px',
  borderRadius: radius.pill,
  fontSize: type.micro,
  fontFamily: fontMono,
  color: textSecondary,
  fontWeight: 500,
  display: 'inline-block',
  maxWidth: '100%',
  whiteSpace: 'normal',
  overflowWrap: 'anywhere',
  // Readings are live numbers; tabular figures stop them twitching.
  fontVariantNumeric: 'tabular-nums',
};

export function gpuVendorBadgeStyle(vendor: string): CSSProperties {
  let border = '1px solid rgba(255, 255, 255, 0.12)';
  let background = 'rgba(255, 255, 255, 0.06)';
  let color = textPrimary;
  if (vendor === 'nvidia') {
    border = '1px solid rgba(46, 204, 113, 0.45)';
    background = 'rgba(46, 204, 113, 0.12)';
    color = '#8FE9B7';
  } else if (vendor === 'intel') {
    border = '1px solid rgba(52, 152, 219, 0.45)';
    background = 'rgba(52, 152, 219, 0.12)';
    color = '#9FD1F7';
  } else if (vendor === 'amd') {
    border = '1px solid rgba(231, 76, 60, 0.45)';
    background = 'rgba(231, 76, 60, 0.12)';
    color = '#FFB0A8';
  }
  return {
    ...badgeStyle,
    border,
    background,
    color,
  };
}
