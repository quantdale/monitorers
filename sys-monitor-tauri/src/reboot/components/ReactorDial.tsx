import React, { useId } from 'react';
import { motion } from 'motion/react';
import { synthAudio } from '../synthAudio';

export interface ReactorDialProps {
  label: string;
  sublabel: string;
  value: number;
  max?: number;
  unit?: string;
  accentColor: string;
  secondaryColor?: string;
  statusTag?: string;
  icon?: React.ReactNode;
  onInspect?: () => void;
}

/**
 * Tactile analog-meets-clay rotary dial with glowing SVG gradient arc,
 * calibrated tick marks, bouncing spring needle, tabular readout, and
 * breathing thermal/load aura.
 */
export const ReactorDial: React.FC<ReactorDialProps> = ({
  label,
  sublabel,
  value,
  max = 100,
  unit = '%',
  accentColor,
  secondaryColor,
  statusTag,
  icon,
  onInspect,
}) => {
  const gradId = useId().replace(/:/g, '');
  const clamped = Math.max(0, Math.min(max, value));
  const ratio = clamped / max;

  // 240-degree sweep from -210deg to +30deg (centered upward)
  const radius = 64;
  const cx = 84;
  const cy = 84;
  const circumference = 2 * Math.PI * radius;
  const sweepFraction = 240 / 360;
  const arcLength = circumference * sweepFraction;
  const dashOffset = arcLength * (1 - ratio);

  // Needle angle: -120deg (left) to +120deg (right)
  const needleDeg = -120 + ratio * 240;

  // Generate 17 calibrated dial ticks
  const ticks = Array.from({ length: 17 }, (_, idx) => {
    const t = idx / 16;
    const angleDeg = -210 + t * 240;
    const angleRad = (angleDeg * Math.PI) / 180;
    const isMajor = idx % 4 === 0;
    const rOuter = 74;
    const rInner = isMajor ? 66 : 69;
    return {
      x1: cx + Math.cos(angleRad) * rInner,
      y1: cy + Math.sin(angleRad) * rInner,
      x2: cx + Math.cos(angleRad) * rOuter,
      y2: cy + Math.sin(angleRad) * rOuter,
      active: t <= ratio,
      isMajor,
    };
  });

  const isHot = ratio >= 0.82;

  return (
    <motion.button
      type="button"
      className="pl-dial-card"
      whileHover={{ y: -3, scale: 1.01 }}
      whileTap={{ scale: 0.985 }}
      transition={{ type: 'spring', stiffness: 420, damping: 26 }}
      onClick={() => {
        synthAudio.playRotaryClick(0.9 + ratio * 0.35);
        onInspect?.();
      }}
      style={
        {
          '--dial-accent': accentColor,
          '--dial-glow-opacity': (0.14 + ratio * 0.32).toFixed(2),
        } as React.CSSProperties
      }
    >
      <div className="pl-dial-aura" aria-hidden="true" />

      <div className="pl-dial-header">
        <div className="pl-dial-title-wrap">
          {icon && <span className="pl-dial-icon">{icon}</span>}
          <div>
            <div className="pl-dial-label">{label}</div>
            <div className="pl-dial-sublabel">{sublabel}</div>
          </div>
        </div>
        {statusTag && (
          <span className={`pl-dial-pill ${isHot ? 'is-hot' : ''}`}>
            <span className="pl-led-dot" />
            {statusTag}
          </span>
        )}
      </div>

      <div className="pl-dial-gauge-wrap">
        <svg viewBox="0 0 168 152" className="pl-dial-svg" aria-hidden="true">
          <defs>
            <linearGradient id={`arc-${gradId}`} x1="0%" y1="100%" x2="100%" y2="0%">
              <stop offset="0%" stopColor={secondaryColor ?? accentColor} stopOpacity="0.72" />
              <stop offset="55%" stopColor={accentColor} />
              <stop offset="100%" stopColor={isHot ? '#FF3B30' : accentColor} />
            </linearGradient>
            <filter id={`glow-${gradId}`} x="-25%" y="-25%" width="150%" height="150%">
              <feGaussianBlur stdDeviation="3.2" result="blur" />
              <feMerge>
                <feMergeNode in="blur" />
                <feMergeNode in="SourceGraphic" />
              </feMerge>
            </filter>
          </defs>

          {/* Sculpted inner recess */}
          <circle cx={cx} cy={cy} r="54" className="pl-dial-face" />

          {/* Calibrated tick marks */}
          {ticks.map((tk, i) => (
            <line
              key={i}
              x1={tk.x1}
              y1={tk.y1}
              x2={tk.x2}
              y2={tk.y2}
              stroke={tk.active ? accentColor : 'var(--pl-border-strong)'}
              strokeWidth={tk.isMajor ? 2.2 : 1.3}
              strokeLinecap="round"
              opacity={tk.active ? 0.95 : 0.45}
            />
          ))}

          {/* Base track arc */}
          <circle
            cx={cx}
            cy={cy}
            r={radius}
            fill="none"
            stroke="var(--pl-surface-inset)"
            strokeWidth="10"
            strokeLinecap="round"
            strokeDasharray={`${arcLength} ${circumference}`}
            transform={`rotate(150 ${cx} ${cy})`}
          />

          {/* Active glowing arc */}
          <circle
            cx={cx}
            cy={cy}
            r={radius}
            fill="none"
            stroke={`url(#arc-${gradId})`}
            strokeWidth="10"
            strokeLinecap="round"
            strokeDasharray={`${arcLength} ${circumference}`}
            strokeDashoffset={dashOffset}
            transform={`rotate(150 ${cx} ${cy})`}
            filter={`url(#glow-${gradId})`}
            style={{ transition: 'stroke-dashoffset 320ms cubic-bezier(0.22, 1, 0.36, 1)' }}
          />

          {/* Animated spring needle */}
          <motion.g
            style={{ originX: `${cx}px`, originY: `${cy}px` }}
            animate={{ rotate: needleDeg }}
            transition={{ type: 'spring', stiffness: 220, damping: 18, mass: 0.7 }}
          >
            <line
              x1={cx}
              y1={cy + 8}
              x2={cx}
              y2={cy - 44}
              stroke={accentColor}
              strokeWidth="3.5"
              strokeLinecap="round"
            />
            <circle cx={cx} cy={cy} r="7.5" fill="var(--pl-surface-raised)" stroke={accentColor} strokeWidth="3" />
            <circle cx={cx} cy={cy} r="2.5" fill={accentColor} />
          </motion.g>
        </svg>

        <div className="pl-dial-readout">
          <span className="pl-dial-number">{Math.round(clamped)}</span>
          <span className="pl-dial-unit">{unit}</span>
        </div>
      </div>
    </motion.button>
  );
};
