// ── PDH handles ──────────────────────────────────────────────────────────────
// Extracted so hardware can depend on it without creating a state↔hardware cycle.
// All PDH handles live here. Opened once at startup and never recreated.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::OnceLock;
use windows::Win32::System::Performance::{
    PdhCloseQuery, PdhGetFormattedCounterArrayW, PdhGetFormattedCounterValue, PDH_FMT_COUNTERVALUE,
    PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA,
};

const MAX_PDH_RETRIES: usize = 4;

fn scratch_u64_len(buffer_size: u32) -> usize {
    let bytes = buffer_size as usize;
    bytes
        .saturating_mul(2)
        .max(bytes.saturating_add(4096))
        .div_ceil(8)
}

fn log_pdh_read_failure(phase: &str, status: u32) {
    static READ_FAILURE_LOGGED: OnceLock<()> = OnceLock::new();
    READ_FAILURE_LOGGED.get_or_init(|| {
        eprintln!(
            "[PDH] PdhGetFormattedCounterArrayW ({phase}) failed (status {status:#x}); further read errors suppressed."
        );
    });
}

thread_local! {
    /// Reusable backing buffer for `PdhGetFormattedCounterArrayW`, keyed by
    /// thread (each collector session owns one thread, so a replaced session's
    /// buffer is freed with its thread instead of lingering).
    ///
    /// The GPU-engine counter array grows with the number of running processes
    /// (hundreds of instances is normal) and is read every ~250ms by the sensor
    /// registry plus four disk counters per full tick. Allocating PDH's 3×
    /// headroom fresh on every read churned megabytes per second for nothing;
    /// reusing the thread's high-water buffer removes that entirely.
    static PDH_SCRATCH: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
}

#[derive(Default)]
pub struct PdhHandles {
    pub query: Option<PDH_HQUERY>,
    /// Separate PDH query for `\GPU Adapter Memory(*)` counters so 250 ms
    /// scalar ticks never pay WDDM memory-accounting overhead inside
    /// `PdhCollectQueryData`. Collected only on 1 Hz full ticks.
    pub gpu_mem_query: Option<PDH_HQUERY>,
    pub gpu_3d_counter: Option<PDH_HCOUNTER>,
    pub gpu_dedicated_mem_counter: Option<PDH_HCOUNTER>,
    pub gpu_shared_mem_counter: Option<PDH_HCOUNTER>,
    pub gpu_committed_mem_counter: Option<PDH_HCOUNTER>,
    pub disk_active_counter: Option<PDH_HCOUNTER>,
    pub disk_read_counter: Option<PDH_HCOUNTER>,
    pub disk_write_counter: Option<PDH_HCOUNTER>,
    pub disk_response_counter: Option<PDH_HCOUNTER>,
    pub disk_iops_counter: Option<PDH_HCOUNTER>,
    pub cpu_freq_counter: Option<PDH_HCOUNTER>,
    pub cpu_perf_pct_counter: Option<PDH_HCOUNTER>,
    pub cpu_pct_max_freq_counter: Option<PDH_HCOUNTER>,
    pub cpu_kernel_pct_counter: Option<PDH_HCOUNTER>,
    pub cpu_ctx_switches_counter: Option<PDH_HCOUNTER>,
    pub thermal_zone_high_prec_counter: Option<PDH_HCOUNTER>,
    pub thermal_zone_temp_counter: Option<PDH_HCOUNTER>,
    pub mem_standby_core_counter: Option<PDH_HCOUNTER>,
    pub mem_standby_normal_counter: Option<PDH_HCOUNTER>,
    pub mem_standby_reserve_counter: Option<PDH_HCOUNTER>,
    pub mem_modified_counter: Option<PDH_HCOUNTER>,
}

