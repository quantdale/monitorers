// ── UNIVERSAL WINDOWS WDDM GPU TELEMETRY (D3DKMT via gdi32.dll) ──────────────
// Built-in Windows 10/11 (WDDM 2.4+) user-mode telemetry provider that works
// across AMD, Intel, NVIDIA, and generic WDDM adapters with zero external DLL
// dependencies, joined to DXGI adapters by exact LUID.
//
// Struct layouts and enum constants match Microsoft Windows SDK 10.0.26100.0
// `shared/d3dkmthk.h` and `shared/d3dukmdt.h`.

use std::ffi::c_void;
use windows::core::{s, w};
use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

use crate::state::GpuTelemetry;

type D3dkmtHandle = u32;
type NtStatus = i32;

const STATUS_SUCCESS: NtStatus = 0;
const KMTQAITYPE_NODEPERFDATA: u32 = 61;
const KMTQAITYPE_ADAPTERPERFDATA: u32 = 62;
const KMTQAITYPE_ADAPTERPERFDATA_CAPS: u32 = 63;

/// Matches Win32 `LUID`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct D3dkmtLuid {
    low_part: u32,
    high_part: i32,
}

/// Matches `D3DKMT_OPENADAPTERFROMLUID` (`d3dkmthk.h`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct D3dkmtOpenAdapterFromLuid {
    adapter_luid: D3dkmtLuid,
    h_adapter: D3dkmtHandle,
}

/// Matches `D3DKMT_CLOSEADAPTER` (`d3dkmthk.h`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct D3dkmtCloseAdapter {
    h_adapter: D3dkmtHandle,
}

/// Matches `D3DKMT_QUERYADAPTERINFO` (`d3dkmthk.h`).
#[repr(C)]
struct D3dkmtQueryAdapterInfo {
    h_adapter: D3dkmtHandle,
    query_type: u32,
    p_private_driver_data: *mut c_void,
    private_driver_data_size: u32,
}

/// Matches `D3DKMT_ADAPTER_PERFDATA` (`d3dkmthk.h`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct D3dkmtAdapterPerfData {
    pub physical_adapter_index: u32,
    pub memory_frequency: u64,
    pub max_memory_frequency: u64,
    pub max_memory_frequency_oc: u64,
    pub memory_bandwidth: u64,
    pub pcie_bandwidth: u64,
    pub fan_rpm: u32,
    pub power: u32,
    pub temperature: u32,
    pub power_state_override: u8,
}

/// Matches `D3DKMT_ADAPTER_PERFDATACAPS` (`d3dkmthk.h`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct D3dkmtAdapterPerfDataCaps {
    pub physical_adapter_index: u32,
    pub max_memory_bandwidth: u64,
    pub max_pcie_bandwidth: u64,
    pub max_fan_rpm: u32,
    pub temperature_max: u32,
    pub temperature_warning: u32,
}

/// Matches `D3DKMT_NODE_PERFDATA` (`d3dkmthk.h`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct D3dkmtNodePerfData {
    pub node_ordinal: u32,
    pub physical_adapter_index: u32,
    pub frequency: u64,
    pub max_frequency: u64,
    pub max_frequency_oc: u64,
    pub voltage: u32,
    pub voltage_max: u32,
    pub voltage_max_oc: u32,
    pub max_transition_latency: u64,
}

type FnOpenAdapterFromLuid = unsafe extern "system" fn(*mut D3dkmtOpenAdapterFromLuid) -> NtStatus;
type FnQueryAdapterInfo = unsafe extern "system" fn(*mut D3dkmtQueryAdapterInfo) -> NtStatus;
type FnCloseAdapter = unsafe extern "system" fn(*const D3dkmtCloseAdapter) -> NtStatus;

/// Dynamically loaded `gdi32.dll` D3DKMT entrypoints. Owned by `CollectorState`
/// on the collector thread and released on Drop.
pub struct D3dkmtApi {
    module: HMODULE,
    open_from_luid: FnOpenAdapterFromLuid,
    query_adapter_info: FnQueryAdapterInfo,
    close_adapter: FnCloseAdapter,
}

// SAFETY: `D3dkmtApi` holds immutable process-wide DLL function pointers loaded
// from `gdi32.dll` and is owned solely by `CollectorState` on the collector thread.
unsafe impl Send for D3dkmtApi {}

impl Drop for D3dkmtApi {
    fn drop(&mut self) {
        if !self.module.is_invalid() {
            // SAFETY: `self.module` was returned by `LoadLibraryW("gdi32.dll")`
            // and is freed exactly once on Drop.
            unsafe {
                let _ = FreeLibrary(self.module);
            }
        }
    }
}

