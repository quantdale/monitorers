import { ChevronDown, Gauge } from 'lucide-react';
import { accent, controlShell, fontSans, surface, textMuted, textPrimary, type } from '../design/tokens';
import type { LiveCadenceMs } from '../hooks/useSettings';

interface Option {
  label: string;
  value: LiveCadenceMs;
}

interface Props {
  options: Option[];
  value: LiveCadenceMs;
  onChange: (value: LiveCadenceMs) => void;
}

/** Keep the native select's keyboard, typeahead and automation semantics. */
export function CadenceSelector({ options, value, onChange }: Props) {
  return (
    <div style={{ position: 'relative', display: 'inline-flex', alignItems: 'center' }}>
      <Gauge size={13} aria-hidden="true" style={{ position: 'absolute', left: 10, color: textMuted, pointerEvents: 'none' }} />
      <select
        data-testid="cadence-selector"
        value={value}
        onChange={(event) => onChange(Number(event.target.value) as LiveCadenceMs)}
        aria-label="Live update cadence"
        style={{
          ...controlShell,
          padding: '7px 28px',
          minHeight: 36,
          fontSize: type.label,
          fontWeight: 650,
          fontFamily: fontSans,
          fontVariantNumeric: 'tabular-nums',
          cursor: 'pointer',
          appearance: 'none',
        }}
      >
        {options.map((option) => (
          <option key={option.value} value={option.value} style={{ background: surface, color: textPrimary }}>
            {option.label}
          </option>
        ))}
      </select>
      <ChevronDown size={12} aria-hidden="true" style={{ position: 'absolute', right: 9, color: accent, pointerEvents: 'none' }} />
    </div>
  );
}
