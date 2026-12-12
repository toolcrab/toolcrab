//! Writes the recording to a wav file and reads sample ranges back from it.
//!
//! The format is fixed: 16 kHz mono 16-bit PCM with the data chunk last. Readers take the
//! sample count from the file size, so a file whose header was not fixed before a crash still
//! reads up to its last write. `decode` reads an in-memory wav of that layout at another rate;
//! `write_pcm` and `read_pcm` keep a whole wav at any rate, read only when not cut short.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

use crate::SAMPLE_RATE;

/// A 16-bit sample's value for 1.0: reading divides by it.
pub(crate) const I16_FULL_SCALE: f32 = 32768.0;

/// A 16-bit sample as a float in -1.0..1.0.
pub(crate) fn i16_to_f32(v: i16) -> f32 {
    f32::from(v) / I16_FULL_SCALE
}

/// Samples written between two header fixes, and so the step in which the recording can be read
/// while it grows (0.25 s).
pub const FLUSH_EVERY: u32 = SAMPLE_RATE / 4;

/// A growing wav file. Every `FLUSH_EVERY` samples it hands the data to the OS and fixes the
/// header, so the file survives the process dying; it is not synced for a power loss.
pub struct WavSink<W: Write + Seek = File> {
    out: W,
    written: u32,
    flushed: u32,
    bytes: Vec<u8>,
}

impl WavSink<File> {
    /// Creates or truncates `path` and writes the header.
    pub fn create(path: &Path) -> io::Result<Self> {
        Self::new(File::create(path)?)
    }

    /// Opens `path`, a file this sink wrote, to write after its first `keep` samples (all it
    /// holds, when fewer): whatever follows them is cut off and the header fixed at once.
    pub fn append(path: &Path, keep: u32) -> io::Result<Self> {
        let (_, start, count) = open(path)?;
        if start != HEADER {
            return Err(invalid(SAMPLE_RATE, "the data does not follow the header"));
        }
        let keep = keep.min(count);
        let mut out = File::options().read(true).write(true).open(path)?;
        out.set_len(HEADER + u64::from(keep) * 2)?;
        out.seek(SeekFrom::End(0))?;
        let mut sink = Self {
            out,
            written: keep,
            flushed: 0,
            bytes: Vec::new(),
        };
        sink.flush()?;
        Ok(sink)
    }
}

/// The length of the header `WavSink` writes, after which its samples start.
const HEADER: u64 = 44;

impl<W: Write + Seek> WavSink<W> {
    /// Writes the header at the current position of `out`, which must be its start.
    pub fn new(mut out: W) -> io::Result<Self> {
        out.write_all(&header(0))?;
        out.flush()?;
        Ok(Self {
            out,
            written: 0,
            flushed: 0,
            bytes: Vec::new(),
        })
    }

    /// Appends samples in -1..1; values outside are clipped.
    pub fn write(&mut self, samples: &[f32]) -> io::Result<()> {
        self.bytes.clear();
        for &v in samples {
            let s = (v.clamp(-1.0, 1.0) * 32767.0).round() as i16;
            self.bytes.extend_from_slice(&s.to_le_bytes());
        }
        self.out.write_all(&self.bytes)?;
        self.written += samples.len() as u32;
        if self.written - self.flushed >= FLUSH_EVERY {
            self.flush()?;
        }
        Ok(())
    }

    /// Hands everything written to the OS and fixes the header.
    pub fn flush(&mut self) -> io::Result<()> {
        let h = header(self.written);
        self.out.seek(SeekFrom::Start(4))?;
        self.out.write_all(&h[4..8])?;
        self.out.seek(SeekFrom::Start(40))?;
        self.out.write_all(&h[40..44])?;
        self.out.seek(SeekFrom::End(0))?;
        self.out.flush()?;
        self.flushed = self.written;
        Ok(())
    }

    /// Samples written so far.
    pub fn written(&self) -> u32 {
        self.written
    }

    /// Samples that were in the file at the last flush.
    pub fn flushed(&self) -> u32 {
        self.flushed
    }

