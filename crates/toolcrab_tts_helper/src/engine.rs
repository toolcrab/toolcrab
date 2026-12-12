//! The engine through the C functions of `src/shim.cpp`: load, reference voices, one buffered
//! synthesis per request.

use std::ffi::{CStr, CString, c_char, c_int};
use std::fs::File;
use std::io;
use std::os::fd::FromRawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::ptr::NonNull;

use toolcrab_tts_helper::{
    DEFAULT_SEED, MAX_VOICE_FRAMES, MAX_VOICE_SECS, Request, duration_frames,
};

#[repr(C)]
struct OvContext {
    _opaque: [u8; 0],
}

#[repr(C)]
struct TtsVoice {
    _opaque: [u8; 0],
}

unsafe extern "C" {
    fn tts_take_stdout() -> c_int;
    fn tts_engine_new(
        model: *const c_char,
        codec: *const c_char,
        n_threads: c_int,
    ) -> *mut OvContext;
    fn tts_engine_free(ov: *mut OvContext);
    fn tts_last_error() -> *const c_char;
    fn tts_num_codebooks(ov: *const OvContext) -> c_int;
    fn tts_voice_read(
        path: *const c_char,
        n_codebooks: c_int,
        max_frames: c_int,
        out: *mut *mut TtsVoice,
    ) -> c_int;
    fn tts_voice_free(voice: *mut TtsVoice);
    fn tts_synthesize(
        ov: *mut OvContext,
        text: *const c_char,
        voice: *const TtsVoice,
        voice_text: *const c_char,
        frames: c_int,
        steps: c_int,
        t_shift: f32,
        seed: u64,
        samples: *mut *mut f32,
        n_samples: *mut c_int,
    ) -> c_int;
    fn tts_samples_free(samples: *mut f32);
}

/// The real stdout for frames. From here on fd 1 is stderr, so stray prints of the engine
/// cannot corrupt the frames.
pub fn take_stdout() -> io::Result<File> {
    // SAFETY: plain dup / dup2 on the process's own descriptors.
    let fd = unsafe { tts_take_stdout() };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fd is a fresh descriptor owned by nobody else.
    Ok(unsafe { File::from_raw_fd(fd) })
}

/// A loaded model and codec.
pub struct Engine(NonNull<OvContext>);

/// A reference voice read from a `.rvq` file.
pub struct Voice(NonNull<TtsVoice>);

impl Engine {
    /// Loads both files; `threads` 0 keeps the engine default.
    pub fn load(model: &Path, codec: &Path, threads: u32) -> Result<Engine, String> {
        let model = path_c(model)?;
        let codec = path_c(codec)?;
        let threads = c_int::try_from(threads).map_err(|_| "too many threads".to_string())?;
        // SAFETY: valid C strings for the duration of the call.
        let ov = unsafe { tts_engine_new(model.as_ptr(), codec.as_ptr(), threads) };
        NonNull::new(ov).map(Engine).ok_or_else(last_error)
    }

    /// Reads a pre-encoded reference voice.
    pub fn voice(&self, path: &Path) -> Result<Voice, String> {
        // SAFETY: self.0 is a live context.
        read_voice(path, unsafe { tts_num_codebooks(self.0.as_ptr()) })
    }

    /// Synthesises one request; mono float PCM at 24 kHz.
    pub fn synthesize(&mut self, request: &Request, voice: &Voice) -> Result<Vec<f32>, String> {
        let text = text_c(&request.text)?;
        let voice_text = text_c(&request.voice_text)?;
        let steps = c_int::try_from(request.steps.unwrap_or(0)).map_err(|_| "too many steps")?;
        let frames = c_int::try_from(request.duration.map_or(0, duration_frames))
            .map_err(|_| "duration too long")?;
        let mut samples: *mut f32 = std::ptr::null_mut();
        let mut n: c_int = 0;
        // SAFETY: live context and voice, valid C strings, out-pointers to locals.
        let rc = unsafe {
            tts_synthesize(
                self.0.as_ptr(),
                text.as_ptr(),
                voice.0.as_ptr(),
                voice_text.as_ptr(),
                frames,
                steps,
                request.t_shift.unwrap_or(0.0),
                request.seed.unwrap_or(DEFAULT_SEED),
                &mut samples,
                &mut n,
            )
        };
        if rc != 0 {
            return Err(last_error());
        }
        if samples.is_null() {
            return Ok(Vec::new());
        }
        // SAFETY: on success the shim returns a malloc buffer of n floats, freed right after.
        let pcm = unsafe { std::slice::from_raw_parts(samples, n.max(0) as usize).to_vec() };
        // SAFETY: the buffer came from tts_synthesize and is freed once.
        unsafe { tts_samples_free(samples) };
        Ok(pcm)
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        // SAFETY: the context came from tts_engine_new and is freed once.
        unsafe { tts_engine_free(self.0.as_ptr()) }
    }
}

