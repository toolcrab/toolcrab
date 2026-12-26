//! A diagnostic capture of a volume tap, off by default, to measure crackle instead of guessing
//! it. `TOOLCRAB_TAP_DUMP=<existing directory>` makes each new volume tap keep its last 576 000
//! frames (12 s at 48 kHz) of raw input and played output (channel 0) and its last IO cycles
//! in rings, written to that directory every 15 s and when the tap closes.
//! `TOOLCRAB_TAP_DRIFT=on|off` overrides whether a tap's aggregate device uses drift
//! compensation (on by default). Both are read once per tap as it starts.

use std::ffi::OsStr;
use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering, fence};
use std::sync::{Arc, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::audio::TapMeter;

pub(super) const DUMP_VAR: &str = "TOOLCRAB_TAP_DUMP";
pub(super) const DRIFT_VAR: &str = "TOOLCRAB_TAP_DRIFT";
/// Samples per ring: 12 s at 48 kHz.
const RING: usize = 12 * 48_000;
/// IO cycles kept.
const CYCLES: usize = 4096;
/// Samples a snapshot leaves out at its oldest end beyond those the IO thread overwrote while
/// it was read: room for a push still running (an IO buffer of up to this many frames).
const MARGIN: u64 = 8192;
/// How often the helper thread writes a snapshot.
const EVERY: Duration = Duration::from_secs(15);
/// Snapshots kept per label.
const KEEP: usize = 6;

/// The capture directory `TOOLCRAB_TAP_DUMP` names (`value`), when it is an existing directory.
pub(super) fn dump_dir(value: Option<&OsStr>) -> Option<PathBuf> {
    let path = PathBuf::from(value.filter(|value| !value.is_empty())?);
    path.is_dir().then_some(path)
}

/// The drift compensation `TOOLCRAB_TAP_DRIFT` (`value`) forces: `on`, `off`, else none.
pub(super) fn drift_override(value: Option<&str>) -> Option<bool> {
    match value? {
        "on" => Some(true),
        "off" => Some(false),
        _ => None,
    }
}

/// The latest f32 samples written, as bits, as many as it has slots; written by one thread,
/// read by any.
pub(super) struct Ring {
    slots: Box<[AtomicU32]>,
    written: AtomicU64,
}

impl Ring {
    fn new(len: usize) -> Self {
        Self {
            slots: (0..len.max(1)).map(|_| AtomicU32::new(0)).collect(),
            written: AtomicU64::new(0),
        }
    }

    /// Appends `count` samples, `sample(i)` for i in 0..count. No allocation, no lock.
    pub(super) fn push(&self, count: usize, sample: impl Fn(usize) -> f32) {
        let start = self.written.load(Ordering::Relaxed);
        let len = self.slots.len() as u64;
        for index in 0..count {
            let slot = ((start + index as u64) % len) as usize;
            self.slots[slot].store(sample(index).to_bits(), Ordering::Relaxed);
        }
        self.written.store(start + count as u64, Ordering::Release);
    }

    pub(super) fn written(&self) -> u64 {
        self.written.load(Ordering::Acquire)
    }

    /// The kept samples up to the position `end` (a `written` read earlier), oldest first,
    /// without those the writer may have overwritten while they were read: those it pushed
    /// since (`written` read again after) and `margin` more for a push still running.
    pub(super) fn snapshot(&self, end: u64, margin: u64) -> Vec<f32> {
        let len = self.slots.len() as u64;
        let start = end - end.min(len);
        let mut samples: Vec<f32> = (start..end)
            .map(|position| {
                f32::from_bits(self.slots[(position % len) as usize].load(Ordering::Relaxed))
            })
            .collect();
        fence(Ordering::Acquire);
        let safe = (self.written() + margin).saturating_sub(len);
        let unsafe_count = safe.saturating_sub(start).min(samples.len() as u64);
        samples.drain(..unsafe_count as usize);
        samples
    }
}

/// One IO cycle as the audio server stamped it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Cycle {
    pub input_time: f64,
    pub output_time: f64,
    pub host_time: u64,
}

#[cfg(test)]
impl Cycle {
    /// Times not known.
    pub(super) const UNKNOWN: Cycle = Cycle {
        input_time: f64::NAN,
        output_time: f64::NAN,
        host_time: 0,
    };
}

