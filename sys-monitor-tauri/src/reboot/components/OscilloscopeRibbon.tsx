import React, { useEffect, useRef, useState } from 'react';
import { Pause, Play } from 'lucide-react';
import type { PulseHistoryBuffers } from '../usePulseTelemetry';
import { synthAudio } from '../synthAudio';

export interface OscilloscopeRibbonProps {
  history: PulseHistoryBuffers;
  paused: boolean;
  onTogglePaused: () => void;
  compact?: boolean;
}

type WaveKey = 'cpu' | 'gpu' | 'ram' | 'thermal';

interface WaveConfig {
  key: WaveKey;
  label: string;
  cssVar: string;
  fallbackColor: string;
  unit: string;
}

const WAVES: WaveConfig[] = [
  { key: 'cpu', label: 'CPU', cssVar: '--pl-accent-cpu', fallbackColor: '#FF5A1F', unit: '%' },
  { key: 'gpu', label: 'GPU', cssVar: '--pl-accent-gpu', fallbackColor: '#2B6CB0', unit: '%' },
  { key: 'ram', label: 'RAM', cssVar: '--pl-accent-ram', fallbackColor: '#12B886', unit: '%' },
  { key: 'thermal', label: 'THERM', cssVar: '--pl-accent-thermal', fallbackColor: '#F59F00', unit: '°C' },
];

/**
 * High-DPI HTML5 <canvas> live multi-wave glowing telemetry ribbon
 * with smooth Catmull-Rom-like quadratic splines, phosphor glow, scanhead
 * dots, Play/Pause, and individual wave channel toggles.
 */
