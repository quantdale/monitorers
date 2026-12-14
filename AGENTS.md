# AGENTS.md — System Monitor (`monitorers`)

This is the single authoritative guide for agents working on **System Monitor** (`quantdale/monitorers`), a Windows-only real-time desktop system monitor with a Rust/Tauri v2 backend (Win32 PDH/WMI/NVML/NVAPI) and a React/TypeScript (Vite) frontend. **All application code lives in `sys-monitor-tauri/`**; run commands from there.

## Development Philosophy: Product First, Engineering Second

1. **Vision over prescription** — Understand what makes a hardware monitor feel instantaneous, legible, and trustworthy at a glance; exercise independent judgment rather than mechanically checking boxes.
2. **Creative autonomy** — Think ambitiously about telemetry presentation, information density, layout ergonomics, and visual polish; make bold decisions without waiting for approval on ordinary creative or implementation choices.
3. **Exceptional design** — Reject generic, cluttered, cookie-cutter dashboard templates. Research outstanding instrument panels, hardware tools, and data-visualization craft; maintain a cohesive, purposeful visual identity.
4. **Experience over metrics** — Judge success by live responsiveness, clarity, and trustworthiness on real Windows hardware—not by commit counts, test counts, or spec documents.
5. **Radical transformation** — Nothing about the existing UI, layout, or internal structure is sacred. Freely rewrite, replace, simplify, or remove inadequate components or abstractions; preserve accurate telemetry and valuable outcomes, not legacy code.
6. **Product discovery before engineering hardening** — Build, run, inspect, and refine the real interface rapidly. During isolated creative exploration, skip exhaustive upfront planning, mandatory OpenSpec ceremonies, full simulation campaigns, and excessive documentation. Once a strong product direction is established, harden and qualify it without compromising its identity.
7. **Deep independent thinking** — Be relentlessly self-critical. Challenge your own visual hierarchy, chart legibility, and interaction feel; do not settle for technically passing but mediocre results.
8. **Efficient autonomy** — Use available tools, skills, design references, and subagents opportunistically. Parallelize independent work and keep durable context (`CONTEXT.md`, `progress.md`) lightweight to prevent context rot.
9. **Quality over quota conservation** — Do not compromise meaningful product quality to conserve available usage.

> **Scope discipline:** Apply ambition where it elevates the product; keep routine bug fixes and telemetry patches focused.

## Experimental Exploration vs. Production Hardening

- **Experimental product development (isolated branches/prototypes):** Prototype UI, layout, and interaction ideas rapidly using `npm run dev` (mock data) or `npm run tauri dev` (live Windows sensors). OpenSpec proposals (`openspec/changes/`) are optional during exploration; use them when coordinating major production architectural changes.
- **Production integration & hardening (merging to `main` / release):** Never commit failing CI gates to production branches:
  - **Rust changed (`src-tauri/`):** `cargo test`, `cargo fmt -- --check`, `cargo clippy --all-targets --all-features -- -D warnings`, `cargo audit`.
  - **Frontend changed (`sys-monitor-tauri/`):** `npx tsc --noEmit`, `npm run typecheck:test`, `npm run lint` (oxlint React-hooks), `npm test -- --run`, `npm run build`, and `npm run audit:app` (report app scope vs. repo-root scope separately).
  - **Sim code changed:** `npm run sim:typecheck` and `npm run sim`.
  - **Packaged/real-lane runs:** Always confirm no machine-wide WebView2 policy leaked via `npm run assert:webview2-policy-absent`.

## Core Commands (from `sys-monitor-tauri/`)

```bash
npm run tauri dev                  # full Windows app (Vite + Tauri hot-reload, real sensors)
npm run dev                        # frontend only at http://127.0.0.1:5180 (mock sine data)
npm run build                      # tsc + vite build
npm test -- --run                  # Vitest unit tests
npm run lint                       # oxlint (react/rules-of-hooks + react/exhaustive-deps)
npm run e2e                        # Playwright against Vite mock harness
npm run sim                        # user-simulation mock lane
npm run verify:fast                # canonical local fast gate
npm run verify:full                # fast gate + E2E + simulation + Tauri exe
npm run assert:webview2-policy-absent
```

