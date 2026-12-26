// ── AMD GPU TELEMETRY (ADL2 via atiadlxx.dll / atiadlxy.dll) ─────────────────
// Pure user-mode runtime DLL loader for AMD Adrenalin / Radeon drivers on
// Windows. Requires no build-time AMD SDK and gracefully degrades to `None`
// on systems without AMD drivers.
//
// Primary path: `ADL2_New_QueryPMLogData_Get` (RDNA / RDNA2 / RDNA3 / RDNA4 /
// Vega / Polaris) -> Edge/Hotspot temp, ASIC/SOC power (W), GFX/MEM clocks,
// Fan % and RPM.
// Fallback path: `ADL2_OverdriveN_Temperature_Get` / `ADL2_Overdrive5_*` for
// older GCN GPUs.

use std::collections::{HashMap, HashSet};
use std::ffi::{c_char, c_int, c_void, CStr};
use windows::core::{s, w};
use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

use crate::collector::GpuPollEntry;
use crate::hardware::GpuVendor;
use crate::state::GpuTelemetry;

const ADL_OK: c_int = 0;
const ADL_MAX_PATH: usize = 256;
const ADL_PMLOG_MAX_SENSORS: usize = 256;
const AMD_PCI_VENDOR_ID: c_int = 0x1002;
const AMD_PCI_VENDOR_ID_ALT: c_int = 1002; // Some legacy ADL drivers report decimal 1002.

// `ADL_PMLOG_SENSORS` indices from `adl_defines.h`.
const ADL_PMLOG_CLK_GFXCLK: usize = 1;
const ADL_PMLOG_CLK_MEMCLK: usize = 2;
const ADL_PMLOG_TEMPERATURE_EDGE: usize = 8;
const ADL_PMLOG_FAN_RPM: usize = 14;
const ADL_PMLOG_FAN_PERCENTAGE: usize = 15;
const ADL_PMLOG_SOC_POWER: usize = 17;
const ADL_PMLOG_ASIC_POWER: usize = 23;
const ADL_PMLOG_TEMPERATURE_HOTSPOT: usize = 27;

const ADL_DL_FANCTRL_SPEED_TYPE_PERCENT: c_int = 1;
const ADL_DL_FANCTRL_SPEED_TYPE_RPM: c_int = 2;
const ADL_ODN_TEMP_CORE: c_int = 1;

type AdlContextHandle = *mut c_void;
type AdlMainMallocCallback = unsafe extern "C" fn(c_int) -> *mut c_void;

/// Matches `AdapterInfo` in `adl_structures.h`.
#[repr(C)]
#[derive(Clone, Copy)]
struct AdlAdapterInfo {
    i_size: c_int,
    i_adapter_index: c_int,
    str_udid: [c_char; ADL_MAX_PATH],
    i_bus_number: c_int,
    i_device_number: c_int,
    i_function_number: c_int,
    i_vendor_id: c_int,
    str_adapter_name: [c_char; ADL_MAX_PATH],
    str_display_name: [c_char; ADL_MAX_PATH],
    i_present: c_int,
    i_exist: c_int,
    str_driver_path: [c_char; ADL_MAX_PATH],
    str_driver_path_ext: [c_char; ADL_MAX_PATH],
    str_pnp_string: [c_char; ADL_MAX_PATH],
    i_os_display_index: c_int,
}

impl Default for AdlAdapterInfo {
    fn default() -> Self {
        // SAFETY: `AdlAdapterInfo` is a plain C POD struct of integers and char arrays.
        unsafe { std::mem::zeroed() }
    }
}

/// Matches `ADLSingleSensorData` in `adl_structures.h`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct AdlSingleSensorData {
    pub supported: c_int,
    pub value: c_int,
}

/// Matches `ADLPMLogDataOutput` in `adl_structures.h`.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct AdlPmLogDataOutput {
    pub size: c_int,
    pub sensors: [AdlSingleSensorData; ADL_PMLOG_MAX_SENSORS],
}

impl Default for AdlPmLogDataOutput {
    fn default() -> Self {
        Self {
            size: std::mem::size_of::<Self>() as c_int,
            sensors: [AdlSingleSensorData::default(); ADL_PMLOG_MAX_SENSORS],
        }
    }
}

