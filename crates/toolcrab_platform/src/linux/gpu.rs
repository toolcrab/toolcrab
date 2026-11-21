//! The GPU's load: `gpu_busy_percent` of the DRM cards in sysfs (amdgpu and a few other
//! drivers), else NVIDIA's `nvidia-smi`; Intel's drivers publish no such figure. With several
//! GPUs the busiest one counts. The source is found once; the parsers and the choice are plain
//! Rust, tested on every OS.

use std::path::{Path, PathBuf};

pub const DRM: &str = "/sys/class/drm";
pub const NVIDIA_SMI: &str = "nvidia-smi";
/// One line per GPU with its utilisation in percent (or `[N/A]`).
pub const NVIDIA_SMI_ARGS: [&str; 2] = [
    "--query-gpu=utilization.gpu",
    "--format=csv,noheader,nounits",
];

/// Where the load comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GpuSource {
    /// The `gpu_busy_percent` files that read at the probe, by card number.
    Sysfs(Vec<PathBuf>),
    /// The `nvidia-smi` program.
    NvidiaSmi(PathBuf),
}

/// How a source is read: a file's text, and `nvidia-smi`'s output with [`NVIDIA_SMI_ARGS`];
/// `None` when it cannot be read, fails or runs past its time.
pub trait GpuReader {
    fn read(&self, path: &Path) -> Option<String>;
    fn run(&self, program: &Path) -> Option<String>;
}

/// A percentage as a driver writes it, blanks around; any other text and any number outside
/// 0–100 is `None`.
pub fn percent(text: &str) -> Option<f64> {
    let value = text.trim().parse::<f64>().ok()?;
    (0.0..=100.0).contains(&value).then_some(value)
}

/// The busiest GPU in `nvidia-smi`'s output; lines that do not read are skipped.
pub fn busiest_nvidia(output: &str) -> Option<f64> {
    busiest(
        output
            .lines()
            .map(|line| percent(line.split(',').next().unwrap_or_default())),
    )
}

fn busiest(values: impl Iterator<Item = Option<f64>>) -> Option<f64> {
    values.flatten().reduce(f64::max)
}

/// The `gpu_busy_percent` files of the `card<N>` entries among `names` (a listing of `drm`),
/// by card number; connectors such as `card0-HDMI-A-1` are not cards.
pub fn busy_files(drm: &Path, names: impl IntoIterator<Item = String>) -> Vec<PathBuf> {
    let mut cards: Vec<(u64, String)> = names
        .into_iter()
        .filter_map(|name| {
            let digits = name.strip_prefix("card")?;
            if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            Some((digits.parse().ok()?, name))
        })
        .collect();
    cards.sort();
    cards
        .into_iter()
        .map(|(_, name)| drm.join(name).join("device/gpu_busy_percent"))
        .collect()
}

/// The first source that gives a load now: the cards among `busy_files` whose file reads,
/// else `nvidia_smi` (where it was found) when its output does.
pub fn find_source(
    busy_files: Vec<PathBuf>,
    nvidia_smi: Option<PathBuf>,
    reader: &impl GpuReader,
) -> Option<GpuSource> {
    let cards: Vec<PathBuf> = busy_files
        .into_iter()
        .filter(|file| reader.read(file).as_deref().and_then(percent).is_some())
        .collect();
    if !cards.is_empty() {
        return Some(GpuSource::Sysfs(cards));
    }
    let program = nvidia_smi?;
    let output = reader.run(&program)?;
    busiest_nvidia(&output).map(|_| GpuSource::NvidiaSmi(program))
}

/// The busiest GPU of `source` now; `None` when none reads.
pub fn load(source: &GpuSource, reader: &impl GpuReader) -> Option<f64> {
    match source {
        GpuSource::Sysfs(files) => busiest(
            files
                .iter()
                .map(|file| reader.read(file).as_deref().and_then(percent)),
        ),
        GpuSource::NvidiaSmi(program) => reader.run(program).as_deref().and_then(busiest_nvidia),
    }
}

#[cfg(target_os = "linux")]
mod os {
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::sync::OnceLock;
    use std::time::Duration;

