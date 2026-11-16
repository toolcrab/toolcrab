//! One reading of the machine's load as the UI and the commands see it, and the pure helpers
//! that turn the platform's raw numbers into it.

use serde::Serialize;
use toolcrab_platform::CpuTicks;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Pressure {
    #[default]
    Normal,
    Warning,
    Critical,
}

impl Pressure {
    /// From `kern.memorystatus_vm_pressure_level` (1, 2, 4); anything else counts as normal.
    pub fn from_level(level: Option<i32>) -> Pressure {
        match level {
            Some(2) => Pressure::Warning,
            Some(4) => Pressure::Critical,
            _ => Pressure::Normal,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Runner {
    #[serde(rename = "ollama")]
    Ollama,
    #[serde(rename = "lmstudio")]
    LmStudio,
}

impl Runner {
    pub fn label(self) -> &'static str {
        match self {
            Runner::Ollama => "Ollama",
            Runner::LmStudio => "LM Studio",
        }
    }
}

/// A model a local runner has loaded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Model {
    pub runner: Runner,
    pub name: String,
    pub size_bytes: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Snapshot {
    pub cpu_percent: f64,
    pub gpu_percent: Option<f64>,
    pub memory_used: u64,
    pub memory_total: u64,
    pub pressure: Pressure,
    pub swap_used: u64,
    pub swap_total: u64,
    pub models: Vec<Model>,
}

impl Snapshot {
    /// Memory used as a share of the total, in percent.
    pub fn memory_percent(&self) -> f64 {
        share(self.memory_used, self.memory_total)
    }
}

/// `part` of `whole` in percent (0 for an empty whole).
pub fn share(part: u64, whole: u64) -> f64 {
    if whole == 0 {
        return 0.0;
    }
    clamp_percent(part as f64 / whole as f64 * 100.0)
}

/// Kept within 0–100; NaN counts as 0.
pub fn clamp_percent(value: f64) -> f64 {
    if value.is_nan() {
        0.0
    } else {
        value.clamp(0.0, 100.0)
    }
}

/// CPU load between two readings, in percent of all cores.
pub fn cpu_percent(before: CpuTicks, now: CpuTicks) -> f64 {
    let total = now.total.saturating_sub(before.total);
    let busy = now.busy.saturating_sub(before.busy);
    if total == 0 {
        return 0.0;
    }
    clamp_percent(busy as f64 / total as f64 * 100.0)
}

/// `1.5 GB`, `512 MB`, `0 B`: binary units with the short names Activity Monitor uses, one
/// decimal from GB on.
pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    // A value that rounds up to 1024 moves to the next unit ("1024.0 MB" reads badly).
    let decimals = if unit >= 3 { 1 } else { 0 };
    let scale = 10f64.powi(decimals);
    if (value * scale).round() / scale >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    let decimals = if unit >= 3 { 1 } else { 0 };
    format!(
        "{value:.decimals$} {}",
        UNITS[unit],
        decimals = decimals as usize
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1024 * 1024 * 1024;

    #[test]
    fn pressure_levels_and_unknown_values() {
        assert_eq!(Pressure::from_level(Some(1)), Pressure::Normal);
        assert_eq!(Pressure::from_level(Some(2)), Pressure::Warning);
        assert_eq!(Pressure::from_level(Some(4)), Pressure::Critical);
        for unknown in [None, Some(0), Some(3), Some(8), Some(-1)] {
            assert_eq!(
                Pressure::from_level(unknown),
                Pressure::Normal,
                "{unknown:?}"
            );
        }
    }

    #[test]
    fn percents_are_clamped_and_nan_is_zero() {
        assert_eq!(clamp_percent(-0.1), 0.0);
        assert_eq!(clamp_percent(0.0), 0.0);
        assert_eq!(clamp_percent(37.5), 37.5);
        assert_eq!(clamp_percent(100.0), 100.0);
        assert_eq!(clamp_percent(100.1), 100.0);
        assert_eq!(clamp_percent(f64::NAN), 0.0);
        assert_eq!(clamp_percent(f64::INFINITY), 100.0);
        assert_eq!(share(1, 0), 0.0, "an empty whole");
        assert_eq!(share(5, 10), 50.0);
        assert_eq!(share(20, 10), 100.0);
    }

    #[test]
    fn cpu_load_comes_from_the_difference_of_two_readings() {
        let at = |busy, total| CpuTicks { busy, total };
        assert_eq!(cpu_percent(at(10, 100), at(35, 200)), 25.0);
        assert_eq!(cpu_percent(at(10, 100), at(10, 100)), 0.0, "no time passed");
        assert_eq!(cpu_percent(at(0, 0), at(100, 100)), 100.0);
        assert_eq!(
            cpu_percent(at(50, 200), at(10, 100)),
            0.0,
            "counters went back"
        );
    }

    #[test]
    fn bytes_at_the_unit_edges() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1023), "1023 B");
        assert_eq!(format_bytes(1024), "1 KB");
        assert_eq!(
            format_bytes(1024 * 1024 - 1),
            "1 MB",
            "rounds up into the next unit"
        );
        assert_eq!(format_bytes(512 * 1024 * 1024), "512 MB");
        assert_eq!(format_bytes(GIB), "1.0 GB");
        assert_eq!(format_bytes(GIB + GIB / 2), "1.5 GB");
        assert_eq!(format_bytes(GIB * 1024 - 1), "1.0 TB");
        assert_eq!(format_bytes(128 * GIB), "128.0 GB");
        assert_eq!(
            format_bytes(u64::MAX),
            "16777216.0 TB",
            "huge sizes stay in TB"
        );
    }

    #[test]
    fn memory_share_of_a_snapshot() {
        let snapshot = Snapshot {
            memory_used: 3 * GIB,
            memory_total: 4 * GIB,
            ..Snapshot::default()
        };
        assert_eq!(snapshot.memory_percent(), 75.0);
        assert_eq!(Snapshot::default().memory_percent(), 0.0);
    }
}
