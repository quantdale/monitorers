---
trigger: glob
globs: "sys-monitor-tauri/src-tauri/**/*.rs"
---

# Rust Backend Invariants (`sys-monitor-tauri/src-tauri`)

Windows-only Rust/Tauri v2 backend collecting real-time system telemetry over PDH, WMI, `sysinfo`, DXGI, NVML, and NVAPI.

## Threading, Ownership & Mutex Discipline
- `CollectorState` is single-owner and lives **only** on the collector background thread. NEVER wrap `CollectorState` in a `Mutex` or access it from IPC command handlers.
- Only `HistoryStore` (`SafeHistoryStore`), `CollectorStatus` (`SafeCollectorStatus`), and lightweight atomic flags (`StopFlag`, `RetryRequest`, `UserPaused`, `MinimizeToTray`, `WindowVisible`, `QuittingFlag`) live in Tauri managed state.
- Tauri managed state is keyed by Rust **type**: every independent flag MUST be a distinct newtype registered with `assert!(manager.manage(...))`. Never register two values of the same raw type.
- Lock scope is microseconds: do all PDH, WMI, DXGI, NVML/NVAPI, and `sysinfo` I/O lock-free, then acquire `HistoryStore` only to commit/read and release.
- Always acquire locks with `.unwrap_or_else(|e| e.into_inner())` (poison-safe). Never `.lock().unwrap()`.

## Tick Loop, Timing & History Ring
- Monotonic 250 ms tick deadlines with 4-tick cadence (`is_full_poll_tick`, `tick.is_multiple_of(4)` -> 1 Hz):
  - **Full ticks (1 Hz)** only: full poll, `push_history()`, `push_timestamp()`. Never push to history deques directly or on 250 ms registry-only ticks (breaks chart scroll rate at long windows).
  - Wait at the **top** of each loop iteration (after initial baseline priming) so post-recovery/resume first commits reflect real deltas.
  - On deadline overrun or Windows Sleep/Modern Standby jump, snap `next_deadline` forward to the next future grid boundary (never catch-up burst-poll).
- Single monotonic clock `(wall_origin_ms, Instant)` on `HistoryStore` stamps both ring entries and `MetricsSnapshot.timestamp_ms`; clamp non-decreasing across sleep jumps.
- Dynamic disk/GPU history stores one nullable slot (`Option<f64>`) per full tick for every retained device; formatted-read failures suspend pruning independently per domain.
- Tick bodies run in `catch_unwind`; supervisor handles bounded auto-recovery (3 attempts, backoff 500ms -> 8s, >=30s healthy resets streak), then persistent `Failed` until `retry_collection`. Shutdown wins from every state.

## PDH, WMI, DXGI, NVML/NVAPI & Win32 Safety
- Open PDH handles once per session in `CollectorState::new()` and close in `PdhHandles::drop`. Call `PdhCollectQueryData` once per poll; never recreate mid-session (resets rate baselines to 0%).
- `WMIConnection` is `!Send`: created on its background MTA thread (bounded backoff 1s..30s, max 8 attempts), never leaves it, never runs in the hot poll path.
- GPU captions join PDH counters by exact DXGI adapter LUID (`0xHIGH_0xLOW`, preserving zero-high-part compatibility), excluding software adapters (`DXGI_ADAPTER_FLAG_SOFTWARE` or `VendorId == 0x1414`), and classifying `GpuVendor` from PCI `VendorId` (`0x10DE`, `0x1002`, `0x8086`) — never from stripped display names.
- Nvidia code is feature-gated `#[cfg(feature = "nvml")]` / `#[cfg(feature = "nvapi")]`; init/read failures degrade gracefully (`None`). Every `unsafe` block MUST carry a `// SAFETY:` comment.
- Any `std::process::Command::new` on Windows MUST set `CREATE_NO_WINDOW` (`0x08000000`) via `std::os::windows::process::CommandExt::creation_flags`.
- Any `CreateFileW` used for storage/volume IOCTLs (`IOCTL_STORAGE_QUERY_PROPERTY`, `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS`) MUST pass `dwDesiredAccess = 0` so non-admin execution works cleanly.

## IPC Contract & Verification
- IPC payload structs derive `Serialize` only (never `Deserialize`) with `snake_case` fields. Command arguments are `snake_case` (frontend sends `camelCase`).
- Use `app_handle.emit(...)` (never `emit_all`).
- Keep `SCHEMA_VERSION` (`src-tauri/src/collector/snapshot.rs`) equal to `EXPECTED_SCHEMA_VERSION` (`src/hooks/useMetrics.ts`), and `LIFECYCLE_SCHEMA_VERSION` (`src-tauri/src/collector/supervisor.rs`) equal to `EXPECTED_LIFECYCLE_SCHEMA_VERSION`.
- Before finishing Rust edits: `cargo fmt -- --check`, `cargo test`, `cargo clippy --all-targets --all-features -- -D warnings` (fix warnings; do not `#[allow]` them).
