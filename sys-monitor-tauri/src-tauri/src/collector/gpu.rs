use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_ERROR_NOT_FOUND,
};

// ── GPU CLASSIFICATION ───────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GpuClass {
    IGpu,
    DGpu,
    Unknown,
}

/// Preserve both LUID halves, keeping existing zero-high-part keys compatible.
///
/// Name formats:
///   New: `"pid_1234_luid_0x00000000_0x00017D0F_phys_0_eng_0_engtype_3D"`
///   Old: `"luid_0x00000000_0x00017D0F_phys_0_eng_0_engtype_3D"`
///
/// Returns `"0x00017D0F"` when high is zero, otherwise `"0xHIGH_0xLOW"`.
pub fn extract_luid_from_name(name: &str) -> Option<String> {
    let after_luid = if let Some(pos) = name.find("_luid_") {
        &name[pos + 6..]
    } else {
        // `strip_prefix` yields None for names without the legacy prefix.
        name.strip_prefix("luid_")?
    };

    let mut parts = after_luid.split('_');
    let high = u32::from_str_radix(parts.next()?.strip_prefix("0x")?, 16).ok()?;
    let low = u32::from_str_radix(parts.next()?.strip_prefix("0x")?, 16).ok()?;
    Some(gpu_luid_key(high, low))
}

pub(crate) fn gpu_luid_key(high: u32, low: u32) -> String {
    if high == 0 {
        format!("0x{low:08X}")
    } else {
        format!("0x{high:08X}_0x{low:08X}")
    }
}

/// Parse a PDH `\GPU Engine(*)\Utilization Percentage` instance string into
/// `(luid_key, engine_key)`, where `engine_key = "{phys}:{eng}:{engtype}"`
/// and `<engtype>` is taken verbatim (preserving spaces such as `"GDI Render"`,
/// `"Video Decode"`, `"Compute 0"`, or empty suffixes).
fn parse_gpu_engine_instance(name: &str) -> Option<(String, String)> {
    let luid_key = extract_luid_from_name(name)?;
    let after_phys = name.split_once("_phys_")?.1;
    let (phys, after_eng) = after_phys.split_once("_eng_")?;
    let (eng, engtype) = after_eng.split_once("_engtype_")?;
    if phys.is_empty() || eng.is_empty() {
        return None;
    }
    Some((luid_key, format!("{phys}:{eng}:{engtype}")))
}

/// Returns `true` when any NVIDIA GPU reports active PDH engine utilization
/// (`> 0.05%`), indicating the discrete GPU is awake rather than RTD3-parked.
pub fn has_active_nvidia_load(gpu_updates: &[GpuPollEntry]) -> bool {
    gpu_updates.iter().any(|entry| {
        entry.vendor == crate::hardware::GpuVendor::Nvidia && entry.util.is_some_and(|u| u > 0.05)
    })
}

/// Per-engine utilization breakdown derived from `\GPU Engine(*)\Utilization Percentage`
/// for a single GPU LUID (no extra PDH calls).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GpuEngineBreakdown {
    pub util: Option<f64>,
    pub engine_3d_pct: Option<f64>,
    pub engine_video_pct: Option<f64>,
    pub engine_copy_pct: Option<f64>,
}

/// Per-GPU adapter memory telemetry from PDH `\GPU Adapter Memory(*)` joined
/// with DXGI adapter memory budgets (`DedicatedVideoMemory`, `SharedSystemMemory`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GpuMemoryTelemetry {
    pub dedicated_used_mb: Option<u64>,
    pub dedicated_total_mb: Option<u64>,
    pub shared_used_mb: Option<u64>,
    pub shared_total_mb: Option<u64>,
    pub committed_mb: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum EngineCategory {
    ThreeD,
    Video,
    Copy,
    Other,
}

fn classify_engine_type(engtype: &str) -> EngineCategory {
    let lower = engtype.to_ascii_lowercase();
    if lower == "3d" {
        EngineCategory::ThreeD
    } else if lower.contains("video") {
        EngineCategory::Video
    } else if lower == "copy" || lower.starts_with("copy ") || lower.starts_with("copy_") {
        EngineCategory::Copy
    } else {
        EngineCategory::Other
    }
}

/// Aggregate valid per-PID engine samples per `(luid_key, engine_key)` by
/// summing per-PID values sharing the exact `(luid_key, phys, eng, engtype)`,
/// clamping each engine sum to `0.0..=100.0`, and taking the maximum across
/// engines per `luid_key` (both overall and per category: 3D, Video, Copy).
fn aggregate_gpu_engine_breakdown(
    samples: impl IntoIterator<Item = (String, Option<f64>)>,
) -> HashMap<String, GpuEngineBreakdown> {
    let mut observed_luids: HashSet<String> = HashSet::new();
    let mut engine_sums: HashMap<(String, String, EngineCategory), f64> = HashMap::new();

    for (name, util) in samples {
        let Some((luid_key, engine_key)) = parse_gpu_engine_instance(&name) else {
            continue;
        };
        observed_luids.insert(luid_key.clone());
        if let Some(value) = util.filter(|v| v.is_finite()) {
            let engtype = engine_key.rsplit_once(':').map_or("", |(_, t)| t);
            let category = classify_engine_type(engtype);
            *engine_sums
                .entry((luid_key, engine_key, category))
                .or_insert(0.0) += value.clamp(0.0_f64, 100.0);
        }
    }

    let mut per_luid: HashMap<String, GpuEngineBreakdown> = HashMap::new();
    for ((luid_key, _engine_key, category), sum) in engine_sums {
        let clamped = sum.clamp(0.0_f64, 100.0);
        let entry = per_luid.entry(luid_key).or_default();
        entry.util = Some(entry.util.map_or(clamped, |cur| cur.max(clamped)));
        match category {
            EngineCategory::ThreeD => {
                entry.engine_3d_pct =
                    Some(entry.engine_3d_pct.map_or(clamped, |cur| cur.max(clamped)));
            }
            EngineCategory::Video => {
                entry.engine_video_pct = Some(
                    entry
                        .engine_video_pct
                        .map_or(clamped, |cur| cur.max(clamped)),
                );
            }
            EngineCategory::Copy => {
                entry.engine_copy_pct = Some(
                    entry
                        .engine_copy_pct
                        .map_or(clamped, |cur| cur.max(clamped)),
                );
            }
            EngineCategory::Other => {}
        }
    }

    observed_luids
        .into_iter()
        .map(|luid_key| {
            let breakdown = per_luid.get(&luid_key).copied().unwrap_or_default();
            (luid_key, breakdown)
        })
        .collect()
}

/// Aggregate valid per-PID engine samples into per-LUID maximum utilization.
#[cfg(test)]
fn aggregate_gpu_engine_samples(
    samples: impl IntoIterator<Item = (String, Option<f64>)>,
) -> HashMap<String, Option<f64>> {
    aggregate_gpu_engine_breakdown(samples)
        .into_iter()
        .map(|(k, b)| (k, b.util))
        .collect()
}

