//! The voices' samples shipped in the app (`voices::Voice::sample`), decoded to the audio of
//! each unit of the sample, so a sample plays without the model.

use std::io::{self, Cursor};
use std::path::Path;

use lewton::inside_ogg::OggStreamReader;
use toolcrab_tts::SAMPLE_RATE;

/// The folder of the model's folder older versions kept the samples' audio in.
const OLD_CACHE: &str = "samples";

/// The units of `ogg`, a chained Ogg Vorbis with one logical stream per unit, each the mono PCM
/// of its first channel. An error, never a panic, for anything else: bytes that are no Ogg
/// Vorbis or end inside a page, a stream at another rate than `SAMPLE_RATE`, a unit without
/// audio.
pub(super) fn decode(ogg: &[u8]) -> Result<Vec<Vec<i16>>, String> {
    streams(ogg).into_iter().map(decode_stream).collect()
}

/// `ogg` cut before each page that begins a logical stream; bytes before the first such page,
/// or that are no pages, stay with the stream before them. Each stream is decoded alone:
/// lewton's own chaining misplaces the granule position of a stream of one audio page.
fn streams(ogg: &[u8]) -> Vec<&[u8]> {
    /// The fixed part of a page's header; its last byte counts the segments that follow.
    const HEADER: usize = 27;
    const BEGINS_STREAM: u8 = 0x02;
    let mut starts = vec![0];
    let mut at = 0;
    while let Some(header) = ogg.get(at..at + HEADER)
        && header.starts_with(b"OggS")
    {
        let segments = usize::from(header[HEADER - 1]);
        let Some(table) = ogg.get(at + HEADER..at + HEADER + segments) else {
            break;
        };
        if header[5] & BEGINS_STREAM != 0 && at > 0 {
            starts.push(at);
        }
        at += HEADER + segments + table.iter().map(|&n| usize::from(n)).sum::<usize>();
    }
    let mut ends = starts[1..].to_vec();
    ends.push(ogg.len());
    starts
        .iter()
        .zip(ends)
        .map(|(&from, to)| &ogg[from..to])
        .collect()
}

fn decode_stream(ogg: &[u8]) -> Result<Vec<i16>, String> {
    let fail = |error: lewton::VorbisError| format!("the sample does not decode: {error}");
    let mut reader = OggStreamReader::new(Cursor::new(ogg)).map_err(fail)?;
    match reader.ident_hdr.audio_sample_rate {
        SAMPLE_RATE => {}
        other => return Err(format!("the sample is at {other} Hz, not {SAMPLE_RATE} Hz")),
    }
    let mut unit = Vec::new();
    while let Some(channels) = reader.read_dec_packet().map_err(fail)? {
        unit.extend(channels.into_iter().next().unwrap_or_default());
    }
    // The last page's granule position is the stream's length: it ends the last block's padding.
    if let Some(end) = reader.get_last_absgp() {
        unit.truncate(usize::try_from(end).unwrap_or(usize::MAX));
    }
    if unit.is_empty() {
        return Err("a unit of the sample has no audio".into());
    }
    Ok(unit)
}

/// Removes the samples' audio older versions kept in `dir`, the model's folder; none kept is
/// nothing to do.
pub(super) fn forget_old(dir: &Path) {
    match std::fs::remove_dir_all(dir.join(OLD_CACHE)) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => log::warn!(
            "read aloud: cannot remove the samples' old audio: {}",
            error.kind()
        ),
    }
}

#[cfg(test)]
mod tests;