impl Drop for Voice {
    fn drop(&mut self) {
        // SAFETY: the voice came from tts_voice_read and is freed once.
        unsafe { tts_voice_free(self.0.as_ptr()) }
    }
}

/// Reads a `.rvq` of `codebooks` codebooks, at most [`MAX_VOICE_FRAMES`] long, every code a
/// codebook entry; needs no model.
fn read_voice(path: &Path, codebooks: c_int) -> Result<Voice, String> {
    let c_path = path_c(path)?;
    let mut voice: *mut TtsVoice = std::ptr::null_mut();
    // SAFETY: a valid C string and an out-pointer to a local.
    let rc = unsafe {
        tts_voice_read(
            c_path.as_ptr(),
            codebooks,
            MAX_VOICE_FRAMES as c_int,
            &mut voice,
        )
    };
    let path = path.display();
    match (rc, NonNull::new(voice)) {
        (0, Some(voice)) => Ok(Voice(voice)),
        (2, _) => Err(format!(
            "the voice file {path} is longer than {MAX_VOICE_SECS} s"
        )),
        (3, _) => Err(format!(
            "the voice file {path} holds a code outside the codebook"
        )),
        _ => Err(format!("cannot read the voice file {path}")),
    }
}

fn last_error() -> String {
    // SAFETY: the engine returns a NUL-terminated string valid until its next failing call.
    let message = unsafe { CStr::from_ptr(tts_last_error()) }
        .to_string_lossy()
        .into_owned();
    if message.is_empty() {
        "engine error".into()
    } else {
        message
    }
}

fn path_c(path: &Path) -> Result<CString, String> {
    CString::new(path.as_os_str().as_bytes()).map_err(|_| format!("NUL in path {}", path.display()))
}

fn text_c(text: &str) -> Result<CString, String> {
    CString::new(text).map_err(|_| "NUL in text".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CODEBOOKS: c_int = 8;
    /// Bytes of one frame at 8 codebooks of 11-bit codes.
    const FRAME_BYTES: usize = 11;

    /// Packs 11-bit codes LSB-first, as the `.rvq` writer does.
    fn pack(codes: &[u32]) -> Vec<u8> {
        let mut out = Vec::new();
        let (mut acc, mut bits) = (0u64, 0);
        for &code in codes {
            acc |= u64::from(code) << bits;
            bits += 11;
            while bits >= 8 {
                out.push(acc as u8);
                acc >>= 8;
                bits -= 8;
            }
        }
        if bits > 0 {
            out.push(acc as u8);
        }
        out
    }

    fn read(name: &str, bytes: &[u8]) -> Result<Voice, String> {
        let path =
            std::env::temp_dir().join(format!("toolcrab-tts-{}-{name}.rvq", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        let voice = read_voice(&path, CODEBOOKS);
        std::fs::remove_file(&path).unwrap();
        voice
    }

    #[test]
    fn voice_codes_must_be_codebook_entries() {
        let mut codes = [0u32; 8];
        assert!(read("zero", &pack(&codes)).is_ok());
        codes[7] = 1023;
        assert!(read("top", &pack(&codes)).is_ok());
        codes[7] = 1024;
        let err = read("mask", &pack(&codes)).err().unwrap();
        assert!(
            err.contains("voice file") && err.contains("codebook"),
            "{err}"
        );
        assert!(read("ones", &[0xFF; FRAME_BYTES]).is_err());
    }

    #[test]
    fn voice_length_is_bounded() {
        let max = MAX_VOICE_FRAMES as usize * FRAME_BYTES;
        assert!(read("max", &vec![0; max]).is_ok());
        let err = read("long", &vec![0; max + FRAME_BYTES]).err().unwrap();
        assert!(
            err.contains("voice file") && err.contains("longer"),
            "{err}"
        );
    }

    #[test]
    fn voice_file_must_exist_and_be_whole() {
        let err = read_voice(Path::new("/nonexistent/voice.rvq"), CODEBOOKS)
            .err()
            .unwrap();
        assert!(err.contains("cannot read the voice file"), "{err}");
        assert!(read("empty", &[]).is_err());
        assert!(read("short", &[0; FRAME_BYTES - 1]).is_err());
    }
}