/// Matches `ADLTemperature` in `adl_structures.h`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct AdlTemperature {
    i_size: c_int,
    i_temperature: c_int,
}

/// Matches `ADLFanSpeedValue` in `adl_structures.h`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct AdlFanSpeedValue {
    i_size: c_int,
    i_speed_type: c_int,
    i_fan_speed: c_int,
    i_flags: c_int,
}

type FnAdl2MainControlCreate =
    unsafe extern "C" fn(AdlMainMallocCallback, c_int, *mut AdlContextHandle) -> c_int;
type FnAdl2MainControlDestroy = unsafe extern "C" fn(AdlContextHandle) -> c_int;
type FnAdl2AdapterNumberOfAdaptersGet = unsafe extern "C" fn(AdlContextHandle, *mut c_int) -> c_int;
type FnAdl2AdapterAdapterInfoGet =
    unsafe extern "C" fn(AdlContextHandle, *mut AdlAdapterInfo, c_int) -> c_int;
type FnAdl2NewQueryPmLogDataGet =
    unsafe extern "C" fn(AdlContextHandle, c_int, *mut AdlPmLogDataOutput) -> c_int;
type FnAdl2OverdriveNTempGet =
    unsafe extern "C" fn(AdlContextHandle, c_int, c_int, *mut c_int) -> c_int;
type FnAdl2Overdrive5TempGet =
    unsafe extern "C" fn(AdlContextHandle, c_int, c_int, *mut AdlTemperature) -> c_int;
type FnAdl2Overdrive5FanGet =
    unsafe extern "C" fn(AdlContextHandle, c_int, c_int, *mut AdlFanSpeedValue) -> c_int;

/// ADL2 requires a non-null C malloc callback. We only invoke ADL functions that
/// write into caller-owned buffers; this allocator satisfies ADL's internal contract
/// safely if any driver revision requests scratch memory.
unsafe extern "C" fn adl_malloc(size: c_int) -> *mut c_void {
    if size <= 0 {
        return std::ptr::null_mut();
    }
    let Ok(layout) = std::alloc::Layout::from_size_align(size as usize, 16) else {
        return std::ptr::null_mut();
    };
    // SAFETY: `layout` has non-zero size and power-of-two alignment.
    std::alloc::alloc_zeroed(layout).cast::<c_void>()
}

#[derive(Clone, Debug, PartialEq)]
pub struct AmdDeviceReading {
    pub name: String,
    pub pci_bus_id: Option<String>,
    pub telemetry: GpuTelemetry,
}

/// Live AMD ADL2 handle owned by `CollectorState` on the collector thread.
pub struct AmdAdlContext {
    module: HMODULE,
    context: AdlContextHandle,
    destroy: FnAdl2MainControlDestroy,
    num_adapters: FnAdl2AdapterNumberOfAdaptersGet,
    adapter_info: FnAdl2AdapterAdapterInfoGet,
    pmlog_get: Option<FnAdl2NewQueryPmLogDataGet>,
    odn_temp_get: Option<FnAdl2OverdriveNTempGet>,
    od5_temp_get: Option<FnAdl2Overdrive5TempGet>,
    od5_fan_get: Option<FnAdl2Overdrive5FanGet>,
}

// SAFETY: `AmdAdlContext` owns an ADL2 context handle created via
// `ADL2_Main_Control_Create` and is only accessed from the single collector thread.
unsafe impl Send for AmdAdlContext {}

impl Drop for AmdAdlContext {
    fn drop(&mut self) {
        if !self.context.is_null() {
            // SAFETY: `self.context` was returned by `ADL2_Main_Control_Create`
            // and is destroyed exactly once before `FreeLibrary`.
            unsafe {
                let _ = (self.destroy)(self.context);
            }
            self.context = std::ptr::null_mut();
        }
        if !self.module.is_invalid() {
            // SAFETY: `self.module` was returned by `LoadLibraryW` and is freed once.
            unsafe {
                let _ = FreeLibrary(self.module);
            }
        }
    }
}

