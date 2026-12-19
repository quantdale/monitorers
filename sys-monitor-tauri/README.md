# System Monitor (Tauri)

Windows desktop system monitor built with **Tauri 2** (Rust backend) and **React + TypeScript** (Vite + Recharts frontend). Monitors CPU, memory, GPU, disk, network, and self-overhead with live charts and background 1 Hz history.

---

## Prerequisites

- **Windows 10/11** with WebView2 Runtime
- **Node.js 24.15+**
- **Rust** ([rustup](https://rustup.rs))

## Installation

From `sys-monitor-tauri/`:

```bash
npm install
```

For daily local desktop runs, use `..\start-local.ps1` from the repo root (installs to `%LOCALAPPDATA%\Monitorers\sys-monitor-tauri.exe` so `target\release\` is never locked).

---

## Commands

All commands below run from **`sys-monitor-tauri/`** unless stated otherwise.

### Development & Build

```bash
npm run tauri -- dev                 # Full Tauri desktop app (Vite on 127.0.0.1:1420 + Rust)
npm run dev                          # Browser-only mock UI at http://127.0.0.1:1420 (strict port)
npm run build                        # Type-check and bundle React frontend into dist/
npm run preview                      # Preview built frontend locally
npm run tauri -- build --no-bundle   # Release executable at src-tauri\target\release\sys-monitor-tauri.exe
```

### Verification & Testing

```bash
npm run check                        # Fast gate: version parity, dead-code scan, typecheck, lint, unit tests, build, Rust fmt/test/clippy
npm run typecheck                    # tsc --noEmit
npm run typecheck:test               # tsc -p tsconfig.test.json --noEmit
npm run typecheck:e2e                # tsc -p e2e/tsconfig.json --noEmit
npm run lint                         # oxlint src e2e
npm test -- --run                    # Vitest unit/component suite
npm run e2e                          # Playwright UI tests against Vite mock harness (http://127.0.0.1:1420)
node scripts/verify.mjs full         # fast + e2e + tauri build --no-bundle
```

### Rust Backend & Hardware Probes (`src-tauri/`)

```bash
cargo fmt -- --check
cargo test
cargo clippy --all-targets --all-features -- -D warnings
cargo run --example adapter_probe
cargo run --example startup_probe
cargo run --example cadence_probe -- --secs 90 --check -
cargo test --ignored cadence_real_hardware
```

---

## Project Layout

| Path | Description |
|------|-------------|
| `src/` | React frontend (`App.tsx`, `components/`, `hooks/`, `cards/`, `types/`, `sim/mockBackend.ts`) |
| `src-tauri/` | Rust backend (`main.rs`, `lib.rs`, `state.rs`, `cadence.rs`, `sensor.rs`, `hardware.rs`, `pdh.rs`, `collector/`) |
| `e2e/` | Playwright browser harness and UI test specs |
| `scripts/` | Verification (`verify.mjs`), version parity (`check-version.mjs`), dead-code scan (`check-dead-code.mjs`) |
| `dist/` | Built frontend bundle (`npm run build`) |
| `src-tauri/target/release/` | Built release binary (`npm run tauri -- build --no-bundle`) |

---

## Architecture Notes

- **Collector supervision:** Collection runs in supervised sessions with bounded recovery and explicit retry; history survives recovery while downtime stays a truthful timestamp gap.
- **Cadence & history:** Live CPU/GPU scalars refresh at ~250 ms; `HistoryStore` commits full ticks at 1 Hz using a single monotonic clock. Pausing (`Space` or tray) suspends polling and re-baselines rate counters on resume.
- **Desktop lifecycle:** Single-instance window restoration, persisted window state, and system tray (`Open Monitorers`, `Pause Stream`/`Resume Stream`, `Quit`) with configurable minimize-to-tray.
- **Hardware identity:** Dashboard, sidebar, and persisted layout use stable hardware keys (`luid`, physical disk key); GPU telemetry joins DXGI adapter LUIDs to PDH multi-engine counters and optional NVML/NVAPI enrichment.
