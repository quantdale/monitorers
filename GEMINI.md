# GEMINI.md — Monitorers Local Workspace

Windows-only local real-time system monitor: Rust/Tauri v2 backend (PDH, WMI, `sysinfo`, DXGI, NVML/NVAPI) streaming telemetry over Tauri IPC to a React/TypeScript/Recharts frontend. **All application code lives in `sys-monitor-tauri/`.**

## Subsystem Rules

Detailed invariants auto-load by glob from `.agents/rules/`:
- `.agents/rules/rust-backend.md` — `sys-monitor-tauri/src-tauri/**/*.rs`
- `.agents/rules/react-frontend.md` — `sys-monitor-tauri/src/**/*.{ts,tsx,css}`

## Commands

From repo root (`d:\Documents\tryPython\monitorers`):
```powershell
.\start-local.ps1              # Incremental release build (if stale) + install to %LOCALAPPDATA%\Monitorers\ + launch
.\start-local.ps1 -Shortcut    # Same + create/update Start Menu shortcut
.\start-local.ps1 -DesktopShortcut # Same + create/update Desktop shortcut
npm run install:desktop        # Install + Start Menu & Desktop shortcuts + launch
npm run dev                    # Full Tauri dev app (Vite + Rust hot reload)
npm run dev:ui                 # Browser-only mock UI at http://127.0.0.1:1420
npm run check                  # Canonical fast verification gate (frontend + Rust)
```

From `sys-monitor-tauri/`:
```bash
npm run check                  # node scripts/verify.mjs fast
npm run typecheck              # tsc --noEmit
npm run typecheck:test         # tsc -p tsconfig.test.json --noEmit
npm run typecheck:e2e          # tsc -p e2e/tsconfig.json --noEmit
npm run lint                   # oxlint src e2e (React hooks rules)
npm test -- --run              # Vitest unit/component suite
npm run build                  # tsc && vite build
npm run e2e                    # Playwright UI tests against Vite mock harness
node scripts/verify.mjs full   # fast + e2e + tauri build --no-bundle
```

From `sys-monitor-tauri/src-tauri/` (real-hardware Rust probes & checks):
```bash
cargo fmt -- --check
cargo test
cargo clippy --all-targets --all-features -- -D warnings
cargo run --example adapter_probe
cargo run --example startup_probe
cargo run --example cadence_probe -- --secs 90 --check -
cargo test --ignored cadence_real_hardware
```

## Local Workflow & Core Seams

- **Installed binary discipline:** Never launch long-lived sessions directly out of `target\release\` (locks `.exe` on rebuilds). Use `.\start-local.ps1`, which stops any running `%LOCALAPPDATA%\Monitorers\sys-monitor-tauri.exe`, copies the fresh binary there, and launches detached.
- **IPC schema lockstep:** `SCHEMA_VERSION = 9` (`src-tauri/src/collector/snapshot.rs`), `EXPECTED_SCHEMA_VERSION = 9` (`src/hooks/useMetrics.ts`), and `MOCK_SCHEMA_VERSION = 9` (`src/sim/mockBackend.ts`) must always match; `LIFECYCLE_SCHEMA_VERSION = 1` (`collector/supervisor.rs`) must match `EXPECTED_LIFECYCLE_SCHEMA_VERSION = 1`.
- **Single-clock & 1 Hz history rule:** `HistoryStore` commits only on full ticks (1 Hz) using one monotonic clock `(wall_origin_ms, Instant)`; `live_cadence` (`250`/`1000`/`2000`/`5000` ms) scales live emission only. Frontend never uses `Date.now()`.
- **Frontend design & verification loop:** Read `DESIGN.md`, `sys-monitor-tauri/src/design/tokens.ts`, and `.agents/rules/react-frontend.md` before changing UI; existing dense-dashboard tokens, CSP/system-font rules, and `chartLabels.test.ts` contrast tests always take precedence over generic defaults. When editing tokens or `DESIGN.md`, run `npx @google/design.md lint DESIGN.md`. Pair `gemini-frontend-design` + `modern-web-guidance` with `chrome-devtools` MCP + `a11y-debugging` against `npm run dev:ui` (`http://127.0.0.1:1420`) alongside `npm run check` and `npm --prefix sys-monitor-tauri run e2e`.
- **UX/DX/AX principle:** Cut taglines, helper text, and secondary labels. Elevate user, developer, and agent experience together without breaking contracts.
