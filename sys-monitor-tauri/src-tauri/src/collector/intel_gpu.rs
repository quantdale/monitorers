// ── INTEL GPU TELEMETRY (IGCL via ControlLib.dll) ────────────────────────────
// Pure user-mode runtime DLL loader for Intel Graphics Control Library (IGCL),
// installed natively with Intel UHD / Iris Xe / Arc graphics drivers on Windows.
// Requires no build-time Intel SDK and degrades gracefully to `None` when
// `ControlLib.dll` or individual telemetry domains are unavailable.
//
// Joins directly to DXGI adapters via exact Windows `LUID` returned by
// `ctlGetDeviceProperties`.

use std::collections::HashMap;
use std::ffi::c_void;
use windows::core::{s, w};
use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

use crate::collector::gpu::gpu_luid_key;
use crate::state::GpuTelemetry;

type CtlResult = u32;
type CtlApiHandle = *mut c_void;
type CtlDeviceHandle = *mut c_void;
type CtlTempHandle = *mut c_void;
type CtlPowerHandle = *mut c_void;
type CtlFreqHandle = *mut c_void;
type CtlFanHandle = *mut c_void;

const CTL_RESULT_SUCCESS: CtlResult = 0;
const CTL_IMPL_VERSION_1_0: u32 = 1 << 16;
const CTL_MAX_DEVICE_NAME_LEN: usize = 100;

// `ctl_temp_sensors_t`
const CTL_TEMP_SENSORS_GLOBAL: u32 = 0;
const CTL_TEMP_SENSORS_GPU: u32 = 1;

// `ctl_freq_domain_t`
const CTL_FREQ_DOMAIN_GPU: u32 = 0;
const CTL_FREQ_DOMAIN_MEMORY: u32 = 1;

