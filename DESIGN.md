---
version: alpha
name: Machine-Room Exuberance
description: High-contrast dark telemetry dashboard design system for Monitorers (Tauri v2 + React 19 + Vite + Recharts).
---

# Monitorers Design System

Canonical code tokens live in `@sys-monitor-tauri/src/design/tokens.ts` and base interaction styles live in `@sys-monitor-tauri/src/styles.css`. Contrast floors are asserted by automated tests in `sys-monitor-tauri/src/cards/chartLabels.test.ts`; if any value here drifts from `tokens.ts`, `tokens.ts` wins and this file must be updated alongside it.

## Overview

**Machine-room exuberance on an olive-black instrument stage.** Inspired by dark telemetry consoles and tactile hardware instruments: one fluorescent acid-lime interactive accent (`#C8F751`) handles all buttons, active segments, and focus rings so nothing competes for "interactive", while each hardware card owns its own vivid metric series hue over quiet dotted gridlines. Oversized `tabular-nums` numerals carry the glance layer.

## Colors

All text tiers (`textPrimary`, `textSecondary`, `textMuted`) and chart tick fills clear **≥ 4.5:1 WCAG AA** on `surface` (`#121419`); chart axes clear **≥ 3:1**; status text tokens clear **≥ 4.5:1** on their alpha-blended tints over `surface`.

- **Primary Accent (Acid Lime):** `#C8F751` with `#0B0D07` ink on filled controls—reserved strictly for interactive CTAs, active segments, and focus rings.
- **Surfaces:** Deep canvas `#08090C`, card surface `#121419`, hover `#181C23`, inset chart/control wells `#0D0F14`.
- **Status Roles:** OK `#3ECF8E` (`#8FE9C2` text), Warning `#F5A623` (`#FFD89B` text), Danger `#FF6B6B` (`#FFB3B3` text).
- **Metric Series Palette:** CPU `#5B9BFF`, Memory `#3ECF8E`, Net Down `#38BDF8`, Net Up `#F59E0B`, plus multi-drive/multi-GPU series hues.

```yaml
colors:
  primary: "#C8F751"
  on-primary: "#0B0D07"
  secondary: "#5B9BFF"
  on-secondary: "#08090C"
  neutral: "#121419"
  background: "#08090C"
  surface: "#121419"
  surface-hover: "#181C23"
  surface-sunken: "#0D0F14"
  on-surface: "#F4F7FB"
  on-surface-secondary: "#B4BCCB"
  on-surface-muted: "#98A1B2"
  on-surface-faint: "#6E7787"
  success: "#3ECF8E"
  success-text: "#8FE9C2"
  warning: "#F5A623"
  warning-text: "#FFD89B"
  error: "#FF6B6B"
  error-text: "#FFB3B3"
  series-cpu: "#5B9BFF"
  series-memory: "#3ECF8E"
  series-net-down: "#38BDF8"
  series-net-up: "#F59E0B"
  chart-tick: "#9CA3AF"
  chart-axis: "#6B7280"
```

## Typography

**System font stacks only**—the Tauri CSP forbids external network font requests. UI copy uses `Segoe UI Variable` / `Segoe UI` / `system-ui`, while technical identifiers and raw telemetry values use `Cascadia Mono` / `Cascadia Code` / `Consolas`. Every live numeric readout MUST set `fontVariantNumeric: 'tabular-nums'` so 250 ms and 1 Hz updates never jitter horizontally.

```yaml
typography:
  metric-glance:
    fontFamily: Segoe UI Variable
    fontSize: 34px
    fontWeight: 700
    lineHeight: 1.05
    letterSpacing: -0.03em
  page-title:
    fontFamily: Segoe UI Variable
    fontSize: 22px
    fontWeight: 700
    lineHeight: 1.2
    letterSpacing: -0.02em
  body-md:
    fontFamily: Segoe UI Variable
    fontSize: 13px
    fontWeight: 400
    lineHeight: 1.45
  label-md:
    fontFamily: Segoe UI Variable
    fontSize: 12px
    fontWeight: 600
    lineHeight: 1.35
  micro-mono:
    fontFamily: Cascadia Mono
    fontSize: 11px
    fontWeight: 500
    lineHeight: 1.3
```

