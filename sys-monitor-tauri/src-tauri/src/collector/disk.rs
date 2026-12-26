use std::collections::HashMap;
use std::ffi::c_void;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{GetLastError, ERROR_MORE_DATA};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Ioctl::{
    PropertyStandardQuery, StorageDeviceProperty, IOCTL_STORAGE_QUERY_PROPERTY,
    STORAGE_PROPERTY_ID, STORAGE_PROPERTY_QUERY,
};
use windows::Win32::System::IO::DeviceIoControl;

use crate::hardware::DiskKind;
use crate::state::OwnedHandle;

// ── NON-ADMIN WIN32 DEVICEIOCONTROL DISK MODEL & BUS LOOKUP ──────────────────

const IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS: u32 = 0x00560000;
const BUS_TYPE_NVME: u32 = 17;
const STORAGE_DEVICE_TEMPERATURE_PROPERTY: i32 = 52;
const TEMPERATURE_DESCRIPTOR_MIN_BYTES: usize = 28;
const TEMPERATURE_INFO_OFFSET: usize = 24;
const TEMPERATURE_INFO_STRIDE: usize = 16;
const MAX_IOCTL_BUFFER_BYTES: usize = 64 * 1024;
const VOLUME_EXTENT_HEADER_BYTES: usize = 8;
const DISK_EXTENT_STRIDE_BYTES: usize = 24;
const STORAGE_DESCRIPTOR_MIN_BYTES: usize = 32;

/// Parse `STORAGE_TEMPERATURE_DATA_DESCRIPTOR` bytes returned by
/// `IOCTL_STORAGE_QUERY_PROPERTY(StorageDeviceTemperatureProperty)` into a
/// plausible drive temperature in Celsius (rejecting sentinel/invalid readings).
pub(crate) fn parse_storage_temperature_descriptor(buf: &[u8]) -> Option<f64> {
    if buf.len() < TEMPERATURE_DESCRIPTOR_MIN_BYTES {
        return None;
    }
    let info_count = u16::from_le_bytes([buf[12], buf[13]]) as usize;
    if info_count == 0 {
        return None;
    }
    let mut best: Option<f64> = None;
    for i in 0..info_count {
        let entry_start =
            TEMPERATURE_INFO_OFFSET.checked_add(i.checked_mul(TEMPERATURE_INFO_STRIDE)?)?;
        let temp_off = entry_start.checked_add(2)?;
        if temp_off + 2 > buf.len() {
            break;
        }
        let raw = i16::from_le_bytes([buf[temp_off], buf[temp_off + 1]]);
        // 0x8000 (-32768) is Windows' "not reported" sentinel; filter implausible bounds.
        if raw > 0 && raw <= 125 {
            let temp_c = raw as f64;
            best = Some(best.map_or(temp_c, |cur| cur.max(temp_c)));
        }
    }
    best
}

/// Query live physical drive temperature in Celsius via non-admin Win32
/// `IOCTL_STORAGE_QUERY_PROPERTY(StorageDeviceTemperatureProperty)` using
/// `dwDesiredAccess = 0`. Returns `None` if unsupported by the drive/bus.
fn query_physical_drive_temp_c(disk_number: u32) -> Option<f64> {
    let path = format!(r"\\.\PhysicalDrive{disk_number}");
    let handle = open_device_zero_access(&path)?;

    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: STORAGE_PROPERTY_ID(STORAGE_DEVICE_TEMPERATURE_PROPERTY),
        QueryType: PropertyStandardQuery,
        AdditionalParameters: [0],
    };

    let mut buf = [0u64; 64]; // 512 bytes (8-byte aligned)
    let mut bytes_returned: u32 = 0;
    // SAFETY: `handle.0` is an open PhysicalDrive HANDLE owned by `OwnedHandle`,
    // `query` is initialized `STORAGE_PROPERTY_QUERY`, `buf` is 8-byte aligned
    // 512-byte output buffer, and `bytes_returned` bounds all subsequent reads.
    let res = unsafe {
        DeviceIoControl(
            handle.0,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some((&query as *const STORAGE_PROPERTY_QUERY).cast::<c_void>()),
            std::mem::size_of::<STORAGE_PROPERTY_QUERY>() as u32,
            Some(buf.as_mut_ptr().cast::<c_void>()),
            (buf.len() * 8) as u32,
            Some(&mut bytes_returned),
            None,
        )
    };
    if res.is_err() {
        return None;
    }
    let valid_len = (bytes_returned as usize).min(buf.len() * 8);
    parse_storage_temperature_descriptor(&u64_slice_as_bytes(&buf)[..valid_len])
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct StorageDeviceInfo {
    model: Option<String>,
    kind: Option<DiskKind>,
}

fn open_device_zero_access_with(
    path: &str,
    opener: impl FnOnce(&[u16], u32) -> Option<OwnedHandle>,
) -> Option<OwnedHandle> {
    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    // Strict non-admin invariant: dwDesiredAccess MUST be 0 (FILE_ANY_ACCESS).
    opener(&wide, 0)
}

fn open_device_zero_access(path: &str) -> Option<OwnedHandle> {
    open_device_zero_access_with(path, |wide, desired_access| {
        debug_assert_eq!(desired_access, 0);
        // SAFETY: `wide` is nul-terminated UTF-16, `desired_access` is 0
        // (no elevation required), and any returned non-invalid HANDLE is
        // wrapped immediately in `OwnedHandle` which closes it on Drop.
        let handle = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                desired_access,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                None,
            )
        }
        .ok()?;
        if handle.is_invalid() {
            None
        } else {
            Some(OwnedHandle(handle))
        }
    })
}

fn u64_slice_as_bytes(buf: &[u64]) -> &[u8] {
    // SAFETY: `u64` has alignment 8 and size 8; viewing its initialized memory
    // as `u8` of length `buf.len() * 8` is valid for any initialized `&[u64]`.
    unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), buf.len() * 8) }
}

