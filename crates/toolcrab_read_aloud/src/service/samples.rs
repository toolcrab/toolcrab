//! The voices' samples shipped in the app (`voices::Voice::sample`), decoded to the audio of
//! each unit of the sample, so a sample plays without the model.

use std::io::Cursor;

use lewton::inside_ogg::OggStreamReader;
use toolcrab_tts::SAMPLE_RATE;

/// The highest granule position a page may carry (some 1.4 years at `SAMPLE_RATE`): lewton adds
/// to a page's position unchecked, so a higher one, `u64::MAX` included, can overflow there.
const MAX_GRANULE: u64 = 1 << 40;

/// The units of `ogg`, a chained Ogg Vorbis with one logical stream per unit, each the mono PCM
/// of its first channel. An error, never a panic, for anything else: bytes that are no Ogg
/// Vorbis or end inside a page, a page's granule position above `MAX_GRANULE`, a stream at
/// another rate than `SAMPLE_RATE`, a unit without audio.
pub(super) fn decode(ogg: &[u8]) -> Result<Vec<Vec<i16>>, String> {
    streams(ogg)?.into_iter().map(decode_stream).collect()
}

/// `ogg` cut before each page that begins a logical stream; bytes before the first such page,
/// or that are no pages, stay with the stream before them. Each stream is decoded alone:
/// lewton's own chaining misplaces the granule position of a stream of one audio page. An
/// error for a page whose granule position is above `MAX_GRANULE`.
fn streams(ogg: &[u8]) -> Result<Vec<&[u8]>, String> {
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
        let granule = u64::from_le_bytes(header[6..14].try_into().expect("eight bytes"));
        if granule > MAX_GRANULE {
            return Err(format!(
                "the sample does not decode: a granule position above {MAX_GRANULE}"
            ));
        }
        if header[5] & BEGINS_STREAM != 0 && at > 0 {
            starts.push(at);
        }
        at += HEADER + segments + table.iter().map(|&n| usize::from(n)).sum::<usize>();
    }
    let mut ends = starts[1..].to_vec();
    ends.push(ogg.len());
    Ok(starts
        .iter()
        .zip(ends)
        .map(|(&from, to)| &ogg[from..to])
        .collect())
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

#[cfg(test)]
mod tests;
