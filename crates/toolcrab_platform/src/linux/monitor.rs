//! Machine load from procfs: CPU ticks from the `cpu` line of `/proc/stat`, memory and swap
//! from `/proc/meminfo`, the GPU's from [`super::gpu`]. The parsers are plain Rust, built and
//! tested on every OS. Linux gives no memory pressure level, so it is absent.

use anyhow::{Context, Result, anyhow, bail};

use crate::{CpuTicks, SystemSample};

pub const STAT: &str = "/proc/stat";
pub const MEMINFO: &str = "/proc/meminfo";

/// The aggregate `cpu` line of `/proc/stat` as ticks: total is user, nice, system, idle,
/// iowait, irq, softirq and steal (guest time is already in user and nice); busy is the total
/// without idle and iowait. Kernels before 2.6 have only the first four columns; the missing
/// ones count as zero.
pub fn cpu_ticks(stat: &str) -> Result<CpuTicks> {
    let line = stat
        .lines()
        .find(|line| line.split_whitespace().next() == Some("cpu"))
        .ok_or_else(|| anyhow!("no `cpu` line in {STAT}"))?;
    let columns = line
        .split_whitespace()
        .skip(1)
        .take(8)
        .map(|column| {
            column
                .parse::<u64>()
                .with_context(|| format!("`{column}` in the `cpu` line of {STAT}"))
        })
        .collect::<Result<Vec<u64>>>()?;
    if columns.len() < 4 {
        bail!(
            "the `cpu` line of {STAT} has {} columns, not 4",
            columns.len()
        );
    }
    let total = columns
        .iter()
        .try_fold(0u64, |sum, ticks| sum.checked_add(*ticks))
        .ok_or_else(|| anyhow!("the `cpu` ticks of {STAT} overflow"))?;
    let idle = columns[3] + columns.get(4).copied().unwrap_or(0);
    Ok(CpuTicks {
        busy: total - idle,
        total,
    })
}

/// Memory and swap from `/proc/meminfo`, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Memory {
    /// `MemTotal` − `MemAvailable` (before 3.14, which lacks it: − `MemFree` − `Buffers` −
    /// `Cached`).
    pub used: u64,
    pub total: u64,
    /// (used, total) from `SwapTotal` and `SwapFree`; `None` when either is missing.
    pub swap: Option<(u64, u64)>,
}

/// Parses `/proc/meminfo`; fails without `MemTotal` or a way to tell the available memory.
pub fn memory(meminfo: &str) -> Result<Memory> {
    let field = |name: &str| -> Option<u64> {
        meminfo.lines().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            (key.trim() == name).then(|| kib_bytes(value))?
        })
    };
    let total = field("MemTotal").ok_or_else(|| anyhow!("no `MemTotal` in {MEMINFO}"))?;
    let available = field("MemAvailable")
        .or_else(|| {
            let free = field("MemFree")?;
            free.checked_add(field("Buffers")?)?
                .checked_add(field("Cached")?)
        })
        .ok_or_else(|| anyhow!("no available memory in {MEMINFO}"))?;
    let swap = field("SwapTotal")
        .zip(field("SwapFree"))
        .map(|(total, free)| (total.saturating_sub(free), total));
    Ok(Memory {
        used: total.saturating_sub(available),
        total,
        swap,
    })
}

/// A meminfo value such as `  16303344 kB` in bytes; `None` for any other shape or an
/// overflow.
fn kib_bytes(value: &str) -> Option<u64> {
    let mut words = value.split_whitespace();
    let number = words.next()?.parse::<u64>().ok()?;
    match (words.next(), words.next()) {
        (Some("kB"), None) => number.checked_mul(1024),
        _ => None,
    }
}

/// A sample from the two files `read` returns by path, without the GPU's load.
pub fn sample_with(read: impl Fn(&str) -> std::io::Result<String>) -> Result<SystemSample> {
    let cpu = cpu_ticks(&read(STAT).with_context(|| format!("cannot read {STAT}"))?)?;
    let memory = memory(&read(MEMINFO).with_context(|| format!("cannot read {MEMINFO}"))?)?;
    Ok(SystemSample {
        cpu,
        memory_used: memory.used,
        memory_total: memory.total,
        memory_pressure: None,
        swap: memory.swap,
        gpu_percent: None,
    })
}