struct AdapterGuard<'a> {
    api: &'a D3dkmtApi,
    handle: D3dkmtHandle,
}

impl Drop for AdapterGuard<'_> {
    fn drop(&mut self) {
        let close = D3dkmtCloseAdapter {
            h_adapter: self.handle,
        };
        // SAFETY: `self.handle` was returned by `D3DKMTOpenAdapterFromLuid`
        // and is closed exactly once on Drop.
        unsafe {
            let _ = (self.api.close_adapter)(&close);
        }
    }
}

/// Convert raw `D3DKMT_ADAPTER_PERFDATA` (+ optional `D3DKMT_ADAPTER_PERFDATACAPS`
/// and engine core clock in MHz) into a validated `GpuTelemetry`.
pub(crate) fn parse_d3dkmt_telemetry(
    perf: &D3dkmtAdapterPerfData,
    caps: Option<&D3dkmtAdapterPerfDataCaps>,
    core_clock_mhz: Option<u32>,
) -> GpuTelemetry {
    // Temperature is reported in deci-Celsius (1 = 0.1 °C). Reject 0 (unreported)
    // and implausible values outside (1.0..=150.0) °C.
    let temp_c = if perf.temperature > 0 {
        let c = perf.temperature as f64 / 10.0;
        (c.is_finite() && (1.0..=150.0).contains(&c)).then_some(c)
    } else {
        None
    };

    let fan_rpm = (perf.fan_rpm > 0 && perf.fan_rpm <= 20_000).then_some(perf.fan_rpm);
    let fan_speed_pct = match (fan_rpm, caps.map(|c| c.max_fan_rpm)) {
        (Some(rpm), Some(max_rpm)) if max_rpm > 0 && max_rpm <= 25_000 => {
            Some(((rpm as u64 * 100) / max_rpm as u64).min(100) as u32)
        }
        _ => None,
    };

    let mem_clock_mhz = parse_hz_to_mhz(perf.memory_frequency);

    GpuTelemetry {
        temp_c,
        power_w: None, // WDDM `Power` is 0.1% of TDP (relative), not Watts.
        mem_used_mb: None,
        mem_total_mb: None,
        fan_speed_pct,
        fan_rpm,
        clock_mhz: core_clock_mhz,
        mem_clock_mhz,
    }
}

pub(crate) fn parse_hz_to_mhz(hz: u64) -> Option<u32> {
    if hz == 0 {
        return None;
    }
    let mhz = hz / 1_000_000;
    (mhz > 0 && mhz <= 20_000).then_some(mhz as u32)
}

impl D3dkmtApi {
    /// Load `gdi32.dll` and resolve D3DKMT telemetry thunks. Returns `None` on
    /// hosts where `gdi32.dll` or any required export is unavailable.
    pub fn load() -> Option<Self> {
        // SAFETY: Loading standard Windows system library `gdi32.dll` and
        // resolving well-known Win32/WDDM thunk exports with exact C signatures.
        unsafe {
            let module = LoadLibraryW(w!("gdi32.dll")).ok()?;
            let open_ptr = GetProcAddress(module, s!("D3DKMTOpenAdapterFromLuid"));
            let query_ptr = GetProcAddress(module, s!("D3DKMTQueryAdapterInfo"));
            let close_ptr = GetProcAddress(module, s!("D3DKMTCloseAdapter"));
            match (open_ptr, query_ptr, close_ptr) {
                (Some(open_fn), Some(query_fn), Some(close_fn)) => Some(Self {
                    module,
                    open_from_luid: std::mem::transmute::<
                        unsafe extern "system" fn() -> isize,
                        FnOpenAdapterFromLuid,
                    >(open_fn),
                    query_adapter_info: std::mem::transmute::<
                        unsafe extern "system" fn() -> isize,
                        FnQueryAdapterInfo,
                    >(query_fn),
                    close_adapter: std::mem::transmute::<
                        unsafe extern "system" fn() -> isize,
                        FnCloseAdapter,
                    >(close_fn),
                }),
                _ => {
                    let _ = FreeLibrary(module);
                    None
                }
            }
        }
    }