/// The fields of one cycle record: input and output sample time (f64 bits), input host time,
/// input frames, output frames.
type Record = [AtomicU64; 5];

/// The capture of one volume tap: the rings the IO block fills and what the snapshot files
/// tell about the tap.
pub(super) struct TapDump {
    dir: PathBuf,
    label: String,
    /// Set once as the tap starts: sample rate, kind, drift and buffer lines for the info file.
    facts: String,
    meter: Arc<TapMeter>,
    /// The tap's raw input, channel 0, before the equalizer.
    pub(super) input: Ring,
    /// What the IO block wrote to the device's channel 0.
    pub(super) output: Ring,
    cycles: Box<[Record]>,
    cycles_written: AtomicU64,
}

impl TapDump {
    /// A capture writing to `dir`; `facts`: lines for the info file.
    pub(super) fn new(dir: PathBuf, label: &str, facts: String, meter: Arc<TapMeter>) -> Self {
        Self::with_sizes(dir, label, facts, meter, RING, CYCLES)
    }

    fn with_sizes(
        dir: PathBuf,
        label: &str,
        facts: String,
        meter: Arc<TapMeter>,
        ring: usize,
        cycles: usize,
    ) -> Self {
        Self {
            dir,
            label: label.to_string(),
            facts,
            meter,
            input: Ring::new(ring),
            output: Ring::new(ring),
            cycles: (0..cycles.max(1))
                .map(|_| std::array::from_fn(|_| AtomicU64::new(0)))
                .collect(),
            cycles_written: AtomicU64::new(0),
        }
    }

    /// Notes one IO cycle (called on the audio thread; no allocation, no lock).
    pub(super) fn note_cycle(&self, cycle: Cycle, input_frames: usize, output_frames: usize) {
        let written = self.cycles_written.load(Ordering::Relaxed);
        let record = &self.cycles[(written % self.cycles.len() as u64) as usize];
        let values = [
            cycle.input_time.to_bits(),
            cycle.output_time.to_bits(),
            cycle.host_time,
            input_frames as u64,
            output_frames as u64,
        ];
        for (slot, value) in record.iter().zip(values) {
            slot.store(value, Ordering::Relaxed);
        }
        self.cycles_written.store(written + 1, Ordering::Release);
    }

    /// Starts the thread that writes a snapshot every `EVERY` while the capture lives.
    pub(super) fn spawn_writer(dump: &Arc<Self>) {
        let weak: Weak<Self> = Arc::downgrade(dump);
        let spawned = std::thread::Builder::new()
            .name("toolcrab-tap-dump".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(EVERY);
                    let Some(dump) = weak.upgrade() else {
                        return;
                    };
                    dump.write_logged();
                }
            });
        if let Err(error) = spawned {
            log::warn!("tap dump: no writer thread: {error}");
        }
    }

    /// Writes a snapshot now, logging a failure.
    pub(super) fn write_logged(&self) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        if let Err(error) = self.write(now) {
            log::warn!("tap dump: cannot write {}: {error}", self.dir.display());
        }
    }

    /// Writes the four snapshot files stamped `seconds` and keeps the `KEEP` newest
    /// snapshots. Both rings are read up to where they stood at one moment; the info file
    /// gives those ends, where the `in` and `out` files end, to align them.
    fn write(&self, seconds: u64) -> io::Result<()> {
        self.write_with_margin(seconds, MARGIN)
    }

    fn write_with_margin(&self, seconds: u64, margin: u64) -> io::Result<()> {
        let base = format!("{}-{seconds}", self.label);
        let ends = [self.input.written(), self.output.written()];
        let counters = self.meter.counters();
        let mut info = format!("label: {}\n{}", self.label, self.facts);
        let _ = writeln!(info, "input frames written: {}", ends[0]);
        let _ = writeln!(info, "output frames written: {}", ends[1]);
        let _ = writeln!(
            info,
            "cycles written: {}",
            self.cycles_written.load(Ordering::Acquire)
        );
        let _ = writeln!(
            info,
            "hot: {}\nlimited: {}\ngaps: {}\nshort: {}\nstarved: {}",
            counters.hot, counters.limited, counters.gaps, counters.short, counters.starved
        );
        let level = self.meter.level();
        let _ = writeln!(
            info,
            "gain: {}\nbalance: {}\nequalizer flat: {}",
            level.gain,
            level.balance,
            self.meter.equalizer().1.is_flat()
        );
        std::fs::write(self.dir.join(format!("{base}-info.txt")), info)?;
        for ((ring, name), end) in [(&self.input, "in"), (&self.output, "out")]
            .into_iter()
            .zip(ends)
        {
            let bytes: Vec<u8> = ring
                .snapshot(end, margin)
                .iter()
                .flat_map(|sample| sample.to_le_bytes())
                .collect();
            std::fs::write(self.dir.join(format!("{base}-{name}.f32")), bytes)?;
        }
        std::fs::write(
            self.dir.join(format!("{base}-cycles.csv")),
            self.cycles_csv(),
        )?;
        prune(&self.dir, &self.label, KEEP)
    }

    /// The kept cycles as CSV, oldest first.
    fn cycles_csv(&self) -> String {
        let end = self.cycles_written.load(Ordering::Acquire);
        let len = self.cycles.len() as u64;
        let mut csv = String::from(
            "input_sample_time,output_sample_time,input_host_time,input_frames,output_frames\n",
        );
        for position in end - end.min(len)..end {
            let record = &self.cycles[(position % len) as usize];
            let value = |index: usize| record[index].load(Ordering::Relaxed);
            let _ = writeln!(
                csv,
                "{},{},{},{},{}",
                f64::from_bits(value(0)),
                f64::from_bits(value(1)),
                value(2),
                value(3),
                value(4)
            );
        }
        csv
    }
}