fn c_char_buf_to_string(buf: &[c_char]) -> String {
    let bytes: Vec<u8> = buf
        .iter()
        .take_while(|&&c| c != 0)
        .map(|&c| c as u8)
        .collect();
    if bytes.is_empty() {
        return String::new();
    }
    CStr::from_bytes_until_nul(
        // SAFETY: fallback to lossy UTF-8 directly over the NUL-trimmed bytes.
        &[bytes.as_slice(), &[0u8]].concat(),
    )
    .ok()
    .map(|s| s.to_string_lossy().trim().to_string())
    .unwrap_or_else(|| String::from_utf8_lossy(&bytes).trim().to_string())
}

fn sensor_val(output: &AdlPmLogDataOutput, idx: usize) -> Option<i32> {
    let s = output.sensors.get(idx)?;
    (s.supported != 0).then_some(s.value)
}

/// Parse an `ADLPMLogDataOutput` snapshot into validated `GpuTelemetry`.
pub(crate) fn parse_pmlog_telemetry(output: &AdlPmLogDataOutput) -> GpuTelemetry {
    let temp_c = sensor_val(output, ADL_PMLOG_TEMPERATURE_EDGE)
        .or_else(|| sensor_val(output, ADL_PMLOG_TEMPERATURE_HOTSPOT))
        .and_then(|v| {
            // PMLog reports whole °C, though some drivers report millidegrees (> 1000).
            let c = if v > 1000 {
                v as f64 / 1000.0
            } else {
                v as f64
            };
            (c.is_finite() && (1.0..=150.0).contains(&c)).then_some(c)
        });

    let power_w = sensor_val(output, ADL_PMLOG_ASIC_POWER)
        .or_else(|| sensor_val(output, ADL_PMLOG_SOC_POWER))
        .and_then(|v| {
            let w = v as f64;
            (w.is_finite() && (0.0..=1500.0).contains(&w)).then_some(w)
        });

    let clock_mhz = sensor_val(output, ADL_PMLOG_CLK_GFXCLK)
        .and_then(|v| (v > 0 && v <= 10_000).then_some(v as u32));

    let mem_clock_mhz = sensor_val(output, ADL_PMLOG_CLK_MEMCLK)
        .and_then(|v| (v > 0 && v <= 20_000).then_some(v as u32));

    let fan_speed_pct = sensor_val(output, ADL_PMLOG_FAN_PERCENTAGE)
        .and_then(|v| (0..=100).contains(&v).then_some(v as u32));

    let fan_rpm = sensor_val(output, ADL_PMLOG_FAN_RPM)
        .and_then(|v| (v > 0 && v <= 20_000).then_some(v as u32));

    GpuTelemetry {
        temp_c,
        power_w,
        mem_used_mb: None,
        mem_total_mb: None,
        fan_speed_pct,
        fan_rpm,
        clock_mhz,
        mem_clock_mhz,
    }
}