/// Aggregate `\GPU Adapter Memory(*)` byte counters by LUID into MB.
fn query_gpu_adapter_memory_mb(
    counter: Option<windows::Win32::System::Performance::PDH_HCOUNTER>,
) -> HashMap<String, u64> {
    const BYTES_PER_MB: f64 = 1024.0 * 1024.0;
    let Some(counter) = counter else {
        return HashMap::new();
    };
    let Some(samples) = crate::pdh::read_pdh_counter_array(counter) else {
        return HashMap::new();
    };
    let mut totals: HashMap<String, f64> = HashMap::new();
    for (name, val) in samples {
        let Some(luid) = extract_luid_from_name(&name) else {
            continue;
        };
        if let Some(bytes) = val.filter(|v| v.is_finite() && *v >= 0.0) {
            *totals.entry(luid).or_insert(0.0) += bytes;
        }
    }
    totals
        .into_iter()
        .map(|(luid, bytes)| (luid, (bytes / BYTES_PER_MB).round() as u64))
        .collect()
}

/// Strip brand prefix from GPU caption for display (e.g. "NVIDIA GeForce RTX 4050" → "GeForce RTX 4050").
fn strip_brand_prefix(caption: &str) -> String {
    let c = caption.trim();
    let lower = c.to_lowercase();
    let stripped = if lower.starts_with("nvidia ") {
        c[7..].trim_start()
    } else if lower.starts_with("intel(r) ") {
        c[9..].trim_start()
    } else if lower.starts_with("intel ") {
        c[6..].trim_start()
    } else if lower.starts_with("amd ") {
        c[4..].trim_start()
    } else {
        c
    };
    stripped.to_string()
}

/// Returns true if an unstripped GPU name (such as an NVML device name) belongs
/// to an Nvidia GPU. Collector entries use PCI `VendorId` directly instead of
/// classifying stripped display names.
pub fn is_nvidia_gpu(name: &str) -> bool {
    crate::hardware::classify_gpu(name).0 == crate::hardware::GpuVendor::Nvidia
}

fn gpu_class_from_kind(kind: &crate::hardware::GpuKind) -> GpuClass {
    match kind {
        crate::hardware::GpuKind::Integrated => GpuClass::IGpu,
        crate::hardware::GpuKind::Discrete => GpuClass::DGpu,
        crate::hardware::GpuKind::Unknown => GpuClass::Unknown,
    }
}

#[cfg(test)]
/// Classify a LUID as iGPU or dGPU from its unstripped DXGI adapter caption.
fn classify_luid(luid: &str, vendor_map: &HashMap<String, String>) -> GpuClass {
    match vendor_map
        .get(luid)
        .map(|caption| crate::hardware::classify_gpu(caption).1)
    {
        Some(kind) => gpu_class_from_kind(&kind),
        None => GpuClass::Unknown,
    }
}

fn is_software_adapter(flags: u32, vendor_id: u32) -> bool {
    (flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0) || vendor_id == 0x1414
}

fn vendor_from_dxgi_id(vendor_id: u32, unstripped_caption: &str) -> crate::hardware::GpuVendor {
    match vendor_id {
        0x10DE => crate::hardware::GpuVendor::Nvidia,
        0x1002 | 0x1022 => crate::hardware::GpuVendor::Amd,
        0x8086 => crate::hardware::GpuVendor::Intel,
        _ => crate::hardware::classify_gpu(unstripped_caption).0,
    }
}

/// Refine an `Unknown` GPU form factor using DXGI hardware memory budgets:
/// discrete cards expose >= 1 GiB of dedicated VRAM, while integrated GPUs
/// expose a small carveout (< 1 GiB) paired with shared system memory.
pub(crate) fn refine_gpu_kind_with_dxgi_budget(
    name_kind: crate::hardware::GpuKind,
    budget: Option<(u64, u64)>,
) -> crate::hardware::GpuKind {
    if name_kind != crate::hardware::GpuKind::Unknown {
        return name_kind;
    }
    match budget {
        Some((dedicated_mb, _)) if dedicated_mb >= 1024 => crate::hardware::GpuKind::Discrete,
        Some((dedicated_mb, shared_mb)) if dedicated_mb < 1024 && shared_mb > 0 => {
            crate::hardware::GpuKind::Integrated
        }
        _ => crate::hardware::GpuKind::Unknown,
    }
}

// ── EXACT OS ADAPTER CATALOG ─────────────────────────────────────────────────

/// Metadata only: COM objects never leave the collector's enumeration call.
#[derive(Clone, Debug, Default)]
pub struct GpuAdapterCatalog {
    pub captions: HashMap<String, String>,
    pub vendors: HashMap<String, crate::hardware::GpuVendor>,
    /// Raw DXGI `(high, low)` adapter LUID per key for D3DKMT queries.
    pub luids: HashMap<String, (u32, u32)>,
    /// DXGI `(dedicated_video_mb, shared_system_mb)` memory budgets per LUID.
    pub mem_budgets_mb: HashMap<String, (u64, u64)>,
    pub software_keys: HashSet<String>,
    confirmed: bool,
}

impl GpuAdapterCatalog {
    pub fn is_confirmed(&self) -> bool {
        self.confirmed
    }
}

fn parse_luid_key(key: &str) -> Option<(u32, u32)> {
    if let Some((high_s, low_s)) = key.split_once('_') {
        let high = u32::from_str_radix(high_s.strip_prefix("0x")?, 16).ok()?;
        let low = u32::from_str_radix(low_s.strip_prefix("0x")?, 16).ok()?;
        Some((high, low))
    } else {
        let low = u32::from_str_radix(key.strip_prefix("0x")?, 16).ok()?;
        Some((0, low))
    }
}

fn catalog_from_adapters_with_budgets(
    adapters: impl IntoIterator<Item = (String, String, crate::hardware::GpuVendor, bool, u64, u64)>,
) -> GpuAdapterCatalog {
    let mut catalog = GpuAdapterCatalog {
        confirmed: true,
        ..Default::default()
    };
    for (key, caption, vendor, software, dedicated_mb, shared_mb) in adapters {
        if software {
            catalog.software_keys.insert(key);
        } else {
            if let Some(raw_luid) = parse_luid_key(&key) {
                catalog.luids.insert(key.clone(), raw_luid);
            }
            catalog.vendors.insert(key.clone(), vendor);
            catalog
                .mem_budgets_mb
                .insert(key.clone(), (dedicated_mb, shared_mb));
            catalog.captions.insert(key, caption);
        }
    }
    catalog
}

#[cfg(test)]
fn catalog_from_adapters(
    adapters: impl IntoIterator<Item = (String, String, crate::hardware::GpuVendor, bool)>,
) -> GpuAdapterCatalog {
    catalog_from_adapters_with_budgets(
        adapters
            .into_iter()
            .map(|(k, c, v, s)| (k, c, v, s, 0u64, 0u64)),
    )
}

