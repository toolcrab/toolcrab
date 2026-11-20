//! Machine load, read only and without any permission: CPU ticks and memory pages from mach
//! (`host_statistics`, `host_statistics64`), memory size, pressure and swap from sysctl, and
//! GPU utilisation from the IOKit accelerator's `PerformanceStatistics`.

use std::ffi::{CStr, c_char, c_void};
use std::sync::OnceLock;

use anyhow::{Result, bail};
use objc2_core_foundation::CFString;

use crate::{CpuTicks, MemoryPressure, SystemSample};

type CfTypeRef = *const c_void;

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceMatching(name: *const c_char) -> *mut c_void;
    fn IOServiceGetMatchingServices(
        main_port: u32,
        matching: *mut c_void,
        existing: *mut u32,
    ) -> i32;
    fn IOIteratorNext(iterator: u32) -> u32;
    fn IORegistryEntryCreateCFProperty(
        entry: u32,
        key: CfTypeRef,
        allocator: *const c_void,
        options: u32,
    ) -> CfTypeRef;
    fn IOObjectRelease(object: u32) -> i32;
}

unsafe extern "C" {
    /// Declared here: libc marks its copy deprecated in favour of the mach2 crate.
    fn mach_host_self() -> libc::mach_port_t;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFGetTypeID(object: CfTypeRef) -> usize;
    fn CFDictionaryGetTypeID() -> usize;
    fn CFNumberGetTypeID() -> usize;
    fn CFDictionaryGetValue(dictionary: CfTypeRef, key: CfTypeRef) -> CfTypeRef;
    fn CFNumberGetValue(number: CfTypeRef, kind: isize, value: *mut c_void) -> u8;
    fn CFRelease(object: CfTypeRef);
}

/// `kCFNumberSInt64Type`.
const CF_NUMBER_SINT64: isize = 4;

pub(crate) fn system_sample() -> Result<SystemSample> {
    Ok(SystemSample {
        cpu: cpu_ticks()?,
        memory_used: memory_used()?,
        memory_total: sysctl_value::<u64>(c"hw.memsize").unwrap_or(0),
        memory_pressure: pressure_of(sysctl_value::<i32>(c"kern.memorystatus_vm_pressure_level")),
        swap: sysctl_value::<libc::xsw_usage>(c"vm.swapusage")
            .map(|swap| (swap.xsu_used, swap.xsu_total)),
        gpu_percent: gpu_utilisation(),
    })
}

/// From `kern.memorystatus_vm_pressure_level` (1 normal, 2 warning, 4 critical); `None` for
/// anything else.
fn pressure_of(level: Option<i32>) -> Option<MemoryPressure> {
    match level? {
        1 => Some(MemoryPressure::Normal),
        2 => Some(MemoryPressure::Warning),
        4 => Some(MemoryPressure::Critical),
        _ => None,
    }
}

/// The host port, asked for once (each call of `mach_host_self` adds a port reference).
fn host() -> libc::mach_port_t {
    static HOST: OnceLock<libc::mach_port_t> = OnceLock::new();
    // SAFETY: no arguments; returns the host name port of this task.
    *HOST.get_or_init(|| unsafe { mach_host_self() })
}

fn cpu_ticks() -> Result<CpuTicks> {
    let mut info = libc::host_cpu_load_info {
        cpu_ticks: [0; libc::CPU_STATE_MAX as usize],
    };
    let mut count = (size_of::<libc::host_cpu_load_info>() / size_of::<libc::integer_t>())
        as libc::mach_msg_type_number_t;
    // SAFETY: `info` is a writable buffer of `count` integers, the size this flavour fills.
    let status = unsafe {
        libc::host_statistics(
            host(),
            libc::HOST_CPU_LOAD_INFO,
            (&raw mut info).cast(),
            &mut count,
        )
    };
    if status != 0 {
        bail!("cannot read the CPU load (mach error {status})");
    }
    let ticks = info.cpu_ticks.map(u64::from);
    let idle = ticks[libc::CPU_STATE_IDLE as usize];
    let total: u64 = ticks.iter().sum();
    Ok(CpuTicks {
        busy: total - idle,
        total,
    })
}

/// What Activity Monitor calls "Memory Used": app memory (anonymous pages that cannot be
/// purged), wired memory and the compressor's pages.
fn memory_used() -> Result<u64> {
    // SAFETY: an all-zero vm_statistics64 is a valid value of this plain C struct.
    let mut stats: libc::vm_statistics64 = unsafe { std::mem::zeroed() };
    let mut count = libc::HOST_VM_INFO64_COUNT;
    // SAFETY: `stats` is a writable buffer of `count` integers; the kernel fills at most that.
    let status = unsafe {
        libc::host_statistics64(
            host(),
            libc::HOST_VM_INFO64,
            (&raw mut stats).cast(),
            &mut count,
        )
    };
    if status != 0 {
        bail!("cannot read the memory statistics (mach error {status})");
    }
    // SAFETY: a read of an immutable global set by the kernel at start.
    let page = unsafe { libc::vm_page_size } as u64;
    let app = u64::from(stats.internal_page_count).saturating_sub(u64::from(stats.purgeable_count));
    let pages = app + u64::from(stats.wire_count) + u64::from(stats.compressor_page_count);
    Ok(pages * page)
}