// `ctl_fan_speed_units_t`
const CTL_FAN_SPEED_UNITS_RPM: u32 = 0;
const CTL_FAN_SPEED_UNITS_PERCENT: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct CtlApplicationId {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct CtlInitArgs {
    size: u32,
    version: u8,
    app_version: u32,
    flags: u32,
    supported_version: u32,
    application_uid: CtlApplicationId,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct CtlFirmwareVersion {
    major_version: u64,
    minor_version: u64,
    build_number: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct Win32Luid {
    low_part: u32,
    high_part: i32,
}

/// Version 0 layout of `ctl_device_adapter_properties_t` (`igcl_api.h`).
/// Passing `version = 0` ensures compatibility with every `ControlLib.dll`
/// release (1.0+) while populating `p_device_id` (`LUID`) and `pci_vendor_id`.
#[repr(C)]
#[derive(Clone, Copy)]
struct CtlDeviceAdapterPropertiesV0 {
    size: u32,
    version: u8,
    p_device_id: *mut c_void,
    device_id_size: u32,
    device_type: u32,
    supported_subfunction_flags: u32,
    driver_version: u64,
    firmware_version: CtlFirmwareVersion,
    pci_vendor_id: u32,
    pci_device_id: u32,
    rev_id: u32,
    num_eus_per_sub_slice: u32,
    num_sub_slices_per_slice: u32,
    num_slices: u32,
    name: [u8; CTL_MAX_DEVICE_NAME_LEN],
    graphics_adapter_properties: u32,
    frequency: u32,
}

impl Default for CtlDeviceAdapterPropertiesV0 {
    fn default() -> Self {
        // SAFETY: Plain C POD struct.
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct CtlTempProperties {
    size: u32,
    version: u8,
    sensor_type: u32,
    max_temperature: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct CtlPowerEnergyCounter {
    size: u32,
    version: u8,
    energy: u64,    // microjoules
    timestamp: u64, // microseconds
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct CtlFreqProperties {
    size: u32,
    version: u8,
    domain_type: u32,
    can_control: u8,
    min: f64,
    max: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct CtlFreqState {
    size: u32,
    version: u8,
    current_voltage: f64,
    request: f64,
    tdp: f64,
    efficient: f64,
    actual: f64,
    throttle_reasons: u32,
}

type FnCtlInit = unsafe extern "C" fn(*mut CtlInitArgs, *mut CtlApiHandle) -> CtlResult;
type FnCtlClose = unsafe extern "C" fn(CtlApiHandle) -> CtlResult;
type FnCtlEnumerateDevices =
    unsafe extern "C" fn(CtlApiHandle, *mut u32, *mut CtlDeviceHandle) -> CtlResult;
type FnCtlGetDeviceProperties =
    unsafe extern "C" fn(CtlDeviceHandle, *mut CtlDeviceAdapterPropertiesV0) -> CtlResult;
type FnCtlEnumTempSensors =
    unsafe extern "C" fn(CtlDeviceHandle, *mut u32, *mut CtlTempHandle) -> CtlResult;
type FnCtlTempGetProperties =
    unsafe extern "C" fn(CtlTempHandle, *mut CtlTempProperties) -> CtlResult;
type FnCtlTempGetState = unsafe extern "C" fn(CtlTempHandle, *mut f64) -> CtlResult;
type FnCtlEnumPowerDomains =
    unsafe extern "C" fn(CtlDeviceHandle, *mut u32, *mut CtlPowerHandle) -> CtlResult;
type FnCtlPowerGetEnergyCounter =
    unsafe extern "C" fn(CtlPowerHandle, *mut CtlPowerEnergyCounter) -> CtlResult;
type FnCtlEnumFreqDomains =
    unsafe extern "C" fn(CtlDeviceHandle, *mut u32, *mut CtlFreqHandle) -> CtlResult;
type FnCtlFreqGetProperties =
    unsafe extern "C" fn(CtlFreqHandle, *mut CtlFreqProperties) -> CtlResult;
type FnCtlFreqGetState = unsafe extern "C" fn(CtlFreqHandle, *mut CtlFreqState) -> CtlResult;
type FnCtlEnumFans =
    unsafe extern "C" fn(CtlDeviceHandle, *mut u32, *mut CtlFanHandle) -> CtlResult;
type FnCtlFanGetState = unsafe extern "C" fn(CtlFanHandle, u32, *mut i32) -> CtlResult;

struct IgclDevice {
    luid_key: String,
    temp_sensor: Option<CtlTempHandle>,
    power_domain: Option<CtlPowerHandle>,
    gpu_freq_domain: Option<CtlFreqHandle>,
    mem_freq_domain: Option<CtlFreqHandle>,
    fan: Option<CtlFanHandle>,
}

/// Live Intel IGCL handle owned by `CollectorState` on the collector thread.
pub struct IntelIgclContext {
    module: HMODULE,
    api_handle: CtlApiHandle,
    ctl_close: FnCtlClose,
    temp_get_state: Option<FnCtlTempGetState>,
    power_get_energy: Option<FnCtlPowerGetEnergyCounter>,
    freq_get_state: Option<FnCtlFreqGetState>,
    fan_get_state: Option<FnCtlFanGetState>,
    devices: Vec<IgclDevice>,
    /// Previous `(energy_uj, timestamp_us)` per LUID for delta-Watts calculation.
    prev_energy: HashMap<String, (u64, u64)>,
}

// SAFETY: `IntelIgclContext` is created and used exclusively on the single
// collector thread and closed deterministically on Drop.
unsafe impl Send for IntelIgclContext {}

impl Drop for IntelIgclContext {
    fn drop(&mut self) {
        if !self.api_handle.is_null() {
            // SAFETY: `self.api_handle` was created by `ctlInit` and is closed once.
            unsafe {
                let _ = (self.ctl_close)(self.api_handle);
            }
            self.api_handle = std::ptr::null_mut();
        }
        if !self.module.is_invalid() {
            // SAFETY: `self.module` was returned by `LoadLibraryW` and is freed once.
            unsafe {
                let _ = FreeLibrary(self.module);
            }
        }
    }
}

/// Compute average power in Watts from two monotonic IGCL energy counter snapshots
/// (`energy` in microjoules, `timestamp` in microseconds: `uJ / us == W`).
pub(crate) fn compute_power_watts_from_energy_delta(
    prev: (u64, u64),
    curr: (u64, u64),
) -> Option<f64> {
    let (prev_energy, prev_ts) = prev;
    let (curr_energy, curr_ts) = curr;
    if curr_ts <= prev_ts || curr_energy < prev_energy {
        return None;
    }
    let dt_us = curr_ts - prev_ts;
    let de_uj = curr_energy - prev_energy;
    if dt_us < 10_000 {
        // Require at least 10 ms between samples to avoid division noise.
        return None;
    }
    let watts = de_uj as f64 / dt_us as f64;
    (watts.is_finite() && (0.0..=1500.0).contains(&watts)).then_some(watts)
}

pub(crate) fn parse_igcl_clock_mhz(actual: f64, request: f64) -> Option<u32> {
    let mhz = if actual.is_finite() && actual > 0.0 {
        actual
    } else if request.is_finite() && request > 0.0 {
        request
    } else {
        return None;
    };
    (mhz <= 20_000.0).then_some(mhz.round() as u32)
}

impl IntelIgclContext {
    /// Dynamically load `ControlLib.dll` and enumerate Intel GPU telemetry domains.
    /// Returns `None` cleanly when IGCL is absent or reports no devices.
    pub fn init() -> Option<Self> {
        // SAFETY: Dynamic loading of Intel's user-mode `ControlLib.dll`. Every
        // export and return code is checked before dereferencing any handle.
        unsafe {
            let module = LoadLibraryW(w!("ControlLib.dll")).ok()?;

            let init_ptr = GetProcAddress(module, s!("ctlInit"));
            let close_ptr = GetProcAddress(module, s!("ctlClose"));
            let enum_dev_ptr = GetProcAddress(module, s!("ctlEnumerateDevices"));
            let get_props_ptr = GetProcAddress(module, s!("ctlGetDeviceProperties"));

            let (Some(init_fn), Some(close_fn), Some(enum_dev_fn), Some(get_props_fn)) =
                (init_ptr, close_ptr, enum_dev_ptr, get_props_ptr)
            else {
                let _ = FreeLibrary(module);
                return None;
            };

            let ctl_init: FnCtlInit = std::mem::transmute(init_fn);
            let ctl_close: FnCtlClose = std::mem::transmute(close_fn);
            let enum_devices: FnCtlEnumerateDevices = std::mem::transmute(enum_dev_fn);
            let get_props: FnCtlGetDeviceProperties = std::mem::transmute(get_props_fn);

            let enum_temps: Option<FnCtlEnumTempSensors> =
                GetProcAddress(module, s!("ctlEnumTemperatureSensors"))
                    .map(|f| std::mem::transmute(f));
            let temp_get_props: Option<FnCtlTempGetProperties> =
                GetProcAddress(module, s!("ctlTemperatureGetProperties"))
                    .map(|f| std::mem::transmute(f));
            let temp_get_state: Option<FnCtlTempGetState> =
                GetProcAddress(module, s!("ctlTemperatureGetState"))
                    .map(|f| std::mem::transmute(f));

            let enum_power: Option<FnCtlEnumPowerDomains> =
                GetProcAddress(module, s!("ctlEnumPowerDomains")).map(|f| std::mem::transmute(f));
            let power_get_energy: Option<FnCtlPowerGetEnergyCounter> =
                GetProcAddress(module, s!("ctlPowerGetEnergyCounter"))
                    .map(|f| std::mem::transmute(f));

            let enum_freq: Option<FnCtlEnumFreqDomains> =
                GetProcAddress(module, s!("ctlEnumFrequencyDomains"))
                    .map(|f| std::mem::transmute(f));
            let freq_get_props: Option<FnCtlFreqGetProperties> =
                GetProcAddress(module, s!("ctlFrequencyGetProperties"))
                    .map(|f| std::mem::transmute(f));
            let freq_get_state: Option<FnCtlFreqGetState> =
                GetProcAddress(module, s!("ctlFrequencyGetState")).map(|f| std::mem::transmute(f));

            let enum_fans: Option<FnCtlEnumFans> =
                GetProcAddress(module, s!("ctlEnumFans")).map(|f| std::mem::transmute(f));
            let fan_get_state: Option<FnCtlFanGetState> =
                GetProcAddress(module, s!("ctlFanGetState")).map(|f| std::mem::transmute(f));

            let mut init_args = CtlInitArgs {
                size: std::mem::size_of::<CtlInitArgs>() as u32,
                version: 0,
                app_version: CTL_IMPL_VERSION_1_0,
                flags: 0,
                supported_version: 0,
                application_uid: CtlApplicationId::default(),
            };
            let mut api_handle: CtlApiHandle = std::ptr::null_mut();
            if ctl_init(&mut init_args, &mut api_handle) != CTL_RESULT_SUCCESS
                || api_handle.is_null()
            {
                let _ = FreeLibrary(module);
                return None;
            }

            let mut dev_count: u32 = 0;
            if enum_devices(api_handle, &mut dev_count, std::ptr::null_mut()) != CTL_RESULT_SUCCESS
                || dev_count == 0
            {
                let _ = ctl_close(api_handle);
                let _ = FreeLibrary(module);
                return None;
            }

            let mut dev_handles = vec![std::ptr::null_mut(); (dev_count as usize).min(16)];
            let mut actual_count = dev_handles.len() as u32;
            if enum_devices(api_handle, &mut actual_count, dev_handles.as_mut_ptr())
                != CTL_RESULT_SUCCESS
            {
                let _ = ctl_close(api_handle);
                let _ = FreeLibrary(module);
                return None;
            }
            dev_handles.truncate(actual_count as usize);

            let mut devices = Vec::new();
            for dev in dev_handles {
                if dev.is_null() {
                    continue;
                }
                let mut luid = Win32Luid::default();
                let mut props = CtlDeviceAdapterPropertiesV0 {
                    size: std::mem::size_of::<CtlDeviceAdapterPropertiesV0>() as u32,
                    version: 0,
                    p_device_id: (&mut luid as *mut Win32Luid).cast::<c_void>(),
                    device_id_size: std::mem::size_of::<Win32Luid>() as u32,
                    ..Default::default()
                };
                if get_props(dev, &mut props) != CTL_RESULT_SUCCESS {
                    continue;
                }
                if props.pci_vendor_id != 0x8086 || (luid.high_part == 0 && luid.low_part == 0) {
                    continue;
                }
                let luid_key = gpu_luid_key(luid.high_part as u32, luid.low_part);

                let temp_sensor = enum_temps.and_then(|enum_fn| {
                    let handles = enum_handles(|c, p| enum_fn(dev, c, p));
                    pick_temp_sensor(&handles, temp_get_props)
                });
                let power_domain = enum_power
                    .and_then(|enum_fn| enum_handles(|c, p| enum_fn(dev, c, p)).into_iter().next());
                let (gpu_freq_domain, mem_freq_domain) = enum_freq
                    .map(|enum_fn| {
                        let handles = enum_handles(|c, p| enum_fn(dev, c, p));
                        pick_freq_domains(&handles, freq_get_props)
                    })
                    .unwrap_or((None, None));
                let fan = enum_fans
                    .and_then(|enum_fn| enum_handles(|c, p| enum_fn(dev, c, p)).into_iter().next());

                if temp_sensor.is_some()
                    || power_domain.is_some()
                    || gpu_freq_domain.is_some()
                    || mem_freq_domain.is_some()
                    || fan.is_some()
                {
                    devices.push(IgclDevice {
                        luid_key,
                        temp_sensor,
                        power_domain,
                        gpu_freq_domain,
                        mem_freq_domain,
                        fan,
                    });
                }
            }

            if devices.is_empty() {
                let _ = ctl_close(api_handle);
                let _ = FreeLibrary(module);
                return None;
            }

            Some(Self {
                module,
                api_handle,
                ctl_close,
                temp_get_state,
                power_get_energy,
                freq_get_state,
                fan_get_state,
                devices,
                prev_energy: HashMap::new(),
            })
        }
    }

    /// Poll telemetry for all enumerated Intel GPUs, keyed by exact DXGI LUID.
    /// Callers pass `allowed_luids` so RTD3-parked discrete Intel Arc GPUs are
    /// skipped while integrated GPUs and active discrete GPUs are polled.
    pub fn query(
        &mut self,
        allowed_luids: &std::collections::HashSet<&str>,
    ) -> HashMap<String, GpuTelemetry> {
        let mut results = HashMap::new();
        for dev in &self.devices {
            if !allowed_luids.contains(dev.luid_key.as_str()) {
                continue;
            }
            let mut telemetry = GpuTelemetry::default();

            if let (Some(sensor), Some(get_state)) = (dev.temp_sensor, self.temp_get_state) {
                let mut temp = 0.0f64;
                // SAFETY: `sensor` is a live handle owned by `self.api_handle`.
                if unsafe { get_state(sensor, &mut temp) } == CTL_RESULT_SUCCESS
                    && temp.is_finite()
                    && (1.0..=150.0).contains(&temp)
                {
                    telemetry.temp_c = Some(temp);
                }
            }

            if let (Some(pwr), Some(get_energy)) = (dev.power_domain, self.power_get_energy) {
                let mut counter = CtlPowerEnergyCounter {
                    size: std::mem::size_of::<CtlPowerEnergyCounter>() as u32,
                    version: 0,
                    ..Default::default()
                };
                // SAFETY: `pwr` is a live handle owned by `self.api_handle`.
                if unsafe { get_energy(pwr, &mut counter) } == CTL_RESULT_SUCCESS {
                    let curr = (counter.energy, counter.timestamp);
                    if let Some(&prev) = self.prev_energy.get(&dev.luid_key) {
                        telemetry.power_w = compute_power_watts_from_energy_delta(prev, curr);
                    }
                    self.prev_energy.insert(dev.luid_key.clone(), curr);
                }
            }

            if let Some(get_freq) = self.freq_get_state {
                if let Some(domain) = dev.gpu_freq_domain {
                    let mut state = CtlFreqState {
                        size: std::mem::size_of::<CtlFreqState>() as u32,
                        version: 0,
                        ..Default::default()
                    };
                    // SAFETY: `domain` is a live handle owned by `self.api_handle`.
                    if unsafe { get_freq(domain, &mut state) } == CTL_RESULT_SUCCESS {
                        telemetry.clock_mhz = parse_igcl_clock_mhz(state.actual, state.request);
                    }
                }
                if let Some(domain) = dev.mem_freq_domain {
                    let mut state = CtlFreqState {
                        size: std::mem::size_of::<CtlFreqState>() as u32,
                        version: 0,
                        ..Default::default()
                    };
                    // SAFETY: `domain` is a live handle owned by `self.api_handle`.
                    if unsafe { get_freq(domain, &mut state) } == CTL_RESULT_SUCCESS {
                        telemetry.mem_clock_mhz = parse_igcl_clock_mhz(state.actual, state.request);
                    }
                }
            }

            if let (Some(fan), Some(get_fan)) = (dev.fan, self.fan_get_state) {
                let mut pct: i32 = -1;
                // SAFETY: `fan` is a live handle owned by `self.api_handle`.
                if unsafe { get_fan(fan, CTL_FAN_SPEED_UNITS_PERCENT, &mut pct) }
                    == CTL_RESULT_SUCCESS
                    && (0..=100).contains(&pct)
                {
                    telemetry.fan_speed_pct = Some(pct as u32);
                }
                let mut rpm: i32 = -1;
                // SAFETY: `fan` is a live handle owned by `self.api_handle`.
                if unsafe { get_fan(fan, CTL_FAN_SPEED_UNITS_RPM, &mut rpm) } == CTL_RESULT_SUCCESS
                    && rpm > 0
                    && rpm <= 20_000
                {
                    telemetry.fan_rpm = Some(rpm as u32);
                }
            }

            if telemetry.is_any_present() {
                results.insert(dev.luid_key.clone(), telemetry);
            }
        }
        results
    }
}

unsafe fn enum_handles<H: Copy>(
    mut enumerate: impl FnMut(*mut u32, *mut H) -> CtlResult,
) -> Vec<H> {
    let mut count: u32 = 0;
    if enumerate(&mut count, std::ptr::null_mut()) != CTL_RESULT_SUCCESS || count == 0 {
        return Vec::new();
    }
    let capped = (count as usize).min(32);
    // SAFETY: Caller passes pointer handles (`*mut c_void`) where zeroed = null.
    let mut handles: Vec<H> = vec![std::mem::zeroed(); capped];
    let mut actual = handles.len() as u32;
    if enumerate(&mut actual, handles.as_mut_ptr()) != CTL_RESULT_SUCCESS {
        return Vec::new();
    }
    handles.truncate(actual as usize);
    handles
}

unsafe fn pick_temp_sensor(
    handles: &[CtlTempHandle],
    get_props: Option<FnCtlTempGetProperties>,
) -> Option<CtlTempHandle> {
    let mut global_fallback = None;
    for &handle in handles {
        if handle.is_null() {
            continue;
        }
        if let Some(props_fn) = get_props {
            let mut props = CtlTempProperties {
                size: std::mem::size_of::<CtlTempProperties>() as u32,
                version: 0,
                ..Default::default()
            };
            if props_fn(handle, &mut props) == CTL_RESULT_SUCCESS {
                if props.sensor_type == CTL_TEMP_SENSORS_GPU {
                    return Some(handle);
                }
                if props.sensor_type == CTL_TEMP_SENSORS_GLOBAL && global_fallback.is_none() {
                    global_fallback = Some(handle);
                }
                continue;
            }
        }
        if global_fallback.is_none() {
            global_fallback = Some(handle);
        }
    }
    global_fallback.or_else(|| handles.iter().copied().find(|h| !h.is_null()))
}

unsafe fn pick_freq_domains(
    handles: &[CtlFreqHandle],
    get_props: Option<FnCtlFreqGetProperties>,
) -> (Option<CtlFreqHandle>, Option<CtlFreqHandle>) {
    let mut gpu = None;
    let mut mem = None;
    for &handle in handles {
        if handle.is_null() {
            continue;
        }
        if let Some(props_fn) = get_props {
            let mut props = CtlFreqProperties {
                size: std::mem::size_of::<CtlFreqProperties>() as u32,
                version: 0,
                ..Default::default()
            };
            if props_fn(handle, &mut props) == CTL_RESULT_SUCCESS {
                match props.domain_type {
                    CTL_FREQ_DOMAIN_GPU if gpu.is_none() => gpu = Some(handle),
                    CTL_FREQ_DOMAIN_MEMORY if mem.is_none() => mem = Some(handle),
                    _ => {}
                }
            }
        } else if gpu.is_none() {
            gpu = Some(handle);
        }
    }
    (gpu, mem)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn energy_delta_computes_watts_accurately() {
        // 45,000,000 uJ over 1,000,000 us (1 second) = 45.0 W
        let w = compute_power_watts_from_energy_delta(
            (100_000_000, 1_000_000),
            (145_000_000, 2_000_000),
        )
        .unwrap();
        assert!((w - 45.0).abs() < 1e-9);
    }

    #[test]
    fn energy_delta_rejects_backwards_or_tiny_intervals() {
        assert_eq!(
            compute_power_watts_from_energy_delta((100, 1000), (200, 1000)),
            None
        );
        assert_eq!(
            compute_power_watts_from_energy_delta((200, 1000), (100, 2000)),
            None
        );
        // Interval < 10ms rejected
        assert_eq!(
            compute_power_watts_from_energy_delta((100, 1000), (200, 5000)),
            None
        );
    }

    #[test]
    fn parse_igcl_clock_prefers_actual_and_falls_back_to_request() {
        assert_eq!(parse_igcl_clock_mhz(2150.4, 2400.0), Some(2150));
        assert_eq!(parse_igcl_clock_mhz(-1.0, 1800.6), Some(1801));
        assert_eq!(parse_igcl_clock_mhz(-1.0, -1.0), None);
        assert_eq!(parse_igcl_clock_mhz(0.0, 0.0), None);
    }
}