    /// Flushes and returns the writer.
    pub fn finish(mut self) -> io::Result<W> {
        self.flush()?;
        Ok(self.out)
    }
}

fn header(samples: u32) -> [u8; 44] {
    header_at(samples, SAMPLE_RATE)
}

fn header_at(samples: u32, rate: u32) -> [u8; 44] {
    let data = samples * 2;
    let mut h = [0u8; 44];
    h[0..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&(36 + data).to_le_bytes());
    h[8..12].copy_from_slice(b"WAVE");
    h[12..16].copy_from_slice(b"fmt ");
    h[16..20].copy_from_slice(&16u32.to_le_bytes());
    h[20..22].copy_from_slice(&1u16.to_le_bytes());
    h[22..24].copy_from_slice(&1u16.to_le_bytes());
    h[24..28].copy_from_slice(&rate.to_le_bytes());
    h[28..32].copy_from_slice(&(rate * 2).to_le_bytes());
    h[32..34].copy_from_slice(&2u16.to_le_bytes());
    h[34..36].copy_from_slice(&16u16.to_le_bytes());
    h[36..40].copy_from_slice(b"data");
    h[40..44].copy_from_slice(&data.to_le_bytes());
    h
}

fn invalid(rate: u32, what: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("not a {rate} Hz mono 16-bit wav: {what}"),
    )
}

/// The open file, the offset of its first sample and its sample count; an empty file has none.
fn open(path: &Path) -> io::Result<(File, u64, u32)> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    let (start, count) = locate(&mut file, len, SAMPLE_RATE)?;
    Ok((file, start, count))
}

/// The offset of the first sample and the sample count (from `len`) of `wav`, a mono 16-bit PCM
/// wav at `rate` read from its start; an empty one has none.
fn locate(wav: &mut (impl Read + Seek), len: u64, rate: u32) -> io::Result<(u64, u32)> {
    if len == 0 {
        return Ok((0, 0));
    }
    let mut riff = [0u8; 12];
    wav.read_exact(&mut riff)
        .map_err(|_| invalid(rate, "too short"))?;
    if &riff[0..4] != b"RIFF" || &riff[8..12] != b"WAVE" {
        return Err(invalid(rate, "no RIFF/WAVE"));
    }
    let mut at = 12u64;
    let mut format_ok = false;
    loop {
        let mut chunk = [0u8; 8];
        wav.read_exact(&mut chunk)
            .map_err(|_| invalid(rate, "no data chunk"))?;
        let size = u64::from(u32::from_le_bytes(chunk[4..8].try_into().unwrap()));
        let body = at + 8;
        match &chunk[0..4] {
            b"fmt " => {
                let mut fmt = [0u8; 16];
                wav.read_exact(&mut fmt)
                    .map_err(|_| invalid(rate, "short fmt chunk"))?;
                let u16_at = |i: usize| u16::from_le_bytes([fmt[i], fmt[i + 1]]);
                let found = u32::from_le_bytes(fmt[4..8].try_into().unwrap());
                if size < 16
                    || u16_at(0) != 1
                    || u16_at(2) != 1
                    || found != rate
                    || u16_at(14) != 16
                {
                    return Err(invalid(rate, "other format"));
                }
                format_ok = true;
            }
            b"data" if format_ok => {
                let count = ((len - body) / 2).min(u64::from(u32::MAX)) as u32;
                return Ok((body, count));
            }
            b"data" => return Err(invalid(rate, "data before fmt")),
            _ => {}
        }
        at = body + size + size % 2;
        wav.seek(SeekFrom::Start(at))?;
    }
}

/// All samples of an in-memory wav: mono 16-bit PCM at `rate`, data chunk last.
pub(crate) fn decode(wav: &[u8], rate: u32) -> io::Result<Vec<i16>> {
    let (start, _) = locate(&mut io::Cursor::new(wav), wav.len() as u64, rate)?;
    Ok(wav[start as usize..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&s| i16::from_le_bytes(s))
        .collect())
}

