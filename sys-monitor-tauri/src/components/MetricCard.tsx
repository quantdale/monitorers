import { lazy, memo, Suspense, useMemo } from 'react';
import { Cpu, GripVertical, HardDrive, MemoryStick, Monitor, Network } from 'lucide-react';
import type { DraggableAttributes, DraggableSyntheticListeners } from '@dnd-kit/core';
import type { ViewMode } from '../utils';
import { historyMinMax } from '../utils';
import { computeChartPoints, type ChartPoint } from '../chartPoints';
import { formatPercentRange } from '../cards/formatters';
import { buildDualSeriesChartLabel, buildSingleSeriesChartLabel } from '../cards/chartLabels';
import type { MetricValue } from '../types/metrics';
import {
  cardShell,
  fontMono,
  radius,
  surfaceSunken,
  textFaint,
  textMuted,
  textPrimary,
  textSecondary,
  type,
} from '../design/tokens';

const MAX_CHART_POINTS = 300;

/** Shared identity for the default y-domain — a fresh `[0, 100]` literal per
 * render would defeat MetricChart's prop-level memo. */
const DEFAULT_Y_DOMAIN: [number, number | 'auto'] = [0, 100];

// Recharts (with its d3 tree) is the heaviest dependency: load the chart
// body off the critical path. Titles, values, badges and the data-chart-*
// metadata attributes stay synchronous so tests and E2E never wait on this
// chunk to assert card state.
const MetricChart = lazy(() => import('./MetricChart').then((m) => ({ default: m.MetricChart })));

/** Accessible placeholder while the chart chunk loads; reserves the exact
 * chart box so nothing shifts when the real chart mounts. The muted token
 * keeps the status text above the WCAG AA 4.5:1 bar. */
function ChartLoading({ height }: { height: number | '100%' }) {
  return (
    <div
      role="status"
      aria-label="Rendering chart"
      style={{ width: '100%', height, display: 'flex', alignItems: 'center', justifyContent: 'center' }}
    >
      <span style={{ color: textMuted, fontSize: type.micro, fontFamily: fontMono }}>Rendering chart…</span>
    </div>
  );
}

interface DragHandleProps {
  attributes: DraggableAttributes;
  listeners: DraggableSyntheticListeners;
}

interface Props {
  id: string;
  title: string;
  /** Optional model/identity line under the title. Presentation only. */
  subtitle?: string;
  value: string;
  /** Optional small label rendered just before the big value ("Active Time
   *  42.0%" splits into a muted label + a large number, the label-over-value
   *  hierarchy from the reference lock). The trailing space is part of the
   *  label text so card textContent still reads `"Active Time 42.0%"`. */
  valueLabel?: string;
  history?: MetricValue[];
  timestamps?: number[];
  color: string;
  yDomain?: [number, number | 'auto'];
  badge?: React.ReactNode;
  viewMode: ViewMode;
  isDragging?: boolean;
  dragHandleProps?: DragHandleProps;
  /** Second series for dual-line charts (e.g. network upload/download). No fill, line only. */
  secondaryHistory?: MetricValue[];
  secondaryColor?: string;
  /** Default/tile/list scale line. Percent cards derive one from the window; network passes a throughput peak. */
  rangeCaption?: string;
}

/** rgba() string for a series hue at a given alpha — cards tint their own
 *  chrome (rim, well glow, dot) in the metric's colour so the seven cards read
 *  as one system with per-channel identity rather than seven grey rectangles. */
function tint(color: string, alpha: number): string {
  const hex = color.replace('#', '');
  const full = hex.length === 3 ? hex.split('').map((c) => c + c).join('') : hex;
  const r = Number.parseInt(full.slice(0, 2), 16);
  const g = Number.parseInt(full.slice(2, 4), 16);
  const b = Number.parseInt(full.slice(4, 6), 16);
  return `rgba(${r}, ${g}, ${b}, ${alpha})`;
}

