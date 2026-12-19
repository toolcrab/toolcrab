//! The real engine on the shipped models. Each test reads its GGUF path from an environment
//! variable and is skipped without it; they load the GPU / CPU for a minute, one model at a time:
//!
//! TOOLCRAB_LLM_GEMMA_4_E2B=…/gemma-4-E2B-it-Q4_K_M.gguf \
//! TOOLCRAB_LLM_GEMMA_4_E4B=…/gemma-4-E4B-it-Q4_K_M.gguf \
//! TOOLCRAB_LLM_GEMMA_4_12B=…/gemma-4-12b-it-Q4_K_M.gguf \
//! cargo test -p toolcrab_llm --release --test real_models -- --ignored --test-threads=1 --nocapture

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use toolcrab_llm::engine::CONTEXT;
use toolcrab_llm::llama::Llama;
use toolcrab_llm::{Engine, Error, ModelKind, Options};

const SYSTEM: &str = "You are a text editor for dictated speech. The user message holds a raw \
transcript between <text> and </text>. Rewrite it as clean written English: remove filler words, \
fix punctuation and capitals, keep the meaning. Answer with the edited text only.";
const USER: &str =
    "<text>\num so yeah remind me to like send the invoice to the client by Friday\n</text>";

/// The physical footprint of this process in MB, as Activity Monitor shows it.
#[cfg(target_os = "macos")]
fn footprint_mb() -> f64 {
    let mut info = std::mem::MaybeUninit::<libc::rusage_info_v2>::zeroed();
    // SAFETY: proc_pid_rusage writes a rusage_info_v2 into the buffer, which is that size.
    let rc = unsafe {
        libc::proc_pid_rusage(
            libc::getpid(),
            libc::RUSAGE_INFO_V2,
            info.as_mut_ptr().cast::<libc::rusage_info_t>(),
        )
    };
    if rc != 0 {
        return f64::NAN;
    }
    // SAFETY: filled by the successful call above.
    unsafe { info.assume_init() }.ri_phys_footprint as f64 / 1_048_576.0
}

#[cfg(not(target_os = "macos"))]
fn footprint_mb() -> f64 {
    f64::NAN
}

fn check(kind: ModelKind) {
    let var = format!(
        "TOOLCRAB_LLM_{}",
        kind.id().to_uppercase().replace('-', "_")
    );
    let Ok(path) = std::env::var(&var) else {
        eprintln!("skipped: set {var} to the GGUF file");
        return;
    };
    let base = footprint_mb();
    let started = Instant::now();
    let model = Llama.load(Path::new(&path), kind).unwrap();
    let load = started.elapsed();
    let no = AtomicBool::new(false);

    let mut shown = String::new();
    let mut first = None;
    let started = Instant::now();
    let answer = Llama
        .generate(
            &model,
            SYSTEM,
            USER,
            &Options::default(),
            &mut |piece| {
                first.get_or_insert(started.elapsed());
                shown.push_str(piece);
            },
            &no,
        )
        .unwrap();
    let total = started.elapsed();
    let first = first.unwrap_or(total);
    let tokens = model.count_tokens(&answer);
    let busy = footprint_mb();

    assert!(!answer.is_empty());
    assert_eq!(answer, answer.trim());
    for marker in ["<|turn>", "<turn|>", "<|channel>", "<channel|>", "<bos>"] {
        assert!(!answer.contains(marker), "{marker} in {answer:?}");
    }
    assert_eq!(shown.trim_end(), answer);
    assert!(answer.contains("invoice"), "{answer:?}");

    let again = Llama
        .generate(&model, SYSTEM, USER, &Options::default(), &mut |_| {}, &no)
        .unwrap();
    assert_eq!(again, answer, "the defaults are deterministic");

    let cancel = AtomicBool::new(false);
    let mut pieces = 0;
    let cancelled = Llama.generate(
        &model,
        SYSTEM,
        USER,
        &Options::default(),
        &mut |_| {
            pieces += 1;
            cancel.store(true, Ordering::Relaxed);
        },
        &cancel,
    );
    assert_eq!(cancelled, Err(Error::Cancelled));
    assert_eq!(pieces, 1);

    let many_batches = format!("<text>\n{}</text>", "word ".repeat(CONTEXT / 2));
    let cancel = AtomicBool::new(false);
    let mut pieces = 0;
    let in_prompt = std::thread::scope(|s| {
        s.spawn(|| {
            std::thread::sleep(Duration::from_millis(20));
            cancel.store(true, Ordering::Relaxed);
        });
        Llama.generate(
            &model,
            SYSTEM,
            &many_batches,
            &Options::default(),
            &mut |_| pieces += 1,
            &cancel,
        )
    });
    assert_eq!(
        in_prompt,
        Err(Error::Cancelled),
        "cancelled while reading the prompt"
    );
    assert_eq!(pieces, 0);

    let long = format!("<text>\n{}</text>", "word ".repeat(CONTEXT));
    let too_long = Llama.generate(&model, SYSTEM, &long, &Options::default(), &mut |_| {}, &no);
    assert!(
        matches!(too_long, Err(Error::TooLong { limit, .. }) if limit == CONTEXT),
        "{too_long:?}"
    );

    let short = Options {
        max_tokens: Some(3),
        ..Options::default()
    };
    let cut = Llama.generate(&model, SYSTEM, USER, &short, &mut |_| {}, &no);
    assert!(matches!(cut, Err(Error::Unfinished { .. })), "{cut:?}");

    // A long answer for the speed: 256 tokens of a plan.
    let long_opts = Options {
        max_tokens: Some(256),
        ..Options::default()
    };
    let mut long_first = None;
    let started = Instant::now();
    let long = Llama.generate(
        &model,
        "Expand the user text into a detailed project plan of at least 400 words.",
        USER,
        &long_opts,
        &mut |_| {
            long_first.get_or_insert(started.elapsed());
        },
        &no,
    );
    let long_total = started.elapsed();
    let long_text = match long {
        Ok(text) | Err(Error::Unfinished { partial: text }) => text,
        Err(e) => panic!("{e}"),
    };
    let long_tokens = model.count_tokens(&long_text);
    let long_speed =
        long_tokens as f64 / (long_total - long_first.unwrap_or(long_total)).as_secs_f64();

    drop(model);
    std::thread::sleep(Duration::from_secs(1));
    let unloaded = footprint_mb();
    eprintln!(
        "{}: load {} ms, first piece {} ms, answer {tokens} tokens in {} ms, {long_tokens} \
         tokens at {long_speed:.1} tok/s; footprint MB: before {base:.0}, loaded {busy:.0}, \
         unloaded {unloaded:.0}; answer {answer:?}",
        kind.id(),
        load.as_millis(),
        first.as_millis(),
        total.as_millis(),
    );
}

#[test]
#[ignore = "needs TOOLCRAB_LLM_GEMMA_4_E2B, and loads the GPU"]
fn gemma_4_e2b() {
    check(ModelKind::Gemma4E2b);
}

#[test]
#[ignore = "needs TOOLCRAB_LLM_GEMMA_4_E4B, and loads the GPU"]
fn gemma_4_e4b() {
    check(ModelKind::Gemma4E4b);
}

#[test]
#[ignore = "needs TOOLCRAB_LLM_GEMMA_4_12B, and loads the GPU"]
fn gemma_4_12b() {
    check(ModelKind::Gemma4_12b);
}