impl AmdAdlContext {
    /// Dynamically load `atiadlxx.dll` (or `atiadlxy.dll`) and initialize an
    /// ADL2 context. Returns `None` cleanly on systems without AMD drivers.
    pub fn init() -> Option<Self> {
        // SAFETY: Dynamic loading of AMD's user-mode ADL2 DLL with null/status
        // validation on every symbol and return code.
        unsafe {
            let module = LoadLibraryW(w!("atiadlxx.dll"))
                .or_else(|_| LoadLibraryW(w!("atiadlxy.dll")))
                .ok()?;

            let create_ptr = GetProcAddress(module, s!("ADL2_Main_Control_Create"));
            let destroy_ptr = GetProcAddress(module, s!("ADL2_Main_Control_Destroy"));
            let num_ptr = GetProcAddress(module, s!("ADL2_Adapter_NumberOfAdapters_Get"));
            let info_ptr = GetProcAddress(module, s!("ADL2_Adapter_AdapterInfo_Get"));

            let (Some(create_fn), Some(destroy_fn), Some(num_fn), Some(info_fn)) =
                (create_ptr, destroy_ptr, num_ptr, info_ptr)
            else {
                let _ = FreeLibrary(module);
                return None;
            };

            let create: FnAdl2MainControlCreate = std::mem::transmute(create_fn);
            let destroy: FnAdl2MainControlDestroy = std::mem::transmute(destroy_fn);
            let num_adapters: FnAdl2AdapterNumberOfAdaptersGet = std::mem::transmute(num_fn);
            let adapter_info: FnAdl2AdapterAdapterInfoGet = std::mem::transmute(info_fn);

            let pmlog_get = GetProcAddress(module, s!("ADL2_New_QueryPMLogData_Get"))
                .map(|f| std::mem::transmute::<_, FnAdl2NewQueryPmLogDataGet>(f));
            let odn_temp_get = GetProcAddress(module, s!("ADL2_OverdriveN_Temperature_Get"))
                .map(|f| std::mem::transmute::<_, FnAdl2OverdriveNTempGet>(f));
            let od5_temp_get = GetProcAddress(module, s!("ADL2_Overdrive5_Temperature_Get"))
                .map(|f| std::mem::transmute::<_, FnAdl2Overdrive5TempGet>(f));
            let od5_fan_get = GetProcAddress(module, s!("ADL2_Overdrive5_FanSpeed_Get"))
                .map(|f| std::mem::transmute::<_, FnAdl2Overdrive5FanGet>(f));

            let mut context: AdlContextHandle = std::ptr::null_mut();
            // `1` = enumerate only active/present adapters.
            if create(adl_malloc, 1, &mut context) != ADL_OK || context.is_null() {
                let _ = FreeLibrary(module);
                return None;
            }

            Some(Self {
                module,
                context,
                destroy,
                num_adapters,
                adapter_info,
                pmlog_get,
                odn_temp_get,
                od5_temp_get,
                od5_fan_get,
            })
        }
    }

    /// Query telemetry for every unique physical AMD GPU reported by ADL2.
    pub fn query(&self) -> Vec<AmdDeviceReading> {
        let mut count: c_int = 0;
        // SAFETY: `self.context` is a valid live ADL2 context.
        if unsafe { (self.num_adapters)(self.context, &mut count) } != ADL_OK || count <= 0 {
            return Vec::new();
        }
        let count_usize = (count as usize).min(64);
        let mut infos = vec![AdlAdapterInfo::default(); count_usize];
        let buf_bytes = (infos.len() * std::mem::size_of::<AdlAdapterInfo>()) as c_int;
        // SAFETY: `infos` is sized to exact `buf_bytes` for `count_usize` entries.
        if unsafe { (self.adapter_info)(self.context, infos.as_mut_ptr(), buf_bytes) } != ADL_OK {
            return Vec::new();
        }

        // ADL returns one entry per display output on the same physical GPU.
        // Deduplicate by PCI `(bus, device, function)`.
        let mut seen_bdf: HashSet<(c_int, c_int, c_int)> = HashSet::new();
        let mut readings = Vec::new();

        for info in &infos {
            if info.i_vendor_id != AMD_PCI_VENDOR_ID && info.i_vendor_id != AMD_PCI_VENDOR_ID_ALT {
                continue;
            }
            let bdf = (
                info.i_bus_number,
                info.i_device_number,
                info.i_function_number,
            );
            if !seen_bdf.insert(bdf) {
                continue;
            }
            let name = c_char_buf_to_string(&info.str_adapter_name);
            let pci_bus_id = (info.i_bus_number >= 0).then(|| {
                format!(
                    "{:04x}:{:02x}:{:02x}.{}",
                    0, info.i_bus_number, info.i_device_number, info.i_function_number
                )
            });

            let mut telemetry = GpuTelemetry::default();

            if let Some(pmlog_fn) = self.pmlog_get {
                let mut output = AdlPmLogDataOutput::default();
                // SAFETY: `output` is zero-initialized with `size = size_of::<Self>()`.
                if unsafe { pmlog_fn(self.context, info.i_adapter_index, &mut output) } == ADL_OK {
                    telemetry = parse_pmlog_telemetry(&output);
                }
            }

            if telemetry.temp_c.is_none() {
                telemetry.temp_c = self.query_legacy_temp(info.i_adapter_index);
            }
            if telemetry.fan_speed_pct.is_none() || telemetry.fan_rpm.is_none() {
                let (pct, rpm) = self.query_legacy_fan(info.i_adapter_index);
                if telemetry.fan_speed_pct.is_none() {
                    telemetry.fan_speed_pct = pct;
                }
                if telemetry.fan_rpm.is_none() {
                    telemetry.fan_rpm = rpm;
                }
            }

            if telemetry.is_any_present() {
                readings.push(AmdDeviceReading {
                    name,
                    pci_bus_id,
                    telemetry,
                });
            }
        }

        readings
    }