fn parse_volume_disk_extents(buf: &[u8]) -> Vec<u32> {
    if buf.len() < VOLUME_EXTENT_HEADER_BYTES {
        return Vec::new();
    }
    let count = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
    let mut disk_numbers = Vec::new();
    for i in 0..count {
        let Some(start) = i
            .checked_mul(DISK_EXTENT_STRIDE_BYTES)
            .and_then(|off| VOLUME_EXTENT_HEADER_BYTES.checked_add(off))
        else {
            break;
        };
        let Some(end) = start.checked_add(DISK_EXTENT_STRIDE_BYTES) else {
            break;
        };
        if end > buf.len() {
            break;
        }
        let disk_num =
            u32::from_le_bytes([buf[start], buf[start + 1], buf[start + 2], buf[start + 3]]);
        if !disk_numbers.contains(&disk_num) {
            disk_numbers.push(disk_num);
        }
    }
    disk_numbers
}

fn read_cstr_at(buf: &[u8], offset: usize) -> Option<String> {
    if offset == 0 || offset >= buf.len() {
        return None;
    }
    let tail = &buf[offset..];
    let nul_pos = tail.iter().position(|&b| b == 0).unwrap_or(tail.len());
    let raw = String::from_utf8_lossy(&tail[..nul_pos]);
    let sanitized: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let collapsed = sanitized.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        None
    } else {
        Some(collapsed)
    }
}

fn combine_vendor_product(vendor: Option<String>, product: Option<String>) -> Option<String> {
    match (vendor, product) {
        (Some(v), Some(p)) => {
            if p.to_ascii_lowercase().starts_with(&v.to_ascii_lowercase()) {
                Some(p)
            } else {
                Some(format!("{v} {p}"))
            }
        }
        (None, Some(p)) => Some(p),
        (Some(v), None) => Some(v),
        (None, None) => None,
    }
}

fn parse_storage_device_descriptor(buf: &[u8]) -> Option<StorageDeviceInfo> {
    if buf.len() < STORAGE_DESCRIPTOR_MIN_BYTES {
        return None;
    }
    let vendor_off = u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]) as usize;
    let product_off = u32::from_le_bytes([buf[16], buf[17], buf[18], buf[19]]) as usize;
    let bus_type = u32::from_le_bytes([buf[28], buf[29], buf[30], buf[31]]);

    let vendor = read_cstr_at(buf, vendor_off);
    let product = read_cstr_at(buf, product_off);
    let model = combine_vendor_product(vendor, product);
    let kind = if bus_type == BUS_TYPE_NVME {
        Some(DiskKind::Nvme)
    } else {
        None
    };
    Some(StorageDeviceInfo { model, kind })
}

fn query_volume_disk_extents(drive_letter: &str) -> Vec<u32> {
    let Some(root) = root_drive_letter(drive_letter) else {
        return Vec::new();
    };
    let path = format!(r"\\.\{root}");
    let Some(handle) = open_device_zero_access(&path) else {
        return Vec::new();
    };

    let mut buf = vec![0u64; 16]; // 128 bytes (header + 4 extents)
    for attempt in 0..2 {
        let mut bytes_returned: u32 = 0;
        let out_bytes = buf.len().saturating_mul(8).min(MAX_IOCTL_BUFFER_BYTES) as u32;
        // SAFETY: `handle.0` is an open volume HANDLE owned by `OwnedHandle`,
        // `buf` is 8-byte aligned `Vec<u64>` matching `VOLUME_DISK_EXTENTS`
        // alignment with byte length `out_bytes`, and `bytes_returned` is stack-local.
        let res = unsafe {
            DeviceIoControl(
                handle.0,
                IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
                None,
                0,
                Some(buf.as_mut_ptr().cast::<c_void>()),
                out_bytes,
                Some(&mut bytes_returned),
                None,
            )
        };
        if res.is_ok() {
            let valid_len = (bytes_returned as usize).min(buf.len() * 8);
            return parse_volume_disk_extents(&u64_slice_as_bytes(&buf)[..valid_len]);
        }
        // SAFETY: `GetLastError` reads thread-local Win32 error code set by `DeviceIoControl`.
        let err = unsafe { GetLastError() };
        if attempt == 0 && err == ERROR_MORE_DATA {
            let raw = u64_slice_as_bytes(&buf);
            let needed_bytes = if raw.len() >= 4 {
                let count = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]) as usize;
                VOLUME_EXTENT_HEADER_BYTES
                    .saturating_add(count.saturating_mul(DISK_EXTENT_STRIDE_BYTES))
                    .clamp(256, MAX_IOCTL_BUFFER_BYTES)
            } else {
                1024
            };
            buf.resize(needed_bytes.div_ceil(8), 0);
            continue;
        }
        break;
    }
    Vec::new()
}

fn query_physical_drive_ioctl(disk_number: u32) -> Option<StorageDeviceInfo> {
    let path = format!(r"\\.\PhysicalDrive{disk_number}");
    let handle = open_device_zero_access(&path)?;

    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceProperty,
        QueryType: PropertyStandardQuery,
        AdditionalParameters: [0],
    };

    let mut buf = vec![0u64; 128]; // 1024 bytes initial buffer
    for attempt in 0..2 {
        let mut bytes_returned: u32 = 0;
        let out_bytes = buf.len().saturating_mul(8).min(MAX_IOCTL_BUFFER_BYTES) as u32;
        // SAFETY: `handle.0` is an open PhysicalDrive HANDLE owned by `OwnedHandle`,
        // `query` is initialized `STORAGE_PROPERTY_QUERY`, and `buf` is 8-byte
        // aligned `Vec<u64>` of byte length `out_bytes` (`>= STORAGE_DEVICE_DESCRIPTOR`
        // alignment). `bytes_returned` bounds all subsequent slice reads.
        let res = unsafe {
            DeviceIoControl(
                handle.0,
                IOCTL_STORAGE_QUERY_PROPERTY,
                Some((&query as *const STORAGE_PROPERTY_QUERY).cast::<c_void>()),
                std::mem::size_of::<STORAGE_PROPERTY_QUERY>() as u32,
                Some(buf.as_mut_ptr().cast::<c_void>()),
                out_bytes,
                Some(&mut bytes_returned),
                None,
            )
        };
        if res.is_err() {
            return None;
        }
        let valid_len = (bytes_returned as usize).min(buf.len() * 8);
        let bytes = &u64_slice_as_bytes(&buf)[..valid_len];
        if bytes.len() >= 8 {
            let descriptor_size =
                u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
            if attempt == 0 && descriptor_size > buf.len() * 8 {
                let capped = descriptor_size.min(MAX_IOCTL_BUFFER_BYTES);
                buf.resize(capped.div_ceil(8), 0);
                continue;
            }
        }
        return parse_storage_device_descriptor(bytes);
    }
    None
}