/// Deletes the files of all but the `keep` newest snapshots of `label` in `dir`.
fn prune(dir: &Path, label: &str, keep: usize) -> io::Result<()> {
    let prefix = format!("{label}-");
    let mut stamps: Vec<u64> = std::fs::read_dir(dir)?
        .filter_map(|entry| {
            let name = entry.ok()?.file_name().into_string().ok()?;
            name.strip_prefix(&prefix)?
                .strip_suffix("-info.txt")?
                .parse()
                .ok()
        })
        .collect();
    stamps.sort_unstable_by(|a, b| b.cmp(a));
    for stamp in stamps.iter().skip(keep) {
        for suffix in ["info.txt", "in.f32", "out.f32", "cycles.csv"] {
            let path = dir.join(format!("{label}-{stamp}-{suffix}"));
            match std::fs::remove_file(&path) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh empty directory under the system temp directory; removed by the caller.
    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("toolcrab-tap-dump-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn filled(count: usize, len: usize) -> Vec<f32> {
        let ring = Ring::new(len);
        // Two pushes, so a push that wraps inside is covered too.
        let half = count / 2;
        ring.push(half, |index| index as f32);
        ring.push(count - half, |index| (half + index) as f32);
        ring.snapshot(ring.written(), 0)
    }

    #[test]
    fn a_ring_keeps_the_latest_samples_oldest_first() {
        let numbers = |range: std::ops::Range<usize>| range.map(|n| n as f32).collect::<Vec<_>>();
        assert_eq!(filled(0, 8), Vec::<f32>::new());
        assert_eq!(filled(5, 8), numbers(0..5), "fewer than the ring");
        assert_eq!(filled(8, 8), numbers(0..8), "exactly the ring");
        assert_eq!(filled(13, 8), numbers(5..13), "more than the ring");
        assert_eq!(filled(29, 8), numbers(21..29), "wrapped several times");

        let ring = Ring::new(8);
        ring.push(13, |index| index as f32);
        assert_eq!(
            ring.snapshot(13, 3),
            numbers(8..13),
            "a margin at the oldest end"
        );
        assert_eq!(ring.snapshot(11, 0), numbers(5..11), "up to an earlier end");
        assert_eq!(
            ring.snapshot(13, 9),
            Vec::<f32>::new(),
            "a margin past the ring"
        );
        let ring = Ring::new(8);
        ring.push(3, |index| index as f32);
        assert_eq!(
            ring.snapshot(3, 4),
            numbers(0..3),
            "not full: room for the margin"
        );
        assert_eq!(ring.snapshot(3, 6), numbers(1..3));
    }

    #[test]
    fn a_snapshot_taken_while_the_ring_is_written_holds_no_newer_samples() {
        const LEN: usize = 4096;
        const PUSH: usize = 256;
        let ring = Arc::new(Ring::new(LEN));
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let writer = {
            let (ring, done) = (ring.clone(), done.clone());
            std::thread::spawn(move || {
                // Each sample is its own position, exact in f32 below 2^24.
                while !done.load(Ordering::Relaxed) && ring.written() < (1 << 23) {
                    let start = ring.written();
                    ring.push(PUSH, |index| (start + index as u64) as f32);
                }
            })
        };
        let mut checked = 0;
        while checked < 300 && !writer.is_finished() {
            let end = ring.written();
            let samples = ring.snapshot(end, PUSH as u64);
            let first = end - samples.len() as u64;
            for (offset, &sample) in samples.iter().enumerate() {
                assert_eq!(
                    sample,
                    (first + offset as u64) as f32,
                    "end {end}, offset {offset}"
                );
            }
            checked += 1;
        }
        done.store(true, Ordering::Relaxed);
        writer.join().unwrap();
        assert!(checked > 0);
    }

    #[test]
    fn the_env_values_turn_the_capture_and_the_drift_on_only_when_valid() {
        let dir = temp_dir("env");
        assert_eq!(dump_dir(None), None);
        assert_eq!(dump_dir(Some(OsStr::new(""))), None);
        assert_eq!(dump_dir(Some(dir.join("missing").as_os_str())), None);
        let file = dir.join("file");
        std::fs::write(&file, b"").unwrap();
        assert_eq!(dump_dir(Some(file.as_os_str())), None, "not a directory");
        assert_eq!(dump_dir(Some(dir.as_os_str())), Some(dir.clone()));
        std::fs::remove_dir_all(&dir).unwrap();

        assert_eq!(drift_override(None), None);
        assert_eq!(drift_override(Some("")), None);
        assert_eq!(drift_override(Some("yes")), None);
        assert_eq!(drift_override(Some("ON")), None);
        assert_eq!(drift_override(Some("on")), Some(true));
        assert_eq!(drift_override(Some("off")), Some(false));
    }

    #[test]
    fn a_snapshot_writes_the_rings_cycles_and_info_and_keeps_the_newest_six() {
        let dir = temp_dir("snapshot");
        let meter = Arc::new(TapMeter::new(0.5));
        meter.count_short();
        let dump = TapDump::with_sizes(
            dir.clone(),
            "pid42",
            "sample rate: 48000\n".into(),
            meter,
            4,
            3,
        );
        dump.input.push(6, |index| index as f32);
        dump.output.push(6, |index| -(index as f32));
        for index in 0..5 {
            let cycle = Cycle {
                input_time: index as f64 * 512.0,
                output_time: index as f64 * 512.0 + 100.0,
                host_time: index,
            };
            dump.note_cycle(cycle, 512, 512);
        }
        for seconds in 100..108 {
            dump.write_with_margin(seconds, 0).unwrap();
        }
        let read_f32 = |name: &str| -> Vec<f32> {
            std::fs::read(dir.join(name))
                .unwrap()
                .as_chunks::<4>()
                .0
                .iter()
                .map(|bytes| f32::from_le_bytes(*bytes))
                .collect()
        };
        assert_eq!(read_f32("pid42-107-in.f32"), [2.0, 3.0, 4.0, 5.0]);
        assert_eq!(read_f32("pid42-107-out.f32"), [-2.0, -3.0, -4.0, -5.0]);
        let csv = std::fs::read_to_string(dir.join("pid42-107-cycles.csv")).unwrap();
        let lines: Vec<&str> = csv.lines().collect();
        assert_eq!(lines.len(), 4, "a header and the 3 kept cycles");
        assert_eq!(lines[1], "1024,1124,2,512,512", "oldest first");
        let info = std::fs::read_to_string(dir.join("pid42-107-info.txt")).unwrap();
        for line in [
            "label: pid42",
            "sample rate: 48000",
            "input frames written: 6",
            "cycles written: 5",
            "short: 1",
            "starved: 0",
            "gain: 0.5",
            "equalizer flat: true",
        ] {
            assert!(info.lines().any(|l| l == line), "{line} in {info}");
        }
        let mut names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(names.len(), 6 * 4, "{names:?}");
        assert!(
            names
                .iter()
                .all(|name| !name.starts_with("pid42-100-") && !name.starts_with("pid42-101-"))
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
