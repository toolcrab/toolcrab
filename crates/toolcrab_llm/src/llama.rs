//! The engine over llama.cpp.
//!
//! Unloading is dropping the `LlamaModel`: its weights are memory-mapped and its GPU buffers are
//! freed, so the footprint goes back to what it was before the load (measured on macOS: ~45 MB
//! after a run). The Metal device and the backend stay initialized for the next load.

use std::num::NonZeroU32;
use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use llama_cpp_2::context::params::LlamaContextParams;
use llama_cpp_2::llama_backend::LlamaBackend;
use llama_cpp_2::llama_batch::LlamaBatch;
use llama_cpp_2::model::LlamaModel;
use llama_cpp_2::model::params::LlamaModelParams;
use llama_cpp_2::sampling::LlamaSampler;

use crate::ModelKind;
use crate::clean::Stream;
use crate::engine::{CONTEXT, Engine, Error, Options, Result, fit};

/// The prompt is decoded in batches of this many tokens; cancel is checked between them, as
/// `llama-cpp-2` does not reach llama.cpp's abort callback. A CPU build (no Metal) took ~15 s per
/// 256 tokens of gemma-4-e4b on an 8-core Linux VM, so its batches are small to keep cancel prompt.
const BATCH: usize = if cfg!(target_os = "macos") { 2048 } else { 64 };
/// Every layer on the GPU where there is one; ignored by a CPU-only build.
const GPU_LAYERS: u32 = 999;

/// llama.cpp, initialized once per process.
fn backend() -> Result<&'static LlamaBackend> {
    static BACKEND: OnceLock<std::result::Result<LlamaBackend, String>> = OnceLock::new();
    BACKEND
        .get_or_init(|| LlamaBackend::init().map_err(|e| e.to_string()))
        .as_ref()
        .map_err(|why| Error::Engine(why.clone()))
}

/// `toolcrab_engine_kit::cpu_threads`, as llama.cpp takes it.
fn threads() -> i32 {
    i32::try_from(toolcrab_engine_kit::cpu_threads_here()).unwrap_or(4)
}

/// The llama.cpp engine.
#[derive(Debug, Default, Clone, Copy)]
pub struct Llama;

/// A model loaded by `Llama`.
pub struct LlamaLoaded {
    model: LlamaModel,
    kind: ModelKind,
}

impl std::fmt::Debug for LlamaLoaded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LlamaLoaded")
            .field("kind", &self.kind)
            .finish()
    }
}

impl LlamaLoaded {
    pub fn kind(&self) -> ModelKind {
        self.kind
    }

    /// The tokens of `text` as plain text, the measure of the answer bound (`fit`) and the window.
    pub fn count_tokens(&self, text: &str) -> usize {
        self.model
            .vocab()
            .tokenize(text.as_bytes(), false, false)
            .len()
    }

    /// The context window of this model, in tokens.
    pub fn window(&self) -> usize {
        usize::try_from(self.model.n_ctx_train()).map_or(CONTEXT, |trained| trained.min(CONTEXT))
    }
}

fn engine_error(e: impl std::fmt::Display) -> Error {
    Error::Engine(e.to_string())
}

impl Engine for Llama {
    type Loaded = LlamaLoaded;

    fn load(&self, path: &Path, kind: ModelKind) -> Result<LlamaLoaded> {
        // llama.cpp says only "null result" for any failure, so the file is tried first.
        if let Err(e) = std::fs::File::open(path) {
            return Err(if e.kind() == std::io::ErrorKind::NotFound {
                Error::ModelMissing(path.to_owned())
            } else {
                Error::ModelUnreadable {
                    path: path.to_owned(),
                    reason: e.to_string(),
                }
            });
        }
        let params = LlamaModelParams::default().with_n_gpu_layers(GPU_LAYERS);
        let model = LlamaModel::load_from_file(backend()?, path, &params).map_err(|e| {
            Error::ModelUnreadable {
                path: path.to_owned(),
                reason: format!("not a model llama.cpp can load, or not enough memory ({e})"),
            }
        })?;
        Ok(LlamaLoaded { model, kind })
    }

