export type StudioThemeId =
  | 'braun-cream'
  | 'candy-synthwave'
  | 'matcha-terrarium'
  | 'midnight-arcade';

export interface StudioTheme {
  id: StudioThemeId;
  name: string;
  tagline: string;
  badge: string;
  mode: 'light' | 'dark';
  swatches: [string, string, string, string];
  vars: Record<string, string>;
}

export const STUDIO_THEMES: StudioTheme[] = [
  {
    id: 'braun-cream',
    name: 'Braun Cream Atelier',
    tagline: 'Warm Dieter Rams ceramic chassis, signal orange & crisp mint diodes.',
    badge: 'SIGNATURE',
    mode: 'light',
    swatches: ['#F5F1E8', '#FF5A1F', '#12B886', '#2B6CB0'],
    vars: {
      '--pl-bg': '#EFEAE0',
      '--pl-bg-mesh-1': 'rgba(255, 114, 53, 0.14)',
      '--pl-bg-mesh-2': 'rgba(18, 184, 134, 0.12)',
      '--pl-surface': '#FAF7F0',
      '--pl-surface-raised': '#FFFFFF',
      '--pl-surface-inset': '#E6E0D3',
      '--pl-surface-glass': 'rgba(250, 247, 240, 0.84)',
      '--pl-ink': '#1D222A',
      '--pl-ink-muted': '#5E6673',
      '--pl-border': 'rgba(29, 34, 42, 0.12)',
      '--pl-border-strong': 'rgba(29, 34, 42, 0.22)',
      '--pl-shadow-clay':
        '0 14px 32px rgba(45, 36, 22, 0.10), 0 3px 0 rgba(29, 34, 42, 0.08), inset 0 2px 0 rgba(255, 255, 255, 0.92)',
      '--pl-shadow-key':
        '0 4px 0 rgba(29, 34, 42, 0.18), 0 8px 16px rgba(29, 34, 42, 0.10), inset 0 1px 0 rgba(255, 255, 255, 0.85)',
      '--pl-shadow-inset':
        'inset 0 3px 8px rgba(29, 34, 42, 0.12), inset 0 -1px 0 rgba(255, 255, 255, 0.75)',
      '--pl-accent-primary': '#FF5A1F',
      '--pl-accent-cpu': '#FF5A1F',
      '--pl-accent-gpu': '#2B6CB0',
      '--pl-accent-ram': '#12B886',
      '--pl-accent-thermal': '#F59F00',
      '--pl-accent-net': '#7950F2',
      '--pl-accent-disk': '#0CA678',
      '--pl-scope-bg': '#171C24',
      '--pl-scope-grid': 'rgba(255, 255, 255, 0.08)',
    },
  },
  {
    id: 'candy-synthwave',
    name: 'Candy Synthwave',
    tagline: 'Plush velvet dusk deck with electric bubblegum, cyan plasma & tangerine.',
    badge: 'ELECTRIC',
    mode: 'dark',
    swatches: ['#1A132B', '#FF4D9D', '#22E5FF', '#FF9F43'],
    vars: {
      '--pl-bg': '#150F24',
      '--pl-bg-mesh-1': 'rgba(255, 77, 157, 0.22)',
      '--pl-bg-mesh-2': 'rgba(34, 229, 255, 0.18)',
      '--pl-surface': '#221938',
      '--pl-surface-raised': '#2D2249',
      '--pl-surface-inset': '#120C1F',
      '--pl-surface-glass': 'rgba(34, 25, 56, 0.82)',
      '--pl-ink': '#F9F5FF',
      '--pl-ink-muted': '#B5A8D1',
      '--pl-border': 'rgba(255, 255, 255, 0.11)',
      '--pl-border-strong': 'rgba(255, 77, 157, 0.34)',
      '--pl-shadow-clay':
        '0 18px 36px rgba(6, 3, 14, 0.45), 0 3px 0 rgba(0, 0, 0, 0.38), inset 0 1px 0 rgba(255, 255, 255, 0.16)',
      '--pl-shadow-key':
        '0 4px 0 rgba(7, 4, 16, 0.65), 0 8px 18px rgba(0, 0, 0, 0.35), inset 0 1px 0 rgba(255, 255, 255, 0.20)',
      '--pl-shadow-inset':
        'inset 0 3px 10px rgba(4, 2, 10, 0.58), inset 0 -1px 0 rgba(255, 255, 255, 0.08)',
      '--pl-accent-primary': '#FF4D9D',
      '--pl-accent-cpu': '#FF4D9D',
      '--pl-accent-gpu': '#22E5FF',
      '--pl-accent-ram': '#7CFF6B',
      '--pl-accent-thermal': '#FF9F43',
      '--pl-accent-net': '#C084FC',
      '--pl-accent-disk': '#38BDF8',
      '--pl-scope-bg': '#0D0818',
      '--pl-scope-grid': 'rgba(255, 77, 157, 0.14)',
    },
  },
  {
    id: 'matcha-terrarium',
    name: 'Matcha Terrarium',
    tagline: 'Sunlit botanical ceramic, forest matcha emerald & persimmon clay.',
    badge: 'BOTANICAL',
    mode: 'light',
    swatches: ['#EAF2E3', '#2F9E44', '#E8590C', '#0CA678'],
    vars: {
      '--pl-bg': '#E6EFE0',
      '--pl-bg-mesh-1': 'rgba(47, 158, 68, 0.15)',
      '--pl-bg-mesh-2': 'rgba(232, 89, 12, 0.11)',
      '--pl-surface': '#F6FAF2',
      '--pl-surface-raised': '#FFFFFF',
      '--pl-surface-inset': '#DAE6D2',
      '--pl-surface-glass': 'rgba(246, 250, 242, 0.84)',
      '--pl-ink': '#1B2D22',
      '--pl-ink-muted': '#51695A',
      '--pl-border': 'rgba(27, 45, 34, 0.12)',
      '--pl-border-strong': 'rgba(47, 158, 68, 0.28)',
      '--pl-shadow-clay':
        '0 14px 30px rgba(24, 52, 33, 0.10), 0 3px 0 rgba(27, 45, 34, 0.08), inset 0 2px 0 rgba(255, 255, 255, 0.92)',
      '--pl-shadow-key':
        '0 4px 0 rgba(27, 45, 34, 0.17), 0 8px 16px rgba(27, 45, 34, 0.09), inset 0 1px 0 rgba(255, 255, 255, 0.85)',
      '--pl-shadow-inset':
        'inset 0 3px 8px rgba(27, 45, 34, 0.12), inset 0 -1px 0 rgba(255, 255, 255, 0.78)',
      '--pl-accent-primary': '#2F9E44',
      '--pl-accent-cpu': '#2F9E44',
      '--pl-accent-gpu': '#E8590C',
      '--pl-accent-ram': '#0CA678',
      '--pl-accent-thermal': '#F08C00',
      '--pl-accent-net': '#1C7ED6',
      '--pl-accent-disk': '#66A80F',
      '--pl-scope-bg': '#132119',
      '--pl-scope-grid': 'rgba(130, 230, 150, 0.12)',
    },
  },
  {
    id: 'midnight-arcade',
    name: 'Midnight Arcade',
    tagline: 'Anodized obsidian control deck with laser coral, arcade cyan & volt gold.',
    badge: 'PRO DECK',
    mode: 'dark',
    swatches: ['#0E131B', '#FF5757', '#38BDF8', '#FACC15'],
    vars: {
      '--pl-bg': '#0D1117',
      '--pl-bg-mesh-1': 'rgba(56, 189, 248, 0.16)',
      '--pl-bg-mesh-2': 'rgba(255, 87, 87, 0.15)',
      '--pl-surface': '#161D28',
      '--pl-surface-raised': '#1F2937',
      '--pl-surface-inset': '#0A0E14',
      '--pl-surface-glass': 'rgba(22, 29, 40, 0.84)',
      '--pl-ink': '#F3F6FC',
      '--pl-ink-muted': '#94A3B8',
      '--pl-border': 'rgba(255, 255, 255, 0.10)',
      '--pl-border-strong': 'rgba(56, 189, 248, 0.30)',
      '--pl-shadow-clay':
        '0 18px 36px rgba(0, 0, 0, 0.50), 0 3px 0 rgba(0, 0, 0, 0.44), inset 0 1px 0 rgba(255, 255, 255, 0.12)',
      '--pl-shadow-key':
        '0 4px 0 rgba(0, 0, 0, 0.72), 0 8px 18px rgba(0, 0, 0, 0.38), inset 0 1px 0 rgba(255, 255, 255, 0.16)',
      '--pl-shadow-inset':
        'inset 0 3px 10px rgba(0, 0, 0, 0.62), inset 0 -1px 0 rgba(255, 255, 255, 0.06)',
      '--pl-accent-primary': '#38BDF8',
      '--pl-accent-cpu': '#FF5757',
      '--pl-accent-gpu': '#38BDF8',
      '--pl-accent-ram': '#34D399',
      '--pl-accent-thermal': '#FACC15',
      '--pl-accent-net': '#A78BFA',
      '--pl-accent-disk': '#FB923C',
      '--pl-scope-bg': '#070A0F',
      '--pl-scope-grid': 'rgba(56, 189, 248, 0.12)',
    },
  },
];

export function getStudioTheme(id: StudioThemeId): StudioTheme {
  return STUDIO_THEMES.find((t) => t.id === id) ?? STUDIO_THEMES[0];
}