/// Writes `samples` as a whole mono 16-bit wav at `rate` to `path`, replacing it.
pub fn write_pcm(path: &Path, rate: u32, samples: &[i16]) -> io::Result<()> {
    let count = u32::try_from(samples.len())
        .ok()
        .filter(|&count| count <= (u32::MAX - 36) / 2)
        .ok_or_else(|| invalid(rate, "too long"))?;
    let mut bytes = Vec::with_capacity(HEADER as usize + samples.len() * 2);
    bytes.extend_from_slice(&header_at(count, rate));
    for s in samples {
        bytes.extend_from_slice(&s.to_le_bytes());
    }
    std::fs::write(path, bytes)
}

/// All samples of a whole mono 16-bit wav at `rate`, as `write_pcm` writes it: refused when the
/// size its data chunk declares is not what follows, as in a file cut short or grown.
pub fn read_pcm(path: &Path, rate: u32) -> io::Result<Vec<i16>> {
    let bytes = std::fs::read(path)?;
    let len = bytes.len() as u64;
    let (start, _) = locate(&mut io::Cursor::new(&bytes), len, rate)?;
    let start = usize::try_from(start).map_err(|_| invalid(rate, "too long"))?;
    let declared = start
        .checked_sub(4)
        .and_then(|at| bytes.get(at..start))
        .map(|size| u64::from(u32::from_le_bytes(size.try_into().unwrap())));
    if declared != Some(len - start as u64) || declared.is_some_and(|size| size % 2 != 0) {
        return Err(invalid(rate, "the data is not the size its header says"));
    }
    Ok(bytes[start..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&s| i16::from_le_bytes(s))
        .collect())
}

/// Samples in the file, from its size; a trailing odd byte is ignored.
pub fn sample_count(path: &Path) -> io::Result<u32> {
    Ok(open(path)?.2)
}