export const MetricCard = memo(function MetricCard({
  id,
  title,
  subtitle,
  value,
  valueLabel,
  history,
  timestamps,
  color,
  yDomain = DEFAULT_Y_DOMAIN,
  badge,
  viewMode,
  isDragging,
  dragHandleProps,
  secondaryHistory,
  secondaryColor,
  rangeCaption,
}: Props) {
  const hasChart = history != null && history.length > 0;
  const hasSecondary = secondaryHistory != null && secondaryHistory.length > 0 && secondaryColor != null;
  // The channel the chart actually plots: the secondary series participates
  // only when it is real (non-empty AND colored). Hoisted out of the memo so
  // the dependency array is static and exhaustive-deps-checkable while keeping
  // the identity rule below — when hasSecondary is false the secondary channel
  // is not read at all, so its churn must not recompute identical points.
  const secondarySeries = hasSecondary ? secondaryHistory : undefined;

  // Resampling a full ring (up to MAX_HISTORY=3600 samples) down to chart
  // points runs per card on every render. The channel arrays keep stable
  // identities across scalar-only live ticks (see useMetrics' windowed
  // memo), so keying this memo on them skips the extrema resample for the
  // three non-full ticks between history commits and after unrelated
  // re-renders (drag, sidebar toggles) — it only recomputes when that
  // series' data or alignment actually changed.
  const chart = useMemo(() => {
    if (!hasChart) {
      return {
        data: [] as ChartPoint[],
        metadata: {
          'data-chart-point-count': 0,
          'data-chart-gap-count': 0,
          'data-chart-start-ts': '' as string | number,
          'data-chart-latest-ts': '' as string | number,
          'data-chart-span-ms': 0,
        },
      };
    }
    const data = computeChartPoints({
      history: history!,
      timestamps,
      secondaryHistory: secondarySeries,
      maxPoints: MAX_CHART_POINTS,
    });
    return {
      data,
      metadata: {
        'data-chart-point-count': data.length,
        'data-chart-gap-count': data.filter((point) => point.v == null).length,
        'data-chart-start-ts': data[0]?.t ?? '',
        'data-chart-latest-ts': data[data.length - 1]?.t ?? '',
        'data-chart-span-ms': data.length > 1 ? data[data.length - 1].t - data[0].t : 0,
      },
    };
  }, [hasChart, history, timestamps, secondarySeries]);
  const { data, metadata: chartMetadata } = chart;

  // List-view min/max scans the whole window per render; same identity-based skip.
  const listMinMax = useMemo(() => history?.some(Number.isFinite)
    ? historyMinMax(history)
    : { min: Number.NaN, max: Number.NaN }, [history]);

  // The chart is a graphic, not a control: it gets an accessible name that
  // carries what a sighted user reads off the shape (current value plus the
  // visible min/max) instead of being an unnamed, focusable `application`
  // widget with an empty <title>.
  //
  // The "now" figure is read from the chart data's own latest point, NOT from
  // the live `value` prop: live scalars merge on every ~250 ms tick, and a
  // label derived from them would change 4x per second and defeat
  // MetricChart's memo — re-mounting the Recharts subtree on every tick is the
  // single largest main-thread cost this app has (see the fan-out guard in
  // MetricChart.test.tsx). Keyed on `data`, the label changes only when the
  // window's committed samples do (~1 Hz).
  const resolvedChartLabel = useMemo(() => {
    const latest = data[data.length - 1];
    return secondaryColor != null
      ? buildDualSeriesChartLabel(title, latest?.v ?? null, latest?.v2 ?? null)
      : buildSingleSeriesChartLabel(title, latest?.v ?? null, listMinMax.min, listMinMax.max);
  }, [data, secondaryColor, title, listMinMax.min, listMinMax.max]);

  const dragHandle = (
    <button
      type="button"
      className="drag-handle"
      data-testid={`drag-handle-${id}`}
      {...(dragHandleProps?.attributes ?? {})}
      {...(dragHandleProps?.listeners ?? {})}
      aria-label={`Reorder ${title} card`}
      style={{ padding: 6, minWidth: 28, minHeight: 30, display: 'flex', alignItems: 'center', justifyContent: 'center', color: textFaint, userSelect: 'none', background: 'transparent', border: 0, borderRadius: radius.chip, touchAction: 'none' }}
      title={`Reorder ${title} card`}
    >
      <GripVertical size={16} aria-hidden="true" />
    </button>
  );

  const scaleCaption = rangeCaption ?? formatPercentRange(listMinMax.min, listMinMax.max);
  const ChannelIcon = id === 'cpu' ? Cpu : id === 'memory' ? MemoryStick : id === 'network' ? Network : id.startsWith('disk_') ? HardDrive : Monitor;

  if (viewMode === 'list') {
    return (
      <div
        className="metric-card metric-list-card"
        data-testid={`metric-card-${id}`}
        style={{
          ...cardShell,
          borderRadius: 12,
          borderColor: 'rgba(255, 255, 255, 0.08)',
          boxShadow: `inset 3px 0 0 ${color}, ${cardShell.boxShadow}`,
          backgroundImage: `linear-gradient(90deg, ${tint(color, 0.075)}, transparent 24%)`,
          opacity: isDragging ? 0.5 : 1,
          overflow: 'hidden',
        }}
      >
        <div className="metric-list-grid">
          <div className="metric-list-drag" style={{ display: 'flex', alignItems: 'center', justifyContent: 'center' }}>
            {dragHandle}
          </div>

          {/* Zone 1: Hardware identity (channel icon + title + optional model subtitle) */}
          <div
            className="metric-list-identity"
            style={{
              display: 'flex',
              alignItems: 'center',
              gap: 10,
              minWidth: 0,
              overflowWrap: 'anywhere',
            }}
          >
            <span
              aria-hidden="true"
              style={{
                display: 'inline-flex',
                alignItems: 'center',
                justifyContent: 'center',
                width: 30,
                height: 30,
                flexShrink: 0,
                borderRadius: radius.control,
                color,
                background: tint(color, 0.13),
              }}
            >
              <ChannelIcon size={15} />
            </span>
            <div style={{ minWidth: 0, flex: 1 }}>
              <div
                data-testid={`metric-title-${id}`}
                title={subtitle ? `${title} — ${subtitle}` : title}
                style={{
                  color: textPrimary,
                  fontSize: type.body,
                  fontWeight: 650,
                  lineHeight: 1.3,
                  overflowWrap: 'anywhere',
                }}
              >
                {title}
              </div>
              {subtitle && (
                <div
                  title={subtitle}
                  style={{
                    color: textMuted,
                    fontSize: type.micro,
                    lineHeight: 1.35,
                    overflowWrap: 'anywhere',
                  }}
                >
                  {subtitle}
                </div>
              )}
            </div>
          </div>

          {/* Zone 2: Aligned primary numeral + window range */}
          <div
            className="metric-list-metric"
            style={{
              display: 'flex',
              flexDirection: 'column',
              justifyContent: 'center',
              gap: 2,
              minWidth: 0,
              overflowWrap: 'anywhere',
            }}
          >
            {value !== '' && (
              <div
                style={{
                  display: 'flex',
                  alignItems: 'baseline',
                  gap: 6,
                  flexWrap: 'wrap',
                  minWidth: 0,
                }}
              >
                <span
                  data-testid={`metric-primary-${id}`}
                  style={{
                    color: textPrimary,
                    fontSize: 21,
                    fontWeight: 680,
                    fontFamily: fontMono,
                    fontVariantNumeric: 'tabular-nums',
                    letterSpacing: '-0.03em',
                    lineHeight: 1.15,
                  }}
                >
                  {value}
                </span>
                {valueLabel !== undefined && (
                  <span style={{ color: textMuted, fontSize: type.micro, fontWeight: 500 }}>
                    {valueLabel}
                  </span>
                )}
              </div>
            )}
            {scaleCaption !== '' && (
              <span
                data-testid={`metric-range-${id}`}
                style={{
                  fontSize: type.micro,
                  color: textMuted,
                  fontFamily: fontMono,
                  fontVariantNumeric: 'tabular-nums',
                  lineHeight: 1.35,
                  overflowWrap: 'anywhere',
                }}
              >
                {scaleCaption}
              </span>
            )}
          </div>

          {/* Zone 3: Rich hardware telemetry pills (temp, RAM, R/W, ↓/↑, NVML) */}
          <div
            className="metric-list-badges"
            data-testid={`metric-badges-${id}`}
            style={{
              display: 'flex',
              alignItems: 'center',
              alignContent: 'center',
              gap: '5px 5px',
              flexWrap: 'wrap',
              minWidth: 0,
            }}
          >
            {badge}
          </div>

          {/* Zone 4: Inset sparkline well */}
          <div
            className="metric-list-chart"
            style={{
              borderRadius: radius.control,
              border: '1px solid rgba(255, 255, 255, 0.06)',
              background: `linear-gradient(180deg, ${tint(color, 0.09)}, rgba(0,0,0,0) 72%), ${surfaceSunken}`,
              padding: '4px 4px',
              overflow: 'hidden',
              minWidth: 0,
            }}
          >
            {hasChart && (
              <div data-testid={`metric-chart-${id}`} {...chartMetadata} style={{ width: '100%', height: '100%' }}>
                <Suspense fallback={<ChartLoading height="100%" />}>
                  <MetricChart
                    data={data}
                    yDomain={yDomain}
                    color={color}
                    secondaryColor={secondaryColor}
                    hasSecondary={hasSecondary}
                    showTimeAxis={false}
                    label={resolvedChartLabel}
                  />
                </Suspense>
              </div>
            )}
          </div>
        </div>
      </div>
    );
  }

  // Default view: compact full-width detail cards (~200px tall on desktop)
  // placing identity, aligned primary readout + range, and telemetry badges in
  // one responsive header bar above a full-width time-axis chart.
  if (viewMode === 'default') {
    return (
      <div
        className="metric-card metric-default-card"
        data-testid={`metric-card-${id}`}
        style={{
          ...cardShell,
          borderRadius: 14,
          padding: '12px 16px 12px',
          borderColor: tint(color, 0.28),
          backgroundImage: `radial-gradient(ellipse at top right, ${tint(color, 0.065)}, transparent 60%)`,
          opacity: isDragging ? 0.5 : 1,
          display: 'flex',
          flexDirection: 'column',
        }}
      >
        <div className="metric-default-header" data-testid={`metric-header-${id}`}>
          <div
            className="metric-default-identity"
            style={{ display: 'flex', alignItems: 'center', gap: 10, minWidth: 0 }}
          >
            <span
              aria-hidden="true"
              style={{
                display: 'inline-flex',
                alignItems: 'center',
                justifyContent: 'center',
                width: 30,
                height: 30,
                flexShrink: 0,
                borderRadius: radius.control,
                color,
                background: tint(color, 0.12),
              }}
            >
              <ChannelIcon size={16} />
            </span>
            <div style={{ flex: 1, minWidth: 0, display: 'flex', flexDirection: 'column', justifyContent: 'center' }}>
              <div
                data-testid={`metric-title-${id}`}
                title={title}
                style={{
                  color: textPrimary,
                  fontSize: type.body,
                  fontWeight: 650,
                  lineHeight: '18px',
                  whiteSpace: 'nowrap',
                  overflow: 'hidden',
                  textOverflow: 'ellipsis',
                }}
              >
                {title}
              </div>
              {subtitle && (
                <div
                  title={subtitle}
                  style={{
                    color: textMuted,
                    fontSize: type.micro,
                    lineHeight: '15px',
                    whiteSpace: 'nowrap',
                    overflow: 'hidden',
                    textOverflow: 'ellipsis',
                  }}
                >
                  {subtitle}
                </div>
              )}
            </div>
          </div>

          <div
            className="metric-default-metric"
            data-testid={`metric-value-${id}`}
            style={{
              display: 'flex',
              flexDirection: 'column',
              justifyContent: 'center',
              gap: 2,
              minWidth: 0,
            }}
          >
            {value !== '' && (
              <div
                style={{
                  display: 'flex',
                  alignItems: 'baseline',
                  gap: 6,
                  minWidth: 0,
                  whiteSpace: 'nowrap',
                  overflow: 'hidden',
                  textOverflow: 'ellipsis',
                }}
              >
                {valueLabel !== undefined && (
                  <span style={{ color: textMuted, fontSize: type.micro, fontWeight: 500, flexShrink: 0 }}>
                    {valueLabel}{' '}
                  </span>
                )}
                <span
                  data-testid={`metric-primary-${id}`}
                  style={{
                    color: textPrimary,
                    fontSize: 22,
                    fontWeight: 680,
                    fontFamily: fontMono,
                    fontVariantNumeric: 'tabular-nums',
                    letterSpacing: '-0.03em',
                    lineHeight: '26px',
                  }}
                >
                  {value}
                </span>
              </div>
            )}
            {scaleCaption !== '' && (
              <div
                data-testid={`metric-range-${id}`}
                title={scaleCaption}
                style={{
                  color: textMuted,
                  fontSize: type.micro,
                  fontFamily: fontMono,
                  lineHeight: '15px',
                  fontVariantNumeric: 'tabular-nums',
                  whiteSpace: 'nowrap',
                  overflow: 'hidden',
                  textOverflow: 'ellipsis',
                }}
              >
                {scaleCaption}
              </div>
            )}
          </div>

          <div
            className="metric-default-badges"
            data-testid={`metric-badges-${id}`}
            style={{
              display: 'flex',
              alignItems: 'center',
              alignContent: 'center',
              gap: '5px 5px',
              flexWrap: 'wrap',
              minWidth: 0,
            }}
          >
            {badge}
          </div>

          <div className="metric-default-drag">
            {dragHandle}
          </div>
        </div>

        {hasChart && (
          <div
            data-testid={`metric-chart-${id}`}
            {...chartMetadata}
            style={{
              width: '100%',
              height: 118,
              flexShrink: 0,
              position: 'relative',
              borderRadius: radius.control,
              background: `linear-gradient(180deg, ${tint(color, 0.07)}, rgba(0,0,0,0) 68%)`,
            }}
          >
            <Suspense fallback={<ChartLoading height={118} />}>
              <MetricChart
                data={data}
                yDomain={yDomain}
                color={color}
                secondaryColor={secondaryColor}
                hasSecondary={hasSecondary}
                showTimeAxis
                label={resolvedChartLabel}
              />
            </Suspense>
          </div>
        )}
      </div>
    );
  }

  // Tile view uses a standardized 5-band vertical anatomy so every hardware
  // tile aligns its header, primary readout, telemetry badges, chart, and
  // range footer to the same vertical coordinates — and live value width
  // changes (e.g. "9 KiB/s" → "38 KiB/s") can never wrap badges into a new
  // row and shift the chart downward.
  return (
    <div
      className="metric-card"
      data-testid={`metric-card-${id}`}
      style={{
        ...cardShell,
        padding: '16px 18px 14px',
        height: viewMode === 'tile' ? '100%' : undefined,
        borderColor: tint(color, 0.3),
        backgroundImage: `radial-gradient(ellipse at top right, ${tint(color, 0.07)}, transparent 65%)`,
        opacity: isDragging ? 0.5 : 1,
        display: 'flex',
        flexDirection: 'column',
      }}
    >
      {/* Band 1: Fixed-height header (icon + 1-line title / optional 1-line subtitle + drag handle) */}
      <div
        data-testid={`metric-header-${id}`}
        style={{
          display: 'flex',
          alignItems: 'center',
          gap: 10,
          height: 36,
          marginBottom: 8,
          minWidth: 0,
          flexShrink: 0,
        }}
      >
        <span aria-hidden="true" style={{ display: 'inline-flex', alignItems: 'center', justifyContent: 'center', width: 30, height: 30, flexShrink: 0, borderRadius: radius.control, color, background: tint(color, 0.12) }}>
          <ChannelIcon size={16} />
        </span>
        <div style={{ flex: 1, minWidth: 0, display: 'flex', flexDirection: 'column', justifyContent: 'center' }}>
          <div
            data-testid={`metric-title-${id}`}
            title={title}
            style={{
              color: textSecondary,
              fontSize: type.label,
              fontWeight: 650,
              lineHeight: '17px',
              whiteSpace: 'nowrap',
              overflow: 'hidden',
              textOverflow: 'ellipsis',
            }}
          >
            {title}
          </div>
          {subtitle && (
            <div
              title={subtitle}
              style={{
                color: textMuted,
                fontSize: type.micro,
                lineHeight: '15px',
                whiteSpace: 'nowrap',
                overflow: 'hidden',
                textOverflow: 'ellipsis',
              }}
            >
              {subtitle}
            </div>
          )}
        </div>
        {dragHandle}
      </div>

      {/* Band 2: Fixed-height primary readout (reserved micro-label slot + single-line big numeral) */}
      <div
        data-testid={`metric-value-${id}`}
        style={{
          display: 'flex',
          flexDirection: 'column',
          justifyContent: 'flex-end',
          gap: 2,
          height: 54,
          marginBottom: 10,
          minWidth: 0,
          flexShrink: 0,
        }}
      >
        <span
          aria-hidden={valueLabel === undefined || undefined}
          style={{
            color: textMuted,
            fontSize: type.micro,
            lineHeight: '14px',
            height: 14,
            whiteSpace: 'nowrap',
            overflow: 'hidden',
            textOverflow: 'ellipsis',
          }}
        >
          {valueLabel !== undefined ? `${valueLabel} ` : ''}
        </span>
        {value !== '' && (
          <span
            data-testid={`metric-primary-${id}`}
            style={{
              color: textPrimary,
              fontSize: type.metric,
              fontWeight: 650,
              fontFamily: fontMono,
              fontVariantNumeric: 'tabular-nums',
              letterSpacing: '-0.035em',
              lineHeight: '38px',
              height: 38,
              whiteSpace: 'nowrap',
              overflow: 'hidden',
              textOverflow: 'ellipsis',
            }}
          >
            {value}
          </span>
        )}
      </div>

      {/* Band 3: Dedicated 2-row telemetry badge strip (decoupled from primary readout so value
          width churn never forces a wrap or pushes the chart downward) */}
      <div
        data-testid={`metric-badges-${id}`}
        style={{
          display: 'flex',
          alignItems: 'flex-start',
          alignContent: 'flex-start',
          gap: '6px 5px',
          flexWrap: 'wrap',
          minHeight: 50,
          marginBottom: 12,
          minWidth: 0,
          flexShrink: 0,
        }}
      >
        {badge}
      </div>

      {/* Band 4: Fixed-height chart */}
      {hasChart && (
        <div
          data-testid={`metric-chart-${id}`}
          {...chartMetadata}
          style={{
            width: '100%',
            height: 148,
            flexShrink: 0,
            position: 'relative',
            borderRadius: radius.control,
            background: `linear-gradient(180deg, ${tint(color, 0.07)}, rgba(0,0,0,0) 65%)`,
          }}
        >
        <Suspense fallback={<ChartLoading height={148} />}>
          <MetricChart
            data={data}
            yDomain={yDomain}
            color={color}
            secondaryColor={secondaryColor}
            hasSecondary={hasSecondary}
            showTimeAxis
            label={resolvedChartLabel}
          />
        </Suspense>
        </div>
      )}

      {/* Band 5: Fixed-height single-line range footer */}
      <div
        data-testid={scaleCaption !== '' ? `metric-range-${id}` : undefined}
        title={scaleCaption || undefined}
        style={{
          marginTop: 10,
          height: 16,
          lineHeight: '16px',
          color: textMuted,
          fontSize: type.micro,
          fontFamily: fontMono,
          fontVariantNumeric: 'tabular-nums',
          position: 'relative',
          whiteSpace: 'nowrap',
          overflow: 'hidden',
          textOverflow: 'ellipsis',
          flexShrink: 0,
        }}
      >
        {scaleCaption}
      </div>
    </div>
  );
});
