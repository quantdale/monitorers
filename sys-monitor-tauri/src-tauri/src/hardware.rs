// ── HARDWARE PROFILE (DETECTION ONLY) ─────────────────────────────────────────
// Built from best-effort metadata and reconciled with committed hardware keys;
// the collector owns the live profile and the frontend receives change events.

use std::sync::OnceLock;

use crate::pdh::PdhHandles;

// ── Enums & structs ───────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, serde::Serialize, Default)]
pub enum CpuVendor {
    Intel,
    Amd,
    /// The default for a `HardwareProfile::default()`, i.e. "not detected yet" —
    /// never a claim about the machine.
    #[default]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub enum GpuVendor {
    Nvidia,
    Amd,
    Intel,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub enum GpuKind {
    Discrete,
    Integrated,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct GpuInfo {
    pub key: String,
    pub name: String,
    pub vendor: GpuVendor,
    pub kind: GpuKind,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub enum DiskKind {
    Ssd,
    Hdd,
    Nvme,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct DiskInfo {
    pub key: String,
    pub name: String,
    pub kind: DiskKind,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, Default)]
pub struct HardwareProfile {
    pub cpu_vendor: CpuVendor,
    pub cpu_name: String,
    pub gpus: Vec<GpuInfo>,
    pub disks: Vec<DiskInfo>,
}

// ── CPU detection ─────────────────────────────────────────────────────────────

/// CPU identity (vendor tag + display brand) extracted from a sysinfo brand
/// string. Carried as a value so callers that already hold a refreshed
/// `sysinfo::System` can build a profile WITHOUT paying another OS enumeration
/// (each fresh `System` + CPU refresh costs ~2ms on real hardware, and the old
/// per-call detect pair ran one enumeration per profile build — four extra
/// enumerations per session start).
#[derive(Debug, Clone, PartialEq)]
pub struct CpuIdentity {
    pub vendor: CpuVendor,
    pub name: String,
}

impl CpuIdentity {
    /// Read the CPU identity from an ALREADY-REFRESHED sysinfo System.
    /// Uses CPUID `vendor_id()` first (`GenuineIntel` / `AuthenticAMD`),
    /// falling back to brand-string matching when `vendor_id` is absent or
    /// generic.
    pub fn from_sysinfo(system: &sysinfo::System) -> Self {
        let first = system.cpus().first();
        let brand = first.map(|cpu| cpu.brand()).unwrap_or_default();
        let vendor_id = first.map(|cpu| cpu.vendor_id()).unwrap_or_default();
        Self::from_vendor_and_brand(vendor_id, brand)
    }

    pub fn from_vendor_and_brand(vendor_id: &str, brand: &str) -> Self {
        let vendor = match cpu_vendor_from_id(vendor_id) {
            CpuVendor::Unknown => cpu_vendor_from_brand(brand),
            detected => detected,
        };
        Self {
            vendor,
            name: if brand.trim().is_empty() {
                "Unknown CPU".to_string()
            } else {
                brand.trim().to_string()
            },
        }
    }

    pub fn from_brand(brand: &str) -> Self {
        Self::from_vendor_and_brand("", brand)
    }
}

impl HardwareProfile {
    /// The profile's CPU identity, for rebuilding a profile in place (e.g.
    /// re-detecting GPUs once PDH/DXGI become available) without re-enumerating
    /// the CPU.
    pub fn cpu_identity(&self) -> CpuIdentity {
        CpuIdentity {
            vendor: self.cpu_vendor.clone(),
            name: self.cpu_name.clone(),
        }
    }
}

fn cpu_vendor_from_id(vendor_id: &str) -> CpuVendor {
    let lower = vendor_id.trim().to_ascii_lowercase();
    if lower == "genuineintel" || lower.contains("intel") {
        CpuVendor::Intel
    } else if lower == "authenticamd" || lower == "amdisbetter!" || lower.contains("amd") {
        CpuVendor::Amd
    } else {
        CpuVendor::Unknown
    }
}

fn cpu_vendor_from_brand(brand: &str) -> CpuVendor {
    let brand = brand.to_lowercase();
    if brand.contains("intel")
        || brand.contains("core(tm)")
        || brand.contains("xeon")
        || brand.contains("pentium")
        || brand.contains("celeron")
    {
        CpuVendor::Intel
    } else if brand.contains("amd")
        || brand.contains("ryzen")
        || brand.contains("epyc")
        || brand.contains("threadripper")
        || brand.contains("athlon")
        || brand.contains("fx-")
    {
        CpuVendor::Amd
    } else {
        CpuVendor::Unknown
    }
}

// ── GPU classification (conservative fallback when adapter properties are unavailable) ──

pub fn classify_gpu(name: &str) -> (GpuVendor, GpuKind) {
    let lower = name.to_lowercase();
    let vendor = if lower.contains("nvidia")
        || lower.contains("geforce")
        || lower.contains("quadro")
        || lower.contains("tesla")
        || lower.contains("nvs")
        || lower.contains("rtx")
        || lower.contains("gtx")
    {
        GpuVendor::Nvidia
    } else if lower.contains("amd")
        || lower.contains("radeon")
        || lower.contains("rx ")
        || lower.contains("vega")
    {
        GpuVendor::Amd
    } else if lower.contains("intel")
        || lower.contains("iris")
        || lower.contains("uhd")
        || lower.contains("arc")
    {
        GpuVendor::Intel
    } else {
        GpuVendor::Unknown
    };

    let kind = match vendor {
        GpuVendor::Nvidia
            if lower.contains("geforce")
                || lower.contains("quadro")
                || lower.contains("rtx")
                || lower.contains("gtx")
                || lower.contains("tesla")
                || lower.contains("nvs")
                || lower.contains("discrete")
                || lower.contains("dedicated") =>
        {
            GpuKind::Discrete
        }
        GpuVendor::Intel
            if lower.contains("discrete")
                || lower.contains("dedicated")
                || lower.contains("arc pro")
                || lower.split_whitespace().any(|part| {
                    let model = part.trim_matches(|c: char| !c.is_ascii_alphanumeric());
                    model.strip_prefix('a').is_some_and(|digits| {
                        digits.len() >= 3 && digits.as_bytes()[..3].iter().all(u8::is_ascii_digit)
                    }) || model.strip_prefix('b').is_some_and(|digits| {
                        digits.len() >= 3
                            && matches!(digits.as_bytes()[0], b'5' | b'7')
                            && digits.as_bytes()[..3].iter().all(u8::is_ascii_digit)
                    })
                }) && lower.contains("arc") =>
        {
            GpuKind::Discrete
        }
        GpuVendor::Intel
            if lower.contains("uhd")
                || lower.contains("iris")
                || lower.contains("hd graphics")
                || lower.contains("integrated")
                || (lower.contains("arc")
                    && lower.split_whitespace().any(|part| {
                        let model = part.trim_matches(|c: char| !c.is_ascii_alphanumeric());
                        model.len() == 4
                            && model.as_bytes()[..3].iter().all(u8::is_ascii_digit)
                            && matches!(model.as_bytes()[3], b'v' | b't')
                    })) =>
        {
            GpuKind::Integrated
        }
        GpuVendor::Amd
            if lower.contains("rx ")
                || lower.contains("radeon pro")
                || lower.contains("radeon vii")
                || lower.contains("instinct")
                || lower.contains("firepro")
                || lower.contains("discrete")
                || lower.contains("dedicated")
                || (lower.contains("vega")
                    && (lower.contains("vega 56")
                        || lower.contains("vega 64")
                        || lower.contains("frontier"))) =>
        {
            GpuKind::Discrete
        }
        GpuVendor::Amd
            if lower.contains("apu")
                || lower.contains("radeon graphics")
                || lower.contains("radeon(tm) graphics")
                || lower.contains("integrated")
                || (lower.contains("radeon")
                    && lower.split_whitespace().any(|part| {
                        let model = part.trim_matches(|c: char| !c.is_ascii_alphanumeric());
                        model.len() == 4
                            && matches!(model.as_bytes()[0], b'6' | b'7' | b'8')
                            && model.as_bytes()[1..3].iter().all(u8::is_ascii_digit)
                            && model.as_bytes()[3] == b'm'
                    })) =>
        {
            GpuKind::Integrated
        }
        GpuVendor::Amd if lower.contains("vega") && lower.contains("graphics") => {
            GpuKind::Integrated
        }
        // A vendor name alone does not prove form factor. Avoid confidently
        // labeling an unknown AMD/Intel adapter when DXGI memory properties
        // are unavailable in this lightweight profile path.
        _ => GpuKind::Unknown,
    };

    (vendor, kind)
}

/// Reuses existing GPU enumeration from collector::gpu (PDH + DXGI). No new PDH queries.
fn detect_gpus(
    pdh: Option<&PdhHandles>,
    gpu_cache: Option<(
        &mut Option<crate::collector::GpuAdapterCatalog>,
        &mut std::time::Instant,
    )>,
) -> Vec<GpuInfo> {
    let Some(pdh_ref) = pdh else { return vec![] };
    let unknown_lock = OnceLock::new();
    let dxgi_lock = OnceLock::new();
    let mut fallback_adapters = None;
    let mut fallback_last_build = std::time::Instant::now();
    let (adapters, last_build) = match gpu_cache {
        Some((adapters, last_build)) => (adapters, last_build),
        None => (&mut fallback_adapters, &mut fallback_last_build),
    };
    let entries = crate::collector::query_gpu_utilization_pdh(
        pdh_ref,
        &unknown_lock,
        &dxgi_lock,
        adapters,
        last_build,
    );
    entries
        .unwrap_or_default()
        .into_iter()
        .map(|entry| GpuInfo {
            key: entry.key,
            name: entry.display_name,
            vendor: entry.vendor,
            kind: entry.kind,
        })
        .collect()
}

// ── Disk detection ────────────────────────────────────────────────────────────

/// Project an ALREADY-ENUMERATED sysinfo Disks list into profile DiskInfos.
/// Lets callers that already hold a `Disks` (the collector state always does)
/// Project a sysinfo `DiskKind` onto the profile's serialized `DiskKind`.
///
/// The ONE mapping between the two enums: sysinfo reports SSD/HDD/Unknown, the
/// IPC contract carries `Ssd`/`Hdd`/`Nvme`/`Unknown`. Callers that already hold
/// a `sysinfo::Disks` list (the collector state always does) must go through
/// this rather than re-deriving the match, so the sidebar cannot disagree with
/// the dashboard about what kind of disk is installed.
pub fn disk_kind_of(kind: &sysinfo::DiskKind) -> DiskKind {
    match kind {
        sysinfo::DiskKind::SSD => DiskKind::Ssd,
        sysinfo::DiskKind::HDD => DiskKind::Hdd,
        _ => DiskKind::Unknown,
    }
}

/// build a profile without a second OS enumeration.
pub fn disk_infos_from(disks: &sysinfo::Disks) -> Vec<DiskInfo> {
    disks
        .iter()
        .map(|d| {
            let kind = disk_kind_of(&d.kind());
            DiskInfo {
                key: d.name().to_string_lossy().to_string(),
                name: d.name().to_string_lossy().to_string(),
                kind,
            }
        })
        .collect()
}

// ── detect_with_cpu ───────────────────────────────────────────────────────────

/// Build the hardware profile. Supply PDH handles on the background thread to
/// resolve GPUs through DXGI; GPU discovery does not depend on WMI bootstrap.
/// When `disks_override` is
/// `Some`, it is used so the sidebar matches the dashboard disk count.
///
/// The `cpu` argument is a caller-supplied CPU identity rather than something
/// this function probes: every caller already holds either a refreshed sysinfo
/// System or a previously built profile, so re-probing would pay a fresh OS
/// enumeration for nothing. See `CpuIdentity` for why that matters.
pub fn detect_with_cpu(
    pdh: Option<&PdhHandles>,
    disks_override: Option<Vec<DiskInfo>>,
    cpu: &CpuIdentity,
    gpu_cache: Option<(
        &mut Option<crate::collector::GpuAdapterCatalog>,
        &mut std::time::Instant,
    )>,
) -> HardwareProfile {
    // `disks_override` is None only when the caller detected no physical disks
    // at all (e.g. PDH returned nothing yet). Fall back to a direct sysinfo
    // enumeration in that case so a profile is never built with an empty disk
    // list just because the caller had none to hand.
    let disks = disks_override
        .unwrap_or_else(|| disk_infos_from(&sysinfo::Disks::new_with_refreshed_list()));
    HardwareProfile {
        cpu_vendor: cpu.vendor.clone(),
        cpu_name: cpu.name.clone(),
        gpus: detect_gpus(pdh, gpu_cache),
        disks,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // --- CpuIdentity (regression pin: must match the removed per-call
    // detect_cpu_vendor/detect_cpu_name semantics exactly — the profile
    // printed at startup and the HistoryStore cpu_name depend on them) ---

    #[test]
    fn test_cpu_identity_brand_mapping_matches_legacy_detection() {
        let intel = CpuIdentity::from_brand("Intel(R) Core(TM) i7-10750H CPU @ 2.60GHz");
        assert_eq!(intel.vendor, CpuVendor::Intel);
        assert_eq!(intel.name, "Intel(R) Core(TM) i7-10750H CPU @ 2.60GHz");

        let amd = CpuIdentity::from_brand("AMD Ryzen 9 5900X");
        assert_eq!(amd.vendor, CpuVendor::Amd);

        let unknown = CpuIdentity::from_brand("Mystery Chip");
        assert_eq!(unknown.vendor, CpuVendor::Unknown);
    }

    #[test]
    fn test_cpu_identity_empty_brand_falls_back_like_legacy_detect() {
        let identity = CpuIdentity::from_brand("");
        assert_eq!(identity.vendor, CpuVendor::Unknown);
        assert_eq!(identity.name, "Unknown CPU");
    }

    #[test]
    fn test_hardware_profile_cpu_identity_round_trips() {
        let profile = detect_with_cpu(None, None, &CpuIdentity::from_brand("AMD Ryzen 9"), None);
        assert_eq!(
            profile.cpu_identity(),
            CpuIdentity::from_brand("AMD Ryzen 9")
        );
    }

    #[test]
    fn test_disk_infos_from_projects_sysinfo_kinds() {
        // The projection helper must keep the exact key/name/kind mapping the
        // old detect_disks produced (sidebar labels and card keys derive from
        // these strings).
        let disks = sysinfo::Disks::new_with_refreshed_list();
        let infos = disk_infos_from(&disks);
        assert_eq!(infos.len(), disks.iter().count());
        for (info, disk) in infos.iter().zip(disks.iter()) {
            assert_eq!(info.key, disk.name().to_string_lossy());
            assert_eq!(info.name, disk.name().to_string_lossy());
            assert_eq!(info.kind, disk_kind_of(&disk.kind()));
        }
    }

    #[test]
    fn test_disk_kind_of_is_the_single_sysinfo_mapping() {
        // The startup profile builder in main.rs and this module must agree
        // byte-for-byte: they share this one function rather than each
        // re-deriving the match. Unknown variants (including sysinfo's
        // `Unknown(isize)`) map to the profile's own Unknown, never to a
        // guessed SSD/HDD.
        assert_eq!(disk_kind_of(&sysinfo::DiskKind::SSD), DiskKind::Ssd);
        assert_eq!(disk_kind_of(&sysinfo::DiskKind::HDD), DiskKind::Hdd);
        assert_eq!(
            disk_kind_of(&sysinfo::DiskKind::Unknown(0)),
            DiskKind::Unknown
        );
        assert_eq!(
            disk_kind_of(&sysinfo::DiskKind::Unknown(-1)),
            DiskKind::Unknown
        );
    }

    // --- classify_gpu (name-based vendor + kind classification) ---

    #[test]
    fn test_classify_gpu_nvidia_discrete() {
        assert_eq!(
            classify_gpu("NVIDIA GeForce RTX 4070"),
            (GpuVendor::Nvidia, GpuKind::Discrete)
        );
        assert_eq!(
            classify_gpu("GeForce GTX 1660"),
            (GpuVendor::Nvidia, GpuKind::Discrete)
        );
        assert_eq!(
            classify_gpu("Quadro RTX 5000"),
            (GpuVendor::Nvidia, GpuKind::Discrete)
        );
    }

    #[test]
    fn test_classify_gpu_amd_discrete() {
        assert_eq!(
            classify_gpu("AMD Radeon RX 6700 XT"),
            (GpuVendor::Amd, GpuKind::Discrete)
        );
        assert_eq!(
            classify_gpu("Radeon Vega 56"),
            (GpuVendor::Amd, GpuKind::Discrete)
        );
    }

    #[test]
    fn test_classify_gpu_intel_integrated() {
        assert_eq!(
            classify_gpu("Intel(R) Iris Xe Graphics"),
            (GpuVendor::Intel, GpuKind::Integrated)
        );
        assert_eq!(
            classify_gpu("Intel UHD Graphics 630"),
            (GpuVendor::Intel, GpuKind::Integrated)
        );
        assert_eq!(
            classify_gpu("Iris Xe"),
            (GpuVendor::Intel, GpuKind::Integrated)
        );
    }

    #[test]
    fn test_classify_gpu_unknown() {
        assert_eq!(
            classify_gpu("Some Generic GPU"),
            (GpuVendor::Unknown, GpuKind::Unknown)
        );
        assert_eq!(classify_gpu(""), (GpuVendor::Unknown, GpuKind::Unknown));
    }

    #[test]
    fn test_classify_gpu_is_case_insensitive() {
        assert_eq!(
            classify_gpu("nvidia geforce rtx 4070"),
            (GpuVendor::Nvidia, GpuKind::Discrete)
        );
        assert_eq!(
            classify_gpu("AMD RADEON RX 6700"),
            (GpuVendor::Amd, GpuKind::Discrete)
        );
        assert_eq!(
            classify_gpu("INTEL IRIS XE"),
            (GpuVendor::Intel, GpuKind::Integrated)
        );
    }

    #[test]
    fn test_classify_gpu_distinguishes_modern_discrete_and_integrated_names() {
        assert_eq!(
            classify_gpu("Intel Arc A770"),
            (GpuVendor::Intel, GpuKind::Discrete)
        );
        assert_eq!(
            classify_gpu("AMD Radeon Graphics"),
            (GpuVendor::Amd, GpuKind::Integrated)
        );
        assert_eq!(
            classify_gpu("AMD Ryzen APU"),
            (GpuVendor::Amd, GpuKind::Integrated)
        );
        assert_eq!(
            classify_gpu("AMD Radeon Pro W7800"),
            (GpuVendor::Amd, GpuKind::Discrete)
        );
        assert_eq!(
            classify_gpu("AMD Radeon Vega 8 Graphics"),
            (GpuVendor::Amd, GpuKind::Integrated)
        );
        assert_eq!(
            classify_gpu("AMD Radeon Vega Graphics"),
            (GpuVendor::Amd, GpuKind::Integrated)
        );
    }

    #[test]
    fn test_classify_gpu_vendor_only_is_conservative() {
        assert_eq!(
            classify_gpu("Tesla T4"),
            (GpuVendor::Nvidia, GpuKind::Discrete)
        );
        assert_eq!(
            classify_gpu("NVS 510"),
            (GpuVendor::Nvidia, GpuKind::Discrete)
        );
        assert_eq!(
            classify_gpu("Intel(R) Arc(TM) Graphics"),
            (GpuVendor::Intel, GpuKind::Unknown)
        );
        assert_eq!(
            classify_gpu("Intel Graphics"),
            (GpuVendor::Intel, GpuKind::Unknown)
        );
        assert_eq!(
            classify_gpu("AMD Adapter"),
            (GpuVendor::Amd, GpuKind::Unknown)
        );
        assert_eq!(
            classify_gpu("NVIDIA Adapter"),
            (GpuVendor::Nvidia, GpuKind::Unknown)
        );
    }

    #[test]
    fn test_cpu_identity_uses_cpuid_vendor_and_amd_brand_families() {
        let amd_cpuid = CpuIdentity::from_vendor_and_brand("AuthenticAMD", "Ryzen 9 9950X 16-Core");
        assert_eq!(amd_cpuid.vendor, CpuVendor::Amd);
        assert_eq!(amd_cpuid.name, "Ryzen 9 9950X 16-Core");

        let epyc = CpuIdentity::from_brand("EPYC 9654 96-Core Processor");
        assert_eq!(epyc.vendor, CpuVendor::Amd);

        let tr = CpuIdentity::from_brand("Threadripper PRO 7995WX");
        assert_eq!(tr.vendor, CpuVendor::Amd);

        let intel_cpuid = CpuIdentity::from_vendor_and_brand("GenuineIntel", "Core Ultra 9 285K");
        assert_eq!(intel_cpuid.vendor, CpuVendor::Intel);
    }

    #[test]
    fn test_classify_gpu_modern_amd_and_intel_lineups() {
        assert_eq!(
            classify_gpu("AMD Radeon(TM) 780M Graphics"),
            (GpuVendor::Amd, GpuKind::Integrated)
        );
        assert_eq!(
            classify_gpu("AMD Radeon 890M"),
            (GpuVendor::Amd, GpuKind::Integrated)
        );
        assert_eq!(
            classify_gpu("AMD Radeon RX 9070 XT"),
            (GpuVendor::Amd, GpuKind::Discrete)
        );
        assert_eq!(
            classify_gpu("AMD Radeon VII"),
            (GpuVendor::Amd, GpuKind::Discrete)
        );
        assert_eq!(
            classify_gpu("Intel(R) Arc(TM) B580 Graphics"),
            (GpuVendor::Intel, GpuKind::Discrete)
        );
        assert_eq!(
            classify_gpu("Intel(R) Arc(TM) 140V GPU"),
            (GpuVendor::Intel, GpuKind::Integrated)
        );
        assert_eq!(
            classify_gpu("Intel(R) HD Graphics 630"),
            (GpuVendor::Intel, GpuKind::Integrated)
        );
    }
}
