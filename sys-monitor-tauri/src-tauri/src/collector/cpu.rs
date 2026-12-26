use std::collections::HashMap;
use windows::Win32::System::ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION};

// ── OS PERFORMANCE INFO (PROCESSES, THREADS, COMMIT, KERNEL POOLS) ───────────

const BYTES_TO_GB: f64 = 1.0 / (1024.0 * 1024.0 * 1024.0);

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
pub fn compute_cpu_freq_ghz(
    base_mhz: Option<f64>,
    perf_pct: Option<f64>,
    sysinfo_avg_mhz: Option<f64>,
) -> Option<f64> {
    if let (Some(base), Some(perf)) = (base_mhz, perf_pct) {
        if base.is_finite() && base > 0.0 && perf.is_finite() && perf > 0.0 {
            let ghz = (base * (perf / 100.0)) / 1000.0;
            if ghz > 0.1 && ghz <= 12.0 {
                return Some(ghz);
            }
        }
    }
    if let Some(mhz) = sysinfo_avg_mhz {
        if mhz.is_finite() && mhz > 100.0 {
            let ghz = mhz / 1000.0;
            if ghz <= 12.0 {
                return Some(ghz);
            }
        }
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

// ── CPU TEMPERATURE (WMI ROOT\CIMV2) ───────────────────────────────────────────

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

/// Extract tenths-of-Kelvin from a WMI Variant. Handles UI4, UI8, I4, I8, R4, R8, String.
/// A non-numeric String is not a reading and yields None (not Some(0.0)).
pub fn variant_to_tenths_kelvin(v: Option<&wmi::Variant>) -> Option<f64> {
    let tenths = match v? {
        wmi::Variant::UI4(n) => *n as f64,
        wmi::Variant::UI8(n) => *n as f64,
        wmi::Variant::I4(n) => (*n).max(0) as f64,
        wmi::Variant::I8(n) => (*n).max(0) as f64,
        wmi::Variant::R4(n) => *n as f64,
        wmi::Variant::R8(n) => *n,
        wmi::Variant::String(s) => s.parse::<f64>().ok()?,
        _ => return None,
    };
    Some(tenths)
}

fn extract_thermal_zone_max_c(rows: &[HashMap<String, wmi::Variant>]) -> Option<f64> {
    let mut max_c: Option<f64> = None;
    for row in rows {
        let hp_c = variant_to_tenths_kelvin(row.get("HighPrecisionTemperature"))
            .and_then(tenths_kelvin_to_celsius_checked);
        let temp_c = hp_c.or_else(|| {
            variant_to_tenths_kelvin(row.get("Temperature"))
                .map(|kelvin| kelvin * 10.0)
                .and_then(tenths_kelvin_to_celsius_checked)
        });
        if let Some(c) = temp_c {
            max_c = Some(max_c.map_or(c, |m| m.max(c)));
        }
    }
    max_c
}

/// Query CPU temperature from thermal zone info (ROOT\CIMV2).
/// Uses `Win32_PerfFormattedData_Counters_ThermalZoneInformation`
/// (`HighPrecisionTemperature` in tenths of Kelvin, falling back to whole-Kelvin
/// `Temperature`). Iterates all zones and returns max temp in Celsius, or None.
pub fn query_cpu_temp_c(wmi_con: Option<&wmi::WMIConnection>) -> Option<f64> {
    let con = wmi_con?;
    let rows = con
        .raw_query::<HashMap<String, wmi::Variant>>(
            "SELECT HighPrecisionTemperature, Temperature FROM Win32_PerfFormattedData_Counters_ThermalZoneInformation",
        )
        .ok()?;
    extract_thermal_zone_max_c(&rows)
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
}