/// Query model name + NVMe bus kind for a single root drive letter (e.g. `"C:"`)
/// via non-admin Win32 `DeviceIoControl` (`dwDesiredAccess = 0`).
pub fn query_drive_letter_ioctl(drive_letter: &str) -> Option<(Option<String>, Option<DiskKind>)> {
    let disk_nums = query_volume_disk_extents(drive_letter);
    let mut model = None;
    let mut kind = None;
    for disk_num in disk_nums {
        if let Some(info) = query_physical_drive_ioctl(disk_num) {
            if model.is_none() {
                model = info.model;
            }
            if kind.is_none() {
                kind = info.kind;
            }
        }
    }
    (model.is_some() || kind.is_some()).then_some((model, kind))
}

/// Fast synchronous non-admin IOCTL lookup mapping each disk key (e.g. `"C:"`
/// or `"C: D:"`) to `(model, kind)`. Falls back to `sysinfo::Disks` drive
/// letters when PDH disk counters are empty or unavailable.
pub fn query_disk_info_ioctl(
    disks: &sysinfo::Disks,
    pdh: &crate::state::PdhHandles,
) -> HashMap<String, (Option<String>, Option<DiskKind>)> {
    let mut drive_cache: HashMap<u32, Option<StorageDeviceInfo>> = HashMap::new();
    let mut result = HashMap::new();

    let physical = physical_disk_list(disks, pdh);
    let entries: Vec<(String, Option<u32>)> = if !physical.is_empty() {
        physical
            .into_iter()
            .map(|(key, _, _, idx)| (key, idx))
            .collect()
    } else {
        let mut letters: Vec<String> = known_drive_letters(disks).into_keys().collect();
        letters.sort();
        letters.into_iter().map(|l| (l, None)).collect()
    };

    for (disk_key, drive_index) in entries {
        let mut disk_nums = Vec::new();
        for token in disk_key.split_whitespace() {
            for num in query_volume_disk_extents(token) {
                if !disk_nums.contains(&num) {
                    disk_nums.push(num);
                }
            }
        }
        if disk_nums.is_empty() {
            if let Some(idx) = drive_index {
                disk_nums.push(idx);
            }
        }
        let mut model = None;
        let mut kind = None;
        for num in disk_nums {
            let info = drive_cache
                .entry(num)
                .or_insert_with(|| query_physical_drive_ioctl(num));
            if let Some(ref dev) = info {
                if model.is_none() {
                    model = dev.model.clone();
                }
                if kind.is_none() {
                    kind = dev.kind.clone();
                }
            }
        }
        if model.is_some() || kind.is_some() {
            result.insert(disk_key, (model, kind));
        }
    }

    result
}

// ── WMI DISK MODEL (Win32_DiskDrive) ─────────────────────────────────────────

/// Query Win32_DiskDrive for Index and Model. Returns map from physical drive index to model name.
/// Used as the preferred display name when sysinfo returns a device path (e.g. \\.\PhysicalDrive0).
pub fn query_disk_models_wmi(wmi_con: Option<&wmi::WMIConnection>) -> HashMap<u32, String> {
    let Some(con) = wmi_con else {
        return HashMap::new();
    };
    let rows = match con
        .raw_query::<HashMap<String, wmi::Variant>>("SELECT Index, Model FROM Win32_DiskDrive")
    {
        Ok(r) => r,
        Err(e) => {
            eprintln!("[Disk] WMI Win32_DiskDrive query failed: {:?}", e);
            return HashMap::new();
        }
    };
    let mut map = HashMap::new();
    for row in rows {
        let index = row.get("Index").and_then(|v| match v {
            wmi::Variant::I4(n) => Some((*n).max(0) as u32),
            wmi::Variant::UI4(n) => Some(*n),
            wmi::Variant::I8(n) => Some((*n).max(0) as u32),
            wmi::Variant::UI8(n) => Some(*n as u32),
            _ => None,
        });
        let model = row.get("Model").and_then(|v| match v {
            wmi::Variant::String(s) => Some(s.trim().to_string()),
            _ => None,
        });
        if let (Some(idx), Some(m)) = (index, model) {
            if !m.is_empty() {
                map.insert(idx, m);
            }
        }
    }
    map
}

/// Choose the disk's DISPLAY name for a physical drive index.
///
/// `models` is the already-queried `query_disk_models_wmi` map (empty when WMI
/// is unavailable or the query failed). `fallback` is the name sysinfo
/// reported, which on some hosts is a raw device path (`\\.\PhysicalDrive0`)
/// and therefore not something to show a user.
///
/// Deliberately pure and WMI-free: it takes the queried map rather than a
/// connection, so it is unit-testable without COM, and a failed/empty query
/// degrades to `fallback` instead of dropping the disk.
///
/// This affects PRESENTATION ONLY. Disk identity is the drive-letter key
/// derived from `physical_disk_list`; two disks that report the same model
/// string keep distinct keys because the key never comes from the name.
pub fn disk_display_name(
    drive_index: Option<u32>,
    models: &HashMap<u32, String>,
    fallback: &str,
) -> String {
    drive_index
        .and_then(|idx| models.get(&idx))
        .filter(|model| !model.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| fallback.to_string())
}