    fn generate(
        &self,
        loaded: &LlamaLoaded,
        system: &str,
        user: &str,
        opts: &Options,
        on_token: &mut dyn FnMut(&str),
        cancel: &AtomicBool,
    ) -> Result<String> {
        let model = &loaded.model;
        let vocab = model.vocab();
        let prompt: Vec<_> = loaded
            .kind
            .prompt_parts(system, user)
            .iter()
            .flat_map(|part| vocab.tokenize(part.text.as_bytes(), false, part.markup))
            .collect();
        let window = loaded.window();
        let bound = fit(prompt.len(), loaded.count_tokens(user), window, opts)?;

        let n_ctx = u32::try_from(window).ok().and_then(NonZeroU32::new);
        let params = LlamaContextParams::default()
            .with_n_ctx(n_ctx)
            .with_n_batch(BATCH as u32)
            .with_n_threads(threads())
            .with_n_threads_batch(threads());
        let mut ctx = model
            .new_context(backend()?, params)
            .map_err(|_| Error::OutOfMemory)?;

        let mut batch = LlamaBatch::new(BATCH, 1);
        let last = prompt.len().saturating_sub(1);
        for (start, chunk) in prompt.chunks(BATCH).enumerate() {
            if cancel.load(Ordering::Relaxed) {
                return Err(Error::Cancelled);
            }
            batch.clear();
            for (offset, &token) in chunk.iter().enumerate() {
                let at = start * BATCH + offset;
                batch
                    .add(token, at as i32, &[0], at == last)
                    .map_err(engine_error)?;
            }
            ctx.decode(&mut batch).map_err(engine_error)?;
        }

        let mut sampler = if opts.temperature > 0.0 {
            LlamaSampler::chain_simple([
                LlamaSampler::temp(opts.temperature),
                LlamaSampler::dist(opts.seed),
            ])
        } else {
            LlamaSampler::greedy()
        };
        let mut text = Utf8::default();
        let mut stream = Stream::default();
        for at in prompt.len()..prompt.len() + bound {
            if cancel.load(Ordering::Relaxed) {
                return Err(Error::Cancelled);
            }
            let token = sampler.sample(&ctx, batch.n_tokens() - 1);
            sampler.accept(token);
            if vocab.is_eog(token) {
                return Ok(stream.answer());
            }
            let piece = text.push(&vocab.token_to_piece(token, true, None));
            if let Some(grown) = stream.push(&piece) {
                on_token(&grown);
            }
            batch.clear();
            batch
                .add(token, at as i32, &[0], true)
                .map_err(engine_error)?;
            ctx.decode(&mut batch).map_err(engine_error)?;
        }
        Err(Error::Unfinished {
            partial: stream.answer(),
        })
    }
}

/// Joins token bytes into UTF-8, holding back an incomplete sequence at the end: a token may end
/// inside a character.
#[derive(Default)]
struct Utf8(Vec<u8>);

impl Utf8 {
    fn push(&mut self, bytes: &[u8]) -> String {
        self.0.extend_from_slice(bytes);
        let valid = match std::str::from_utf8(&self.0) {
            Ok(_) => self.0.len(),
            Err(e) if e.error_len().is_none() => e.valid_up_to(),
            Err(_) => self.0.len(),
        };
        let done: Vec<u8> = self.0.drain(..valid).collect();
        String::from_utf8_lossy(&done).into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_split_inside_a_character_waits_for_its_end() {
        let mut text = Utf8::default();
        let bytes = "дім".as_bytes();
        assert_eq!(text.push(&bytes[..1]), "");
        assert_eq!(text.push(&bytes[1..3]), "д");
        assert_eq!(text.push(&bytes[3..]), "ім");
        assert_eq!(text.push(b"ok"), "ok");
    }

    #[test]
    fn invalid_utf8_is_replaced_not_held() {
        let mut text = Utf8::default();
        assert_eq!(text.push(&[0xff, b'a']), "\u{fffd}a");
        assert_eq!(text.push(b""), "");
    }

    #[test]
    fn a_missing_file_is_named_before_llama_cpp_runs() {
        let path = Path::new("/nonexistent/toolcrab/model.gguf");
        assert_eq!(
            Llama.load(path, ModelKind::Gemma4E2b).unwrap_err(),
            Error::ModelMissing(path.to_owned())
        );
    }

    #[test]
    fn a_file_that_is_no_model_is_unreadable() {
        let dir = std::env::temp_dir().join(format!("toolcrab-llm-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("not-a-model.gguf");
        std::fs::write(&path, b"plain text, not GGUF").unwrap();
        let err = Llama.load(&path, ModelKind::Gemma4E2b).unwrap_err();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(matches!(err, Error::ModelUnreadable { path: p, .. } if p == path));
    }
}