## Layout

Dense desktop telemetry grid with sortable cards (`@dnd-kit`), portaled visibility/settings popovers, and a compact top toolbar. Keep dashboards immediate—no marketing banner, taglines, or filler helper labels.

```yaml
spacing:
  xs: 4px
  sm: 8px
  md: 12px
  lg: 16px
  xl: 20px
  xxl: 24px
```

## Elevation & Depth

Three crisp dark value steps (`#08090C` canvas → `#121419` cards → `#181C23` hover) paired with subtle `1px solid rgba(255, 255, 255, 0.09)` borders (`0.16` bright rim). Inset chart plots and controls sit in `#0D0F14` wells. Only floating popovers/toolbars carry deep elevation shadow (`0 24px 64px -12px rgba(0, 0, 0, 0.8)`).

## Shapes

Chunky, tactile corners calibrated for desktop pointer precision: `16px` cards, `10px` interactive controls, `8px` chips/vendor badges, and `999px` pills.

```yaml
rounded:
  chip: 8px
  control: 10px
  card: 16px
  full: 999px
```

## Motion & Micro-interaction

One unified motion language via `motion` wrapped in `<MotionConfig reducedMotion="user">`: snappy spring (`springPop`: stiffness 520, damping 26) for interactive controls, gentle glide (`springGlide`: stiffness 260, damping 28) for entrances with `35ms` stagger capped at 8 items, and non-overshooting `easeOutExpo` for viewport-bounded panels. **Live 1 Hz Recharts `<Area>` plots must ALWAYS keep `isAnimationActive={false}`.**

```yaml
motion:
  state-change:
    duration: 140ms
    delay: 0ms
    timingFunction: cubic-bezier(0.22, 1, 0.36, 1)
  surface-enter:
    duration: 220ms
    delay: 0ms
    timingFunction: cubic-bezier(0.22, 1, 0.36, 1)
  surface-exit:
    duration: 160ms
    delay: 0ms
    timingFunction: cubic-bezier(0.22, 1, 0.36, 1)
```

## Voice & Content Strategy

Direct telemetry labels and units only. Cut taglines, helper text, and redundant secondary labels—let the live value, unit, and series chart speak immediately.

## Components

Standard shells (`cardShell`, `controlShell`, `gpuVendorBadges`) live in `sys-monitor-tauri/src/design/tokens.ts`. Component layouts use inline React styles (CSP `style-src 'unsafe-inline'`) while `styles.css` owns shared hover/focus affordances.

```yaml
components:
  button-primary:
    backgroundColor: "{colors.primary}"
    textColor: "{colors.on-primary}"
    typography: "{typography.label-md}"
    rounded: "{rounded.control}"
    padding: "{spacing.sm}"
    height: 36px
  control-default:
    backgroundColor: "{colors.surface-sunken}"
    textColor: "{colors.on-surface}"
    typography: "{typography.body-md}"
    rounded: "{rounded.control}"
    padding: "{spacing.sm}"
    height: 36px
  card-metric:
    backgroundColor: "{colors.surface}"
    textColor: "{colors.on-surface}"
    typography: "{typography.body-md}"
    rounded: "{rounded.card}"
    padding: "{spacing.lg}"
```

## Do's and Don'ts

- Do import all palette, radius, typography, and motion values from `sys-monitor-tauri/src/design/tokens.ts`.
- Do apply `fontVariantNumeric: 'tabular-nums'` to every live numeric metric and keep Recharts `<Area isAnimationActive={false}>`.
- Do preserve `data-testid`, keyboard DnD sensors, popover focus trapping, and WCAG AA contrast floors verified in `chartLabels.test.ts`.
- Don't load external web fonts or remote assets (blocked by Tauri CSP).
- Don't use `#C8F751` lime for chart series or decorative chrome—reserve it solely for interactive affordances.