/// Read a single scalar PDH counter formatted as `f64`.
/// Returns `None` if the counter status is invalid or the value is non-finite.
pub fn read_pdh_counter_value(counter: PDH_HCOUNTER) -> Option<f64> {
    let mut value = PDH_FMT_COUNTERVALUE::default();
    // SAFETY: `counter` is a valid PDH counter handle owned by `PdhHandles` on
    // the collector thread; `value` is stack-allocated and its union field is
    // read only when both the call status and `CStatus` indicate valid data.
    let status = unsafe { PdhGetFormattedCounterValue(counter, PDH_FMT_DOUBLE, None, &mut value) };
    if status == 0 && value.CStatus <= 1 {
        // SAFETY: `PDH_FMT_DOUBLE` selects `Anonymous.doubleValue` on success.
        let v = unsafe { value.Anonymous.doubleValue };
        v.is_finite().then_some(v)
    } else {
        None
    }
}

impl Drop for PdhHandles {
    fn drop(&mut self) {
        if let Some(query) = self.query.take() {
            // SAFETY: `query` is an owned PDH_HQUERY handle taken from `self.query`,
            // so it is closed exactly once, at end of life, and never used afterward.
            unsafe {
                PdhCloseQuery(query);
            }
        }
        if let Some(mem_query) = self.gpu_mem_query.take() {
            // SAFETY: `mem_query` is an owned PDH_HQUERY handle taken from
            // `self.gpu_mem_query`, closed exactly once on Drop.
            unsafe {
                PdhCloseQuery(mem_query);
            }
        }
    }
}

// SAFETY: PDH handles are process-global opaque pointers. They are created on and
// used exclusively by the background collector thread, so Send/Sync is sound here.
unsafe impl Send for PdhHandles {}
unsafe impl Sync for PdhHandles {}

/// Read a PDH formatted counter array into an instance-name → value map.
///
/// The backing buffer is reused across calls via the thread-local scratch:
/// when it already has capacity the read is attempted directly (one FFI call,
/// no allocation), and only a failed direct read falls back to the sizing
/// round-trip with fresh 3× headroom — identical growth policy to the previous
/// allocate-per-call implementation, minus the per-call allocation.
///
/// SAFETY: `counter` is a valid PDH counter handle opened once in
/// CollectorState::new() and kept alive by the caller's PdhHandles for the
/// whole process. The scratch Vec is u64-aligned and sized to at least
/// `buffer_size` bytes before being cast to the item array; returned items are
/// only read while the scratch borrow is alive (the HashMap owns plain
/// String/f64 values, and each item's CStatus is checked before its value is
/// read).
/// Outer `None` means the read failed; inner `None` preserves an unavailable
/// instance without confusing it with disappearance or a legitimate zero.
pub fn read_pdh_counter_array(counter: PDH_HCOUNTER) -> Option<HashMap<String, Option<f64>>> {
    PDH_SCRATCH.with(|cell| {
        let mut scratch = cell.borrow_mut();
        // SAFETY: `counter` is a valid PDH counter handle opened once in
        // CollectorState::new() and kept alive by PdhHandles. All pointer
        // indirection through PDH_FMT_COUNTERVALUE_ITEM_W happens inside
        // `parse_counter_items` while `scratch` is alive and its u64-aligned
        // capacity covers `actual_buf_size` bytes passed to PDH; output values
        // are read only after the return status and item CStatus are checked.
        read_pdh_counter_array_with(
            &mut scratch,
            |buf_size, item_count, buf_ptr| unsafe {
                PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, buf_size, item_count, buf_ptr)
            },
            |buf_ptr, item_count| unsafe { parse_counter_items(buf_ptr, item_count) },
        )
    })
}