/// Enumerate labels, PCI vendor IDs, memory budgets, and software classification from the same adapter LUID.
pub fn enumerate_gpu_adapters() -> windows::core::Result<GpuAdapterCatalog> {
    const BYTES_PER_MB: usize = 1024 * 1024;
    // SAFETY: DXGI creates an owned factory for the requested interface; it
    // and every returned adapter remain on this thread and are RAII-released.
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1()? };
    let mut adapters = Vec::new();
    for index in 0.. {
        // SAFETY: factory is a valid owned COM interface; DXGI bounds-checks
        // the index and returns DXGI_ERROR_NOT_FOUND at the end of the list.
        let adapter = match unsafe { factory.EnumAdapters1(index) } {
            Ok(adapter) => adapter,
            Err(error) if error.code() == DXGI_ERROR_NOT_FOUND => break,
            Err(error) => return Err(error),
        };
        // SAFETY: adapter is a live owned interface; GetDesc1 returns its
        // descriptor by value and the binding owns the output storage.
        let descriptor = unsafe { adapter.GetDesc1()? };
        let length = descriptor
            .Description
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(descriptor.Description.len());
        let caption = String::from_utf16_lossy(&descriptor.Description[..length]);
        let software = is_software_adapter(descriptor.Flags, descriptor.VendorId);
        let vendor = vendor_from_dxgi_id(descriptor.VendorId, &caption);
        let dedicated_mb = (descriptor.DedicatedVideoMemory / BYTES_PER_MB) as u64;
        let shared_mb = (descriptor.SharedSystemMemory / BYTES_PER_MB) as u64;
        adapters.push((
            gpu_luid_key(
                descriptor.AdapterLuid.HighPart as u32,
                descriptor.AdapterLuid.LowPart,
            ),
            caption,
            vendor,
            software,
            dedicated_mb,
            shared_mb,
        ));
    }
    Ok(catalog_from_adapters_with_budgets(adapters))
}

// ── GPU PDH UTILIZATION ──────────────────────────────────────────────────────

/// Per-GPU poll entry with DXGI-resolved vendor, engine breakdown, and adapter memory.
#[derive(Clone, Debug, PartialEq)]
pub struct GpuPollEntry {
    pub key: String,
    pub display_name: String,
    pub vendor: crate::hardware::GpuVendor,
    pub kind: crate::hardware::GpuKind,
    pub util: Option<f64>,
    pub engine_3d_pct: Option<f64>,
    pub engine_video_pct: Option<f64>,
    pub engine_copy_pct: Option<f64>,
    pub memory: GpuMemoryTelemetry,
}

const ADAPTER_REFRESH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(10);

fn should_refresh_adapters(
    cache: &Option<GpuAdapterCatalog>,
    last_refresh: std::time::Instant,
    now: std::time::Instant,
) -> bool {
    cache.is_none() || now.saturating_duration_since(last_refresh) >= ADAPTER_REFRESH_INTERVAL
}

fn refresh_adapter_cache(
    cache: &mut Option<GpuAdapterCatalog>,
    result: windows::core::Result<GpuAdapterCatalog>,
) {
    match result {
        Ok(catalog) => *cache = Some(catalog),
        Err(_) if cache.is_none() => *cache = Some(GpuAdapterCatalog::default()),
        Err(_) => {} // A transient metadata failure must not relabel known devices.
    }
}

#[derive(Clone, Debug, PartialEq)]
struct MergedGpuEntry {
    key: String,
    display_name: String,
    vendor: crate::hardware::GpuVendor,
    kind: crate::hardware::GpuKind,
    class: GpuClass,
    util: Option<f64>,
}

/// Merge per-LUID utilization totals into per-LUID entries.
///
/// Each LUID gets its own entry with its own display name, so two physically
/// distinct same-model GPUs (same brand-stripped display name, different LUIDs)
/// are distinguishable in the UI. When two or more LUIDs share the same
/// display name, a numeric suffix is appended (e.g. "GeForce RTX 3060 1",
/// "GeForce RTX 3060 2") so card IDs remain unique.
fn merge_gpu_utilization_by_caption(
    captions: Option<&HashMap<String, String>>,
    vendors: Option<&HashMap<String, crate::hardware::GpuVendor>>,
    mem_budgets_mb: Option<&HashMap<String, (u64, u64)>>,
    luid_totals: &HashMap<String, Option<f64>>,
    gpu_unknown_vendor_lock: &OnceLock<()>,
) -> Vec<MergedGpuEntry> {
    // Build list from captions so we include GPUs with 0% util.
    let Some(captions) = captions else {
        return Vec::new();
    };
    let mut entries: Vec<MergedGpuEntry> = Vec::new();
    for (luid, caption) in captions {
        let (fallback_vendor, name_kind) = crate::hardware::classify_gpu(caption);
        let vendor = vendors
            .and_then(|map| map.get(luid))
            .cloned()
            .unwrap_or(fallback_vendor);
        let budget = mem_budgets_mb.and_then(|map| map.get(luid).copied());
        let kind = refine_gpu_kind_with_dxgi_budget(name_kind, budget);
        let class = gpu_class_from_kind(&kind);
        if matches!(class, GpuClass::Unknown) {
            gpu_unknown_vendor_lock.get_or_init(|| {
                eprintln!(
                    "[GPU] LUID {} not matched by form-factor keyword — GpuClass::Unknown",
                    luid
                );
            });
        }
        let util = match luid_totals.get(luid) {
            Some(opt) => opt.map(|v| v.clamp(0.0, 100.0)),
            None => Some(0.0),
        };
        let display_name = strip_brand_prefix(caption);
        let display_name = if display_name.is_empty() {
            format!("GPU {luid}")
        } else {
            display_name
        };
        entries.push(MergedGpuEntry {
            key: luid.clone(),
            display_name,
            vendor,
            kind,
            class,
            util,
        });
    }

    // Suffixes must follow identity, never randomized HashMap iteration order.
    entries.sort_by(|a, b| a.key.cmp(&b.key));

    // Disambiguate same-display-name GPUs: count occurrences, append " 1", " 2" etc.
    let mut name_counts: HashMap<String, usize> = HashMap::new();
    for entry in &entries {
        *name_counts.entry(entry.display_name.clone()).or_insert(0) += 1;
    }
    let mut name_indices: HashMap<String, usize> = HashMap::new();
    for entry in &mut entries {
        if *name_counts.get(&entry.display_name).unwrap_or(&0) > 1 {
            let idx = *name_indices.entry(entry.display_name.clone()).or_insert(0);
            name_indices.insert(entry.display_name.clone(), idx + 1);
            entry.display_name.push_str(&format!(" {}", idx + 1));
        }
    }

    entries
}

/// PDH still exposes stable LUIDs even when adapter metadata is unavailable. Keep those
/// entries visible with conservative metadata instead of hiding every GPU;
/// enrichment can be retried later and the stable key remains unchanged.
fn merge_gpu_utilization_without_vendor_map(
    luid_totals: &HashMap<String, Option<f64>>,
) -> Vec<MergedGpuEntry> {
    luid_totals
        .iter()
        .map(|(luid, util)| MergedGpuEntry {
            key: luid.clone(),
            display_name: format!("GPU {luid}"),
            vendor: crate::hardware::GpuVendor::Unknown,
            kind: crate::hardware::GpuKind::Unknown,
            class: GpuClass::Unknown,
            util: util.map(|v| v.clamp(0.0, 100.0)),
        })
        .collect()
}