    use super::{DRM, GpuReader, GpuSource, NVIDIA_SMI, NVIDIA_SMI_ARGS};

    /// How long one `nvidia-smi` call may take; it runs on the sampler's thread.
    const NVIDIA_SMI_TIMEOUT: Duration = Duration::from_secs(1);

    struct System;

    impl GpuReader for System {
        fn read(&self, path: &Path) -> Option<String> {
            std::fs::read_to_string(path).ok()
        }

        fn run(&self, program: &Path) -> Option<String> {
            let mut command = Command::new(program);
            command
                .args(NVIDIA_SMI_ARGS)
                .env("LC_ALL", "C")
                .stdin(Stdio::null());
            let output = crate::launch::output_within(command, NVIDIA_SMI_TIMEOUT).ok()?;
            output
                .status
                .success()
                .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
        }
    }

    fn source() -> Option<&'static GpuSource> {
        static SOURCE: OnceLock<Option<GpuSource>> = OnceLock::new();
        SOURCE
            .get_or_init(|| {
                let names = std::fs::read_dir(DRM)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter_map(|entry| entry.file_name().into_string().ok());
                super::find_source(
                    super::busy_files(Path::new(DRM), names),
                    crate::linux::programs::find(&[NVIDIA_SMI])
                        .filter(|_| crate::linux::PROBES_START_PROGRAMS),
                    &System,
                )
            })
            .as_ref()
    }

    pub(crate) fn support() -> crate::Support {
        match source() {
            Some(_) => crate::Support::Available,
            None => crate::Support::Absent,
        }
    }

    pub(crate) fn gpu_percent() -> Option<f64> {
        super::load(source()?, &System)
    }
}

