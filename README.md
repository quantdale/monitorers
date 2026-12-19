# Monitorers

Local-first Windows real-time system monitor built with **Tauri 2** (Rust backend) and **React + TypeScript** (Vite + Recharts frontend).

## What It Monitors

- **CPU:** Aggregate logical utilization across cores, clock speed, and package temperature (WMI when available).
- **Memory:** Used and total physical RAM (GiB).
- **GPU:** Multi-adapter DXGI discovery (filtering software renderers), PDH multi-engine utilization, RTD3 `D3cold`-safe NVIDIA NVML/NVAPI enrichment (VRAM, temperature, power, clocks — avoiding wakeups on idle dGPUs).
- **Disk:** Non-admin Win32 `DeviceIoControl` drive model & bus-type lookup (`C:`, `D:`, NVMe/SSD) plus PDH active time, read/write throughput, and response latency.
- **Network:** Receive/send throughput (`KiB/s`, `MiB/s`, `GiB/s`).
- **Self-Overhead:** Live Monitorers total and WebView2 child CPU `%` and RAM `MB` breakdown shown in the collector status pill and popover.

## Desktop Features

- **Single-instance & window persistence:** Re-launching focuses the running window and restores window size/position across restarts.
- **System tray & minimize-to-tray:** Closing the window hides to the tray (`Open Monitorers`, `Pause Stream`/`Resume Stream`, `Quit`); toggleable in the sidebar.
- **Pause / Resume (`Space`):** Pauses/resumes live telemetry streaming from the toolbar, keyboard (`Space`), or tray menu; on resume or window restore, charts re-hydrate cleanly from the 1 Hz background history ring.
- **Collector health & honest sensor status:** Status pill (`Live`, `Paused`, `Degraded`, `Recovering`, `Failed`) reserves `Degraded` strictly for operational sensor faults; expected user-mode unavailable or idle standby states (e.g., `cpu_temp`, `nvidia_standby`, `nvml_unavailable`) stay calmly `Live` and appear under **Sensor notes** in the status popover.
- **Layout customization, cadence & reset:** Drag-and-drop and keyboard card/sidebar ordering, per-card visibility toggles, compact/default view modes, live cadence selector (`0.25s`, `1s`, `2s`, `5s` — preserving 1 Hz history), history window presets (`30s`, `1m`, `5m`, `10m`, `15m`, `30m`, `1h`), and one-click **Reset layout**.

## Quick Launch (Windows)

From the repository root (`d:\Documents\tryPython\monitorers`):

```powershell
.\start-local.ps1              # Incremental release build (if stale) + install to %LOCALAPPDATA%\Monitorers\ + launch
.\start-local.ps1 -Shortcut    # Same + create/update Start Menu shortcut
.\start-local.ps1 -DesktopShortcut # Same + create/update Desktop shortcut
.\start-local.ps1 -Dev         # Run Tauri dev window with Vite + Rust hot reload
.\start-local.ps1 -Build       # Build release binary (--no-bundle) only
.\start-local.ps1 -Check       # Run fast verification gate (frontend + Rust)
```

> Never run long-lived sessions directly out of `sys-monitor-tauri\src-tauri\target\release\`—doing so locks the `.exe` during rebuilds. Use `.\start-local.ps1` instead.

## Development & Testing

### Prerequisites

- **Windows 10/11** with WebView2 Runtime
- **Node.js 24.15+**
- **Rust toolchain** (`rustup`)

### Root Wrappers

```powershell
npm run dev            # Full Tauri dev app (Vite on 127.0.0.1:1420 + Rust)
npm run dev:ui         # Browser-only mock UI at http://127.0.0.1:1420
npm run build          # Build React frontend bundle
npm run check            # Fast verification gate (version parity, dead code, typecheck, typecheck:test, typecheck:e2e, lint, unit tests, build, rust fmt/test/clippy)
npm run start:local      # Run .\start-local.ps1
npm run install:local    # Run .\start-local.ps1 -Install -Shortcut
npm run install:desktop  # Run .\start-local.ps1 -Install -Shortcut -DesktopShortcut
```

### App & Backend Lanes (`sys-monitor-tauri/`)

```bash
npm run typecheck        # tsc --noEmit
npm run typecheck:test   # tsc -p tsconfig.test.json --noEmit
npm run typecheck:e2e    # tsc -p e2e/tsconfig.json --noEmit
npm run lint             # oxlint src e2e
npm test -- --run        # Vitest unit/component suite
npm run e2e              # Playwright UI tests against Vite mock harness
node scripts/verify.mjs full   # fast + e2e + tauri build --no-bundle
```

From `sys-monitor-tauri/src-tauri/` (real-hardware Rust checks & probes):

```bash
cargo fmt -- --check
cargo test
cargo clippy --all-targets --all-features -- -D warnings
cargo run --example adapter_probe
cargo run --example startup_probe
cargo run --example cadence_probe -- --secs 90 --check -
cargo test --ignored cadence_real_hardware
```

## Repository Structure

| Path | Purpose |
|------|---------|
| `start-local.ps1` | Incremental build, `%LOCALAPPDATA%\Monitorers\` install, Start Menu/Desktop shortcuts, and launcher |
| `package.json` | Root script wrappers delegating to `sys-monitor-tauri/` and `start-local.ps1` |
| `sys-monitor-tauri/src/` | React + TypeScript UI (`App.tsx`, `components/`, `hooks/`, `cards/`, `sim/mockBackend.ts`) |
| `sys-monitor-tauri/src-tauri/` | Rust backend (`main.rs`, `collector/`, `hardware.rs`, `pdh.rs`, `sensor.rs`, `state.rs`) |
| `sys-monitor-tauri/e2e/` | Playwright UI specs against the Vite mock harness |
| `sys-monitor-tauri/scripts/` | Local verification (`verify.mjs`), version parity, and dead-code checks |