fn merge_gpu_utilization(
    catalog: Option<&GpuAdapterCatalog>,
    totals: &HashMap<String, Option<f64>>,
    error_log: &OnceLock<()>,
) -> Vec<MergedGpuEntry> {
    let Some(catalog) = catalog else {
        return merge_gpu_utilization_without_vendor_map(totals);
    };
    let mut entries = merge_gpu_utilization_by_caption(
        Some(&catalog.captions),
        Some(&catalog.vendors),
        Some(&catalog.mem_budgets_mb),
        totals,
        error_log,
    );
    for (key, util) in totals {
        if !catalog.captions.contains_key(key) && !catalog.software_keys.contains(key) {
            entries.push(MergedGpuEntry {
                key: key.clone(),
                display_name: format!("GPU {key}"),
                vendor: crate::hardware::GpuVendor::Unknown,
                kind: crate::hardware::GpuKind::Unknown,
                class: GpuClass::Unknown,
                util: util.map(|v| v.clamp(0.0, 100.0)),
            });
        }
    }
    entries
}

/// Read GPU engine utilization from PDH. Returns list of `GpuPollEntry` per GPU.
///
/// PdhCollectQueryData is called once per poll in poll() before this function runs.
/// This function only reads the already-collected data.
///
/// DXGI metadata is cached across polls and refreshed at a bounded cadence.
/// Enumeration runs on this collector thread, outside the history lock.
pub fn query_gpu_utilization_pdh(
    pdh: &crate::state::PdhHandles,
    gpu_unknown_vendor_lock: &OnceLock<()>,
    gpu_dxgi_error_lock: &OnceLock<()>,
    gpu_adapters: &mut Option<GpuAdapterCatalog>,
    adapters_last_refresh: &mut std::time::Instant,
) -> Option<Vec<GpuPollEntry>> {
    pdh.query?;
    let counter_3d = pdh.gpu_3d_counter?;

    let samples = crate::pdh::read_pdh_counter_array(counter_3d)?;
    let breakdowns = aggregate_gpu_engine_breakdown(samples);
    let luid_totals: HashMap<String, Option<f64>> = breakdowns
        .iter()
        .map(|(k, b)| (k.clone(), b.util))
        .collect();

    let now = std::time::Instant::now();
    if should_refresh_adapters(gpu_adapters, *adapters_last_refresh, now) {
        let result = enumerate_gpu_adapters();
        if let Err(error) = &result {
            gpu_dxgi_error_lock.get_or_init(|| eprintln!("[GPU] DXGI enumeration failed: {error}"));
        }
        refresh_adapter_cache(gpu_adapters, result);
        *adapters_last_refresh = std::time::Instant::now();
    }

    let mut entries =
        merge_gpu_utilization(gpu_adapters.as_ref(), &luid_totals, gpu_unknown_vendor_lock);

    // A total order keeps unknown vendors from making comparisons cyclic.
    let class_rank = |class| match class {
        GpuClass::IGpu => 0,
        GpuClass::DGpu => 1,
        GpuClass::Unknown => 2,
    };
    entries.sort_by(|a, b| {
        class_rank(a.class)
            .cmp(&class_rank(b.class))
            .then_with(|| a.display_name.cmp(&b.display_name))
            .then_with(|| a.key.cmp(&b.key))
    });

    // Use LUID as history key so two identical GPUs get separate history
    // arrays and separate cards. The display_name (with disambiguation
    // suffix) is used for the UI label.
    Some(
        entries
            .into_iter()
            .map(|entry| {
                let bd = breakdowns.get(&entry.key).copied().unwrap_or_default();
                GpuPollEntry {
                    engine_3d_pct: bd.engine_3d_pct.or(entry.util.map(|_| 0.0)),
                    engine_video_pct: bd.engine_video_pct.or(entry.util.map(|_| 0.0)),
                    engine_copy_pct: bd.engine_copy_pct.or(entry.util.map(|_| 0.0)),
                    memory: GpuMemoryTelemetry::default(),
                    key: entry.key,
                    display_name: entry.display_name,
                    vendor: entry.vendor,
                    kind: entry.kind,
                    util: entry.util,
                }
            })
            .collect(),
    )
}

