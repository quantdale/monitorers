use std::collections::HashMap;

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
}
