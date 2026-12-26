use std::collections::HashMap;
use std::time::{Duration, Instant};
use windows::Win32::System::Power::{CallNtPowerInformation, ProcessorInformation};
use windows::Win32::System::ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION};

use crate::hardware::CpuVendor;

// ── OS PERFORMANCE INFO (PROCESSES, THREADS, COMMIT, KERNEL POOLS) ───────────

const BYTES_TO_GB: f64 = 1.0 / (1024.0 * 1024.0 * 1024.0);

/// Matches Windows SDK `PROCESSOR_POWER_INFORMATION` (winnt.h / powrprof.h).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct ProcessorPowerInformation {
    number: u32,
    max_mhz: u32,
    current_mhz: u32,
    mhz_limit: u32,
    max_idle_state: u32,
    current_idle_state: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CpuPowerFreqs {
    pub max_mhz: Option<f64>,
    pub current_mhz: Option<f64>,
}

/// Query per-logical-processor nominal max & current MHz via non-admin
/// `CallNtPowerInformation(ProcessorInformation)`. Works on both Intel and AMD
/// (Ryzen / Threadripper / EPYC) CPUs even when PDH processor frequency
/// counters are absent or report 0.
pub fn query_cpu_power_freqs(logical_cpu_count: usize) -> CpuPowerFreqs {
    let count = logical_cpu_count.clamp(1, 1024);
    let mut infos = vec![ProcessorPowerInformation::default(); count];
    let out_len = (infos.len() * std::mem::size_of::<ProcessorPowerInformation>()) as u32;
    // SAFETY: `infos` is a contiguous, zero-initialized buffer sized to exact
    // byte count `out_len` for `count` `ProcessorPowerInformation` structs.
    let status = unsafe {
        CallNtPowerInformation(
            ProcessorInformation,
            None,
            0,
            Some(infos.as_mut_ptr() as *mut std::ffi::c_void),
            out_len,
        )
    };
    if status.0 != 0 {
        return CpuPowerFreqs::default();
    }
    let mut max_sum = 0.0;
    let mut max_n = 0usize;
    let mut cur_sum = 0.0;
    let mut cur_n = 0usize;
    for info in &infos {
        if info.max_mhz > 100 && info.max_mhz <= 12_000 {
            max_sum += info.max_mhz as f64;
            max_n += 1;
        }
        if info.current_mhz > 100 && info.current_mhz <= 12_000 {
            cur_sum += info.current_mhz as f64;
            cur_n += 1;
        }
    }
    CpuPowerFreqs {
        max_mhz: (max_n > 0).then(|| max_sum / max_n as f64),
        current_mhz: (cur_n > 0).then(|| cur_sum / cur_n as f64),
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct OsPerfCounters {
    pub processes: Option<u32>,
    pub threads: Option<u32>,
    pub commit_used_gb: Option<f64>,
    pub commit_limit_gb: Option<f64>,
    pub system_cache_gb: Option<f64>,
    pub pool_paged_gb: Option<f64>,
    pub pool_nonpaged_gb: Option<f64>,
}

/// Convert page counts from `PERFORMANCE_INFORMATION` into gigabytes.
pub(crate) fn pages_to_gb(pages: usize, page_size: usize) -> Option<f64> {
    if page_size == 0 {
        return None;
    }
    let gb = (pages as f64) * (page_size as f64) * BYTES_TO_GB;
    (gb.is_finite() && gb >= 0.0).then_some(gb)
}

/// Query process/thread counts, commit charge, system cache, and kernel pools
/// via a single non-admin Win32 `GetPerformanceInfo` call.
pub fn query_os_perf_counters() -> OsPerfCounters {
    let mut info = PERFORMANCE_INFORMATION {
        cb: std::mem::size_of::<PERFORMANCE_INFORMATION>() as u32,
        ..Default::default()
    };
    // SAFETY: `info` is stack-allocated with `cb` set to its exact byte size.
    // Fields are only read when `GetPerformanceInfo` returns `Ok(())`.
    let ok = unsafe {
        GetPerformanceInfo(
            &mut info,
            std::mem::size_of::<PERFORMANCE_INFORMATION>() as u32,
        )
    }
    .is_ok();
    if !ok {
        return OsPerfCounters::default();
    }
    let ps = info.PageSize;
    OsPerfCounters {
        processes: (info.ProcessCount > 0).then_some(info.ProcessCount),
        threads: (info.ThreadCount > 0).then_some(info.ThreadCount),
        commit_used_gb: pages_to_gb(info.CommitTotal, ps),
        commit_limit_gb: pages_to_gb(info.CommitLimit, ps),
        system_cache_gb: pages_to_gb(info.SystemCache, ps),
        pool_paged_gb: pages_to_gb(info.KernelPaged, ps),
        pool_nonpaged_gb: pages_to_gb(info.KernelNonpaged, ps),
    }
}

/// Compute effective CPU boost frequency in GHz from PDH base frequency (MHz)
/// and `% Processor Performance` (Task Manager's live clock formula), falling
/// back to `sysinfo`'s average per-core MHz when PDH counters are unavailable.
#[cfg(test)]
pub fn compute_cpu_freq_ghz(
    base_mhz: Option<f64>,
    perf_pct: Option<f64>,
    sysinfo_avg_mhz: Option<f64>,
) -> Option<f64> {
    compute_cpu_freq_ghz_extended(base_mhz, perf_pct, None, None, None, sysinfo_avg_mhz)
}

/// Multi-tier CPU frequency estimator supporting both Intel Turbo and AMD
/// Ryzen/Threadripper/EPYC (including systems where CPPC `% Processor Performance`
/// is disabled or PDH `Processor Frequency` returns 0):
/// 1. `effective_base_mhz * (% Processor Performance / 100)`
/// 2. `effective_base_mhz * (% of Maximum Frequency / 100)`
/// 3. `CallNtPowerInformation(ProcessorInformation).CurrentMhz`
/// 4. `sysinfo` average per-core MHz
pub fn compute_cpu_freq_ghz_extended(
    pdh_base_mhz: Option<f64>,
    pdh_perf_pct: Option<f64>,
    pdh_pct_max_freq: Option<f64>,
    nt_power_max_mhz: Option<f64>,
    nt_power_current_mhz: Option<f64>,
    sysinfo_avg_mhz: Option<f64>,
) -> Option<f64> {
    let valid_mhz = |m: Option<f64>| m.filter(|v| v.is_finite() && *v > 100.0 && *v <= 12_000.0);
    let effective_base = valid_mhz(pdh_base_mhz)
        .or_else(|| valid_mhz(nt_power_max_mhz))
        .or_else(|| valid_mhz(sysinfo_avg_mhz));

    if let (Some(base), Some(perf)) = (effective_base, pdh_perf_pct) {
        if perf.is_finite() && perf > 0.0 {
            let ghz = (base * (perf / 100.0)) / 1000.0;
            if ghz > 0.1 && ghz <= 12.0 {
                return Some(ghz);
            }
        }
    }
    if let (Some(base), Some(pct_max)) = (effective_base, pdh_pct_max_freq) {
        if pct_max.is_finite() && pct_max > 0.0 {
            let ghz = (base * (pct_max / 100.0)) / 1000.0;
            if ghz > 0.1 && ghz <= 12.0 {
                return Some(ghz);
            }
        }
    }
    if let Some(mhz) = valid_mhz(nt_power_current_mhz) {
        return Some(mhz / 1000.0);
    }
    if let Some(mhz) = valid_mhz(sysinfo_avg_mhz) {
        return Some(mhz / 1000.0);
    }
    None
}

/// Sum PDH standby cache + modified page list bytes into GB, falling back to
/// `GetPerformanceInfo().SystemCache` when the PDH counters are unavailable.
pub fn compute_mem_cached_gb(
    pdh_components_bytes: [Option<f64>; 4],
    fallback_system_cache_gb: Option<f64>,
) -> Option<f64> {
    let mut sum = 0.0;
    let mut any = false;
    for comp in pdh_components_bytes.into_iter().flatten() {
        if comp.is_finite() && comp >= 0.0 {
            sum += comp;
            any = true;
        }
    }
    if any {
        return Some(sum * BYTES_TO_GB);
    }
    fallback_system_cache_gb
}

// ── CPU TEMPERATURE (MULTI-TIER: ACPI WMI, PDH, MSAcpi, Probe, LHM/OHM) ──────

/// Tenths of Kelvin to Celsius. Rejects non-finite values, static BIOS
/// placeholders (`<= 273.2 K`, including `0`, `2731.5`, `2732.0`), and
/// implausible CPU die temperatures outside `(0.5, 125.0] °C`.
pub fn tenths_kelvin_to_celsius_checked(tenths_kelvin: f64) -> Option<f64> {
    if !tenths_kelvin.is_finite() || tenths_kelvin <= 2732.0 {
        return None;
    }
    let temp_c = (tenths_kelvin / 10.0) - 273.15;
    if temp_c > 0.5 && temp_c <= 125.0 {
        Some(temp_c)
    } else {
        None
    }
}

/// Plausibility check for a direct Celsius temperature reading.
pub fn celsius_checked(temp_c: f64) -> Option<f64> {
    if temp_c.is_finite() && temp_c > 0.5 && temp_c <= 125.0 {
        Some(temp_c)
    } else {
        None
    }
}

/// Extract numeric value from a WMI Variant. Handles UI2, UI4, UI8, I2, I4, I8, R4, R8, String.
/// A non-numeric String is not a reading and yields None (not Some(0.0)).
pub fn variant_to_tenths_kelvin(v: Option<&wmi::Variant>) -> Option<f64> {
    let tenths = match v? {
        wmi::Variant::UI2(n) => *n as f64,
        wmi::Variant::UI4(n) => *n as f64,
        wmi::Variant::UI8(n) => *n as f64,
        wmi::Variant::I2(n) => (*n).max(0) as f64,
        wmi::Variant::I4(n) => (*n).max(0) as f64,
        wmi::Variant::I8(n) => (*n).max(0) as f64,
        wmi::Variant::R4(n) => *n as f64,
        wmi::Variant::R8(n) => *n,
        wmi::Variant::String(s) => s.trim().parse::<f64>().ok()?,
        _ => return None,
    };
    Some(tenths)
}

fn variant_to_string(v: Option<&wmi::Variant>) -> Option<&str> {
    match v? {
        wmi::Variant::String(s) => Some(s.as_str()),
        _ => None,
    }
}

/// Classify an ACPI thermal zone name by relevance to the CPU package.
/// `2` = explicitly CPU-related, `1` = generic thermal zone, `0` = clearly non-CPU
/// (battery, Wi-Fi, charger, NVMe/SSD, ambient).
fn thermal_zone_name_priority(name: Option<&str>) -> u8 {
    let Some(raw) = name else {
        return 1;
    };
    let lower = raw.to_ascii_lowercase();
    if lower.contains("batt")
        || lower.contains("chg")
        || lower.contains("wifi")
        || lower.contains("wlan")
        || lower.contains("nic")
        || lower.contains("nvme")
        || lower.contains("ssd")
        || lower.contains("skin")
        || lower.contains("amb")
    {
        return 0;
    }
    if lower.contains("cpu")
        || lower.contains("tcpu")
        || lower.contains("proc")
        || lower.contains("pkg")
        || lower.contains("core")
        || lower.contains("tdie")
        || lower.contains("tctl")
        || lower.contains("tz0")
        || lower.contains("thrm")
    {
        return 2;
    }
    1
}

fn pick_best_named_temp(readings: impl IntoIterator<Item = (Option<String>, f64)>) -> Option<f64> {
    let mut best_priority = 0u8;
    let mut best_temp: Option<f64> = None;
    for (name, c) in readings {
        let prio = thermal_zone_name_priority(name.as_deref());
        match best_temp {
            None => {
                best_priority = prio;
                best_temp = Some(c);
            }
            Some(_) if prio > best_priority => {
                best_priority = prio;
                best_temp = Some(c);
            }
            Some(cur) if prio == best_priority && c > cur => {
                best_temp = Some(c);
            }
            _ => {}
        }
    }
    best_temp
}

fn extract_thermal_zone_max_c(rows: &[HashMap<String, wmi::Variant>]) -> Option<f64> {
    let readings = rows.iter().filter_map(|row| {
        let hp_c = variant_to_tenths_kelvin(row.get("HighPrecisionTemperature"))
            .and_then(tenths_kelvin_to_celsius_checked);
        let temp_c = hp_c.or_else(|| {
            variant_to_tenths_kelvin(row.get("Temperature"))
                .map(|kelvin| kelvin * 10.0)
                .and_then(tenths_kelvin_to_celsius_checked)
        })?;
        let name = variant_to_string(row.get("Name")).map(str::to_string);
        Some((name, temp_c))
    });
    pick_best_named_temp(readings)
}

/// Parse `ROOT\WMI` `MSAcpi_ThermalZoneTemperature` rows (`CurrentTemperature`
/// in tenths of Kelvin, optional `InstanceName`).
pub(crate) fn extract_msacpi_thermal_zone_c(rows: &[HashMap<String, wmi::Variant>]) -> Option<f64> {
    let readings = rows.iter().filter_map(|row| {
        let temp_c = variant_to_tenths_kelvin(row.get("CurrentTemperature"))
            .and_then(tenths_kelvin_to_celsius_checked)?;
        let name = variant_to_string(row.get("InstanceName")).map(str::to_string);
        Some((name, temp_c))
    });
    pick_best_named_temp(readings)
}

/// Parse `ROOT\CIMV2` `Win32_TemperatureProbe` rows (`CurrentReading` in tenths
/// of degrees Celsius per CIM/SMBIOS spec).
pub(crate) fn extract_temperature_probe_c(rows: &[HashMap<String, wmi::Variant>]) -> Option<f64> {
    let readings = rows.iter().filter_map(|row| {
        let tenths_c = variant_to_tenths_kelvin(row.get("CurrentReading"))?;
        let temp_c = celsius_checked(tenths_c / 10.0)?;
        let name = variant_to_string(row.get("Name"))
            .or_else(|| variant_to_string(row.get("Description")))
            .map(str::to_string);
        Some((name, temp_c))
    });
    pick_best_named_temp(readings)
}

/// Rank a LibreHardwareMonitor / OpenHardwareMonitor temperature sensor name
/// for a given CPU vendor (AMD Ryzen/EPYC/Threadripper or Intel Core/Xeon).
/// Returns `None` for non-CPU sensors (GPU, NVMe, motherboard, RAM, etc.).
fn hwmonitor_cpu_sensor_priority(
    name: &str,
    identifier: Option<&str>,
    vendor: &CpuVendor,
) -> Option<u8> {
    let lower_name = name.trim().to_ascii_lowercase();
    let lower_id = identifier.unwrap_or("").to_ascii_lowercase();

    // Exclude explicitly non-CPU sensors when identifier or name clearly labels them.
    if lower_id.contains("gpu")
        || lower_id.contains("nvme")
        || lower_id.contains("hdd")
        || lower_id.contains("ram")
        || lower_id.contains("nic")
        || lower_id.contains("lpc")
        || lower_name.contains("gpu")
        || lower_name.contains("vram")
        || lower_name.contains("hotspot")
        || lower_name.contains("drive")
        || lower_name.contains("dimm")
        || lower_name.contains("motherboard")
        || lower_name.contains("chipset")
        || lower_name.contains("vrm")
    {
        return None;
    }

    let is_cpu_identifier = lower_id.is_empty()
        || lower_id.contains("cpu")
        || lower_id.contains("amdcpu")
        || lower_id.contains("intelcpu");
    if !is_cpu_identifier {
        return None;
    }

    match vendor {
        CpuVendor::Amd => {
            if lower_name.contains("tctl/tdie") {
                Some(10)
            } else if lower_name == "tdie" || lower_name.contains("(tdie)") {
                Some(9)
            } else if lower_name.contains("ccd") && lower_name.contains("max") {
                Some(8)
            } else if lower_name.contains("ccd1") || lower_name.contains("ccd #1") {
                Some(7)
            } else if lower_name.contains("tctl") {
                Some(6)
            } else if lower_name.contains("cpu package") || lower_name == "package" {
                Some(5)
            } else if lower_name.contains("core max") || lower_name.contains("core average") {
                Some(4)
            } else if lower_name.contains("cpu") || lower_name.contains("core") {
                Some(2)
            } else {
                None
            }
        }
        CpuVendor::Intel => {
            if lower_name.contains("cpu package") || lower_name == "package" {
                Some(10)
            } else if lower_name.contains("core max") {
                Some(8)
            } else if lower_name.contains("core average") {
                Some(7)
            } else if lower_name.contains("tctl/tdie") || lower_name.contains("tdie") {
                Some(6)
            } else if lower_name.contains("cpu") || lower_name.contains("core") {
                Some(3)
            } else {
                None
            }
        }
        CpuVendor::Unknown => {
            if lower_name.contains("tctl/tdie") || lower_name.contains("cpu package") {
                Some(10)
            } else if lower_name.contains("tdie") || lower_name.contains("package") {
                Some(8)
            } else if lower_name.contains("core max") || lower_name.contains("tctl") {
                Some(6)
            } else if lower_name.contains("cpu") || lower_name.contains("core") {
                Some(3)
            } else {
                None
            }
        }
    }
}

/// Extract the best CPU temperature in Celsius from LibreHardwareMonitor or
/// OpenHardwareMonitor `Sensor` WMI rows (`SensorType = 'Temperature'`).
pub(crate) fn extract_hwmonitor_cpu_temp_c(
    rows: &[HashMap<String, wmi::Variant>],
    vendor: &CpuVendor,
) -> Option<f64> {
    let mut best: Option<(u8, f64)> = None;
    for row in rows {
        if let Some(sensor_type) = variant_to_string(row.get("SensorType")) {
            if !sensor_type.eq_ignore_ascii_case("Temperature") {
                continue;
            }
        }
        let Some(name) = variant_to_string(row.get("Name")) else {
            continue;
        };
        let identifier = variant_to_string(row.get("Identifier"));
        let Some(priority) = hwmonitor_cpu_sensor_priority(name, identifier, vendor) else {
            continue;
        };
        let Some(temp_c) = variant_to_tenths_kelvin(row.get("Value")).and_then(celsius_checked)
        else {
            continue;
        };
        match best {
            None => best = Some((priority, temp_c)),
            Some((best_prio, best_val))
                if priority > best_prio || (priority == best_prio && temp_c > best_val) =>
            {
                best = Some((priority, temp_c));
            }
            _ => {}
        }
    }
    best.map(|(_, temp_c)| temp_c)
}

/// Query CPU temperature from PDH `\Thermal Zone Information(*)` counters
/// without requiring WMI. Useful as a fallback when WMI is unavailable or slow.
pub fn query_cpu_temp_pdh(pdh: &crate::state::PdhHandles) -> Option<f64> {
    if let Some(counter) = pdh.thermal_zone_high_prec_counter {
        if let Some(samples) = crate::pdh::read_pdh_counter_array(counter) {
            let readings = samples.into_iter().filter_map(|(name, val)| {
                let c = val.and_then(tenths_kelvin_to_celsius_checked)?;
                Some((Some(name), c))
            });
            if let Some(temp) = pick_best_named_temp(readings) {
                return Some(temp);
            }
        }
    }
    if let Some(counter) = pdh.thermal_zone_temp_counter {
        if let Some(samples) = crate::pdh::read_pdh_counter_array(counter) {
            let readings = samples.into_iter().filter_map(|(name, val)| {
                let c = val
                    .map(|kelvin| kelvin * 10.0)
                    .and_then(tenths_kelvin_to_celsius_checked)?;
                Some((Some(name), c))
            });
            if let Some(temp) = pick_best_named_temp(readings) {
                return Some(temp);
            }
        }
    }
    None
}

/// Query CPU temperature from thermal zone info (ROOT\CIMV2).
/// Uses `Win32_PerfFormattedData_Counters_ThermalZoneInformation`
/// (`HighPrecisionTemperature` in tenths of Kelvin, falling back to whole-Kelvin
/// `Temperature`), then `Win32_TemperatureProbe` (`CurrentReading` in tenths °C).
pub fn query_cpu_temp_c(wmi_con: Option<&wmi::WMIConnection>) -> Option<f64> {
    let con = wmi_con?;
    if let Ok(rows) = con.raw_query::<HashMap<String, wmi::Variant>>(
        "SELECT Name, HighPrecisionTemperature, Temperature FROM Win32_PerfFormattedData_Counters_ThermalZoneInformation",
    ) {
        if let Some(temp) = extract_thermal_zone_max_c(&rows) {
            return Some(temp);
        }
    }
    if let Ok(rows) = con.raw_query::<HashMap<String, wmi::Variant>>(
        "SELECT Name, Description, CurrentReading FROM Win32_TemperatureProbe",
    ) {
        if let Some(temp) = extract_temperature_probe_c(&rows) {
            return Some(temp);
        }
    }
    None
}

/// Stateful multi-tier CPU temperature prober living exclusively on the
/// dedicated `"wmi-thermal"` MTA background thread.
///
/// Tier order:
/// 1. `ROOT\CIMV2` `Win32_PerfFormattedData_Counters_ThermalZoneInformation` + `Win32_TemperatureProbe`
/// 2. `ROOT\WMI` `MSAcpi_ThermalZoneTemperature` (works when elevated or permitted)
/// 3. `root\LibreHardwareMonitor` `Sensor` (standard user-mode WMI bridge — exposes AMD Ryzen Tctl/Tdie & Intel Package)
/// 4. `root\OpenHardwareMonitor` `Sensor` (legacy user-mode WMI bridge)
///
/// Optional namespaces that are absent or access-denied are negatively cached
/// for 60 seconds so polling never spams COM/WMI connection attempts.
pub struct CpuTempProber {
    cpu_vendor: CpuVendor,
    cimv2: Option<wmi::WMIConnection>,
    root_wmi: Option<wmi::WMIConnection>,
    root_wmi_last_try: Option<Instant>,
    lhm: Option<wmi::WMIConnection>,
    lhm_last_try: Option<Instant>,
    ohm: Option<wmi::WMIConnection>,
    ohm_last_try: Option<Instant>,
}

impl CpuTempProber {
    const OPTIONAL_NS_RETRY: Duration = Duration::from_secs(60);

    pub fn new(cpu_vendor: CpuVendor) -> Self {
        Self {
            cpu_vendor,
            cimv2: wmi::WMIConnection::new().ok(),
            root_wmi: None,
            root_wmi_last_try: None,
            lhm: None,
            lhm_last_try: None,
            ohm: None,
            ohm_last_try: None,
        }
    }

    fn connect_optional<'a>(
        slot: &'a mut Option<wmi::WMIConnection>,
        last_try: &mut Option<Instant>,
        namespace: &str,
        now: Instant,
    ) -> Option<&'a wmi::WMIConnection> {
        if slot.is_none() {
            let due = last_try
                .is_none_or(|t| now.saturating_duration_since(t) >= Self::OPTIONAL_NS_RETRY);
            if due {
                *last_try = Some(now);
                *slot = wmi::WMIConnection::with_namespace_path(namespace).ok();
            }
        }
        slot.as_ref()
    }

    pub fn poll(&mut self) -> Option<f64> {
        let now = Instant::now();

        // Tier 1: ROOT\CIMV2 ACPI ThermalZoneInformation & Win32_TemperatureProbe
        if self.cimv2.is_none() {
            self.cimv2 = wmi::WMIConnection::new().ok();
        }
        if let Some(temp) = query_cpu_temp_c(self.cimv2.as_ref()) {
            return Some(temp);
        }

        // Tier 2: Optional user-mode sensor bridge — LibreHardwareMonitor (exposes AMD Tctl/Tdie & Intel Package)
        if let Some(con) = Self::connect_optional(
            &mut self.lhm,
            &mut self.lhm_last_try,
            r"root\LibreHardwareMonitor",
            now,
        ) {
            match con.raw_query::<HashMap<String, wmi::Variant>>(
                "SELECT Name, Identifier, SensorType, Value FROM Sensor WHERE SensorType = 'Temperature'",
            ) {
                Ok(rows) => {
                    if let Some(temp) = extract_hwmonitor_cpu_temp_c(&rows, &self.cpu_vendor) {
                        return Some(temp);
                    }
                }
                Err(_) => {
                    self.lhm = None;
                }
            }
        }

        // Tier 3: Optional user-mode sensor bridge — OpenHardwareMonitor
        if let Some(con) = Self::connect_optional(
            &mut self.ohm,
            &mut self.ohm_last_try,
            r"root\OpenHardwareMonitor",
            now,
        ) {
            match con.raw_query::<HashMap<String, wmi::Variant>>(
                "SELECT Name, Identifier, SensorType, Value FROM Sensor WHERE SensorType = 'Temperature'",
            ) {
                Ok(rows) => {
                    if let Some(temp) = extract_hwmonitor_cpu_temp_c(&rows, &self.cpu_vendor) {
                        return Some(temp);
                    }
                }
                Err(_) => {
                    self.ohm = None;
                }
            }
        }

        // Tier 4: ROOT\WMI MSAcpi_ThermalZoneTemperature (succeeds when elevated or permitted)
        if let Some(con) = Self::connect_optional(
            &mut self.root_wmi,
            &mut self.root_wmi_last_try,
            r"ROOT\WMI",
            now,
        ) {
            match con.raw_query::<HashMap<String, wmi::Variant>>(
                "SELECT InstanceName, CurrentTemperature FROM MSAcpi_ThermalZoneTemperature",
            ) {
                Ok(rows) => {
                    if let Some(temp) = extract_msacpi_thermal_zone_c(&rows) {
                        return Some(temp);
                    }
                }
                Err(_) => {
                    self.root_wmi = None;
                }
            }
        }

        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // --- variant_to_tenths_kelvin ---

    #[test]
    fn test_variant_to_tenths_kelvin_ui4() {
        // 3232 tenths K ≈ 50 °C
        assert_eq!(
            variant_to_tenths_kelvin(Some(&wmi::Variant::UI4(3232))),
            Some(3232.0)
        );
    }

    #[test]
    fn test_variant_to_tenths_kelvin_ui8() {
        assert_eq!(
            variant_to_tenths_kelvin(Some(&wmi::Variant::UI8(2732))),
            Some(2732.0)
        );
    }

    #[test]
    fn test_variant_to_tenths_kelvin_i4() {
        assert_eq!(
            variant_to_tenths_kelvin(Some(&wmi::Variant::I4(3000))),
            Some(3000.0)
        );
        assert_eq!(
            variant_to_tenths_kelvin(Some(&wmi::Variant::I4(-1))),
            Some(0.0)
        ); // clamped
    }

    #[test]
    fn test_variant_to_tenths_kelvin_i8() {
        assert_eq!(
            variant_to_tenths_kelvin(Some(&wmi::Variant::I8(3232))),
            Some(3232.0)
        );
    }

    #[test]
    fn test_variant_to_tenths_kelvin_r4() {
        assert_eq!(
            variant_to_tenths_kelvin(Some(&wmi::Variant::R4(3232.0))),
            Some(3232.0)
        );
    }

    #[test]
    fn test_variant_to_tenths_kelvin_r8() {
        assert_eq!(
            variant_to_tenths_kelvin(Some(&wmi::Variant::R8(2731.5))),
            Some(2731.5)
        );
    }

    #[test]
    fn test_variant_to_tenths_kelvin_string() {
        assert_eq!(
            variant_to_tenths_kelvin(Some(&wmi::Variant::String("3232".into()))),
            Some(3232.0)
        );
    }

    #[test]
    fn test_variant_to_tenths_kelvin_non_numeric_string_is_none() {
        // Garbage must not be reported as Some(0.0) — that value only survived
        // because the downstream Celsius range check rejects -273.15 °C.
        assert_eq!(
            variant_to_tenths_kelvin(Some(&wmi::Variant::String("invalid".into()))),
            None
        );
    }

    #[test]
    fn test_variant_to_tenths_kelvin_none() {
        assert_eq!(variant_to_tenths_kelvin(None), None);
    }

    // --- tenths_kelvin_to_celsius_checked ---

    #[test]
    fn test_tenths_kelvin_to_celsius_rejects_bogus_placeholders_and_non_finite() {
        assert_eq!(tenths_kelvin_to_celsius_checked(0.0), None);
        assert_eq!(tenths_kelvin_to_celsius_checked(2731.5), None);
        assert_eq!(tenths_kelvin_to_celsius_checked(2732.0), None);
        assert_eq!(tenths_kelvin_to_celsius_checked(2736.5), None); // exact 0.5 °C
        assert_eq!(tenths_kelvin_to_celsius_checked(f64::NAN), None);
        assert_eq!(tenths_kelvin_to_celsius_checked(f64::INFINITY), None);
        assert_eq!(tenths_kelvin_to_celsius_checked(f64::NEG_INFINITY), None);
    }

    #[test]
    fn test_tenths_kelvin_to_celsius_50c() {
        let r = tenths_kelvin_to_celsius_checked(3232.0).unwrap();
        assert!((r - 50.05).abs() < 1e-9, "expected ~50.05, got {}", r);
    }

    #[test]
    fn test_tenths_kelvin_to_celsius_below_range_returns_none() {
        assert_eq!(tenths_kelvin_to_celsius_checked(2221.5), None);
    }

    #[test]
    fn test_tenths_kelvin_to_celsius_above_range_returns_none() {
        // 126 °C: tenths = (126 + 273.15) * 10 = 3991.5
        assert_eq!(tenths_kelvin_to_celsius_checked(3991.5), None);
    }

    #[test]
    fn test_tenths_kelvin_to_celsius_boundary_just_above_half_degree() {
        let r = tenths_kelvin_to_celsius_checked(2737.0).unwrap();
        assert!((r - 0.55).abs() < 1e-9, "expected ~0.55, got {}", r);
    }

    #[test]
    fn test_tenths_kelvin_to_celsius_boundary_125() {
        // 125 °C: tenths = (125 + 273.15) * 10 = 3981.5
        assert_eq!(tenths_kelvin_to_celsius_checked(3981.5), Some(125.0));
    }

    #[test]
    fn test_extract_thermal_zone_prefers_high_precision_and_falls_back_to_temperature() {
        let rows = vec![
            HashMap::from([
                ("HighPrecisionTemperature".into(), wmi::Variant::UI4(0)), // bogus 0
                ("Temperature".into(), wmi::Variant::UI4(323)),            // 323 K -> 49.85 °C
            ]),
            HashMap::from([
                ("HighPrecisionTemperature".into(), wmi::Variant::UI4(3332)), // 60.05 °C
                ("Temperature".into(), wmi::Variant::UI4(310)),
            ]),
        ];
        let max = extract_thermal_zone_max_c(&rows).unwrap();
        assert!((max - 60.05).abs() < 1e-9);

        // When only whole-Kelvin Temperature is valid
        let fallback_rows = vec![HashMap::from([(
            "Temperature".into(),
            wmi::Variant::UI4(315), // 41.85 °C
        )])];
        let fb = extract_thermal_zone_max_c(&fallback_rows).unwrap();
        assert!((fb - 41.85).abs() < 1e-9);

        // Bogus Temperature = 273 K (<= 0.5 °C) is rejected
        let bogus_rows = vec![HashMap::from([(
            "Temperature".into(),
            wmi::Variant::UI4(273),
        )])];
        assert_eq!(extract_thermal_zone_max_c(&bogus_rows), None);
    }

    #[test]
    fn test_compute_cpu_freq_ghz_uses_pdh_boost_and_falls_back_to_sysinfo() {
        // 2220 MHz * 137.01% = 3.041622 GHz
        let ghz = compute_cpu_freq_ghz(Some(2220.0), Some(137.01), Some(2000.0)).unwrap();
        assert!((ghz - 3.041622).abs() < 1e-5);

        // Falls back to sysinfo avg MHz when PDH is missing
        let fb = compute_cpu_freq_ghz(None, None, Some(2600.0)).unwrap();
        assert!((fb - 2.6).abs() < 1e-9);

        // Rejects non-finite / implausible values
        assert_eq!(compute_cpu_freq_ghz(Some(0.0), Some(100.0), None), None);
        assert_eq!(
            compute_cpu_freq_ghz(Some(f64::NAN), Some(100.0), None),
            None
        );
    }

    #[test]
    fn test_compute_mem_cached_gb_sums_pdh_and_falls_back() {
        let gib = 1024.0 * 1024.0 * 1024.0;
        let cached = compute_mem_cached_gb(
            [Some(gib), Some(0.5 * gib), None, Some(0.25 * gib)],
            Some(9.0),
        )
        .unwrap();
        assert!((cached - 1.75).abs() < 1e-9);

        assert_eq!(
            compute_mem_cached_gb([None, None, None, None], Some(4.5)),
            Some(4.5)
        );
        assert_eq!(pages_to_gb(1024, 0), None);
    }

    #[test]
    fn test_amd_cpu_freq_extended_fallbacks() {
        // When PDH Processor Frequency is 0 on AMD, combine NtPower MaxMhz * % Perf.
        let ghz = compute_cpu_freq_ghz_extended(
            Some(0.0),
            Some(125.0),
            None,
            Some(4200.0),
            Some(4200.0),
            Some(4200.0),
        )
        .unwrap();
        assert!((ghz - 5.25).abs() < 1e-6);

        // When % Processor Performance is unavailable (CPPC off), use % of Maximum Frequency.
        let ghz_max = compute_cpu_freq_ghz_extended(
            Some(3800.0),
            None,
            Some(95.0),
            Some(3800.0),
            Some(3600.0),
            Some(3800.0),
        )
        .unwrap();
        assert!((ghz_max - 3.61).abs() < 1e-6);

        // When both PDH percentages are unavailable, use CallNtPowerInformation CurrentMhz.
        let ghz_nt = compute_cpu_freq_ghz_extended(
            None,
            None,
            None,
            Some(4500.0),
            Some(3950.0),
            Some(3500.0),
        )
        .unwrap();
        assert!((ghz_nt - 3.95).abs() < 1e-6);
    }

    #[test]
    fn test_thermal_zone_prefers_cpu_over_non_cpu_zones() {
        let rows = vec![
            HashMap::from([
                ("Name".into(), wmi::Variant::String(r"\_TZ.BATT".into())),
                ("HighPrecisionTemperature".into(), wmi::Variant::UI4(3532)), // 80 °C battery bogus/hotter
            ]),
            HashMap::from([
                ("Name".into(), wmi::Variant::String(r"\_TZ.TCPU".into())),
                ("HighPrecisionTemperature".into(), wmi::Variant::UI4(3282)), // 55.05 °C CPU
            ]),
        ];
        let c = extract_thermal_zone_max_c(&rows).unwrap();
        assert!((c - 55.05).abs() < 1e-6);
    }

    #[test]
    fn test_hwmonitor_extracts_amd_tctl_tdie_and_intel_package_ignoring_gpu() {
        let rows = vec![
            HashMap::from([
                ("Name".into(), wmi::Variant::String("GPU Core".into())),
                (
                    "Identifier".into(),
                    wmi::Variant::String("/gpu-amd/0/temperature/0".into()),
                ),
                (
                    "SensorType".into(),
                    wmi::Variant::String("Temperature".into()),
                ),
                ("Value".into(), wmi::Variant::R4(82.0)),
            ]),
            HashMap::from([
                ("Name".into(), wmi::Variant::String("CCD1 (Tdie)".into())),
                (
                    "Identifier".into(),
                    wmi::Variant::String("/amdcpu/0/temperature/3".into()),
                ),
                (
                    "SensorType".into(),
                    wmi::Variant::String("Temperature".into()),
                ),
                ("Value".into(), wmi::Variant::R4(61.5)),
            ]),
            HashMap::from([
                (
                    "Name".into(),
                    wmi::Variant::String("Core (Tctl/Tdie)".into()),
                ),
                (
                    "Identifier".into(),
                    wmi::Variant::String("/amdcpu/0/temperature/2".into()),
                ),
                (
                    "SensorType".into(),
                    wmi::Variant::String("Temperature".into()),
                ),
                ("Value".into(), wmi::Variant::R4(64.25)),
            ]),
            HashMap::from([
                ("Name".into(), wmi::Variant::String("CPU Package".into())),
                (
                    "Identifier".into(),
                    wmi::Variant::String("/intelcpu/0/temperature/4".into()),
                ),
                (
                    "SensorType".into(),
                    wmi::Variant::String("Temperature".into()),
                ),
                ("Value".into(), wmi::Variant::R4(58.0)),
            ]),
        ];

        assert_eq!(
            extract_hwmonitor_cpu_temp_c(&rows, &CpuVendor::Amd),
            Some(64.25)
        );
        assert_eq!(
            extract_hwmonitor_cpu_temp_c(&rows, &CpuVendor::Intel),
            Some(58.0)
        );
    }

    #[test]
    fn test_msacpi_and_temperature_probe_parsers() {
        let msacpi = vec![HashMap::from([
            (
                "InstanceName".into(),
                wmi::Variant::String(r"ACPI\ThermalZone\TZ00_0".into()),
            ),
            ("CurrentTemperature".into(), wmi::Variant::UI4(3252)), // 52.05 °C
        ])];
        assert!((extract_msacpi_thermal_zone_c(&msacpi).unwrap() - 52.05).abs() < 1e-6);

        let probe = vec![HashMap::from([
            (
                "Name".into(),
                wmi::Variant::String("CPU Thermal Probe".into()),
            ),
            ("CurrentReading".into(), wmi::Variant::I4(495)), // 49.5 °C
        ])];
        assert_eq!(extract_temperature_probe_c(&probe), Some(49.5));
    }
}