/// Populate per-GPU adapter memory telemetry from PDH `\GPU Adapter Memory(*)`
/// joined with DXGI adapter memory budgets. Called only on 1 Hz full ticks so
/// 250 ms scalar ticks never pay for memory-counter array reads.
pub fn enrich_gpu_memory_pdh(
    pdh: &crate::state::PdhHandles,
    gpu_adapters: Option<&GpuAdapterCatalog>,
    entries: &mut [GpuPollEntry],
) {
    if entries.is_empty() {
        return;
    }
    let dedicated_used = query_gpu_adapter_memory_mb(pdh.gpu_dedicated_mem_counter);
    let shared_used = query_gpu_adapter_memory_mb(pdh.gpu_shared_mem_counter);
    let committed_used = query_gpu_adapter_memory_mb(pdh.gpu_committed_mem_counter);
    let budgets = gpu_adapters.map(|c| &c.mem_budgets_mb);

    for entry in entries {
        let (ded_total, shr_total) = budgets
            .and_then(|map| map.get(&entry.key).copied())
            .unwrap_or((0, 0));
        entry.memory = GpuMemoryTelemetry {
            dedicated_used_mb: dedicated_used.get(&entry.key).copied(),
            dedicated_total_mb: (ded_total > 0).then_some(ded_total),
            shared_used_mb: shared_used.get(&entry.key).copied(),
            shared_total_mb: (shr_total > 0).then_some(shr_total),
            committed_mb: committed_used.get(&entry.key).copied(),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn ordering_uses_the_same_form_factor_policy_as_profiles() {
        let map = HashMap::from([
            ("intel-discrete".into(), "Intel Arc A770".into()),
            ("amd-integrated".into(), "AMD Radeon Graphics".into()),
            ("unknown".into(), "Intel Adapter".into()),
        ]);
        assert_eq!(classify_luid("intel-discrete", &map), GpuClass::DGpu);
        assert_eq!(classify_luid("amd-integrated", &map), GpuClass::IGpu);
        assert_eq!(classify_luid("unknown", &map), GpuClass::Unknown);
    }

    #[test]
    fn dxgi_memory_budget_refines_ambiguous_amd_and_intel_gpu_form_factors() {
        use crate::hardware::{GpuKind, GpuVendor};
        assert_eq!(vendor_from_dxgi_id(0x1002, "Generic"), GpuVendor::Amd);
        assert_eq!(vendor_from_dxgi_id(0x1022, "Generic"), GpuVendor::Amd);
        assert_eq!(vendor_from_dxgi_id(0x8086, "Generic"), GpuVendor::Intel);
        assert_eq!(
            refine_gpu_kind_with_dxgi_budget(GpuKind::Unknown, Some((12288, 16384))),
            GpuKind::Discrete
        );
        assert_eq!(
            refine_gpu_kind_with_dxgi_budget(GpuKind::Unknown, Some((128, 16384))),
            GpuKind::Integrated
        );
    }

    // --- extract_luid_from_name ---

    #[test]
    fn test_extract_luid_pid_prefix() {
        let input = "pid_1234_luid_0x00000000_0x00017D0F_phys_0_eng_0_engtype_3D";
        assert_eq!(
            extract_luid_from_name(input),
            Some("0x00017D0F".to_string())
        );
    }

    #[test]
    fn test_extract_luid_legacy_prefix() {
        let input = "luid_0x00000000_0x00017A19_phys_0_eng_0_engtype_3D";
        assert_eq!(
            extract_luid_from_name(input),
            Some("0x00017A19".to_string())
        );
    }

    #[test]
    fn test_extract_luid_total_returns_none() {
        assert_eq!(extract_luid_from_name("_Total"), None);
    }

    #[test]
    fn test_extract_luid_empty_returns_none() {
        assert_eq!(extract_luid_from_name(""), None);
    }

    #[test]
    fn test_extract_luid_malformed_returns_none() {
        assert_eq!(extract_luid_from_name("pid_99_luid_notahex"), None);
    }

    // --- exact adapter identity and bounded metadata refresh ---

    fn observed_catalog() -> GpuAdapterCatalog {
        use crate::hardware::GpuVendor;
        catalog_from_adapters([
            (
                "0x000183B8".into(),
                "Intel(R) UHD Graphics".into(),
                GpuVendor::Intel,
                false,
            ),
            (
                "0x0001865D".into(),
                "Microsoft Basic Render Driver".into(),
                GpuVendor::Unknown,
                true,
            ),
            (
                "0x000186D3".into(),
                "NVIDIA GeForce RTX 4050 Laptop GPU".into(),
                GpuVendor::Nvidia,
                false,
            ),
        ])
    }

    #[test]
    fn software_renderer_must_not_inherit_the_nvidia_caption() {
        let catalog = observed_catalog();
        let totals = HashMap::from([
            ("0x000183B8".into(), Some(8.0)),
            ("0x0001865D".into(), Some(95.0)),
            ("0x000186D3".into(), Some(30.0)),
        ]);
        let entries = merge_gpu_utilization(Some(&catalog), &totals, &OnceLock::new());
        assert_eq!(entries.len(), 2);
        assert!(entries.iter().any(|e| e.key == "0x000186D3"
            && e.display_name == "GeForce RTX 4050 Laptop GPU"
            && e.util == Some(30.0)));
        assert!(!entries.iter().any(|e| e.key == "0x0001865D"));
    }

    #[test]
    fn luid_high_halves_do_not_collapse_and_common_keys_are_compatible() {
        let a = extract_luid_from_name("pid_1_luid_0x00000001_0x00000002_phys_0_eng_0_engtype_3D");
        let b = extract_luid_from_name("luid_0x00000002_0x00000002_phys_0_eng_0_engtype_3D");
        assert_eq!(a.as_deref(), Some("0x00000001_0x00000002"));
        assert_eq!(b.as_deref(), Some("0x00000002_0x00000002"));
        assert_ne!(a, b);
        assert_eq!(
            extract_luid_from_name("luid_0x00000000_0x000183b8_phys_0").as_deref(),
            Some("0x000183B8")
        );
        assert_eq!(gpu_luid_key(u32::MAX, 2), "0xFFFFFFFF_0x00000002");
        assert_eq!(
            extract_luid_from_name("luid_0xINVALID_0x00000002_phys_0"),
            None
        );
        assert_eq!(
            extract_luid_from_name("luid_0x00000000_0xNOTHEX_phys_0"),
            None
        );
    }

    #[test]
    fn metadata_refresh_is_bounded_for_success_and_failure_and_detects_removal() {
        let now = std::time::Instant::now();
        assert!(should_refresh_adapters(&None, now, now));
        for cache in [GpuAdapterCatalog::default(), observed_catalog()] {
            assert!(!should_refresh_adapters(
                &Some(cache.clone()),
                now,
                now + std::time::Duration::from_millis(9_999)
            ));
            assert!(should_refresh_adapters(
                &Some(cache),
                now,
                now + ADAPTER_REFRESH_INTERVAL
            ));
        }
        assert!(!should_refresh_adapters(
            &Some(observed_catalog()),
            now + ADAPTER_REFRESH_INTERVAL,
            now
        ));
    }

    #[test]
    fn transient_enumeration_failure_retains_last_good_catalog() {
        let error = || windows::core::Error::from_hresult(windows::core::HRESULT(-2147467259));
        let mut cache = Some(observed_catalog());
        refresh_adapter_cache(&mut cache, Err(error()));
        assert_eq!(cache.as_ref().unwrap().captions.len(), 2);
        assert!(cache.as_ref().unwrap().software_keys.contains("0x0001865D"));
        refresh_adapter_cache(&mut cache, Ok(GpuAdapterCatalog::default()));
        assert!(cache.unwrap().captions.is_empty()); // successful removal replaces stale data
        let mut failed = None;
        refresh_adapter_cache(&mut failed, Err(error()));
        assert!(failed.is_some()); // failed first enumeration is also rate-limited
        assert!(!failed.as_ref().unwrap().is_confirmed());
        refresh_adapter_cache(&mut failed, Ok(catalog_from_adapters([])));
        assert!(failed.as_ref().unwrap().is_confirmed()); // even an empty successful inventory
    }

    #[test]
    fn unknown_counter_channels_remain_visible_without_borrowed_vendor_data() {
        use crate::hardware::GpuVendor;
        let totals = HashMap::from([("0x00019999".into(), Some(23.0))]);
        let entries = merge_gpu_utilization(Some(&observed_catalog()), &totals, &OnceLock::new());
        assert!(entries.iter().any(|e| e.key == "0x00019999"
            && e.display_name == "GPU 0x00019999"
            && e.class == GpuClass::Unknown
            && e.util == Some(23.0)));
        let catalog = catalog_from_adapters([(
            "0x00000001".into(),
            "Qualcomm Adreno".into(),
            GpuVendor::Unknown,
            false,
        )]);
        let entries = merge_gpu_utilization(Some(&catalog), &HashMap::new(), &OnceLock::new());
        assert_eq!(entries[0].display_name, "Qualcomm Adreno");
        assert_eq!(entries[0].class, GpuClass::Unknown);
    }

    #[test]
    fn duplicate_model_suffixes_follow_keys_regardless_of_enumeration_order() {
        use crate::hardware::{GpuKind, GpuVendor};
        let adapters = vec![
            (
                "b".into(),
                "NVIDIA Same Model".into(),
                GpuVendor::Nvidia,
                false,
            ),
            (
                "a".into(),
                "NVIDIA Same Model".into(),
                GpuVendor::Nvidia,
                false,
            ),
        ];
        let a = catalog_from_adapters(adapters.clone());
        let b = catalog_from_adapters(adapters.into_iter().rev());
        let totals = HashMap::from([("a".into(), Some(10.0)), ("b".into(), Some(40.0))]);
        let first = merge_gpu_utilization(Some(&a), &totals, &OnceLock::new());
        assert_eq!(
            first,
            merge_gpu_utilization(Some(&b), &totals, &OnceLock::new())
        );
        assert_eq!(
            first[0],
            MergedGpuEntry {
                key: "a".into(),
                display_name: "Same Model 1".into(),
                vendor: GpuVendor::Nvidia,
                kind: GpuKind::Unknown,
                class: GpuClass::Unknown,
                util: Some(10.0),
            }
        );
        assert_eq!(
            first[1],
            MergedGpuEntry {
                key: "b".into(),
                display_name: "Same Model 2".into(),
                vendor: GpuVendor::Nvidia,
                kind: GpuKind::Unknown,
                class: GpuClass::Unknown,
                util: Some(40.0),
            }
        );
    }

    // --- merge_gpu_utilization_by_caption (per-LUID entries, AUDIT-004 fix) ---

    #[test]
    fn test_merge_same_model_gpus_emit_separate_entries() {
        // Two distinct physical GPUs, same model, different LUIDs.
        // Each gets its own entry with a disambiguation suffix.
        let mut vendor_map = HashMap::new();
        vendor_map.insert(
            "0x00017A00".to_string(),
            "NVIDIA GeForce RTX 3060".to_string(),
        );
        vendor_map.insert(
            "0x00017B00".to_string(),
            "NVIDIA GeForce RTX 3060".to_string(),
        );
        let mut luid_totals = HashMap::new();
        luid_totals.insert("0x00017A00".to_string(), Some(30.0));
        luid_totals.insert("0x00017B00".to_string(), Some(45.0));
        let gpu_error_lock = OnceLock::new();

        let entries = merge_gpu_utilization_by_caption(
            Some(&vendor_map),
            None,
            None,
            &luid_totals,
            &gpu_error_lock,
        );

        // Two separate entries — the physical GPUs are distinguishable.
        assert_eq!(entries.len(), 2);
        // Both are dGPUs.
        for e in &entries {
            assert_eq!(e.class, GpuClass::DGpu);
        }
        // Each LUID used as history key (order-independent check).
        let luids: Vec<&str> = entries.iter().map(|e| e.key.as_str()).collect();
        assert!(luids.contains(&"0x00017A00"));
        assert!(luids.contains(&"0x00017B00"));
        // Display names disambiguated with suffixes (order-independent).
        let names: Vec<&str> = entries.iter().map(|e| e.display_name.as_str()).collect();
        assert!(names.iter().all(|n| n.contains("3060")));
        assert_ne!(
            names[0], names[1],
            "same-model GPUs must have distinct display names"
        );
        // Utilization kept separate (not summed).
        let utils: Vec<Option<f64>> = entries.iter().map(|e| e.util).collect();
        assert!(utils.contains(&Some(30.0)));
        assert!(utils.contains(&Some(45.0)));
    }

    #[test]
    fn test_merge_same_model_gpus_utilization_not_summed() {
        let mut vendor_map = HashMap::new();
        vendor_map.insert(
            "0x00017A00".to_string(),
            "NVIDIA GeForce RTX 3060".to_string(),
        );
        vendor_map.insert(
            "0x00017B00".to_string(),
            "NVIDIA GeForce RTX 3060".to_string(),
        );
        let mut luid_totals = HashMap::new();
        luid_totals.insert("0x00017A00".to_string(), Some(80.0));
        luid_totals.insert("0x00017B00".to_string(), Some(70.0));
        let gpu_error_lock = OnceLock::new();

        let entries = merge_gpu_utilization_by_caption(
            Some(&vendor_map),
            None,
            None,
            &luid_totals,
            &gpu_error_lock,
        );

        assert_eq!(entries.len(), 2);
        let utils: Vec<Option<f64>> = entries.iter().map(|e| e.util).collect();
        assert!(utils.contains(&Some(80.0)), "each GPU keeps its own util%");
        assert!(utils.contains(&Some(70.0)), "each GPU keeps its own util%");
    }

    #[test]
    fn test_merge_distinct_models_stay_separate_entries() {
        let mut vendor_map = HashMap::new();
        vendor_map.insert(
            "0x00017A00".to_string(),
            "NVIDIA GeForce RTX 3060".to_string(),
        );
        vendor_map.insert(
            "0x00017B00".to_string(),
            "Intel(R) Iris Xe Graphics".to_string(),
        );
        let mut luid_totals = HashMap::new();
        luid_totals.insert("0x00017A00".to_string(), Some(30.0));
        luid_totals.insert("0x00017B00".to_string(), Some(10.0));
        let gpu_error_lock = OnceLock::new();

        let entries = merge_gpu_utilization_by_caption(
            Some(&vendor_map),
            None,
            None,
            &luid_totals,
            &gpu_error_lock,
        );

        assert_eq!(entries.len(), 2);
    }

    // --- merge_gpu_utilization_without_vendor_map (metadata-unavailable fallback) ---

    #[test]
    fn test_merge_without_vendor_map_emits_one_unknown_class_entry_per_luid() {
        let mut totals = HashMap::new();
        totals.insert("0x00017A00".to_string(), Some(30.0));
        totals.insert("0x00017B00".to_string(), Some(45.0));
        let entries = merge_gpu_utilization_without_vendor_map(&totals);
        assert_eq!(entries.len(), 2);
        assert!(
            entries.iter().all(|e| e.class == GpuClass::Unknown),
            "without a vendor map no card may claim a vendor"
        );
        let utils: Vec<Option<f64>> = entries.iter().map(|e| e.util).collect();
        assert!(utils.contains(&Some(30.0)) && utils.contains(&Some(45.0)));
    }

    #[test]
    fn test_merge_without_vendor_map_names_by_luid_and_clamps_util() {
        let mut totals = HashMap::new();
        totals.insert("0x00017D0F".to_string(), Some(250.0));
        let entries = merge_gpu_utilization_without_vendor_map(&totals);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].display_name, "GPU 0x00017D0F");
        assert_eq!(entries[0].util, Some(100.0));
    }

    // --- classify_luid ---

    #[test]
    fn test_classify_luid_intel_igpu() {
        let mut map = HashMap::new();
        map.insert(
            "0x00017A19".to_string(),
            "Intel(R) Iris Xe Graphics".to_string(),
        );
        assert_eq!(classify_luid("0x00017A19", &map), GpuClass::IGpu);
    }

    #[test]
    fn test_classify_luid_nvidia_dgpu() {
        let mut map = HashMap::new();
        map.insert(
            "0x00017D0F".to_string(),
            "NVIDIA GeForce RTX 3060".to_string(),
        );
        assert_eq!(classify_luid("0x00017D0F", &map), GpuClass::DGpu);
    }

    #[test]
    fn test_classify_luid_amd_dgpu() {
        let mut map = HashMap::new();
        map.insert("0x00017E00".to_string(), "AMD Radeon RX 6700".to_string());
        assert_eq!(classify_luid("0x00017E00", &map), GpuClass::DGpu);
    }

    #[test]
    fn test_classify_luid_nvidia_by_keyword() {
        let mut map = HashMap::new();
        map.insert(
            "0xABCD1234".to_string(),
            "NVIDIA GeForce RTX 3060".to_string(),
        );
        assert!(matches!(classify_luid("0xABCD1234", &map), GpuClass::DGpu));
    }

    #[test]
    fn test_classify_luid_intel_by_keyword() {
        let mut map = HashMap::new();
        map.insert(
            "0xABCD5678".to_string(),
            "Intel(R) Iris Xe Graphics".to_string(),
        );
        assert!(matches!(classify_luid("0xABCD5678", &map), GpuClass::IGpu));
    }

    #[test]
    fn test_classify_luid_amd_by_keyword() {
        let mut map = HashMap::new();
        map.insert(
            "0xABCDEF00".to_string(),
            "AMD Radeon RX 6700 XT".to_string(),
        );
        assert!(matches!(classify_luid("0xABCDEF00", &map), GpuClass::DGpu));
    }

    #[test]
    fn test_classify_luid_unknown_returns_unknown() {
        let map: HashMap<String, String> = HashMap::new();
        assert!(matches!(
            classify_luid("0xDEADBEEF", &map),
            GpuClass::Unknown
        ));
    }

    // --- is_nvidia_gpu ---
    // is_nvidia_gpu is always called on the post-strip_brand_prefix display name
    // (see main.rs build_snapshot/build_history_payload), so these cases use the
    // same stripped form the function actually receives at runtime.

    #[test]
    fn test_is_nvidia_gpu_geforce() {
        assert!(is_nvidia_gpu("GeForce RTX 4070"));
    }

    #[test]
    fn test_is_nvidia_gpu_gtx() {
        assert!(is_nvidia_gpu("GeForce GTX 1660"));
    }

    #[test]
    fn test_is_nvidia_gpu_quadro_rtx() {
        assert!(is_nvidia_gpu("Quadro RTX 5000"));
    }

    #[test]
    fn test_is_nvidia_gpu_quadro_non_rtx() {
        assert!(is_nvidia_gpu("Quadro P620"));
        assert!(is_nvidia_gpu("Quadro M2000"));
        assert!(is_nvidia_gpu("Quadro K420"));
    }

    #[test]
    fn test_is_nvidia_gpu_tesla() {
        assert!(is_nvidia_gpu("Tesla V100"));
        assert!(is_nvidia_gpu("Tesla T4"));
    }

    #[test]
    fn test_is_nvidia_gpu_nvs() {
        assert!(is_nvidia_gpu("NVS 810"));
    }

    #[test]
    fn test_is_nvidia_gpu_bare_nvidia_form() {
        assert!(is_nvidia_gpu("NVIDIA A100"));
    }

    #[test]
    fn test_is_nvidia_gpu_amd_rejected() {
        assert!(!is_nvidia_gpu("Radeon RX 6700 XT"));
    }

    #[test]
    fn test_is_nvidia_gpu_intel_rejected() {
        assert!(!is_nvidia_gpu("Iris Xe Graphics"));
    }

    // --- strip_brand_prefix ---

    #[test]
    fn test_strip_brand_prefix_nvidia() {
        assert_eq!(
            strip_brand_prefix("NVIDIA GeForce RTX 4050"),
            "GeForce RTX 4050"
        );
    }

    #[test]
    fn test_strip_brand_prefix_intel_r() {
        assert_eq!(
            strip_brand_prefix("Intel(R) Iris Xe Graphics"),
            "Iris Xe Graphics"
        );
    }

    #[test]
    fn test_strip_brand_prefix_intel_no_r() {
        assert_eq!(
            strip_brand_prefix("Intel Iris Xe Graphics"),
            "Iris Xe Graphics"
        );
    }

    #[test]
    fn test_strip_brand_prefix_amd() {
        assert_eq!(
            strip_brand_prefix("AMD Radeon RX 6700 XT"),
            "Radeon RX 6700 XT"
        );
    }

    #[test]
    fn test_strip_brand_prefix_no_prefix_present() {
        assert_eq!(strip_brand_prefix("Some Other GPU"), "Some Other GPU");
    }

    #[test]
    fn test_strip_brand_prefix_already_stripped() {
        assert_eq!(strip_brand_prefix("GeForce RTX 4070"), "GeForce RTX 4070");
    }

    #[test]
    fn test_strip_brand_prefix_case_insensitive_match() {
        assert_eq!(
            strip_brand_prefix("nvidia geforce rtx 4070"),
            "geforce rtx 4070"
        );
        assert_eq!(
            strip_brand_prefix("NVIDIA GEFORCE RTX 4070"),
            "GEFORCE RTX 4070"
        );
    }

    // --- DXGI VendorId, software adapter filtering, stripped-caption immunity ---

    #[test]
    fn test_vendor_from_dxgi_id_and_software_adapter_filtering() {
        use crate::hardware::GpuVendor;
        assert_eq!(
            vendor_from_dxgi_id(0x10DE, "A100-PCIE-40GB"),
            GpuVendor::Nvidia
        );
        assert_eq!(vendor_from_dxgi_id(0x1002, "FirePro W7100"), GpuVendor::Amd);
        assert_eq!(vendor_from_dxgi_id(0x8086, "Graphics"), GpuVendor::Intel);
        assert_eq!(
            vendor_from_dxgi_id(0, "NVIDIA GeForce RTX 4070"),
            GpuVendor::Nvidia
        );
        assert_eq!(
            vendor_from_dxgi_id(0x9999, "Unknown Device"),
            GpuVendor::Unknown
        );

        assert!(is_software_adapter(0, 0x1414)); // Microsoft Basic Render Driver
        assert!(is_software_adapter(
            DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32,
            0x10DE
        ));
        assert!(!is_software_adapter(0, 0x10DE));
    }

    #[test]
    fn test_pci_vendor_id_survives_stripped_display_name() {
        use crate::hardware::GpuVendor;
        let catalog = catalog_from_adapters([
            (
                "0x0001".into(),
                "NVIDIA A100".into(),
                GpuVendor::Nvidia,
                false,
            ),
            (
                "0x0002".into(),
                "NVIDIA H100".into(),
                GpuVendor::Nvidia,
                false,
            ),
            (
                "0x0003".into(),
                "AMD FirePro W7100".into(),
                GpuVendor::Amd,
                false,
            ),
            (
                "0x0004".into(),
                "Intel(R) Graphics".into(),
                GpuVendor::Intel,
                false,
            ),
        ]);
        let entries = merge_gpu_utilization(Some(&catalog), &HashMap::new(), &OnceLock::new());
        let by_key: HashMap<_, _> = entries.into_iter().map(|e| (e.key.clone(), e)).collect();
        assert_eq!(by_key["0x0001"].display_name, "A100");
        assert_eq!(by_key["0x0001"].vendor, GpuVendor::Nvidia);
        assert_eq!(by_key["0x0002"].display_name, "H100");
        assert_eq!(by_key["0x0002"].vendor, GpuVendor::Nvidia);
        assert_eq!(by_key["0x0003"].display_name, "FirePro W7100");
        assert_eq!(by_key["0x0003"].vendor, GpuVendor::Amd);
        assert_eq!(by_key["0x0004"].display_name, "Graphics");
        assert_eq!(by_key["0x0004"].vendor, GpuVendor::Intel);
    }

    // --- parse_gpu_engine_instance & multi-PID / multi-engine aggregation ---

    #[test]
    fn test_parse_gpu_engine_instance_preserves_engtype_verbatim() {
        assert_eq!(
            parse_gpu_engine_instance(
                "pid_1234_luid_0x00000000_0x00017D0F_phys_0_eng_0_engtype_3D"
            ),
            Some(("0x00017D0F".to_string(), "0:0:3D".to_string()))
        );
        assert_eq!(
            parse_gpu_engine_instance(
                "pid_5678_luid_0x00000000_0x00017D0F_phys_0_eng_2_engtype_GDI Render"
            ),
            Some(("0x00017D0F".to_string(), "0:2:GDI Render".to_string()))
        );
        assert_eq!(
            parse_gpu_engine_instance(
                "pid_9999_luid_0x00000001_0x00017D0F_phys_1_eng_4_engtype_Video Decode"
            ),
            Some((
                "0x00000001_0x00017D0F".to_string(),
                "1:4:Video Decode".to_string()
            ))
        );
        assert_eq!(
            parse_gpu_engine_instance("pid_4321_luid_0x00000000_0x00017D0F_phys_0_eng_3_engtype_"),
            Some(("0x00017D0F".to_string(), "0:3:".to_string()))
        );
        assert_eq!(parse_gpu_engine_instance("_Total"), None);
        assert_eq!(
            parse_gpu_engine_instance("pid_1234_luid_0x00000000_0x00017D0F_phys_0"),
            None
        );
    }

    #[test]
    fn test_has_active_nvidia_load_threshold_and_vendor_filtering() {
        use crate::hardware::{GpuKind, GpuVendor};
        let intel_busy = vec![GpuPollEntry {
            key: "0x1".into(),
            display_name: "UHD Graphics".into(),
            vendor: GpuVendor::Intel,
            kind: GpuKind::Integrated,
            util: Some(85.0),
            engine_3d_pct: None,
            engine_video_pct: None,
            engine_copy_pct: None,
            memory: GpuMemoryTelemetry::default(),
        }];
        assert!(!has_active_nvidia_load(&intel_busy));

        let nvidia_idle = vec![GpuPollEntry {
            key: "0x2".into(),
            display_name: "RTX 4050".into(),
            vendor: GpuVendor::Nvidia,
            kind: GpuKind::Discrete,
            util: Some(0.05),
            engine_3d_pct: None,
            engine_video_pct: None,
            engine_copy_pct: None,
            memory: GpuMemoryTelemetry::default(),
        }];
        assert!(!has_active_nvidia_load(&nvidia_idle));

        let nvidia_none = vec![GpuPollEntry {
            key: "0x2".into(),
            display_name: "RTX 4050".into(),
            vendor: GpuVendor::Nvidia,
            kind: GpuKind::Discrete,
            util: None,
            engine_3d_pct: None,
            engine_video_pct: None,
            engine_copy_pct: None,
            memory: GpuMemoryTelemetry::default(),
        }];
        assert!(!has_active_nvidia_load(&nvidia_none));

        let nvidia_active = vec![GpuPollEntry {
            key: "0x2".into(),
            display_name: "RTX 4050".into(),
            vendor: GpuVendor::Nvidia,
            kind: GpuKind::Discrete,
            util: Some(0.06),
            engine_3d_pct: None,
            engine_video_pct: None,
            engine_copy_pct: None,
            memory: GpuMemoryTelemetry::default(),
        }];
        assert!(has_active_nvidia_load(&nvidia_active));
    }

    #[test]
    fn test_aggregate_gpu_engine_breakdown_separates_3d_video_and_copy() {
        let samples = vec![
            (
                "pid_10_luid_0x00000000_0x00018B70_phys_0_eng_0_engtype_3D".to_string(),
                Some(24.5),
            ),
            (
                "pid_20_luid_0x00000000_0x00018B70_phys_0_eng_0_engtype_3D".to_string(),
                Some(7.5),
            ),
            (
                "pid_30_luid_0x00000000_0x00018B70_phys_0_eng_2_engtype_VideoDecode".to_string(),
                Some(12.0),
            ),
            (
                "pid_31_luid_0x00000000_0x00018B70_phys_0_eng_3_engtype_VideoProcessing"
                    .to_string(),
                Some(4.0),
            ),
            (
                "pid_40_luid_0x00000000_0x00018B70_phys_0_eng_5_engtype_Copy".to_string(),
                Some(1.5),
            ),
        ];
        let map = aggregate_gpu_engine_breakdown(samples);
        let entry = map.get("0x00018B70").unwrap();
        assert_eq!(entry.util, Some(32.0));
        assert_eq!(entry.engine_3d_pct, Some(32.0));
        assert_eq!(entry.engine_video_pct, Some(12.0));
        assert_eq!(entry.engine_copy_pct, Some(1.5));
    }

    #[test]
    fn test_aggregate_gpu_engine_samples_sums_pids_clamps_and_takes_engine_max() {
        let samples = vec![
            // 3D engine across two PIDs: 25 + 40 = 65%
            (
                "pid_100_luid_0x00000000_0x00017D0F_phys_0_eng_0_engtype_3D".to_string(),
                Some(25.0),
            ),
            (
                "pid_200_luid_0x00000000_0x00017D0F_phys_0_eng_0_engtype_3D".to_string(),
                Some(40.0),
            ),
            // Video Decode engine across two PIDs: 70 + 60 = 130 -> clamped to 100%
            (
                "pid_300_luid_0x00000000_0x00017D0F_phys_0_eng_1_engtype_Video Decode".to_string(),
                Some(70.0),
            ),
            (
                "pid_400_luid_0x00000000_0x00017D0F_phys_0_eng_1_engtype_Video Decode".to_string(),
                Some(60.0),
            ),
            // Unrelated exited process on same LUID (CStatus > 1 -> None) must NOT discard valid samples
            (
                "pid_999_luid_0x00000000_0x00017D0F_phys_0_eng_2_engtype_GDI Render".to_string(),
                None,
            ),
            // Second LUID with ONLY exited processes (zero valid samples) -> None
            (
                "pid_888_luid_0x00000000_0x00018888_phys_0_eng_0_engtype_3D".to_string(),
                None,
            ),
        ];
        let agg = aggregate_gpu_engine_samples(samples);
        assert_eq!(agg.get("0x00017D0F"), Some(&Some(100.0)));
        assert_eq!(agg.get("0x00018888"), Some(&None));
    }
}