    fn query_legacy_temp(&self, adapter_index: c_int) -> Option<f64> {
        if let Some(odn_fn) = self.odn_temp_get {
            let mut raw: c_int = 0;
            // SAFETY: `self.context` is live and `raw` is stack-allocated.
            if unsafe { odn_fn(self.context, adapter_index, ADL_ODN_TEMP_CORE, &mut raw) } == ADL_OK
            {
                let c = raw as f64 / 1000.0;
                if c.is_finite() && (1.0..=150.0).contains(&c) {
                    return Some(c);
                }
            }
        }
        if let Some(od5_fn) = self.od5_temp_get {
            let mut temp = AdlTemperature {
                i_size: std::mem::size_of::<AdlTemperature>() as c_int,
                i_temperature: 0,
            };
            // SAFETY: `self.context` is live and `temp.i_size` matches struct size.
            if unsafe { od5_fn(self.context, adapter_index, 0, &mut temp) } == ADL_OK {
                let c = temp.i_temperature as f64 / 1000.0;
                if c.is_finite() && (1.0..=150.0).contains(&c) {
                    return Some(c);
                }
            }
        }
        None
    }

    fn query_legacy_fan(&self, adapter_index: c_int) -> (Option<u32>, Option<u32>) {
        let Some(od5_fan_fn) = self.od5_fan_get else {
            return (None, None);
        };
        let mut pct_val = AdlFanSpeedValue {
            i_size: std::mem::size_of::<AdlFanSpeedValue>() as c_int,
            i_speed_type: ADL_DL_FANCTRL_SPEED_TYPE_PERCENT,
            ..Default::default()
        };
        // SAFETY: `self.context` is live and `pct_val.i_size` matches struct size.
        let pct = if unsafe { od5_fan_fn(self.context, adapter_index, 0, &mut pct_val) } == ADL_OK
            && (0..=100).contains(&pct_val.i_fan_speed)
        {
            Some(pct_val.i_fan_speed as u32)
        } else {
            None
        };

        let mut rpm_val = AdlFanSpeedValue {
            i_size: std::mem::size_of::<AdlFanSpeedValue>() as c_int,
            i_speed_type: ADL_DL_FANCTRL_SPEED_TYPE_RPM,
            ..Default::default()
        };
        // SAFETY: `self.context` is live and `rpm_val.i_size` matches struct size.
        let rpm = if unsafe { od5_fan_fn(self.context, adapter_index, 0, &mut rpm_val) } == ADL_OK
            && rpm_val.i_fan_speed > 0
            && rpm_val.i_fan_speed <= 20_000
        {
            Some(rpm_val.i_fan_speed as u32)
        } else {
            None
        };
        (pct, rpm)
    }
}