    /// Query WDDM 2.4+ adapter & primary node telemetry for a specific DXGI LUID.
    /// Returns `None` when the adapter cannot be opened or reports no valid sensors.
    pub fn query_luid(&self, high: u32, low: u32) -> Option<GpuTelemetry> {
        let mut open = D3dkmtOpenAdapterFromLuid {
            adapter_luid: D3dkmtLuid {
                low_part: low,
                high_part: high as i32,
            },
            h_adapter: 0,
        };
        // SAFETY: `open` is stack-allocated with exact `D3DKMT_OPENADAPTERFROMLUID` layout.
        let status = unsafe { (self.open_from_luid)(&mut open) };
        if status != STATUS_SUCCESS || open.h_adapter == 0 {
            return None;
        }
        let guard = AdapterGuard {
            api: self,
            handle: open.h_adapter,
        };

        let mut perf = D3dkmtAdapterPerfData::default();
        let perf_ok = self.query_struct(guard.handle, KMTQAITYPE_ADAPTERPERFDATA, &mut perf);

        let mut caps = D3dkmtAdapterPerfDataCaps::default();
        let caps_ok = if perf_ok && perf.fan_rpm > 0 {
            self.query_struct(guard.handle, KMTQAITYPE_ADAPTERPERFDATA_CAPS, &mut caps)
        } else {
            false
        };

        // Scan the first 4 engine nodes (node 0 is typically the primary 3D engine)
        // to pick up the active core/shader frequency in MHz.
        let mut core_clock_mhz: Option<u32> = None;
        for node_ordinal in 0..4u32 {
            let mut node = D3dkmtNodePerfData {
                node_ordinal,
                physical_adapter_index: 0,
                ..Default::default()
            };
            if self.query_struct(guard.handle, KMTQAITYPE_NODEPERFDATA, &mut node) {
                if let Some(mhz) = parse_hz_to_mhz(node.frequency) {
                    core_clock_mhz = Some(core_clock_mhz.map_or(mhz, |cur| cur.max(mhz)));
                }
            } else if node_ordinal == 0 {
                break;
            }
        }

        if !perf_ok && core_clock_mhz.is_none() {
            return None;
        }

        let telemetry = parse_d3dkmt_telemetry(&perf, caps_ok.then_some(&caps), core_clock_mhz);
        telemetry.is_any_present().then_some(telemetry)
    }

    fn query_struct<T>(&self, h_adapter: D3dkmtHandle, query_type: u32, data: &mut T) -> bool {
        let mut query = D3dkmtQueryAdapterInfo {
            h_adapter,
            query_type,
            p_private_driver_data: (data as *mut T).cast::<c_void>(),
            private_driver_data_size: std::mem::size_of::<T>() as u32,
        };
        // SAFETY: `h_adapter` is a live handle owned by `AdapterGuard`, and
        // `data` is a properly aligned `#[repr(C)]` struct matching `query_type`.
        let status = unsafe { (self.query_adapter_info)(&mut query) };
        status == STATUS_SUCCESS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_d3dkmt_extracts_temp_fan_clocks_and_rejects_zeroes() {
        let perf = D3dkmtAdapterPerfData {
            physical_adapter_index: 0,
            memory_frequency: 2_250_000_000, // 2250 MHz
            fan_rpm: 1500,
            temperature: 645, // 64.5 °C
            ..Default::default()
        };
        let caps = D3dkmtAdapterPerfDataCaps {
            max_fan_rpm: 3000,
            ..Default::default()
        };
        let t = parse_d3dkmt_telemetry(&perf, Some(&caps), Some(2400));
        assert_eq!(t.temp_c, Some(64.5));
        assert_eq!(t.fan_rpm, Some(1500));
        assert_eq!(t.fan_speed_pct, Some(50));
        assert_eq!(t.clock_mhz, Some(2400));
        assert_eq!(t.mem_clock_mhz, Some(2250));
        assert_eq!(t.power_w, None);
    }

    #[test]
    fn parse_d3dkmt_rejects_bogus_or_zero_sensors() {
        let perf = D3dkmtAdapterPerfData {
            temperature: 0,
            fan_rpm: 0,
            memory_frequency: 0,
            ..Default::default()
        };
        let t = parse_d3dkmt_telemetry(&perf, None, None);
        assert!(!t.is_any_present());

        let too_hot = D3dkmtAdapterPerfData {
            temperature: 2500, // 250 °C bogus
            fan_rpm: 50_000,   // implausible RPM
            memory_frequency: 99_000_000_000,
            ..Default::default()
        };
        let t2 = parse_d3dkmt_telemetry(&too_hot, None, None);
        assert!(!t2.is_any_present());
    }

    #[test]
    fn d3dkmt_struct_sizes_match_windows_x64_abi() {
        assert_eq!(std::mem::size_of::<D3dkmtHandle>(), 4);
        assert_eq!(std::mem::size_of::<D3dkmtOpenAdapterFromLuid>(), 12);
        assert_eq!(std::mem::size_of::<D3dkmtCloseAdapter>(), 4);
        assert_eq!(std::mem::size_of::<D3dkmtAdapterPerfData>(), 64);
        assert_eq!(std::mem::size_of::<D3dkmtNodePerfData>(), 56);
    }
}
