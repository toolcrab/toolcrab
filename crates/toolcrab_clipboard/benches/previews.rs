//! Card previews and search over large clipboard texts: `cargo bench -p toolcrab_clipboard`.

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use toolcrab_clipboard::service::{Entry, EntryKind, matches_shown};
use toolcrab_clipboard::ui::cards_logic::card_lines_styled;
use toolcrab_ui::tokens::CARD_TEXT_LINES;

fn text_entry(id: usize, text: String) -> Entry {
    Entry {
        id: id.to_string(),
        kind: EntryKind::Text { text },
        created_at: 1,
        pinned: false,
        source_app: None,
        rich: None,
        secret: None,
        origin: None,
    }
}

fn card_lines(c: &mut Criterion) {
    let one_line = "x".repeat(1_000_000);
    let many_lines = "a short line of code\n".repeat(100_000);
    let typical = format!("{}\n{}\n{}", "a".repeat(70), "b".repeat(70), "c".repeat(60));
    for (name, text) in [
        ("card_lines_styled/1M-char line", &one_line),
        ("card_lines_styled/100k lines", &many_lines),
        ("card_lines_styled/3 lines 200 chars", &typical),
    ] {
        c.bench_function(name, |b| {
            b.iter(|| card_lines_styled(black_box(text), CARD_TEXT_LINES, &[]))
        });
    }
}

fn search(c: &mut Criterion) {
    let chunk = "Lorem ipsum dolor sit amet, Consectetur adipiscing elit. ";
    let entries: Vec<Entry> = (0..50)
        .map(|id| text_entry(id, chunk.repeat(200_000 / chunk.len())))
        .collect();
    c.bench_function("search/50 x 200 KB, 2 words", |b| {
        b.iter(|| {
            entries
                .iter()
                .filter(|entry| matches_shown(entry, black_box("consectetur elit")))
                .count()
        })
    });
}

criterion_group!(benches, card_lines, search);
criterion_main!(benches);