fn read_pdh_counter_array_with(
    scratch: &mut Vec<u64>,
    mut pdh_get: impl FnMut(&mut u32, &mut u32, Option<*mut PDH_FMT_COUNTERVALUE_ITEM_W>) -> u32,
    mut parse: impl FnMut(*mut PDH_FMT_COUNTERVALUE_ITEM_W, u32) -> HashMap<String, Option<f64>>,
) -> Option<HashMap<String, Option<f64>>> {
    let mut item_count: u32 = 0;
    let mut buffer_size: u32 = 0;

    // Fast path: reuse the existing buffer without a sizing call.
    if !scratch.is_empty() {
        let mut actual_buf_size = scratch.len().saturating_mul(8).min(u32::MAX as usize) as u32;
        let buf_ptr = scratch.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
        let status = pdh_get(&mut actual_buf_size, &mut item_count, Some(buf_ptr));
        if status == 0 {
            return Some(parse(buf_ptr, item_count));
        }
        if status == PDH_MORE_DATA && actual_buf_size > 0 {
            buffer_size = actual_buf_size;
        }
    }

    // Slow path: bounded retry loop handling dynamic PDH_MORE_DATA growth
    // (e.g. new GPU engine processes or hot-plugged disks between calls).
    for _attempt in 0..MAX_PDH_RETRIES {
        if buffer_size == 0 {
            let size_status = pdh_get(&mut buffer_size, &mut item_count, None);
            if buffer_size == 0 || item_count == 0 {
                if size_status == 0 {
                    return Some(HashMap::new());
                }
                log_pdh_read_failure("size-empty", size_status);
                return None;
            }
            if size_status != 0 && size_status != PDH_MORE_DATA {
                log_pdh_read_failure("size", size_status);
                return None;
            }
        }

        let u64_count = scratch_u64_len(buffer_size);
        scratch.clear();
        scratch.resize(u64_count, 0);
        let passed_buf_size: u32 = u64_count.saturating_mul(8).min(u32::MAX as usize) as u32;
        let mut actual_buf_size = passed_buf_size;
        let buf_ptr = scratch.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;

        let status = pdh_get(&mut actual_buf_size, &mut item_count, Some(buf_ptr));
        if status == 0 {
            return Some(parse(buf_ptr, item_count));
        }
        if status == PDH_MORE_DATA {
            buffer_size = if actual_buf_size > passed_buf_size {
                actual_buf_size
            } else {
                0
            };
            continue;
        }

        log_pdh_read_failure("read", status);
        return None;
    }

    log_pdh_read_failure("retry-exhausted", PDH_MORE_DATA);
    None
}