// ── DISK HELPERS ─────────────────────────────────────────────────────────────

/// A sysinfo disk's kind, display name, and space totals, keyed by drive letter.
struct DriveLetterInfo {
    kind: sysinfo::DiskKind,
    name: String,
    total_bytes: u64,
    avail_bytes: u64,
}

/// Extract a drive letter (e.g. "C:") ONLY from a root drive mount point
/// (`"C:"` or `"C:\\"`). Folder-mounted volumes like `"C:\\mnt\\data"` are
/// ignored so they never overwrite the root volume's drive-letter entry.
fn root_drive_letter(mount_point: &str) -> Option<String> {
    let mount_upper = mount_point.to_uppercase();
    let bytes = mount_upper.as_bytes();
    let is_root = (bytes.len() == 2 && bytes[1] == b':')
        || (bytes.len() == 3 && bytes[1] == b':' && bytes[2] == b'\\');
    if is_root && bytes[0].is_ascii_alphabetic() {
        Some(mount_upper[..2].to_string())
    } else {
        None
    }
}

/// Build a map from drive letter (e.g. "C:") to sysinfo disk info, for every
/// sysinfo disk whose mount point is a root drive-letter path. Shared by
/// `physical_disk_list()` and `poll_disk()`, which both resolve PDH-reported
/// drive letters back to known sysinfo disks; `poll_disk()` only needs the
/// key set (membership checks), while `physical_disk_list()` also needs kind
/// and name, so both fields are computed unconditionally — cheap, since `d`
/// is already in hand.
fn known_drive_letters(disks: &sysinfo::Disks) -> HashMap<String, DriveLetterInfo> {
    let mut map = HashMap::new();
    for d in disks.list() {
        let mount = d.mount_point().to_string_lossy();
        if let Some(letter) = root_drive_letter(&mount) {
            map.insert(
                letter,
                DriveLetterInfo {
                    kind: d.kind(),
                    name: d.name().to_string_lossy().to_string(),
                    total_bytes: d.total_space(),
                    avail_bytes: d.available_space(),
                },
            );
        }
    }
    map
}

/// Parse a PDH PhysicalDisk instance name like "0 C: D:" into drive letters ["C:", "D:"].
pub fn pdh_instance_to_drive_letters(instance: &str) -> Vec<String> {
    instance
        .split_whitespace()
        .skip(1) // skip the leading disk index token (e.g. "0")
        .filter(|token| token.ends_with(':'))
        .map(|token| token.to_uppercase())
        .collect()
}

/// Resolve a PDH PhysicalDisk instance name to the drive letters it shares
/// with the sysinfo disk list, preserving PDH's letter order. Letters unknown
/// to sysinfo (e.g. a volume hidden from enumeration) are dropped; an instance
/// with no surviving letters has no sysinfo-visible disk and yields None.
/// The caller derives the stable disk key as `letters.join(" ")`. Shared by
/// `physical_disk_list()` and both loops of `poll_disk()` so the instance →
/// key mapping cannot drift between the sidebar and dashboard paths.
fn instance_to_known_letters(
    instance: &str,
    known: &HashMap<String, DriveLetterInfo>,
) -> Option<Vec<String>> {
    let letters: Vec<String> = pdh_instance_to_drive_letters(instance)
        .into_iter()
        .filter(|letter| known.contains_key(letter))
        .collect();
    if letters.is_empty() {
        None
    } else {
        Some(letters)
    }
}

/// Read \PhysicalDisk(*)\% Idle Time values and invert to active-time %.
/// active% = 100 - idle%  — same value Task Manager's disk graph displays.
pub fn query_disk_active_time(
    pdh: &crate::state::PdhHandles,
) -> Option<HashMap<String, Option<f64>>> {
    let counter = pdh.disk_active_counter?;

    Some(
        crate::pdh::read_pdh_counter_array(counter)?
            .into_iter()
            .filter_map(|(name, idle_pct)| {
                // _Total is the aggregate — skip it, we render per-disk cards.
                if name == "_Total" {
                    return None;
                }
                // Invert idle% → active%. Clamp handles out-of-range values near startup.
                Some((
                    name,
                    idle_pct.map(|value| (100.0 - value).clamp(0.0_f64, 100.0)),
                ))
            })
            .collect(),
    )
}

/// Read \PhysicalDisk(*)\Disk Read Bytes/sec and Disk Write Bytes/sec.
/// Returns independent instance-name maps for read and write MB/s. Skips _Total.
fn query_disk_read_write(
    pdh: &crate::state::PdhHandles,
) -> (HashMap<String, f64>, HashMap<String, f64>) {
    const BYTES_TO_MB: f64 = 1.0 / (1024.0 * 1024.0);
    let read = query_pdh_counter_array(pdh.disk_read_counter)
        .into_iter()
        .map(|(key, bytes)| (key, bytes * BYTES_TO_MB))
        .collect();
    let write = query_pdh_counter_array(pdh.disk_write_counter)
        .into_iter()
        .map(|(key, bytes)| (key, bytes * BYTES_TO_MB))
        .collect();
    (read, write)
}

/// Read \PhysicalDisk(*)\Avg. Disk sec/Transfer.
/// Returns (instance_name -> seconds). Skips _Total.
fn query_disk_response_time(pdh: &crate::state::PdhHandles) -> HashMap<String, f64> {
    query_pdh_counter_array(pdh.disk_response_counter)
}

/// Read \PhysicalDisk(*)\Disk Transfers/sec (IOPS). Skips _Total.
fn query_disk_iops(pdh: &crate::state::PdhHandles) -> HashMap<String, f64> {
    query_pdh_counter_array(pdh.disk_iops_counter)
}

const DISK_TEMP_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(5);

