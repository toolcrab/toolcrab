//! whisper.cpp and llama.cpp in one program, on the one ggml they share: Whisper decodes the same
//! text before a language model is loaded, while it is loaded and after it answered. Skipped
//! without its files; a 16 kHz mono 16-bit WAV of speech can come from macOS `say`:
//!
//! say -o speech.aiff "Please move the meeting to Thursday at four o'clock and send the report to the whole team before Friday."
//! afconvert -f WAVE -d LEI16@16000 -c 1 speech.aiff speech.wav
//! TOOLCRAB_SPEECH_MODEL=…/ggml-tiny.bin TOOLCRAB_SPEECH_WAV=speech.wav \
//! TOOLCRAB_LLM_GEMMA_4_E2B=…/gemma-4-E2B-it-Q4_K_M.gguf \
//! cargo test -p toolcrab_llm --release --test with_whisper -- --ignored --nocapture

use std::path::Path;
use std::sync::atomic::AtomicBool;

use toolcrab_llm::llama::Llama;
use toolcrab_llm::{Engine, ModelKind, Options};
use toolcrab_speech::LangCode;
use toolcrab_speech::engine::Recognizer;
use toolcrab_speech::whisper::Whisper;

fn transcribe(whisper: &mut Whisper, audio: &[f32]) -> String {
    let segments = whisper
        .decode(audio, LangCode("en".into()), &AtomicBool::new(false))
        .unwrap();
    segments.iter().map(|s| s.text.as_str()).collect()
}

#[test]
#[ignore = "needs TOOLCRAB_SPEECH_MODEL, TOOLCRAB_SPEECH_WAV and TOOLCRAB_LLM_GEMMA_4_E2B"]
fn whisper_and_llama_share_one_ggml() {
    let (Ok(speech), Ok(wav), Ok(llm)) = (
        std::env::var("TOOLCRAB_SPEECH_MODEL"),
        std::env::var("TOOLCRAB_SPEECH_WAV"),
        std::env::var("TOOLCRAB_LLM_GEMMA_4_E2B"),
    ) else {
        eprintln!(
            "skipped: set TOOLCRAB_SPEECH_MODEL, TOOLCRAB_SPEECH_WAV and TOOLCRAB_LLM_GEMMA_4_E2B"
        );
        return;
    };
    let audio = toolcrab_speech::wav::read_range(Path::new(&wav), 0, u32::MAX).unwrap();
    let mut whisper = Whisper::new(Path::new(&speech)).unwrap();
    let before = transcribe(&mut whisper, &audio);
    eprintln!("whisper before: {before:?}");
    assert!(!before.trim().is_empty());

    let model = Llama.load(Path::new(&llm), ModelKind::Gemma4E2b).unwrap();
    assert_eq!(transcribe(&mut whisper, &audio), before);
    let answer = Llama
        .generate(
            &model,
            "Repeat the user text as one clean sentence.",
            &before,
            &Options::default(),
            &mut |_| {},
            &AtomicBool::new(false),
        )
        .unwrap();
    eprintln!("llama: {answer:?}");
    assert!(!answer.is_empty());
    assert_eq!(transcribe(&mut whisper, &audio), before);
    drop(model);
    assert_eq!(transcribe(&mut whisper, &audio), before);
}
