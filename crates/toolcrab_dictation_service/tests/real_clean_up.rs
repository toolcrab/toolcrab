//! The shipped Clean up instruction on the real Gemma 4 E4B model. Skipped without the GGUF path;
//! loads the GPU / CPU for a minute:
//!
//! TOOLCRAB_LLM_GEMMA_4_E4B=…/gemma-4-E4B-it-Q4_K_M.gguf \
//! cargo test -p toolcrab_dictation_service --release --test real_clean_up -- --ignored --nocapture

use std::path::Path;
use std::sync::atomic::AtomicBool;

use toolcrab_dictation_service::actions::{CLEAN_UP, shipped};
use toolcrab_dictation_service::rewrite::{LANG, language_name, message};
use toolcrab_llm::llama::Llama;
use toolcrab_llm::{Engine, ModelKind, Options};

/// A dictation, the language its speech was tagged with and the checks on the answer: each
/// `any` group needs one of its words, no `none` word may appear, and an answer to a text
/// without Cyrillic letters has none either.
struct Case {
    text: &'static str,
    lang: &'static str,
    any: &'static [&'static [&'static str]],
    none: &'static [&'static str],
}

const CASES: &[Case] = &[
    Case {
        text: "Нужна полка длиной один метр, нет, подожди, метр двадцать, и ширина тридцать сантиметров.",
        lang: "ru",
        any: &[&["1,2", "метр двадцать", "1 метр 20"], &["30"]],
        none: &["1 метр,", "один метр"],
    },
    Case {
        text: "Длина стола два метра. Ой, точнее, два с половиной метра. Высота семьдесят пять сантиметров.",
        lang: "ru",
        any: &[&["2,5", "два с половиной"], &["75"]],
        none: &["2 метра.", "два метра."],
    },
    Case {
        text: "Закажи пять коробок. Хотя нет, давай семь. И ещё скотч.",
        lang: "ru",
        any: &[&["7", "семь"], &["скотч"]],
        none: &["5", "пять"],
    },
    Case {
        text: "The deadline is Monday. Actually, make it Wednesday. And tell the team.",
        lang: "en",
        any: &[&["Wednesday"]],
        none: &["Monday"],
    },
    Case {
        text: "Send it to John, sorry, I mean to Jane, by Monday, actually by Tuesday.",
        lang: "en",
        any: &[&["Jane"], &["Tuesday"]],
        none: &["John", "Monday"],
    },
    Case {
        text: "Нам нужно не два метра, а три метра кабеля.",
        lang: "ru",
        any: &[&["2", "два"], &["3", "три"]],
        none: &[],
    },
    Case {
        text: "Сначала один метр, потом полтора метра, потом два — так растёт цена за доставку.",
        lang: "ru",
        any: &[&["1", "один"], &["1,5", "полтора"], &["2", "два"]],
        none: &[],
    },
    Case {
        text: "Um, so, like, I think we should, you know, move the meeting to Thursday at four.",
        lang: "en",
        any: &[&["Thursday"]],
        none: &["Um", "you know", "like,"],
    },
    Case {
        text: "Um, so, the shelf should be one meter long. No wait, actually, one and a half meters.",
        lang: "ru",
        any: &[&["1.5", "one and a half", "1,5"]],
        none: &["Um"],
    },
];

fn cyrillic(text: &str) -> bool {
    text.chars().any(|c| matches!(c, '\u{0400}'..='\u{052f}'))
}

/// The checks `answer` fails, as words.
fn failures(case: &Case, answer: &str) -> Vec<String> {
    let mut failed: Vec<String> = case
        .any
        .iter()
        .filter(|group| !group.iter().any(|w| answer.contains(w)))
        .map(|group| format!("missing one of {group:?}"))
        .collect();
    failed.extend(
        case.none
            .iter()
            .filter(|w| answer.contains(*w))
            .map(|w| format!("contains {w:?}")),
    );
    if !cyrillic(case.text) && cyrillic(answer) {
        failed.push("translated into Cyrillic".into());
    }
    failed
}

#[test]
#[ignore = "needs the real Gemma 4 E4B model"]
fn clean_up_keeps_the_corrected_version() {
    let var = "TOOLCRAB_LLM_GEMMA_4_E4B";
    let Ok(path) = std::env::var(var) else {
        eprintln!("skipped: set {var} to the GGUF file");
        return;
    };
    let model = Llama.load(Path::new(&path), ModelKind::Gemma4E4b).unwrap();
    let instruction = shipped(CLEAN_UP).unwrap();
    let no = AtomicBool::new(false);
    let mut failed = Vec::new();
    for case in CASES {
        let system = instruction.replace(LANG, language_name(Some(case.lang), case.text));
        let answer = Llama
            .generate(
                &model,
                &system,
                &message(case.text),
                &Options::default(),
                &mut |_| {},
                &no,
            )
            .unwrap();
        let wrong = failures(case, &answer);
        eprintln!(
            "{} {}\n  -> {}",
            if wrong.is_empty() { "ok  " } else { "FAIL" },
            case.text,
            answer.trim()
        );
        for why in &wrong {
            eprintln!("     {why}");
        }
        if !wrong.is_empty() {
            failed.push(case.text);
        }
    }
    assert!(failed.is_empty(), "failed: {failed:?}");
}