/// Read a PDH counter array into instance_name -> value map.
fn query_pdh_counter_array(
    counter: Option<windows::Win32::System::Performance::PDH_HCOUNTER>,
) -> HashMap<String, f64> {
    counter
        .and_then(crate::pdh::read_pdh_counter_array)
        .unwrap_or_default()
        .into_iter()
        .filter(|(name, _)| name != "_Total")
        .filter_map(|(name, value)| value.filter(|v| *v >= 0.0).map(|v| (name, v)))
        .collect()
}

/// Independently available disk readings and the outcome of the inventory read.
#[derive(Default)]
pub struct PollDiskResult {
    pub active: HashMap<String, Option<f64>>,
    pub read_mb_s: HashMap<String, f64>,
    pub write_mb_s: HashMap<String, f64>,
    pub avg_response_ms: HashMap<String, f64>,
    pub iops: HashMap<String, f64>,
    pub temp_c: HashMap<String, f64>,
    pub used_gb: HashMap<String, f64>,
    pub total_gb: HashMap<String, f64>,
    pub display_order: Vec<String>,
    pub read_failed: bool,
}

/// Parse PDH PhysicalDisk instance name (e.g. "0 C:" or "1 D: E:") to get the physical drive index.
fn pdh_instance_to_drive_index(instance: &str) -> Option<u32> {
    instance
        .split_whitespace()
        .next()
        .and_then(|s| s.parse::<u32>().ok())
}

/// One entry per physical disk: (disk_key, kind, display_name_source, pdh_drive_index).
/// display_name_source is the sysinfo Disk::name() for the first drive letter (for fallback).
pub type PhysicalDiskEntry = (String, sysinfo::DiskKind, String, Option<u32>);

/// Returns one entry per physical disk, sorted by key so the order matches
/// `poll_disk`'s deterministically sorted display order (both feed card lists;
/// HashMap iteration order must never leak into UI ordering). Third element is
/// the sysinfo disk name for the first drive (used as fallback when WMI model
/// is unavailable). Used by the hardware profile so the sidebar shows the same
/// number of storage cards as the dashboard.
pub fn physical_disk_list(
    disks: &sysinfo::Disks,
    pdh: &crate::state::PdhHandles,
) -> Vec<PhysicalDiskEntry> {
    let known = known_drive_letters(disks);

    let mut result = Vec::new();
    for (instance_name, _pct_active) in query_disk_active_time(pdh).unwrap_or_default() {
        let Some(mapped_letters) = instance_to_known_letters(&instance_name, &known) else {
            continue;
        };

        let disk_key = mapped_letters.join(" ");
        let kind = mapped_letters
            .first()
            .and_then(|letter| known.get(letter))
            .map(|info| info.kind)
            .unwrap_or(sysinfo::DiskKind::Unknown(0));
        let sysinfo_name = mapped_letters
            .first()
            .and_then(|letter| known.get(letter))
            .map(|info| info.name.clone())
            .unwrap_or_else(|| disk_key.clone());
        let drive_index = pdh_instance_to_drive_index(&instance_name);
        result.push((disk_key, kind, sysinfo_name, drive_index));
    }
    result.sort_by(|a, b| a.0.cmp(&b.0));
    result
}