export const OscilloscopeRibbon: React.FC<OscilloscopeRibbonProps> = ({
  history,
  paused,
  onTogglePaused,
  compact = false,
}) => {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const [enabled, setEnabled] = useState<Record<WaveKey, boolean>>({
    cpu: true,
    gpu: true,
    ram: true,
    thermal: true,
  });

  const toggleWave = (key: WaveKey) => {
    synthAudio.playRotaryClick(1.1);
    setEnabled((prev) => ({ ...prev, [key]: !prev[key] }));
  };

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const ctx = canvas.getContext('2d');
    if (!ctx) return;

    const dpr = Math.max(1, window.devicePixelRatio || 1);
    const rect = canvas.getBoundingClientRect();
    const width = Math.max(240, Math.floor(rect.width));
    const height = Math.max(140, Math.floor(rect.height));

    if (canvas.width !== Math.floor(width * dpr) || canvas.height !== Math.floor(height * dpr)) {
      canvas.width = Math.floor(width * dpr);
      canvas.height = Math.floor(height * dpr);
    }

    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);

    const styles = getComputedStyle(document.documentElement);
    const scopeBg = styles.getPropertyValue('--pl-scope-bg').trim() || '#141922';
    const gridColor = styles.getPropertyValue('--pl-scope-grid').trim() || 'rgba(255,255,255,0.08)';

    // Background fill
    ctx.fillStyle = scopeBg;
    ctx.fillRect(0, 0, width, height);

    // Subtle oscilloscope graticule grid
    const padX = 16;
    const padY = 16;
    const plotW = width - padX * 2;
    const plotH = height - padY * 2;

    ctx.strokeStyle = gridColor;
    ctx.lineWidth = 1;
    ctx.beginPath();
    for (let i = 0; i <= 4; i += 1) {
      const y = padY + (plotH * i) / 4;
      ctx.moveTo(padX, y);
      ctx.lineTo(width - padX, y);
    }
    for (let i = 0; i <= 10; i += 1) {
      const x = padX + (plotW * i) / 10;
      ctx.moveTo(x, padY);
      ctx.lineTo(x, height - padY);
    }
    ctx.stroke();

    // Draw each active wave
    for (const wave of WAVES) {
      if (!enabled[wave.key]) continue;
      const series = history[wave.key];
      if (!series || series.length < 2) continue;

      const color = styles.getPropertyValue(wave.cssVar).trim() || wave.fallbackColor;
      const pts = series.map((val, idx) => {
        const x = padX + (idx / (series.length - 1)) * plotW;
        const norm = Math.max(0, Math.min(100, val)) / 100;
        const y = padY + plotH * (1 - norm);
        return { x, y };
      });

      // Soft translucent area under the curve
      ctx.save();
      ctx.beginPath();
      ctx.moveTo(pts[0].x, height - padY);
      ctx.lineTo(pts[0].x, pts[0].y);
      for (let i = 1; i < pts.length - 1; i += 1) {
        const midX = (pts[i].x + pts[i + 1].x) / 2;
        const midY = (pts[i].y + pts[i + 1].y) / 2;
        ctx.quadraticCurveTo(pts[i].x, pts[i].y, midX, midY);
      }
      const last = pts[pts.length - 1];
      ctx.lineTo(last.x, last.y);
      ctx.lineTo(last.x, height - padY);
      ctx.closePath();

      const grad = ctx.createLinearGradient(0, padY, 0, height - padY);
      grad.addColorStop(0, color);
      grad.addColorStop(1, 'transparent');
      ctx.globalAlpha = 0.14;
      ctx.fillStyle = grad;
      ctx.fill();
      ctx.restore();

      // Glowing phosphor ribbon stroke
      ctx.save();
      ctx.beginPath();
      ctx.moveTo(pts[0].x, pts[0].y);
      for (let i = 1; i < pts.length - 1; i += 1) {
        const midX = (pts[i].x + pts[i + 1].x) / 2;
        const midY = (pts[i].y + pts[i + 1].y) / 2;
        ctx.quadraticCurveTo(pts[i].x, pts[i].y, midX, midY);
      }
      ctx.lineTo(last.x, last.y);
      ctx.strokeStyle = color;
      ctx.lineWidth = 2.6;
      ctx.lineJoin = 'round';
      ctx.lineCap = 'round';
      ctx.shadowColor = color;
      ctx.shadowBlur = 12;
      ctx.stroke();

      // Bright live scanhead dot
      ctx.beginPath();
      ctx.arc(last.x, last.y, 4.2, 0, Math.PI * 2);
      ctx.fillStyle = '#FFFFFF';
      ctx.fill();
      ctx.lineWidth = 2.2;
      ctx.strokeStyle = color;
      ctx.stroke();
      ctx.restore();
    }
  }, [history, enabled, compact]);

  return (
    <section className={`pl-panel pl-scope-panel ${compact ? 'is-compact' : ''}`}>
      <div className="pl-panel-head">
        <div>
          <div className="pl-eyebrow">LIVE OSCILLOSCOPE RIBBON · 60-TICK BUFFER</div>
          <h3 className="pl-panel-title">Multi-Wave Telemetry Deck</h3>
        </div>
        <div className="pl-scope-controls">
          {WAVES.map((w) => {
            const latest = history[w.key].at(-1) ?? 0;
            const isOn = enabled[w.key];
            return (
              <button
                key={w.key}
                type="button"
                className={`pl-wave-toggle ${isOn ? 'is-on' : ''}`}
                style={{ '--wave-color': `var(${w.cssVar})` } as React.CSSProperties}
                onClick={() => toggleWave(w.key)}
              >
                <span className="pl-wave-dot" />
                <span>{w.label}</span>
                <strong>
                  {Math.round(latest)}
                  {w.unit}
                </strong>
              </button>
            );
          })}

          <button
            type="button"
            className={`pl-tactile-btn pl-scope-play ${paused ? 'is-paused' : ''}`}
            onClick={() => {
              synthAudio.playSwitchPop();
              onTogglePaused();
            }}
          >
            {paused ? <Play size={14} /> : <Pause size={14} />}
            <span>{paused ? 'Resume' : 'Pause'}</span>
          </button>
        </div>
      </div>

      <div className={`pl-scope-bezel ${compact ? 'is-compact' : ''}`}>
        <canvas ref={canvasRef} className="pl-scope-canvas" />
        <div className="pl-scope-scale" aria-hidden="true">
          <span>100</span>
          <span>75</span>
          <span>50</span>
          <span>25</span>
          <span>0</span>
        </div>
        {paused && <div className="pl-scope-paused-pill">HOLDING TRACE</div>}
      </div>
    </section>
  );
};
