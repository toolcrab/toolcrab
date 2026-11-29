//! Machine load from Win32: `GetSystemTimes` for the CPU, `GlobalMemoryStatusEx` for the
//! memory, and a PDH query on [`load::GPU_ENGINE_COUNTER`] for the GPU, opened once and kept
//! open, since a rate counter needs the collect before to give a value. Windows gives no
//! memory pressure level.

use std::sync::{Mutex, OnceLock};

use ::windows::Win32::Foundation::{ERROR_SUCCESS, FILETIME};
use ::windows::Win32::System::Performance::{
    PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE,
    PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA, PdhAddEnglishCounterW, PdhCollectQueryData,
    PdhGetFormattedCounterArrayW, PdhGetRawCounterArrayW, PdhOpenQueryW,
};
use ::windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use ::windows::Win32::System::Threading::GetSystemTimes;
use ::windows::core::{HSTRING, Owned, PCWSTR};
use anyhow::{Context, Result};

use super::load;
use crate::SystemSample;

pub(crate) fn system_sample() -> Result<SystemSample> {
    let (mut idle, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    // SAFETY: three valid out pointers for the call to fill.
    unsafe {
        GetSystemTimes(
            Some(&raw mut idle),
            Some(&raw mut kernel),
            Some(&raw mut user),
        )
    }
    .context("GetSystemTimes failed")?;
    let ticks = |time: FILETIME| load::filetime(time.dwLowDateTime, time.dwHighDateTime);
    let memory = memory_status()?;
    Ok(SystemSample {
        cpu: load::cpu_ticks(ticks(idle), ticks(kernel), ticks(user)),
        memory_used: load::memory_used(memory.ullTotalPhys, memory.ullAvailPhys),
        memory_total: memory.ullTotalPhys,
        memory_pressure: None,
        swap: None,
        gpu_percent: gpu_percent(),
    })
}

fn memory_status() -> Result<MEMORYSTATUSEX> {
    let mut memory = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: a valid out pointer whose `dwLength` names its size.
    unsafe { GlobalMemoryStatusEx(&mut memory) }.context("GlobalMemoryStatusEx failed")?;
    Ok(memory)
}

/// The physical memory in bytes; `None` when Windows does not tell.
pub(crate) fn installed_memory() -> Option<u64> {
    memory_status()
        .ok()
        .map(|memory| memory.ullTotalPhys)
        .filter(|bytes| *bytes > 0)
}

/// Available when the GPU engine counter could be added at the first ask; never in a test
/// build (this crate's tests or feature `test-support`), which opens no PDH query.
pub(crate) fn gpu_support() -> crate::Support {
    match gpu() {
        Some(_) => crate::Support::Available,
        None => crate::Support::Absent,
    }
}

fn gpu_percent() -> Option<f64> {
    gpu()?.lock().ok()?.percent()
}

fn gpu() -> Option<&'static Mutex<GpuQuery>> {
    static GPU: OnceLock<Option<Mutex<GpuQuery>>> = OnceLock::new();
    GPU.get_or_init(|| {
        if cfg!(any(test, feature = "test-support")) {
            return None;
        }
        GpuQuery::open().map(Mutex::new)
    })
    .as_ref()
}

struct GpuQuery {
    /// Closes the query, and with it the counter, when dropped.
    query: Owned<PDH_HQUERY>,
    counter: PDH_HCOUNTER,
}

// SAFETY: PDH handles may be used from any thread; the mutex lets one at a time use them.
unsafe impl Send for GpuQuery {}

impl GpuQuery {
    /// `None` when the counter is missing or has no engine instances (old drivers, virtual
    /// machines without a GPU).
    fn open() -> Option<Self> {
        let mut query = PDH_HQUERY::default();
        // SAFETY: a null data source is the live system; a valid out pointer.
        if unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut query) } != ERROR_SUCCESS.0 {
            return None;
        }
        // SAFETY: the query was opened above and is closed once, by `Owned`.
        let query = unsafe { Owned::new(query) };
        let mut counter = PDH_HCOUNTER::default();
        let path = HSTRING::from(load::GPU_ENGINE_COUNTER);
        // SAFETY: an open query, a NUL-terminated path that outlives the call, an out pointer.
        let added = unsafe { PdhAddEnglishCounterW(*query, &path, 0, &mut counter) };
        // SAFETY: an open query; this first collect only primes the rate counter.
        (added == ERROR_SUCCESS.0
            && unsafe { PdhCollectQueryData(*query) } == ERROR_SUCCESS.0
            && has_instances(counter))
        .then_some(Self { query, counter })
    }

    /// The busiest engine since the collect before; `None` when no engine gives a value.
    fn percent(&self) -> Option<f64> {
        // SAFETY: the query is open while `self` lives.
        if unsafe { PdhCollectQueryData(*self.query) } != ERROR_SUCCESS.0 {
            return None;
        }
        let mut items: Vec<PDH_FMT_COUNTERVALUE_ITEM_W> = Vec::new();
        // Instances that appear between the size call and the read ask for a larger buffer.
        for _ in 0..3 {
            let mut size = (items.len() * size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>()) as u32;
            let mut count = 0u32;
            let buffer = (!items.is_empty()).then_some(items.as_mut_ptr());
            // SAFETY: `size` is the byte length of `buffer` (none when null); PDH writes the
            // items and their names within it.
            let status = unsafe {
                PdhGetFormattedCounterArrayW(
                    self.counter,
                    PDH_FMT_DOUBLE,
                    &mut size,
                    &mut count,
                    buffer,
                )
            };
            match status {
                PDH_MORE_DATA => {
                    let len = (size as usize).div_ceil(size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>());
                    items = vec![PDH_FMT_COUNTERVALUE_ITEM_W::default(); len];
                }
                status if status == ERROR_SUCCESS.0 => {
                    let values: Vec<(String, f64)> = items
                        .iter()
                        .take(count as usize)
                        .filter(|item| {
                            matches!(
                                item.FmtValue.CStatus,
                                PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA
                            )
                        })
                        .filter(|item| !item.szName.is_null())
                        .filter_map(|item| {
                            // SAFETY: PDH set `szName` to a NUL-terminated string in `items`
                            // and, asked for `PDH_FMT_DOUBLE`, filled the union's double.
                            unsafe {
                                let name = item.szName.to_string().ok()?;
                                Some((name, item.FmtValue.Anonymous.doubleValue))
                            }
                        })
                        .collect();
                    return load::busiest_engine(
                        values.iter().map(|(name, value)| (name.as_str(), *value)),
                    );
                }
                _ => return None,
            }
        }
        None
    }
}

/// Whether the wildcard counter expanded to any instance at the last collect: the raw values
/// exist after one collect, unlike the rate, and asking with no buffer wants more room only
/// when there is at least one.
fn has_instances(counter: PDH_HCOUNTER) -> bool {
    let (mut size, mut count) = (0u32, 0u32);
    // SAFETY: a counter of an open, collected query; no buffer, so `size` is 0.
    let status = unsafe { PdhGetRawCounterArrayW(counter, &mut size, &mut count, None) };
    status == PDH_MORE_DATA
}
