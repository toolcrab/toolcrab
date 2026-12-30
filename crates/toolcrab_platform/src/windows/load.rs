//! The plain parts of the Windows machine load: CPU ticks from `GetSystemTimes`' three times,
//! the memory in use from `GlobalMemoryStatusEx`, and the GPU's load from the instances of
//! the PDH counter [`GPU_ENGINE_COUNTER`]. Plain Rust, so it builds and is tested on every OS;
//! the Win32 calls are made elsewhere.

use std::collections::HashMap;

use crate::CpuTicks;

/// Every GPU engine's utilisation, one instance per process and engine.
pub const GPU_ENGINE_COUNTER: &str = r"\GPU Engine(*)\Utilization Percentage";

/// A `FILETIME`'s two halves as one count of 100 ns.
pub fn filetime(low: u32, high: u32) -> u64 {
    (u64::from(high) << 32) | u64::from(low)
}

/// The CPU ticks (100 ns) from `GetSystemTimes`: the kernel time includes the idle time, so
/// the total is kernel + user and busy is the total without idle. An idle time above the
/// kernel time counts as the kernel time, and a sum beyond `u64` stops at `u64::MAX`.
pub fn cpu_ticks(idle: u64, kernel: u64, user: u64) -> CpuTicks {
    let total = kernel.saturating_add(user);
    CpuTicks {
        busy: total - idle.min(kernel),
        total,
    }
}

/// The bytes in use: the physical memory without the available, as on Linux; more available
/// than total is none in use.
pub fn memory_used(total: u64, available: u64) -> u64 {
    total.saturating_sub(available)
}