Rust (`sys-monitor-tauri/src-tauri/`): `cargo test`, `cargo fmt -- --check`, `cargo clippy --all-targets --all-features -- -D warnings`, `cargo run --example cadence_probe -- --secs 90`, `cargo run --example startup_probe`.

## Essential Invariants (Do Not Violate)

### Backend & Concurrency (`src-tauri/src/`)
- `main.rs` is a thin Tauri shell; `lib.rs` is the library facade; payloads and `SCHEMA_VERSION` live in `collector/snapshot.rs`; tick loop in `collector/run_loop.rs`; supervised recovery in `collector/supervisor.rs`.
- `CollectorState` owns all OS handles on the background thread and is **never behind a Mutex**. Only `HistoryStore` (`SafeHistoryStore`/`SafeAppState`) is `Mutex`-wrapped. Hold locks for microseconds only—never during PDH/WMI/sysinfo I/O—and use `.unwrap_or_else(|e| e.into_inner())`.
- Tick loop runs at 250 ms monotonic deadlines (4-tick cadence: full poll every 4th tick, sensor registry on the others; wait at the TOP of each iteration; rebase missed deadlines). **`push_history()` writes on full ticks (1 Hz) only** (`MAX_HISTORY = 3600`); never push directly to a history `VecDeque`.
- Open PDH handles once in `CollectorState::new()`; one `PdhCollectQueryData` per tick. Keep `WMIConnection` (`!Send`) on the background MTA thread with exponential backoff (1s→30s, 8 attempts).
- Supervised recovery wraps each tick in `catch_unwind` (3 attempts/streak, 500ms→8s backoff, healthy ≥30s resets streak, manual `retry_collection` only while `failed`). Tauri managed flags must be distinct newtypes (`StopFlag`, `RetryRequest`).
- Feature-gate Nvidia code (`#[cfg(feature = "nvml")]` / `#[cfg(feature = "nvapi")]`, both default ON); document every `unsafe` block with `// SAFETY:`.
- Join GPU captions by exact DXGI adapter LUID (never WMI order); exclude software renderers; dynamic disk/GPU history keeps nullable slots so missing samples never shift timestamps.

### Tauri v2 IPC Contract
- Rust params are `snake_case` (`window_secs`); JS **must pass camelCase** (`{ windowSecs }`).
- Emit with `app_handle.emit("event", &payload)` (never `emit_all`). Detect Tauri v2 with `window.__TAURI_INTERNALS__` (not `window.__TAURI__`).
- Keep `SCHEMA_VERSION` (`collector/snapshot.rs`) == `EXPECTED_SCHEMA_VERSION` (`hooks/useMetrics.ts`) == **7**, and `LIFECYCLE_SCHEMA_VERSION` (`collector/supervisor.rs`) == `EXPECTED_LIFECYCLE_SCHEMA_VERSION` == **1**. IPC structs derive `Serialize` only.
- Single monotonic clock (`monotonic_timestamp_ms`) shared by ring and live snapshots; frontend appends at payload `timestamp_ms` (never `Date.now()`).

### Frontend & Packaging (`sys-monitor-tauri/src/`)
- `hooks/useMetrics.ts` is the single metrics source of truth; `hooks/useSettings.ts` persists settings via `@tauri-apps/plugin-store` under a single `SettingsProvider`; `types/metrics.ts` manually mirrors Rust structs.
- `tauri.conf.json` enforces a strict CSP (no external network/fonts; `style-src 'unsafe-inline'` supports inline styles); Vite dev port is strict **5180**; bundle ID `com.quantdale.systemmonitor`.
- Recharts `<Area isAnimationActive={false}>` always (live 1 Hz data cannot animate); respect `MotionConfig reducedMotion="user"`; portal visibility dialogs to `document.body`; keep `useCardSensors` / `cardDropTarget` synchronous keyboard semantics.
- Cut taglines, helper text, and secondary labels—if a screen needs them to make sense, fix the layout.
- Elevate UX, DX, and AX together without breaking invariants.

### Manifest Table Check
- `.cursorrules` retains the `§1 Project Overview & Core Stack` version table verified by `scripts/check-version.mjs`; keep it in sync with `Cargo.toml` and `package.json` whenever dependencies change.