fn normalized_amd_name(name: &str) -> String {
    let lower = name
        .trim()
        .to_ascii_lowercase()
        .replace("(tm)", "")
        .replace("(r)", "");
    let without_brand = lower.strip_prefix("amd ").unwrap_or(&lower);
    without_brand
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Safely reconcile AMD ADL readings to DXGI/PDH collector GPU keys without
/// guessing among identical multi-GPU cards (same strict invariant as NVML).
pub fn reconcile_amd_readings(
    gpu_updates: &[GpuPollEntry],
    readings: &[AmdDeviceReading],
) -> HashMap<String, GpuTelemetry> {
    let amd_gpus: Vec<&GpuPollEntry> = gpu_updates
        .iter()
        .filter(|entry| entry.vendor == GpuVendor::Amd)
        .collect();
    let mut result = HashMap::new();
    let mut used_keys = HashSet::new();
    let mut matched_readings = HashSet::new();

    // 1. Exact PCI bus ID match when present in key.
    for (idx, reading) in readings.iter().enumerate() {
        let Some(ref pci) = reading.pci_bus_id else {
            continue;
        };
        let candidates: Vec<&GpuPollEntry> = amd_gpus
            .iter()
            .copied()
            .filter(|entry| {
                !used_keys.contains(&entry.key)
                    && entry
                        .key
                        .to_ascii_lowercase()
                        .contains(&pci.to_ascii_lowercase())
            })
            .collect();
        if candidates.len() == 1 {
            let key = candidates[0].key.clone();
            result.insert(key.clone(), reading.telemetry.clone());
            used_keys.insert(key);
            matched_readings.insert(idx);
        }
    }

    // 2. Unique normalized display-name match (strips "AMD ", "(TM)", "(R)").
    for (idx, reading) in readings.iter().enumerate() {
        if matched_readings.contains(&idx) {
            continue;
        }
        let norm = normalized_amd_name(&reading.name);
        if norm.is_empty() {
            continue;
        }
        let same_name_readings = readings
            .iter()
            .enumerate()
            .filter(|(other_idx, other)| {
                !matched_readings.contains(other_idx) && normalized_amd_name(&other.name) == norm
            })
            .count();
        let candidates: Vec<&GpuPollEntry> = amd_gpus
            .iter()
            .copied()
            .filter(|entry| {
                !used_keys.contains(&entry.key) && normalized_amd_name(&entry.display_name) == norm
            })
            .collect();
        if same_name_readings == 1 && candidates.len() == 1 {
            let key = candidates[0].key.clone();
            result.insert(key.clone(), reading.telemetry.clone());
            used_keys.insert(key);
            matched_readings.insert(idx);
        }
    }

    // 3. Unambiguous single-AMD-GPU fallback (e.g., DXGI caption "Radeon RX 7900 XTX"
    // vs ADL caption "AMD Radeon RX 7900 XTX Series" when only 1 AMD GPU exists).
    let remaining_gpus: Vec<&GpuPollEntry> = amd_gpus
        .into_iter()
        .filter(|entry| !used_keys.contains(&entry.key))
        .collect();
    let remaining_readings: Vec<&AmdDeviceReading> = readings
        .iter()
        .enumerate()
        .filter(|(idx, _)| !matched_readings.contains(idx))
        .map(|(_, r)| r)
        .collect();
    if remaining_gpus.len() == 1 && remaining_readings.len() == 1 {
        result.insert(
            remaining_gpus[0].key.clone(),
            remaining_readings[0].telemetry.clone(),
        );
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collector::GpuMemoryTelemetry;
    use crate::hardware::GpuKind;

    fn amd_entry(key: &str, display_name: &str) -> GpuPollEntry {
        GpuPollEntry {
            key: key.to_string(),
            display_name: display_name.to_string(),
            vendor: GpuVendor::Amd,
            kind: GpuKind::Discrete,
            util: Some(35.0),
            engine_3d_pct: Some(35.0),
            engine_video_pct: Some(0.0),
            engine_copy_pct: Some(0.0),
            memory: GpuMemoryTelemetry::default(),
        }
    }

    #[test]
    fn parse_pmlog_extracts_rdna_sensors() {
        let mut output = AdlPmLogDataOutput::default();
        output.sensors[ADL_PMLOG_TEMPERATURE_EDGE] = AdlSingleSensorData {
            supported: 1,
            value: 67,
        };
        output.sensors[ADL_PMLOG_ASIC_POWER] = AdlSingleSensorData {
            supported: 1,
            value: 185,
        };
        output.sensors[ADL_PMLOG_CLK_GFXCLK] = AdlSingleSensorData {
            supported: 1,
            value: 2480,
        };
        output.sensors[ADL_PMLOG_CLK_MEMCLK] = AdlSingleSensorData {
            supported: 1,
            value: 2500,
        };
        output.sensors[ADL_PMLOG_FAN_PERCENTAGE] = AdlSingleSensorData {
            supported: 1,
            value: 42,
        };
        output.sensors[ADL_PMLOG_FAN_RPM] = AdlSingleSensorData {
            supported: 1,
            value: 1350,
        };

        let t = parse_pmlog_telemetry(&output);
        assert_eq!(t.temp_c, Some(67.0));
        assert_eq!(t.power_w, Some(185.0));
        assert_eq!(t.clock_mhz, Some(2480));
        assert_eq!(t.mem_clock_mhz, Some(2500));
        assert_eq!(t.fan_speed_pct, Some(42));
        assert_eq!(t.fan_rpm, Some(1350));
    }

    #[test]
    fn parse_pmlog_falls_back_to_hotspot_and_soc_power() {
        let mut output = AdlPmLogDataOutput::default();
        output.sensors[ADL_PMLOG_TEMPERATURE_HOTSPOT] = AdlSingleSensorData {
            supported: 1,
            value: 74,
        };
        output.sensors[ADL_PMLOG_SOC_POWER] = AdlSingleSensorData {
            supported: 1,
            value: 28,
        };
        let t = parse_pmlog_telemetry(&output);
        assert_eq!(t.temp_c, Some(74.0));
        assert_eq!(t.power_w, Some(28.0));
    }

    #[test]
    fn reconcile_matches_distinct_amd_gpus_and_refuses_to_guess_identical_pairs() {
        let updates = vec![
            amd_entry("0x00010001", "Radeon(TM) 780M Graphics"),
            amd_entry("0x00010002", "Radeon RX 7900 XTX"),
        ];
        let readings = vec![
            AmdDeviceReading {
                name: "AMD Radeon RX 7900 XTX".into(),
                pci_bus_id: None,
                telemetry: GpuTelemetry {
                    temp_c: Some(68.0),
                    power_w: Some(260.0),
                    ..Default::default()
                },
            },
            AmdDeviceReading {
                name: "AMD Radeon 780M Graphics".into(),
                pci_bus_id: None,
                telemetry: GpuTelemetry {
                    temp_c: Some(46.0),
                    power_w: Some(15.0),
                    ..Default::default()
                },
            },
        ];
        let mapped = reconcile_amd_readings(&updates, &readings);
        assert_eq!(mapped["0x00010001"].temp_c, Some(46.0));
        assert_eq!(mapped["0x00010002"].temp_c, Some(68.0));

        // Duplicate identical cards without distinct PCI IDs must NOT be guessed.
        let dup_updates = vec![
            amd_entry("0x00010001", "Radeon RX 7900 XTX"),
            amd_entry("0x00010002", "Radeon RX 7900 XTX"),
        ];
        let dup_readings = vec![
            AmdDeviceReading {
                name: "AMD Radeon RX 7900 XTX".into(),
                pci_bus_id: None,
                telemetry: GpuTelemetry {
                    temp_c: Some(65.0),
                    ..Default::default()
                },
            },
            AmdDeviceReading {
                name: "AMD Radeon RX 7900 XTX".into(),
                pci_bus_id: None,
                telemetry: GpuTelemetry {
                    temp_c: Some(71.0),
                    ..Default::default()
                },
            },
        ];
        assert!(reconcile_amd_readings(&dup_updates, &dup_readings).is_empty());
    }

    #[test]
    fn reconcile_single_amd_gpu_tolerates_series_suffix_difference() {
        let updates = vec![amd_entry("0x0001ABCD", "Radeon RX 7800 XT")];
        let readings = vec![AmdDeviceReading {
            name: "AMD Radeon RX 7800 XT Series".into(),
            pci_bus_id: None,
            telemetry: GpuTelemetry {
                temp_c: Some(59.0),
                power_w: Some(140.0),
                clock_mhz: Some(2120),
                ..Default::default()
            },
        }];
        let mapped = reconcile_amd_readings(&updates, &readings);
        assert_eq!(mapped["0x0001ABCD"].temp_c, Some(59.0));
        assert_eq!(mapped["0x0001ABCD"].power_w, Some(140.0));
        assert_eq!(mapped["0x0001ABCD"].clock_mhz, Some(2120));
    }
}