#[cfg(target_os = "linux")]
pub(crate) use os::{gpu_percent, support};

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::collections::HashMap;

    use super::*;

    #[test]
    fn a_percentage_reads_from_0_to_100_and_nothing_else() {
        assert_eq!(percent("0\n"), Some(0.0));
        assert_eq!(percent("100\n"), Some(100.0));
        assert_eq!(percent(" 37 "), Some(37.0));
        assert_eq!(percent("12.5"), Some(12.5));
        for text in [
            "101",
            "100.1",
            "-1",
            "-0.5",
            "",
            "\n",
            "busy",
            "[N/A]",
            "[Not Supported]",
            "NaN",
            "inf",
            "1 2",
            "\u{0}\u{ff}",
        ] {
            assert_eq!(percent(text), None, "{text:?}");
        }
    }

    #[test]
    fn nvidia_smi_gives_its_busiest_gpu_and_skips_what_does_not_read() {
        assert_eq!(busiest_nvidia("45\n"), Some(45.0));
        assert_eq!(busiest_nvidia("12\n87\n3\n"), Some(87.0));
        assert_eq!(busiest_nvidia("[N/A]\n20\n"), Some(20.0));
        assert_eq!(
            busiest_nvidia("33, 1024, 8192\n"),
            Some(33.0),
            "only the first column counts"
        );
        assert_eq!(busiest_nvidia("0\r\n100\r\n"), Some(100.0));
        for output in [
            "",
            "\n",
            "[N/A]\n[Not Supported]\n",
            "NVIDIA-SMI has failed\n",
            "250\n",
        ] {
            assert_eq!(busiest_nvidia(output), None, "{output:?}");
        }
    }

    #[test]
    fn cards_are_in_number_order_and_connectors_are_not_cards() {
        let names = [
            "card10",
            "card0-HDMI-A-1",
            "renderD128",
            "card2",
            "card1-eDP-1",
            "version",
            "card",
            "card+3",
            "cardx",
            "card0",
        ];
        let drm = Path::new("/drm");
        assert_eq!(
            busy_files(drm, names.map(String::from)),
            ["card0", "card2", "card10"].map(|card| drm.join(card).join("device/gpu_busy_percent"))
        );
        assert!(busy_files(drm, Vec::new()).is_empty());
    }

    /// Files by path and a fixed `nvidia-smi` answer, counting the runs.
    #[derive(Default)]
    struct Fake {
        files: HashMap<PathBuf, String>,
        nvidia_smi: Option<String>,
        runs: Cell<usize>,
    }

    impl Fake {
        fn file(mut self, path: &str, text: &str) -> Self {
            self.files.insert(PathBuf::from(path), text.into());
            self
        }

        fn nvidia_smi(mut self, output: Option<&str>) -> Self {
            self.nvidia_smi = output.map(String::from);
            self
        }
    }

    impl GpuReader for Fake {
        fn read(&self, path: &Path) -> Option<String> {
            self.files.get(path).cloned()
        }

        fn run(&self, _: &Path) -> Option<String> {
            self.runs.set(self.runs.get() + 1);
            self.nvidia_smi.clone()
        }
    }

    const CARD0: &str = "/drm/card0/device/gpu_busy_percent";
    const CARD1: &str = "/drm/card1/device/gpu_busy_percent";
    const SMI: &str = "/usr/bin/nvidia-smi";

    fn cards() -> Vec<PathBuf> {
        vec![CARD0.into(), CARD1.into()]
    }

    #[test]
    fn readable_cards_are_the_source_and_nvidia_smi_is_not_run() {
        let fake = Fake::default()
            .file(CARD0, "garbage")
            .file(CARD1, "0\n")
            .nvidia_smi(Some("50\n"));
        let source = find_source(cards(), Some(SMI.into()), &fake);
        assert_eq!(source, Some(GpuSource::Sysfs(vec![CARD1.into()])));
        assert_eq!(fake.runs.get(), 0);
        assert_eq!(load(&source.unwrap(), &fake), Some(0.0), "idle is a load");
    }

    #[test]
    fn the_busiest_card_counts_and_one_that_stops_reading_is_skipped() {
        let both = Fake::default().file(CARD0, "20\n").file(CARD1, "70\n");
        let source = find_source(cards(), None, &both).unwrap();
        assert_eq!(source, GpuSource::Sysfs(cards()));
        assert_eq!(load(&source, &both), Some(70.0));
        let one_left = Fake::default().file(CARD0, "20\n").file(CARD1, "[N/A]");
        assert_eq!(load(&source, &one_left), Some(20.0));
        assert_eq!(load(&source, &Fake::default()), None, "none reads now");
    }

    #[test]
    fn without_a_readable_card_nvidia_smi_is_the_source_when_it_answers() {
        let fake = Fake::default()
            .file(CARD0, "-1")
            .file(CARD1, "101")
            .nvidia_smi(Some("5\n95\n"));
        let source = find_source(cards(), Some(SMI.into()), &fake);
        assert_eq!(source, Some(GpuSource::NvidiaSmi(SMI.into())));
        assert_eq!(load(&source.unwrap(), &fake), Some(95.0));
        assert_eq!(fake.runs.get(), 2, "once at the probe, once per sample");
        let failing = Fake::default().nvidia_smi(None);
        assert_eq!(
            load(&GpuSource::NvidiaSmi(SMI.into()), &failing),
            None,
            "a timeout or a failed run"
        );
        assert_eq!(failing.runs.get(), 1);
    }

    #[test]
    fn no_readable_source_is_none() {
        assert_eq!(find_source(Vec::new(), None, &Fake::default()), None);
        let unread = Fake::default().nvidia_smi(Some("[N/A]\n"));
        assert_eq!(
            find_source(cards(), Some(SMI.into()), &unread),
            None,
            "nvidia-smi without a usage figure"
        );
        let timed_out = Fake::default().nvidia_smi(None);
        assert_eq!(find_source(cards(), Some(SMI.into()), &timed_out), None);
        let not_installed = Fake::default().nvidia_smi(Some("50\n"));
        assert_eq!(find_source(cards(), None, &not_installed), None);
        assert_eq!(not_installed.runs.get(), 0, "nothing to run");
        let empty = Fake::default().file(CARD0, "").nvidia_smi(Some(""));
        assert_eq!(find_source(cards(), Some(SMI.into()), &empty), None);
    }
}