/// Samples `from..to` in -1..1, cut to what the file holds.
pub fn read_range(path: &Path, from: u32, to: u32) -> io::Result<Vec<f32>> {
    let (mut file, start, count) = open(path)?;
    let to = to.min(count);
    if from >= to {
        return Ok(Vec::new());
    }
    file.seek(SeekFrom::Start(start + u64::from(from) * 2))?;
    let mut bytes = vec![0u8; (to - from) as usize * 2];
    file.read_exact(&mut bytes)?;
    Ok(bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&s| i16_to_f32(i16::from_le_bytes(s)))
        .collect())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::path::PathBuf;

    /// A fresh directory under the system temp dir, removed on drop.
    pub(crate) struct TempDir(pub PathBuf);

    impl TempDir {
        pub(crate) fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("toolcrab-speech-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        pub(crate) fn file(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const STEP: f32 = 1.0 / 32767.0;

    fn ramp(n: usize) -> Vec<f32> {
        (0..n).map(|i| (i as f32 / n as f32) * 1.8 - 0.9).collect()
    }

    fn header_data_len(path: &Path) -> u32 {
        let bytes = std::fs::read(path).unwrap();
        u32::from_le_bytes(bytes[40..44].try_into().unwrap())
    }

    #[test]
    fn round_trip() {
        let dir = TempDir::new("wav-round-trip");
        let path = dir.file("a.wav");
        let audio = ramp(40_000);
        let mut sink = WavSink::create(&path).unwrap();
        sink.write(&audio[..123]).unwrap();
        sink.write(&audio[123..]).unwrap();
        assert_eq!(sink.written(), 40_000);
        sink.finish().unwrap();
        assert_eq!(header_data_len(&path), 80_000);
        assert_eq!(sample_count(&path).unwrap(), 40_000);
        let back = read_range(&path, 0, u32::MAX).unwrap();
        assert_eq!(back.len(), audio.len());
        assert!(
            back.iter()
                .zip(&audio)
                .all(|(a, b)| (a - b).abs() <= 2.0 * STEP)
        );
        let mid = read_range(&path, 10_000, 10_003).unwrap();
        assert_eq!(mid, back[10_000..10_003]);
    }

    #[test]
    fn header_is_fixed_every_flush() {
        let dir = TempDir::new("wav-flush");
        let path = dir.file("a.wav");
        let mut sink = WavSink::create(&path).unwrap();
        sink.write(&vec![0.1; FLUSH_EVERY as usize - 1]).unwrap();
        assert_eq!((sink.flushed(), header_data_len(&path)), (0, 0));
        sink.write(&[0.1]).unwrap();
        assert_eq!(sink.flushed(), FLUSH_EVERY);
        assert_eq!(header_data_len(&path), FLUSH_EVERY * 2);
        sink.write(&[0.1; 10]).unwrap();
        assert_eq!(sink.flushed(), FLUSH_EVERY);
        drop(sink);
        assert_eq!(header_data_len(&path), FLUSH_EVERY * 2);
        assert_eq!(sample_count(&path).unwrap(), FLUSH_EVERY + 10);
    }

    #[test]
    fn stale_header_reads_by_size() {
        let dir = TempDir::new("wav-stale");
        let path = dir.file("a.wav");
        let mut bytes = header(0).to_vec();
        for s in [1000i16, -1000, 32767] {
            bytes.extend_from_slice(&s.to_le_bytes());
        }
        std::fs::write(&path, &bytes).unwrap();
        assert_eq!(sample_count(&path).unwrap(), 3);
        assert_eq!(
            read_range(&path, 0, 3).unwrap(),
            [1000.0 / 32768.0, -1000.0 / 32768.0, 32767.0 / 32768.0]
        );
    }

    #[test]
    fn odd_trailing_byte_is_ignored() {
        let dir = TempDir::new("wav-odd");
        let path = dir.file("a.wav");
        let mut bytes = header(2).to_vec();
        bytes.extend_from_slice(&[0, 64, 0, 192, 7]);
        std::fs::write(&path, &bytes).unwrap();
        assert_eq!(sample_count(&path).unwrap(), 2);
        assert_eq!(read_range(&path, 0, 10).unwrap(), [0.5, -0.5]);
    }

    #[test]
    fn ranges_are_cut_to_the_file() {
        let dir = TempDir::new("wav-range");
        let path = dir.file("a.wav");
        let mut sink = WavSink::create(&path).unwrap();
        sink.write(&[0.5; 100]).unwrap();
        sink.finish().unwrap();
        assert_eq!(read_range(&path, 90, 200).unwrap().len(), 10);
        assert!(read_range(&path, 100, 200).unwrap().is_empty());
        assert!(read_range(&path, 150, 200).unwrap().is_empty());
        assert!(read_range(&path, 50, 50).unwrap().is_empty());
        assert!(read_range(&path, 60, 40).unwrap().is_empty());
    }

    #[test]
    fn empty_file_and_header_only_hold_nothing() {
        let dir = TempDir::new("wav-empty");
        let empty = dir.file("empty.wav");
        std::fs::write(&empty, b"").unwrap();
        assert_eq!(sample_count(&empty).unwrap(), 0);
        assert!(read_range(&empty, 0, 10).unwrap().is_empty());
        let header_only = dir.file("header.wav");
        WavSink::create(&header_only).unwrap();
        assert_eq!(std::fs::metadata(&header_only).unwrap().len(), 44);
        assert_eq!(sample_count(&header_only).unwrap(), 0);
        assert!(read_range(&header_only, 0, 10).unwrap().is_empty());
    }

    #[test]
    fn other_files_are_refused() {
        let dir = TempDir::new("wav-refused");
        let check = |name: &str, bytes: &[u8]| {
            let path = dir.file(name);
            std::fs::write(&path, bytes).unwrap();
            let e = sample_count(&path).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::InvalidData, "{name}");
            assert!(read_range(&path, 0, 1).is_err(), "{name}");
        };
        check(
            "text.wav",
            b"hello, this is not a wav file at all, just text",
        );
        check("short.wav", b"RIF");
        check("no-data.wav", &header(0)[..36]);
        let mut stereo = header(0);
        stereo[22] = 2;
        check("stereo.wav", &stereo);
        let mut rate = header(0);
        rate[24..28].copy_from_slice(&44_100u32.to_le_bytes());
        check("rate.wav", &rate);
        let mut float = header(0);
        float[20] = 3;
        check("float.wav", &float);
        assert_eq!(
            sample_count(&dir.file("missing.wav")).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
    }

    #[test]
    fn chunks_before_data_are_skipped() {
        let dir = TempDir::new("wav-chunks");
        let path = dir.file("a.wav");
        let h = header(1);
        let mut bytes = h[..36].to_vec();
        bytes.extend_from_slice(b"LIST");
        bytes.extend_from_slice(&3u32.to_le_bytes());
        bytes.extend_from_slice(&[1, 2, 3, 0]);
        bytes.extend_from_slice(&h[36..]);
        bytes.extend_from_slice(&16384i16.to_le_bytes());
        std::fs::write(&path, &bytes).unwrap();
        assert_eq!(read_range(&path, 0, 5).unwrap(), [0.5]);
    }

    #[test]
    fn append_goes_on_after_the_kept_samples_and_cuts_the_rest() {
        let dir = TempDir::new("wav-append");
        let path = dir.file("a.wav");
        let mut sink = WavSink::create(&path).unwrap();
        sink.write(&[0.5; 100]).unwrap();
        sink.finish().unwrap();
        let mut more = WavSink::append(&path, u32::MAX).unwrap();
        assert_eq!(
            (more.written(), more.flushed()),
            (100, 100),
            "all of it kept"
        );
        more.write(&[-0.5; 10]).unwrap();
        more.finish().unwrap();
        assert_eq!(header_data_len(&path), 220);
        let back = read_range(&path, 0, u32::MAX).unwrap();
        assert_eq!((back.len(), back[99], back[100]), (110, 0.5, -0.5));

        WavSink::append(&path, 100).unwrap().finish().unwrap();
        assert_eq!(sample_count(&path).unwrap(), 100, "the new part cut off");
        assert_eq!(header_data_len(&path), 200);
        let mut empty = WavSink::append(&path, 0).unwrap();
        empty.write(&[0.25; 3]).unwrap();
        empty.finish().unwrap();
        assert_eq!(read_range(&path, 0, 10).unwrap(), [0.25; 3]);
    }

    #[test]
    fn decode_reads_bytes_at_the_rate_asked_and_refuses_another() {
        let mut bytes = header(2).to_vec();
        bytes.extend_from_slice(&[0, 0x80, 0xff, 0x7f, 9]);
        assert_eq!(decode(&bytes, SAMPLE_RATE).unwrap(), [i16::MIN, i16::MAX]);
        assert!(decode(&[], SAMPLE_RATE).unwrap().is_empty());
        bytes[24..28].copy_from_slice(&24_000u32.to_le_bytes());
        assert_eq!(decode(&bytes, 24_000).unwrap().len(), 2);
        let error = decode(&bytes, SAMPLE_RATE).unwrap_err();
        assert_eq!(
            error.to_string(),
            "not a 16000 Hz mono 16-bit wav: other format"
        );
        assert!(decode(&bytes[..20], 24_000).is_err());
    }

    #[test]
    fn decode_skips_a_chunk_before_fmt_and_refuses_data_before_fmt() {
        let h = header(1);
        let mut bytes = h[..12].to_vec();
        bytes.extend_from_slice(b"JUNK");
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&[7, 0]);
        bytes.extend_from_slice(&h[12..]);
        bytes.extend_from_slice(&16384i16.to_le_bytes());
        assert_eq!(decode(&bytes, SAMPLE_RATE).unwrap(), [16384]);
        let mut swapped = h[..12].to_vec();
        swapped.extend_from_slice(&h[36..]);
        swapped.extend_from_slice(&h[12..36]);
        let error = decode(&swapped, SAMPLE_RATE).unwrap_err();
        assert_eq!(
            error.to_string(),
            "not a 16000 Hz mono 16-bit wav: data before fmt"
        );
    }

    #[test]
    fn append_fixes_a_stale_header_and_drops_an_odd_byte() {
        let dir = TempDir::new("wav-append-stale");
        let path = dir.file("a.wav");
        let mut bytes = header(0).to_vec();
        bytes.extend_from_slice(&[0, 64, 0, 64, 7]);
        std::fs::write(&path, &bytes).unwrap();
        let sink = WavSink::append(&path, u32::MAX).unwrap();
        assert_eq!(sink.written(), 2);
        assert_eq!(header_data_len(&path), 4);
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 48);
    }

    #[test]
    fn append_refuses_files_it_did_not_write() {
        let dir = TempDir::new("wav-append-refused");
        let h = header(1);
        let mut listed = h[..36].to_vec();
        listed.extend_from_slice(b"LIST");
        listed.extend_from_slice(&4u32.to_le_bytes());
        listed.extend_from_slice(&[1, 2, 3, 4]);
        listed.extend_from_slice(&h[36..]);
        listed.extend_from_slice(&[0, 64]);
        let path = dir.file("listed.wav");
        std::fs::write(&path, &listed).unwrap();
        let error = WavSink::append(&path, u32::MAX).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(std::fs::read(&path).unwrap(), listed, "left as it was");
        let missing = WavSink::append(&dir.file("missing.wav"), 0).err().unwrap();
        assert_eq!(missing.kind(), io::ErrorKind::NotFound);
        let empty = dir.file("empty.wav");
        std::fs::write(&empty, b"").unwrap();
        assert!(
            WavSink::append(&empty, 0).is_err(),
            "no header to go on from"
        );
    }

    #[test]
    fn values_outside_the_range_are_clipped() {
        let dir = TempDir::new("wav-clip");
        let path = dir.file("a.wav");
        let mut sink = WavSink::create(&path).unwrap();
        sink.write(&[1.5, -3.0, 1.0, -1.0, f32::INFINITY, 0.0])
            .unwrap();
        sink.finish().unwrap();
        let back = read_range(&path, 0, 6).unwrap();
        let top = 32767.0 / 32768.0;
        assert_eq!(back, [top, -top, top, -top, top, 0.0]);
    }

    #[test]
    fn a_whole_pcm_wav_reads_back_exactly_at_its_rate() {
        let dir = TempDir::new("wav-pcm");
        let path = dir.file("a.wav");
        let samples = [i16::MIN, -1, 0, 1, i16::MAX];
        write_pcm(&path, 24_000, &samples).unwrap();
        assert_eq!(read_pcm(&path, 24_000).unwrap(), samples);
        assert_eq!(std::fs::metadata(&path).unwrap().len(), HEADER + 10);
        assert!(read_pcm(&path, SAMPLE_RATE).is_err(), "another rate");
        write_pcm(&path, 24_000, &[]).unwrap();
        assert_eq!(read_pcm(&path, 24_000).unwrap(), [0i16; 0], "no samples");
    }

    #[test]
    fn a_pcm_wav_not_its_declared_size_is_refused() {
        let dir = TempDir::new("wav-pcm-size");
        let path = dir.file("a.wav");
        write_pcm(&path, 24_000, &[1, 2, 3]).unwrap();
        let whole = std::fs::read(&path).unwrap();
        for cut in [0, 12, HEADER as usize - 1, HEADER as usize, whole.len() - 1] {
            std::fs::write(&path, &whole[..cut]).unwrap();
            assert!(read_pcm(&path, 24_000).is_err(), "cut at {cut}");
        }
        let mut grown = whole.clone();
        grown.extend_from_slice(&[0, 0]);
        std::fs::write(&path, &grown).unwrap();
        assert!(read_pcm(&path, 24_000).is_err(), "grown");
        let mut renamed = whole;
        renamed[0..4].copy_from_slice(b"RIFX");
        std::fs::write(&path, &renamed).unwrap();
        assert!(read_pcm(&path, 24_000).is_err(), "wrong header");
        assert_eq!(
            read_pcm(&dir.file("missing.wav"), 24_000)
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
    }
}