/// Read disk metrics from PDH, sysinfo, and cached non-admin NVMe temperature
/// IOCTLs. Returns raw values for commit — no history writes.
pub fn poll_disk(
    disks: &mut sysinfo::Disks,
    pdh: &crate::state::PdhHandles,
    temp_cache: &mut Option<(std::time::Instant, HashMap<u32, f64>)>,
) -> PollDiskResult {
    const BYTES_TO_GB: f64 = 1.0 / (1024.0 * 1024.0 * 1024.0);
    disks.refresh(true);

    let known = known_drive_letters(disks);

    let (readings, writings) = query_disk_read_write(pdh);
    let response_times = query_disk_response_time(pdh);
    let iops_map = query_disk_iops(pdh);

    let mut disk_active = HashMap::new();
    let mut disk_read_mb_s = HashMap::new();
    let mut disk_write_mb_s = HashMap::new();
    let mut disk_avg_response_ms = HashMap::new();
    let mut disk_iops = HashMap::new();
    let mut disk_temp_c = HashMap::new();
    let mut disk_used_gb = HashMap::new();
    let mut disk_total_gb = HashMap::new();
    let mut disk_drive_indices: Vec<(String, u32)> = Vec::new();
    let mut disk_display_order = Vec::new();
    let Some(activity) = query_disk_active_time(pdh) else {
        return PollDiskResult {
            read_failed: true,
            ..Default::default()
        };
    };

    for (instance_name, pct_active) in activity {
        let Some(mapped_letters) = instance_to_known_letters(&instance_name, &known) else {
            continue;
        };

        let disk_key = mapped_letters.join(" ");
        if !disk_active.contains_key(&disk_key) {
            disk_display_order.push(disk_key.clone());
        }
        disk_active.insert(disk_key.clone(), pct_active.map(|v| v.clamp(0.0, 100.0)));

        if let Some(read_mb) = readings.get(&instance_name) {
            disk_read_mb_s.insert(disk_key.clone(), *read_mb);
        }
        if let Some(write_mb) = writings.get(&instance_name) {
            disk_write_mb_s.insert(disk_key.clone(), *write_mb);
        }
        if let Some(secs) = response_times.get(&instance_name) {
            disk_avg_response_ms.insert(disk_key.clone(), secs * 1000.0);
        }
        if let Some(transfers) = iops_map.get(&instance_name) {
            disk_iops.insert(disk_key.clone(), *transfers);
        }
        if let Some(drive_idx) = pdh_instance_to_drive_index(&instance_name) {
            disk_drive_indices.push((disk_key.clone(), drive_idx));
        }

        let mut total_bytes = 0u64;
        let mut used_bytes = 0u64;
        for letter in &mapped_letters {
            if let Some(info) = known.get(letter) {
                total_bytes = total_bytes.saturating_add(info.total_bytes);
                used_bytes =
                    used_bytes.saturating_add(info.total_bytes.saturating_sub(info.avail_bytes));
            }
        }
        if total_bytes > 0 {
            disk_used_gb.insert(disk_key.clone(), used_bytes as f64 * BYTES_TO_GB);
            disk_total_gb.insert(disk_key.clone(), total_bytes as f64 * BYTES_TO_GB);
        }
    }

    let now = std::time::Instant::now();
    // Defer the initial drive-temperature IOCTL pass by 1 full tick so Tick 0
    // never stacks PhysicalDrive DeviceIoControl latency onto cold WMI/NVML init.
    if temp_cache.is_none() {
        let seeded_at = now
            .checked_sub(DISK_TEMP_CACHE_TTL.saturating_sub(std::time::Duration::from_secs(1)))
            .unwrap_or(now);
        *temp_cache = Some((seeded_at, HashMap::new()));
    } else if temp_cache
        .as_ref()
        .is_some_and(|(at, _)| now.saturating_duration_since(*at) >= DISK_TEMP_CACHE_TTL)
    {
        let mut queried = HashMap::new();
        for &(_, drive_idx) in &disk_drive_indices {
            if let std::collections::hash_map::Entry::Vacant(slot) = queried.entry(drive_idx) {
                if let Some(temp_c) = query_physical_drive_temp_c(drive_idx) {
                    slot.insert(temp_c);
                }
            }
        }
        *temp_cache = Some((now, queried));
    }
    if let Some((_, cached_temps)) = temp_cache.as_ref() {
        for (disk_key, drive_idx) in &disk_drive_indices {
            if let Some(&temp_c) = cached_temps.get(drive_idx) {
                disk_temp_c.insert(disk_key.clone(), temp_c);
            }
        }
    }

    // Fallback: match response_times by drive letters in case instance names differ.
    for (instance_name, secs) in &response_times {
        let Some(letters) = instance_to_known_letters(instance_name, &known) else {
            continue;
        };
        let disk_key = letters.join(" ");
        if !disk_avg_response_ms.contains_key(&disk_key) && disk_active.contains_key(&disk_key) {
            disk_avg_response_ms.insert(disk_key.clone(), secs * 1000.0);
        }
    }

    // Sort deterministically so card order is stable across ticks regardless
    // of HashMap iteration order (which is non-deterministic).
    disk_display_order.sort();

    PollDiskResult {
        active: disk_active,
        read_mb_s: disk_read_mb_s,
        write_mb_s: disk_write_mb_s,
        avg_response_ms: disk_avg_response_ms,
        iops: disk_iops,
        temp_c: disk_temp_c,
        used_gb: disk_used_gb,
        total_gb: disk_total_gb,
        display_order: disk_display_order,
        read_failed: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // --- disk_display_name ---

    fn model_map(entries: &[(u32, &str)]) -> HashMap<u32, String> {
        entries
            .iter()
            .map(|(i, m)| (*i, (*m).to_string()))
            .collect()
    }

    #[test]
    fn disk_display_name_prefers_the_wmi_model_for_the_index() {
        let models = model_map(&[(0, "Samsung SSD 990 PRO 2TB")]);
        assert_eq!(
            disk_display_name(Some(0), &models, "\\\\.\\PhysicalDrive0"),
            "Samsung SSD 990 PRO 2TB"
        );
    }

    #[test]
    fn disk_display_name_falls_back_when_index_is_absent_from_a_non_empty_map() {
        let models = model_map(&[(7, "WDC WD40EFRX")]);
        // Index 0 is missing from the map: another disk's model must not leak.
        assert_eq!(
            disk_display_name(Some(0), &models, "\\\\.\\PhysicalDrive0"),
            "\\\\.\\PhysicalDrive0"
        );
    }

    #[test]
    fn disk_display_name_falls_back_when_no_wmi_map_exists() {
        assert_eq!(
            disk_display_name(Some(0), &HashMap::new(), "\\\\.\\PhysicalDrive0"),
            "\\\\.\\PhysicalDrive0"
        );
        // And when the index itself is unknown (no drive index recorded).
        assert_eq!(
            disk_display_name(None, &model_map(&[(0, "x")]), "fallback"),
            "fallback"
        );
    }

    #[test]
    fn disk_display_name_ignores_a_blank_model() {
        let models = model_map(&[(0, "   ")]);
        assert_eq!(
            disk_display_name(Some(0), &models, "\\\\.\\PhysicalDrive0"),
            "\\\\.\\PhysicalDrive0"
        );
    }

    #[test]
    fn two_disks_sharing_a_model_keep_distinct_drive_letter_keys() {
        // Presentation-only guarantee: identical model strings must not
        // collapse two physical disks onto one identity.
        let models = model_map(&[(0, "Generic Disk"), (1, "Generic Disk")]);
        let name_a = disk_display_name(Some(0), &models, "\\\\.\\PhysicalDrive0");
        let name_b = disk_display_name(Some(1), &models, "\\\\.\\PhysicalDrive1");
        assert_eq!(name_a, name_b, "the model string is expected to be shared");
        // Keys come from the drive-letter join, never from the name.
        let key_a = pdh_instance_to_drive_letters("0 C:").join(" ");
        let key_b = pdh_instance_to_drive_letters("1 D:").join(" ");
        assert_eq!(key_a, "C:");
        assert_eq!(key_b, "D:");
        assert_ne!(key_a, key_b);
    }

    // --- pdh_instance_to_drive_letters ---

    #[test]
    fn test_pdh_instance_single_drive() {
        assert_eq!(pdh_instance_to_drive_letters("0 C:"), vec!["C:"]);
    }

    #[test]
    fn test_pdh_instance_two_drives() {
        assert_eq!(pdh_instance_to_drive_letters("0 C: D:"), vec!["C:", "D:"]);
    }

    #[test]
    fn test_pdh_instance_disk_only_no_letters() {
        assert_eq!(pdh_instance_to_drive_letters("1"), vec![] as Vec<String>);
    }

    #[test]
    fn test_pdh_instance_total_empty() {
        assert_eq!(
            pdh_instance_to_drive_letters("_Total"),
            vec![] as Vec<String>
        );
    }

    #[test]
    fn test_pdh_instance_whitespace_resilience() {
        assert_eq!(pdh_instance_to_drive_letters("  0 C:  "), vec!["C:"]);
    }

    // --- pdh_instance_to_drive_index ---

    #[test]
    fn test_pdh_instance_to_drive_index() {
        assert_eq!(pdh_instance_to_drive_index("0 C:"), Some(0));
        assert_eq!(pdh_instance_to_drive_index("1 D:"), Some(1));
        assert_eq!(pdh_instance_to_drive_index("2 E: F:"), Some(2));
        assert_eq!(pdh_instance_to_drive_index("_Total"), None);
        assert_eq!(pdh_instance_to_drive_index(""), None);
    }

    // --- instance_to_known_letters (shared instance → disk-key mapping) ---

    fn known_map(entries: &[(&str, sysinfo::DiskKind, &str)]) -> HashMap<String, DriveLetterInfo> {
        entries
            .iter()
            .map(|(letter, kind, name)| {
                (
                    letter.to_string(),
                    DriveLetterInfo {
                        kind: *kind,
                        name: name.to_string(),
                        total_bytes: 0,
                        avail_bytes: 0,
                    },
                )
            })
            .collect()
    }

    #[test]
    fn test_instance_to_known_letters_single_drive() {
        let known = known_map(&[("C:", sysinfo::DiskKind::SSD, "Samsung SSD")]);
        assert_eq!(
            instance_to_known_letters("0 C:", &known),
            Some(vec!["C:".to_string()])
        );
    }

    #[test]
    fn test_parse_storage_temperature_descriptor_real_nvme_and_sentinels() {
        // Real STORAGE_TEMPERATURE_DATA_DESCRIPTOR observed from WD_BLACK SN850X (51 °C).
        let raw: [u8; 40] = [
            0x28, 0x00, 0x00, 0x00, 0x28, 0x00, 0x00, 0x00, 0x00, 0x80, 0x00, 0x80, 0x01, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x33, 0x00,
            0x5A, 0x00, 0x00, 0x80, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        assert_eq!(parse_storage_temperature_descriptor(&raw), Some(51.0));

        // 0x8000 sentinel (-32768) is ignored.
        let mut sentinel = raw;
        sentinel[26] = 0x00;
        sentinel[27] = 0x80;
        assert_eq!(parse_storage_temperature_descriptor(&sentinel), None);

        // Short buffer returns None.
        assert_eq!(parse_storage_temperature_descriptor(&raw[..16]), None);
    }

    #[test]
    fn test_instance_to_known_letters_multi_drive_preserves_pdh_order() {
        let known = known_map(&[
            ("C:", sysinfo::DiskKind::SSD, "a"),
            ("D:", sysinfo::DiskKind::HDD, "b"),
        ]);
        let letters = instance_to_known_letters("0 C: D:", &known).expect("both letters known");
        assert_eq!(letters, vec!["C:".to_string(), "D:".to_string()]);
        // The stable disk key is derived from these letters at both call sites.
        assert_eq!(letters.join(" "), "C: D:");
    }

    #[test]
    fn test_instance_to_known_letters_drops_unknown_volumes() {
        // D: exists in PDH but not in sysinfo's list — it must be filtered out
        // while the known letter survives, in original order.
        let known = known_map(&[("D:", sysinfo::DiskKind::HDD, "b")]);
        assert_eq!(
            instance_to_known_letters("0 C: D:", &known),
            Some(vec!["D:".to_string()])
        );
    }

    #[test]
    fn test_instance_to_known_letters_normalizes_case() {
        let known = known_map(&[("C:", sysinfo::DiskKind::SSD, "a")]);
        assert_eq!(
            instance_to_known_letters("0 c:", &known),
            Some(vec!["C:".to_string()])
        );
    }

    #[test]
    fn test_instance_to_known_letters_none_without_any_known_volume() {
        let known = known_map(&[("Z:", sysinfo::DiskKind::SSD, "a")]);
        assert_eq!(instance_to_known_letters("0 C: D:", &known), None);
        assert_eq!(instance_to_known_letters("_Total", &known), None);
        assert_eq!(instance_to_known_letters("1", &known), None);
        assert_eq!(instance_to_known_letters("", &known), None);
    }

    // --- root_drive_letter (folder-mount exclusion) ---

    #[test]
    fn test_root_drive_letter_accepts_only_root_mounts_and_ignores_folder_mounts() {
        assert_eq!(root_drive_letter("C:\\"), Some("C:".to_string()));
        assert_eq!(root_drive_letter("d:"), Some("D:".to_string()));
        assert_eq!(root_drive_letter("e:\\"), Some("E:".to_string()));

        // Folder-mounted volumes must NOT overwrite the root drive entry.
        assert_eq!(root_drive_letter("C:\\mnt\\data"), None);
        assert_eq!(root_drive_letter("C:\\mnt\\data\\"), None);
        assert_eq!(root_drive_letter("C:\\Windows\\System32"), None);
        assert_eq!(root_drive_letter("/mnt/data"), None);
        assert_eq!(root_drive_letter(""), None);
        assert_eq!(root_drive_letter("1:\\"), None);
    }

    // --- IOCTL zero-access invariant & binary descriptor parsers ---

    #[test]
    fn open_device_zero_access_passes_dw_desired_access_zero() {
        let mut observed_access = None;
        let mut observed_wide = Vec::new();
        let handle = open_device_zero_access_with(r"\\.\C:", |wide, access| {
            observed_access = Some(access);
            observed_wide = wide.to_vec();
            None
        });
        assert!(handle.is_none());
        assert_eq!(observed_access, Some(0));
        assert_eq!(observed_wide.last(), Some(&0));
    }

    #[test]
    fn win32_ioctl_struct_layouts_match_binary_offsets() {
        use windows::Win32::System::Ioctl::{
            DISK_EXTENT, STORAGE_DEVICE_DESCRIPTOR, VOLUME_DISK_EXTENTS,
        };
        assert_eq!(std::mem::size_of::<DISK_EXTENT>(), DISK_EXTENT_STRIDE_BYTES);
        assert_eq!(
            std::mem::offset_of!(VOLUME_DISK_EXTENTS, Extents),
            VOLUME_EXTENT_HEADER_BYTES
        );
        assert_eq!(std::mem::offset_of!(DISK_EXTENT, DiskNumber), 0);
        assert_eq!(std::mem::offset_of!(STORAGE_DEVICE_DESCRIPTOR, Size), 4);
        assert_eq!(
            std::mem::offset_of!(STORAGE_DEVICE_DESCRIPTOR, VendorIdOffset),
            12
        );
        assert_eq!(
            std::mem::offset_of!(STORAGE_DEVICE_DESCRIPTOR, ProductIdOffset),
            16
        );
        assert_eq!(std::mem::offset_of!(STORAGE_DEVICE_DESCRIPTOR, BusType), 28);
    }

    #[test]
    fn parse_volume_disk_extents_handles_single_spanned_and_truncated_buffers() {
        assert!(parse_volume_disk_extents(&[]).is_empty());
        assert!(parse_volume_disk_extents(&[1, 0, 0, 0]).is_empty());

        // 2 extents: DiskNumber 1 and DiskNumber 0
        let mut buf = vec![0u8; 8 + 2 * 24];
        buf[0..4].copy_from_slice(&2u32.to_le_bytes());
        buf[8..12].copy_from_slice(&1u32.to_le_bytes());
        buf[32..36].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(parse_volume_disk_extents(&buf), vec![1, 0]);

        // Truncated second extent must not be read
        buf.truncate(8 + 24 + 4);
        assert_eq!(parse_volume_disk_extents(&buf), vec![1]);
    }

    #[test]
    fn parse_storage_device_descriptor_extracts_nvme_and_deduplicates_vendor() {
        assert_eq!(parse_storage_device_descriptor(&[0u8; 31]), None);

        let mut buf = vec![0u8; 128];
        buf[4..8].copy_from_slice(&128u32.to_le_bytes());
        buf[12..16].copy_from_slice(&40u32.to_le_bytes()); // vendor offset
        buf[16..20].copy_from_slice(&56u32.to_le_bytes()); // product offset
        buf[28..32].copy_from_slice(&BUS_TYPE_NVME.to_le_bytes());
        buf[40..48].copy_from_slice(b"Samsung\0");
        buf[56..82].copy_from_slice(b"Samsung  SSD 990  PRO 2TB\0");

        let parsed = parse_storage_device_descriptor(&buf).unwrap();
        assert_eq!(parsed.model.as_deref(), Some("Samsung SSD 990 PRO 2TB"));
        assert_eq!(parsed.kind, Some(DiskKind::Nvme));

        // Non-redundant vendor + non-NVMe bus (SATA = 11)
        let mut sata_buf = vec![0u8; 128];
        sata_buf[12..16].copy_from_slice(&40u32.to_le_bytes());
        sata_buf[16..20].copy_from_slice(&56u32.to_le_bytes());
        sata_buf[28..32].copy_from_slice(&11u32.to_le_bytes());
        sata_buf[40..44].copy_from_slice(b"WDC\0");
        sata_buf[56..70].copy_from_slice(b"WD40EFRX-68N\0\0");

        let sata = parse_storage_device_descriptor(&sata_buf).unwrap();
        assert_eq!(sata.model.as_deref(), Some("WDC WD40EFRX-68N"));
        assert_eq!(sata.kind, None);

        // Out-of-bounds offsets are safely ignored
        let mut oob = vec![0u8; 32];
        oob[12..16].copy_from_slice(&999u32.to_le_bytes());
        oob[16..20].copy_from_slice(&0u32.to_le_bytes());
        oob[28..32].copy_from_slice(&17u32.to_le_bytes());
        let oob_info = parse_storage_device_descriptor(&oob).unwrap();
        assert_eq!(oob_info.model, None);
        assert_eq!(oob_info.kind, Some(DiskKind::Nvme));
    }

    #[test]
    fn parse_volume_disk_extents_bounds_u32_max_count_without_oom() {
        let mut buf = vec![0u8; 8 + 24];
        buf[0..4].copy_from_slice(&u32::MAX.to_le_bytes());
        buf[8..12].copy_from_slice(&3u32.to_le_bytes());
        assert_eq!(parse_volume_disk_extents(&buf), vec![3]);
    }

    #[test]
    fn parse_storage_device_descriptor_handles_u32_max_offset_control_bytes_and_no_nul() {
        // Offset == u32::MAX safely yields None without overflow
        let mut max_off = vec![0u8; 40];
        max_off[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
        max_off[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
        let parsed_max = parse_storage_device_descriptor(&max_off).unwrap();
        assert_eq!(parsed_max.model, None);

        // Control bytes sanitized to spaces and missing NUL terminator bounded by buf.len()
        let payload = b"WD\x01BLACK\t\nSN850X\x071TB ";
        let mut raw_buf = vec![0u8; 36 + payload.len()];
        raw_buf[12..16].copy_from_slice(&0u32.to_le_bytes());
        raw_buf[16..20].copy_from_slice(&36u32.to_le_bytes());
        raw_buf[28..32].copy_from_slice(&BUS_TYPE_NVME.to_le_bytes());
        raw_buf[36..].copy_from_slice(payload);
        let parsed_ctrl = parse_storage_device_descriptor(&raw_buf).unwrap();
        assert_eq!(parsed_ctrl.model.as_deref(), Some("WD BLACK SN850X 1TB"));
        assert_eq!(parsed_ctrl.kind, Some(DiskKind::Nvme));
    }
}