/// Available when both files can be read and parsed.
pub fn support_with(read: impl Fn(&str) -> std::io::Result<String>) -> crate::Support {
    match sample_with(read) {
        Ok(_) => crate::Support::Available,
        Err(_) => crate::Support::Absent,
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn system_sample() -> Result<SystemSample> {
    let sample = sample_with(|path| std::fs::read_to_string(path))?;
    Ok(SystemSample {
        gpu_percent: super::gpu::gpu_percent(),
        ..sample
    })
}

#[cfg(target_os = "linux")]
pub(crate) fn support() -> crate::Support {
    support_with(|path| std::fs::read_to_string(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 6.x kernel: ten columns, per-core lines, then the other counters.
    const STAT_6: &str = "\
cpu  4705 356 584 3699176 23060 0 277 12 34 5
cpu0 1393 280 141 924519 5612 0 32 3 9 1
cpu1 1205 13 158 924960 5786 0 167 3 9 2
intr 1462898 0 0 0
ctxt 2735765
btime 1700000000
processes 32543
";
    /// 2.6.0–2.6.10: seven columns, no steal.
    const STAT_2_6: &str = "cpu  100 20 30 800 40 5 5\ncpu0 100 20 30 800 40 5 5\n";
    /// 2.4: four columns.
    const STAT_2_4: &str = "cpu  100 20 30 850\ncpu0 100 20 30 850\npage 1 2\n";

    #[test]
    fn the_cpu_line_of_each_kernel_shape_gives_its_ticks() {
        // user..steal = 4705+356+584+3699176+23060+0+277+12; guest columns are left out.
        let total = 4705 + 356 + 584 + 3_699_176 + 23_060 + 277 + 12;
        assert_eq!(
            cpu_ticks(STAT_6).unwrap(),
            CpuTicks {
                busy: total - 3_699_176 - 23_060,
                total
            }
        );
        assert_eq!(
            cpu_ticks(STAT_2_6).unwrap(),
            CpuTicks {
                busy: 160,
                total: 1000
            }
        );
        assert_eq!(
            cpu_ticks(STAT_2_4).unwrap(),
            CpuTicks {
                busy: 150,
                total: 1000
            },
            "no iowait column: all of the rest is busy"
        );
    }

    #[test]
    fn only_the_aggregate_line_counts_wherever_it_stands() {
        let cores_first = "cpu0 1 1 1 1\ncpu1 2 2 2 2\ncpu 7 0 0 3 0\n";
        assert_eq!(
            cpu_ticks(cores_first).unwrap(),
            CpuTicks { busy: 7, total: 10 }
        );
        assert!(
            cpu_ticks("cpu0 1 2 3 4\ncpu1 1 2 3 4\n").is_err(),
            "cores only"
        );
        // A hot-plugged core changes only the per-core lines.
        let more_cores = format!("{STAT_6}cpu2 1 1 1 1 1 0 0 0 0 0\n");
        assert_eq!(cpu_ticks(&more_cores).unwrap(), cpu_ticks(STAT_6).unwrap());
    }

    #[test]
    fn an_idle_or_a_fully_busy_machine_is_at_the_ends() {
        assert_eq!(
            cpu_ticks("cpu 0 0 0 500 0 0 0 0\n").unwrap(),
            CpuTicks {
                busy: 0,
                total: 500
            }
        );
        assert_eq!(
            cpu_ticks("cpu 500 0 0 0 0 0 0 0\n").unwrap(),
            CpuTicks {
                busy: 500,
                total: 500
            }
        );
        assert_eq!(cpu_ticks("cpu 0 0 0 0\n").unwrap(), CpuTicks::default());
    }

    #[test]
    fn ticks_near_the_u64_limit_parse_and_an_overflowing_sum_fails() {
        let max = u64::MAX;
        assert_eq!(
            cpu_ticks(&format!("cpu {} 0 0 1 0\n", max - 1)).unwrap(),
            CpuTicks {
                busy: max - 1,
                total: max
            }
        );
        assert!(cpu_ticks(&format!("cpu {max} 0 0 1\n")).is_err());
        assert!(
            cpu_ticks("cpu 18446744073709551616 0 0 1\n").is_err(),
            "u64::MAX + 1"
        );
    }

    #[test]
    fn a_broken_stat_fails_without_a_panic() {
        assert!(cpu_ticks("").is_err());
        assert!(cpu_ticks("cpu\n").is_err());
        assert!(cpu_ticks("cpu 1 2 3\n").is_err(), "three columns");
        assert!(cpu_ticks("cpu 1 2 x 4\n").is_err());
        assert!(cpu_ticks("cpu -1 2 3 4\n").is_err());
        assert!(cpu_ticks("cpux 1 2 3 4\n").is_err(), "not the `cpu` token");
        assert!(cpu_ticks("\u{0}\u{ff}garbage\n").is_err());
    }

    /// A 6.x meminfo, cut short.
    const MEMINFO_6: &str = "\
MemTotal:       16303344 kB
MemFree:         1022412 kB
MemAvailable:    9876544 kB
Buffers:          402048 kB
Cached:          8102304 kB
SwapCached:            0 kB
SwapTotal:       4194300 kB
SwapFree:        4094300 kB
HugePages_Total:       0
Hugepagesize:       2048 kB
";

    #[test]
    fn used_memory_is_the_total_without_the_available() {
        assert_eq!(
            memory(MEMINFO_6).unwrap(),
            Memory {
                used: (16_303_344 - 9_876_544) * 1024,
                total: 16_303_344 * 1024,
                swap: Some((100_000 * 1024, 4_194_300 * 1024)),
            }
        );
    }

    #[test]
    fn an_old_kernel_without_mem_available_counts_free_buffers_and_cache() {
        let old = "MemTotal: 1000 kB\nMemFree: 100 kB\nBuffers: 50 kB\nCached: 250 kB\n";
        assert_eq!(
            memory(old).unwrap(),
            Memory {
                used: 600 * 1024,
                total: 1000 * 1024,
                swap: None,
            }
        );
        assert!(
            memory("MemTotal: 1000 kB\nMemFree: 100 kB\nCached: 250 kB\n").is_err(),
            "no Buffers"
        );
    }

    #[test]
    fn swap_is_absent_unless_both_lines_are_there() {
        let base = "MemTotal: 10 kB\nMemAvailable: 5 kB\n";
        assert_eq!(memory(base).unwrap().swap, None);
        assert_eq!(
            memory(&format!("{base}SwapTotal: 8 kB\n")).unwrap().swap,
            None
        );
        assert_eq!(
            memory(&format!("{base}SwapTotal: 0 kB\nSwapFree: 0 kB\n"))
                .unwrap()
                .swap,
            Some((0, 0)),
            "no swap configured"
        );
        assert_eq!(
            memory(&format!("{base}SwapTotal: 8 kB\nSwapFree: 9 kB\n"))
                .unwrap()
                .swap,
            Some((0, 8 * 1024)),
            "more free than total is none used"
        );
    }

    #[test]
    fn the_ends_and_the_limits_of_memory() {
        assert_eq!(
            memory("MemTotal: 10 kB\nMemAvailable: 10 kB\n")
                .unwrap()
                .used,
            0
        );
        assert_eq!(
            memory("MemTotal: 10 kB\nMemAvailable: 0 kB\n")
                .unwrap()
                .used,
            10 * 1024
        );
        assert_eq!(
            memory("MemTotal: 10 kB\nMemAvailable: 20 kB\n")
                .unwrap()
                .used,
            0,
            "more available than total is none used"
        );
        let largest = u64::MAX / 1024;
        assert_eq!(
            memory(&format!("MemTotal: {largest} kB\nMemAvailable: 0 kB\n"))
                .unwrap()
                .total,
            largest * 1024
        );
        assert!(
            memory(&format!(
                "MemTotal: {} kB\nMemAvailable: 0 kB\n",
                largest + 1
            ))
            .is_err(),
            "bytes beyond u64"
        );
    }

    #[test]
    fn a_broken_meminfo_fails_without_a_panic() {
        assert!(memory("").is_err());
        assert!(memory("MemAvailable: 5 kB\n").is_err(), "no MemTotal");
        assert!(memory("MemTotal: 10 kB\n").is_err(), "nothing available");
        assert!(memory("MemTotal: ten kB\nMemAvailable: 5 kB\n").is_err());
        assert!(
            memory("MemTotal: 10 MB\nMemAvailable: 5 kB\n").is_err(),
            "unit"
        );
        assert!(
            memory("MemTotal: 10\nMemAvailable: 5 kB\n").is_err(),
            "no unit"
        );
        assert!(
            memory("MemTotal 10 kB\nMemAvailable: 5 kB\n").is_err(),
            "no colon"
        );
        assert!(memory("\u{0}:\u{ff}\n::\n").is_err());
    }

    fn files(
        stat: &'static str,
        meminfo: &'static str,
    ) -> impl Fn(&str) -> std::io::Result<String> {
        move |path| match path {
            STAT => Ok(stat.to_string()),
            MEMINFO => Ok(meminfo.to_string()),
            _ => Err(std::io::ErrorKind::NotFound.into()),
        }
    }

    #[test]
    fn a_sample_fills_cpu_memory_and_swap_and_leaves_pressure_and_gpu_absent() {
        let sample = sample_with(files(STAT_2_6, MEMINFO_6)).unwrap();
        assert_eq!(
            sample,
            SystemSample {
                cpu: CpuTicks {
                    busy: 160,
                    total: 1000
                },
                memory_used: (16_303_344 - 9_876_544) * 1024,
                memory_total: 16_303_344 * 1024,
                memory_pressure: None,
                swap: Some((100_000 * 1024, 4_194_300 * 1024)),
                gpu_percent: None,
            }
        );
        assert_eq!(
            support_with(files(STAT_2_6, MEMINFO_6)),
            crate::Support::Available
        );
    }

    #[test]
    fn a_missing_or_broken_file_fails_the_sample_and_the_probe() {
        let missing = |_: &str| -> std::io::Result<String> {
            Err(std::io::ErrorKind::PermissionDenied.into())
        };
        assert!(sample_with(missing).is_err());
        assert_eq!(support_with(missing), crate::Support::Absent);
        assert_eq!(support_with(files("", MEMINFO_6)), crate::Support::Absent);
        assert_eq!(
            support_with(files(STAT_6, "garbage")),
            crate::Support::Absent
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn this_machine_gives_a_sample() {
        let sample = system_sample().unwrap();
        assert!(sample.cpu.busy <= sample.cpu.total);
        assert!(sample.memory_used <= sample.memory_total && sample.memory_total > 0);
        assert_eq!(support(), crate::Support::Available);
    }
}