/// The adapter (its LUID's two halves) and the engine type of a GPU engine instance such as
/// `pid_1234_luid_0x00000000_0x0000D1B8_phys_0_eng_3_engtype_3D`; `None` for any other shape.
/// The engine type may be empty: some drivers name none.
pub fn engine_of(instance: &str) -> Option<(&str, &str, &str)> {
    let (pid, rest) = instance.strip_prefix("pid_")?.split_once("_luid_")?;
    let (high, rest) = rest.split_once('_')?;
    let (low, rest) = rest.split_once('_')?;
    let (phys, rest) = rest.strip_prefix("phys_")?.split_once('_')?;
    let (eng, kind) = rest.strip_prefix("eng_")?.split_once('_')?;
    let kind = kind.strip_prefix("engtype_")?;
    let decimal = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    let hex = |text: &str| {
        text.strip_prefix("0x")
            .or_else(|| text.strip_prefix("0X"))
            .is_some_and(|digits| {
                !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
    };
    (decimal(pid) && decimal(phys) && decimal(eng) && hex(high) && hex(low))
        .then_some((high, low, kind))
}

/// The GPU's load from the counter's instances (name, percent): each engine type of each
/// adapter sums its processes, and the busiest sum counts, kept within 0–100. Instances whose
/// name does not read and values below 0 or not finite are skipped; `None` when none is left.
pub fn busiest_engine<'a>(instances: impl IntoIterator<Item = (&'a str, f64)>) -> Option<f64> {
    let mut sums: HashMap<(&str, &str, &str), f64> = HashMap::new();
    for (name, value) in instances {
        if let Some(engine) = engine_of(name)
            && value.is_finite()
            && value >= 0.0
        {
            *sums.entry(engine).or_default() += value;
        }
    }
    sums.into_values()
        .reduce(f64::max)
        .map(|busiest| busiest.min(100.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_filetime_joins_its_halves() {
        assert_eq!(filetime(0, 0), 0);
        assert_eq!(filetime(1, 0), 1);
        assert_eq!(filetime(0, 1), 1 << 32);
        assert_eq!(filetime(u32::MAX, 0), u64::from(u32::MAX));
        assert_eq!(filetime(u32::MAX, u32::MAX), u64::MAX);
        assert_eq!(filetime(0x89AB_CDEF, 0x0123_4567), 0x0123_4567_89AB_CDEF);
    }

    #[test]
    fn the_kernel_time_holds_the_idle_time() {
        assert_eq!(
            cpu_ticks(600, 800, 200),
            CpuTicks {
                busy: 400,
                total: 1000
            }
        );
        assert_eq!(cpu_ticks(0, 0, 0), CpuTicks::default());
        assert_eq!(
            cpu_ticks(800, 800, 0),
            CpuTicks {
                busy: 0,
                total: 800
            },
            "all idle"
        );
        assert_eq!(
            cpu_ticks(0, 300, 700),
            CpuTicks {
                busy: 1000,
                total: 1000
            },
            "never idle"
        );
        assert_eq!(
            cpu_ticks(0, 0, 500),
            CpuTicks {
                busy: 500,
                total: 500
            },
            "user time only"
        );
    }

    #[test]
    fn more_idle_than_kernel_time_is_all_of_the_kernel_time() {
        assert_eq!(
            cpu_ticks(900, 800, 200),
            CpuTicks {
                busy: 200,
                total: 1000
            }
        );
        assert_eq!(
            cpu_ticks(u64::MAX, 0, 0),
            CpuTicks::default(),
            "nothing but a broken idle time"
        );
    }

    #[test]
    fn huge_times_stop_at_the_u64_limit_and_busy_never_passes_total() {
        let max = u64::MAX;
        assert_eq!(
            cpu_ticks(0, max - 1, 1),
            CpuTicks {
                busy: max,
                total: max
            }
        );
        let wrapped = cpu_ticks(10, max, max);
        assert_eq!(
            wrapped.total, max,
            "a sum beyond u64 does not wrap to a small one"
        );
        assert_eq!(wrapped.busy, max - 10);
        let largest = cpu_ticks(max, max, max);
        assert_eq!(
            largest,
            CpuTicks {
                busy: 0,
                total: max
            }
        );
    }

    #[test]
    fn memory_in_use_is_the_total_without_the_available() {
        assert_eq!(memory_used(16 << 30, 6 << 30), 10 << 30);
        assert_eq!(memory_used(1000, 1000), 0, "all available");
        assert_eq!(memory_used(1000, 0), 1000, "none available");
        assert_eq!(memory_used(1000, 2000), 0, "more available than total");
        assert_eq!(memory_used(0, 0), 0);
        assert_eq!(memory_used(u64::MAX, 0), u64::MAX);
        assert_eq!(memory_used(u64::MAX, u64::MAX), 0);
    }

    const RENDER: &str = "pid_1234_luid_0x00000000_0x0000D1B8_phys_0_eng_0_engtype_3D";

    #[test]
    fn a_well_formed_instance_names_its_adapter_and_engine_type() {
        assert_eq!(engine_of(RENDER), Some(("0x00000000", "0x0000D1B8", "3D")));
        assert_eq!(
            engine_of("pid_4_luid_0X1_0xabcdef_phys_12_eng_31_engtype_VideoDecode"),
            Some(("0X1", "0xabcdef", "VideoDecode"))
        );
        assert_eq!(
            engine_of("pid_0_luid_0x0_0x0_phys_0_eng_7_engtype_"),
            Some(("0x0", "0x0", "")),
            "a driver that names no engine type"
        );
        assert_eq!(
            engine_of("pid_8_luid_0x0_0x1_phys_0_eng_2_engtype_Compute_1"),
            Some(("0x0", "0x1", "Compute_1")),
            "the type is all that follows `engtype_`"
        );
    }

    #[test]
    fn a_malformed_instance_reads_as_none() {
        for name in [
            "",
            "_Total",
            "pid_1234",
            "pid__luid_0x0_0x1_phys_0_eng_0_engtype_3D",
            "pid_12a_luid_0x0_0x1_phys_0_eng_0_engtype_3D",
            "pid_1_luid_00_0x1_phys_0_eng_0_engtype_3D",
            "pid_1_luid_0x_0x1_phys_0_eng_0_engtype_3D",
            "pid_1_luid_0x0_0xG1_phys_0_eng_0_engtype_3D",
            "pid_1_luid_0x0_phys_0_eng_0_engtype_3D",
            "pid_1_luid_0x0_0x1_phys__eng_0_engtype_3D",
            "pid_1_luid_0x0_0x1_phys_0_eng_x_engtype_3D",
            "pid_1_luid_0x0_0x1_phys_0_eng_0_3D",
            "pid_1_luid_0x0_0x1_phys_0_eng_0",
            "luid_0x0_0x1_phys_0_eng_0_engtype_3D",
            " pid_1_luid_0x0_0x1_phys_0_eng_0_engtype_3D",
            "pid_-1_luid_0x0_0x1_phys_0_eng_0_engtype_3D",
            "\u{0}\u{ff}garbage",
        ] {
            assert_eq!(engine_of(name), None, "{name:?}");
        }
    }

    fn instance(pid: u32, luid_low: &str, engine: u32, kind: &str) -> String {
        format!("pid_{pid}_luid_0x00000000_{luid_low}_phys_0_eng_{engine}_engtype_{kind}")
    }

    fn busiest(instances: &[(String, f64)]) -> Option<f64> {
        busiest_engine(
            instances
                .iter()
                .map(|(name, value)| (name.as_str(), *value)),
        )
    }

    #[test]
    fn the_processes_of_one_engine_type_add_up() {
        let instances = [
            (instance(10, "0xD1B8", 0, "3D"), 20.0),
            (instance(11, "0xD1B8", 0, "3D"), 15.5),
            (instance(12, "0xD1B8", 1, "3D"), 4.5),
        ];
        assert_eq!(busiest(&instances), Some(40.0));
    }

    #[test]
    fn the_busiest_engine_type_counts_not_their_sum() {
        let instances = [
            (instance(10, "0xD1B8", 0, "3D"), 30.0),
            (instance(10, "0xD1B8", 4, "Copy"), 50.0),
            (instance(11, "0xD1B8", 5, "VideoDecode"), 10.0),
            (instance(11, "0xD1B8", 0, "3D"), 5.0),
        ];
        assert_eq!(busiest(&instances), Some(50.0));
    }

    #[test]
    fn each_adapter_sums_apart_and_the_busiest_counts() {
        let instances = [
            (instance(10, "0xD1B8", 0, "3D"), 40.0),
            (instance(11, "0xE2C9", 0, "3D"), 35.0),
            (instance(12, "0xE2C9", 0, "3D"), 30.0),
        ];
        assert_eq!(
            busiest(&instances),
            Some(65.0),
            "the same type on two adapters is not one sum"
        );
    }

    #[test]
    fn the_load_stays_within_0_and_100() {
        assert_eq!(
            busiest(&[
                (instance(1, "0x1", 0, "3D"), 70.0),
                (instance(2, "0x1", 0, "3D"), 60.0)
            ]),
            Some(100.0),
            "a sum above 100"
        );
        assert_eq!(
            busiest(&[(instance(1, "0x1", 0, "3D"), 250.0)]),
            Some(100.0),
            "one value above 100"
        );
        assert_eq!(
            busiest(&[(instance(1, "0x1", 0, "3D"), 100.0)]),
            Some(100.0)
        );
        assert_eq!(busiest(&[(instance(1, "0x1", 0, "3D"), 0.0)]), Some(0.0));
        assert_eq!(
            busiest(&[
                (instance(1, "0x1", 0, "3D"), 0.0),
                (instance(2, "0x1", 0, "Copy"), 0.0)
            ]),
            Some(0.0),
            "an idle GPU reads as 0, not as none"
        );
    }

    #[test]
    fn broken_values_and_names_are_skipped() {
        let instances = [
            (instance(1, "0x1", 0, "3D"), f64::NAN),
            (instance(2, "0x1", 0, "3D"), -5.0),
            (instance(3, "0x1", 0, "3D"), f64::INFINITY),
            (instance(4, "0x1", 0, "3D"), f64::NEG_INFINITY),
            ("_Total".to_string(), 90.0),
            (instance(5, "0x1", 0, "3D"), 12.0),
        ];
        assert_eq!(busiest(&instances), Some(12.0));
        assert_eq!(
            busiest(&[(instance(1, "0x1", 0, "3D"), -0.0)]),
            Some(0.0),
            "negative zero is zero"
        );
    }

    #[test]
    fn nothing_left_reads_as_none() {
        assert_eq!(busiest(&[]), None);
        assert_eq!(
            busiest(&[
                ("garbage".to_string(), 50.0),
                (instance(1, "0x1", 0, "3D"), f64::NAN),
                (instance(2, "0x1", 0, "3D"), -1.0),
            ]),
            None
        );
    }
}