/// # Safety
///
/// `buf_ptr` must point to at least `item_count` initialized
/// `PDH_FMT_COUNTERVALUE_ITEM_W` elements backed by a live buffer.
///
/// SAFETY: the returned HashMap owns only plain `String`/`f64` values; every
/// pointer read below happens before the function returns and after each
/// item's CStatus has been validated.
unsafe fn parse_counter_items(
    buf_ptr: *mut PDH_FMT_COUNTERVALUE_ITEM_W,
    item_count: u32,
) -> HashMap<String, Option<f64>> {
    let mut result = HashMap::new();
    for i in 0..item_count as usize {
        let item: &PDH_FMT_COUNTERVALUE_ITEM_W = &*buf_ptr.add(i);

        let name = item.szName.to_string().unwrap_or_default();
        // Keep invalid instances present so callers cannot mistake their
        // missing reading for disappearance or idle utilization. Never read
        // the value union for an invalid CStatus.
        let value = if item.FmtValue.CStatus <= 1 {
            let value = item.FmtValue.Anonymous.doubleValue;
            value.is_finite().then_some(value)
        } else {
            None
        };
        result.insert(name, value);
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_counter_handle_is_unavailable_instead_of_a_successful_empty_array() {
        let result = read_pdh_counter_array(PDH_HCOUNTER::default());
        assert!(serde_json::to_value(result).unwrap().is_null());
    }

    #[test]
    fn invalid_instances_keep_their_identity_and_valid_zero_stays_zero() {
        let names: Vec<Vec<u16>> = ["good", "bad", "nonfinite"]
            .iter()
            .map(|name| name.encode_utf16().chain(Some(0)).collect())
            .collect();
        let mut items = Vec::new();
        for (index, (status, value)) in [(0, 0.0), (123, 45.0), (1, f64::NAN)]
            .into_iter()
            .enumerate()
        {
            let mut item = PDH_FMT_COUNTERVALUE_ITEM_W {
                szName: windows::core::PWSTR(names[index].as_ptr() as *mut u16),
                ..Default::default()
            };
            item.FmtValue.CStatus = status;
            item.FmtValue.Anonymous.doubleValue = value;
            items.push(item);
        }
        // SAFETY: the initialized items and all nul-terminated names remain
        // alive for the full read; the parser does not mutate them.
        let values = unsafe { parse_counter_items(items.as_mut_ptr(), items.len() as u32) };
        assert_eq!(
            serde_json::to_value(values).unwrap(),
            serde_json::json!({
                "good": 0.0, "bad": null, "nonfinite": null,
            })
        );
    }

    #[test]
    fn scratch_u64_len_aligns_and_provides_headroom() {
        assert_eq!(scratch_u64_len(1), 4097usize.div_ceil(8));
        assert_eq!(scratch_u64_len(4096), 8192usize.div_ceil(8));
        assert_eq!(scratch_u64_len(4097), (4097usize * 2).div_ceil(8));
    }

    #[test]
    fn read_pdh_retries_on_pdh_more_data_and_succeeds_within_limit() {
        let mut scratch = vec![0u64; 16];
        let mut calls = 0usize;
        let result = read_pdh_counter_array_with(
            &mut scratch,
            |buf_size, item_count, buf_ptr| {
                calls += 1;
                match calls {
                    // Fast path sees PDH_MORE_DATA and seeds buffer_size = 5000
                    1 => {
                        assert!(buf_ptr.is_some());
                        *buf_size = 5000;
                        PDH_MORE_DATA
                    }
                    // Attempt 0: allocates >= 10000 bytes, still returns PDH_MORE_DATA with 20000
                    2 => {
                        assert!(buf_ptr.is_some());
                        assert!(*buf_size >= 10000);
                        *buf_size = 20000;
                        PDH_MORE_DATA
                    }
                    // Attempt 1: allocates >= 40000 bytes, succeeds!
                    3 => {
                        assert!(buf_ptr.is_some());
                        assert!(*buf_size >= 40000);
                        *item_count = 2;
                        0
                    }
                    _ => unreachable!("unexpected call {calls}"),
                }
            },
            |_ptr, count| {
                assert_eq!(count, 2);
                HashMap::from([("gpu0".to_string(), Some(12.5))])
            },
        );
        assert_eq!(calls, 3);
        assert_eq!(result.unwrap().get("gpu0"), Some(&Some(12.5)));
    }

    #[test]
    fn read_pdh_gives_up_after_max_pdh_retries() {
        let mut scratch = Vec::new();
        let mut data_attempts = 0usize;
        let result = read_pdh_counter_array_with(
            &mut scratch,
            |buf_size, item_count, buf_ptr| {
                if buf_ptr.is_none() {
                    *buf_size = 1024;
                    *item_count = 4;
                    PDH_MORE_DATA
                } else {
                    data_attempts += 1;
                    *buf_size = (*buf_size).saturating_add(4096);
                    PDH_MORE_DATA
                }
            },
            |_, _| HashMap::new(),
        );
        assert!(result.is_none());
        assert_eq!(data_attempts, MAX_PDH_RETRIES);
    }

    #[test]
    fn read_pdh_resets_sizing_when_pdh_more_data_returns_zero_actual_buf_size() {
        let mut scratch = vec![0u64; 8];
        let mut calls = 0usize;
        let result = read_pdh_counter_array_with(
            &mut scratch,
            |buf_size, item_count, buf_ptr| {
                calls += 1;
                match calls {
                    // Fast path returns PDH_MORE_DATA with actual_buf_size == 0
                    1 => {
                        assert!(buf_ptr.is_some());
                        *buf_size = 0;
                        PDH_MORE_DATA
                    }
                    // Slow path attempt 0 performs sizing call (buf_ptr.is_none())
                    2 => {
                        assert!(buf_ptr.is_none());
                        *buf_size = 1024;
                        *item_count = 1;
                        PDH_MORE_DATA
                    }
                    // Slow path attempt 0 reads data and succeeds
                    3 => {
                        assert!(buf_ptr.is_some());
                        *item_count = 1;
                        0
                    }
                    _ => unreachable!("unexpected call {calls}"),
                }
            },
            |_ptr, count| {
                assert_eq!(count, 1);
                HashMap::from([("disk0".to_string(), Some(42.0))])
            },
        );
        assert_eq!(calls, 3);
        assert_eq!(result.unwrap().get("disk0"), Some(&Some(42.0)));
    }
}
