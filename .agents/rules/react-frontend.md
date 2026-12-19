---
trigger: glob
globs: "sys-monitor-tauri/src/**/*.{ts,tsx,css}"
---

# React / TypeScript Frontend Invariants (`sys-monitor-tauri/src`)

React 19 + TypeScript + Vite + Recharts + `@dnd-kit` + Tauri v2 frontend.

## Tauri v2 IPC & Schema Lockstep
- Detect Tauri v2 runtime via `window.__TAURI_INTERNALS__` (`isTauri()` in `src/utils.ts`) — NEVER `window.__TAURI__`.
- Rust command parameters are `snake_case`; JS `invoke()` calls MUST pass `camelCase` (`{ windowSecs }`). Mismatches fail silently.
- `src/types/metrics.ts` manually mirrors Rust serde structs (`snake_case` keys). No codegen; keep in sync by hand.
- `EXPECTED_SCHEMA_VERSION` (`src/hooks/useMetrics.ts`) MUST equal `SCHEMA_VERSION` (`src-tauri/src/collector/snapshot.rs`); `EXPECTED_LIFECYCLE_SCHEMA_VERSION` MUST equal `LIFECYCLE_SCHEMA_VERSION`. Call `assertSchemaVersion()` before touching state on any payload.
- Always await `listen(...)` and return the `unlisten()` cleanup in `useEffect` (with cancellation guards for async setup).

## Hooks, State & Timestamps
- `hooks/useMetrics.ts` is the single metrics source of truth (`get_history`, `metrics-update`, `get_collector_status`, `collector-status`). Always use `appendToHistory()` (`MAX_HISTORY = 3600`).
- Never stamp live samples with `Date.now()`; always use the backend `timestamp_ms` (falling back to the newest known timestamp with a once-logged `console.warn` if missing).
- `hooks/useSettings.ts` persists to `settings.json` via `@tauri-apps/plugin-store` wrapped in `try/catch`; `main.tsx` mounts one `SettingsProvider` so dashboard and sidebar share a single store and `save()` path.
- In browser mode (`!isTauri()`), lazy-load `../sim/mockBackend` so Tauri runtime bundles never initialize mock timers.

## Rendering, Charts & Presentation
- Named exports only (sole exception: `App.tsx` default export).
- Component layouts use inline React styles; global CSS owns only shared base/interaction affordances (CSP requires `style-src 'unsafe-inline'` and forbids external network/fonts). Apply `fontVariantNumeric: 'tabular-nums'` to live numeric readouts.
- Recharts `<Area isAnimationActive={false}>` ALWAYS — live 1 Hz series must never animate.
- Keep component re-renders lean: wrap `MetricCard`, `SortableCard`, and per-domain card components in `React.memo`, and memoize `chartData` / derived series so 250 ms CPU/GPU scalar ticks do not re-render unaffected cards.
- Sortable surfaces use `useCardSensors` and `cardDropTarget` (synchronous keyboard DnD). Visibility/popover dialogs portal to `document.body` with focus trapping and outside dismissal. `main.tsx` provides `MotionConfig reducedMotion="user"`.
- Preserve existing `data-testid` and ARIA contracts. Cut taglines, helper text, and secondary labels.

## Verification Gates (from `sys-monitor-tauri/`)
- `npx tsc --noEmit` (`tsconfig.json`), `npm run typecheck:test` (`tsconfig.test.json`), `npm run typecheck:e2e` (`e2e/tsconfig.json`).
- `npm run lint` (`oxlint`: `react/rules-of-hooks` and `react/exhaustive-deps` as errors; any suppression must name the rule and reason).
- `npm test -- --run` and `npm run build` (plus `npm run e2e` when UI/interactions change).