/// A sysctl value of a plain type, or `None` when it is missing or has another size.
pub(crate) fn sysctl_value<T: Copy>(name: &CStr) -> Option<T> {
    let mut value = std::mem::MaybeUninit::<T>::zeroed();
    let mut size = size_of::<T>();
    // SAFETY: `value` is a writable buffer of `size` bytes; no new value is set.
    let status = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            value.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    // SAFETY: the call succeeded and filled exactly `size_of::<T>()` bytes.
    (status == 0 && size == size_of::<T>()).then(|| unsafe { value.assume_init() })
}

/// The busiest accelerator's utilisation from its `PerformanceStatistics` (`None` when no
/// accelerator reports one). Its "In use system memory" is not read: on Apple silicon it did
/// not follow a loaded model's size, so it would mislead.
fn gpu_utilisation() -> Option<f64> {
    let mut iterator = 0u32;
    // SAFETY: a valid C string; the returned dictionary is consumed by the next call.
    let status = unsafe {
        let matching = IOServiceMatching(c"IOAccelerator".as_ptr());
        if matching.is_null() {
            return None;
        }
        IOServiceGetMatchingServices(0, matching, &mut iterator)
    };
    if status != 0 {
        return None;
    }
    let statistics_key = CFString::from_str("PerformanceStatistics");
    let utilisation_key = CFString::from_str("Device Utilization %");
    let key = |string: &CFString| (string as *const CFString).cast::<c_void>();
    let mut utilisation: Option<f64> = None;
    loop {
        // SAFETY: a valid iterator from the call above.
        let service = unsafe { IOIteratorNext(iterator) };
        if service == 0 {
            break;
        }
        // SAFETY: a valid service and key; the property is released below.
        let statistics = unsafe {
            IORegistryEntryCreateCFProperty(service, key(&statistics_key), std::ptr::null(), 0)
        };
        if !statistics.is_null() {
            // SAFETY: `statistics` is a valid CF object owned here.
            let is_dictionary = unsafe { CFGetTypeID(statistics) == CFDictionaryGetTypeID() };
            if is_dictionary && let Some(value) = number(statistics, key(&utilisation_key)) {
                let value = value as f64;
                utilisation = Some(utilisation.map_or(value, |old| old.max(value)));
            }
            // SAFETY: created above with a "Create" call, released once.
            unsafe { CFRelease(statistics) };
        }
        // SAFETY: each service from the iterator is released once.
        unsafe { IOObjectRelease(service) };
    }
    // SAFETY: the iterator is released once.
    unsafe { IOObjectRelease(iterator) };
    utilisation
}

/// The integer under `key` in a CF dictionary, if it is a number.
fn number(dictionary: CfTypeRef, key: CfTypeRef) -> Option<i64> {
    // SAFETY: a valid dictionary and key; the value is borrowed, not owned.
    let value = unsafe { CFDictionaryGetValue(dictionary, key) };
    // SAFETY: `value` is checked for null and for its type before it is read.
    if value.is_null() || unsafe { CFGetTypeID(value) } != unsafe { CFNumberGetTypeID() } {
        return None;
    }
    let mut out: i64 = 0;
    // SAFETY: a CFNumber and a writable i64 for the SInt64 conversion.
    let converted = unsafe { CFNumberGetValue(value, CF_NUMBER_SINT64, (&raw mut out).cast()) };
    (converted != 0).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pressure_levels_and_unknown_values() {
        assert_eq!(pressure_of(Some(1)), Some(MemoryPressure::Normal));
        assert_eq!(pressure_of(Some(2)), Some(MemoryPressure::Warning));
        assert_eq!(pressure_of(Some(4)), Some(MemoryPressure::Critical));
        for unknown in [None, Some(0), Some(3), Some(8), Some(-1)] {
            assert_eq!(pressure_of(unknown), None, "{unknown:?}");
        }
    }

    #[test]
    fn a_sample_has_sane_numbers() {
        let sample = system_sample().unwrap();
        assert!(sample.cpu.total > 0 && sample.cpu.busy <= sample.cpu.total);
        assert!(sample.memory_total > 0);
        assert!(sample.memory_used > 0 && sample.memory_used <= sample.memory_total);
        if let Some((used, total)) = sample.swap {
            assert!(used <= total);
        }
        if let Some(gpu) = sample.gpu_percent {
            assert!((0.0..=100.0).contains(&gpu), "{gpu}");
        }
    }

    #[test]
    fn a_missing_sysctl_is_none() {
        assert_eq!(sysctl_value::<u64>(c"toolcrab.no.such.name"), None);
        assert_eq!(sysctl_value::<u8>(c"hw.memsize"), None, "another size");
    }

    /// Prints one sample, to compare with Activity Monitor by hand:
    /// `cargo test -p toolcrab_platform -- --ignored print_a_sample --nocapture`.
    #[test]
    #[ignore = "prints machine numbers for a manual comparison"]
    fn print_a_sample() {
        println!("{:#?}", system_sample().unwrap());
    }
}
