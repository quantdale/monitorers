import React, { useEffect, useState } from 'react';
import { synthAudio } from '../synthAudio';

export interface CoreEqualizerProps {
  cores: number[];
  cpuName: string;
  accentColor?: string;
}

const SEGMENTS = 12;

/**
 * Interactive 16-core glowing LED synth equalizer bars with peak-hold dots,
 * hover tooltips, click-to-pin core inspection, and live MHz shimmer.
 */
export const CoreEqualizer: React.FC<CoreEqualizerProps> = ({
  cores,
  cpuName,
}) => {
  const [peaks, setPeaks] = useState<number[]>(() => cores.map((c) => c));
  const [hoveredIdx, setHoveredIdx] = useState<number | null>(null);
  const [pinnedIdx, setPinnedIdx] = useState<number | null>(null);

  useEffect(() => {
    setPeaks((prev) =>
      cores.map((val, idx) => {
        const oldPeak = prev[idx] ?? val;
        if (val >= oldPeak) return val;
        // Smooth peak-hold gravity decay
        return Math.max(val, Math.round(oldPeak - 2.4));
      }),
    );
  }, [cores]);

  const activeIdx = hoveredIdx ?? pinnedIdx;
  const avgLoad =
    cores.length > 0
      ? Math.round(cores.reduce((sum, v) => sum + v, 0) / cores.length)
      : 0;
  const peakCoreVal = cores.length > 0 ? Math.max(...cores) : 0;

  const estimateFreqGhz = (load: number, idx: number): string => {
    const base = idx < 8 ? 3.4 : 2.6;
    const boost = idx < 8 ? 2.15 : 1.45;
    return (base + (load / 100) * boost).toFixed(2);
  };

  return (
    <section className="pl-panel pl-eq-panel">
      <div className="pl-panel-head">
        <div>
          <div className="pl-eyebrow">SYNTH CORE MATRIX · 16 CHANNELS</div>
          <h3 className="pl-panel-title">{cpuName}</h3>
        </div>
        <div className="pl-eq-stats">
          <div className="pl-stat-chip">
            <span className="pl-stat-chip-k">AVG</span>
            <span className="pl-stat-chip-v">{avgLoad}%</span>
          </div>
          <div className="pl-stat-chip">
            <span className="pl-stat-chip-k">PEAK</span>
            <span className="pl-stat-chip-v">{peakCoreVal}%</span>
          </div>
        </div>
      </div>

      <div className="pl-eq-deck" role="list" aria-label="16-core CPU equalizer">
        {cores.map((load, idx) => {
          const litCount = Math.round((load / 100) * SEGMENTS);
          const peakSeg = Math.max(
            0,
            Math.min(SEGMENTS - 1, Math.round(((peaks[idx] ?? load) / 100) * (SEGMENTS - 1))),
          );
          const isSelected = activeIdx === idx;
          const isPCore = idx < 8;

          return (
            <button
              key={idx}
              type="button"
              role="listitem"
              className={`pl-eq-col ${isSelected ? 'is-selected' : ''}`}
              onMouseEnter={() => setHoveredIdx(idx)}
              onMouseLeave={() => setHoveredIdx(null)}
              onFocus={() => setHoveredIdx(idx)}
              onBlur={() => setHoveredIdx(null)}
              onClick={() => {
                synthAudio.playRotaryClick(0.75 + idx * 0.04);
                setPinnedIdx((prev) => (prev === idx ? null : idx));
              }}
              aria-label={`Core ${idx + 1}: ${load}% at ${estimateFreqGhz(load, idx)} GHz`}
            >
              <div className="pl-eq-bars">
                {Array.from({ length: SEGMENTS }, (_, segIdx) => {
                  // segIdx 0 is bottom, SEGMENTS-1 is top
                  const isLit = segIdx < litCount;
                  const isPeakDot = segIdx === peakSeg && (peaks[idx] ?? 0) > 6;
                  const tier =
                    segIdx >= 10 ? 'hot' : segIdx >= 7 ? 'warm' : 'cool';
                  return (
                    <span
                      key={segIdx}
                      className={`pl-eq-seg tier-${tier} ${isLit ? 'is-lit' : ''} ${isPeakDot ? 'is-peak' : ''}`}
                    />
                  );
                })}
              </div>
              <span className={`pl-eq-core-id ${isPCore ? 'is-pcore' : ''}`}>
                {String(idx + 1).padStart(2, '0')}
              </span>
            </button>
          );
        })}
      </div>

      <div className="pl-eq-inspector">
        {activeIdx !== null ? (
          <>
            <span className="pl-inspector-badge">
              CORE {String(activeIdx + 1).padStart(2, '0')} · {activeIdx < 8 ? 'P-CORE' : 'E-CORE'}
            </span>
            <span className="pl-inspector-metric">
              LOAD <strong>{cores[activeIdx]}%</strong>
            </span>
            <span className="pl-inspector-metric">
              PEAK <strong>{peaks[activeIdx] ?? cores[activeIdx]}%</strong>
            </span>
            <span className="pl-inspector-metric">
              CLOCK <strong>{estimateFreqGhz(cores[activeIdx], activeIdx)} GHz</strong>
            </span>
          </>
        ) : (
          <span className="pl-inspector-hint">
            Hover or click any LED channel to inspect live core load &amp; frequency shimmer.
          </span>
        )}
      </div>
    </section>
  );
};
