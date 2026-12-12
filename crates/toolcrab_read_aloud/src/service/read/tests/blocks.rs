//! The blocks of a web selection: each its own paragraph of its kind, a list item's marker shown
//! and not spoken, and a text without blocks prepared as before.

use toolcrab_platform::BlockKind::{Heading, ListItem, Text};

use super::*;

/// A page's text and blocks from its blocks' texts and kinds, in order.
fn page(blocks: &[(&str, BlockKind)]) -> (String, Vec<TextBlock>) {
    let mut text = String::new();
    let blocks = blocks
        .iter()
        .map(|&(block, kind)| {
            text.push_str(block);
            TextBlock {
                end: text.len(),
                kind,
            }
        })
        .collect();
    (text, blocks)
}

type Shown = (String, BlockKind, String, bool);

/// Each unit `prepared` gives for `blocks` within `max`: its text, kind, marker and whether it
/// ends a paragraph; and whether the text was cut.
fn shaped(blocks: &[(&str, BlockKind)], max: usize) -> (Vec<Shown>, bool) {
    let (text, blocks) = page(blocks);
    let (pieces, shapes, cut) = prepared(&text, &blocks, max, Language::En);
    assert_eq!(pieces.len(), shapes.len());
    let units = pieces
        .into_iter()
        .zip(shapes)
        .map(|(piece, (kind, marker))| (piece.text, kind, marker, piece.paragraph_end))
        .collect();
    (units, cut)
}

fn unit(text: &str, kind: BlockKind, marker: &str, end: bool) -> Shown {
    (text.into(), kind, marker.into(), end)
}

#[test]
fn each_block_of_a_page_is_its_own_paragraph_of_its_kind() {
    let (units, cut) = shaped(
        &[
            ("Brewing tea\n", Heading),
            ("Pick a mug you like. Fill the kettle with water.\n", Text),
            ("• Boil the water\n", ListItem),
            ("1. Pour it over the leaves\n", ListItem),
        ],
        MAX_READ_CHARS,
    );
    assert!(!cut);
    assert_eq!(
        units,
        [
            unit("Brewing tea", Heading, "", true),
            unit(
                "Pick a mug you like. Fill the kettle with water.",
                Text,
                "",
                true
            ),
            unit("Boil the water", ListItem, "•", true),
            unit("Pour it over the leaves", ListItem, "1.", true),
        ],
        "no unit spans two blocks; the markers are shown, never spoken"
    );
}

#[test]
fn a_block_of_several_sentences_is_several_units_of_its_kind_the_marker_on_the_first() {
    let (units, _) = shaped(
        &[
            (
                "1. Boil the water in a kettle. Let it cool a little. Then pour it slowly.\n",
                ListItem,
            ),
            ("Steep it\n", Heading),
        ],
        MAX_READ_CHARS,
    );
    assert_eq!(
        units,
        [
            unit("Boil the water in a kettle.", ListItem, "1.", false),
            unit(
                "Let it cool a little. Then pour it slowly.",
                ListItem,
                "",
                true
            ),
            unit("Steep it", Heading, "", true),
        ]
    );
}

#[test]
fn without_blocks_the_text_is_prepared_as_written() {
    let text = "Brewing tea\n• Boil the water\nPick a mug, any mug you like at all for this, really. Fine.";
    for max in [MAX_READ_CHARS, 30] {
        let (pieces, shapes, cut) = prepared(text, &[], max, Language::En);
        let (kept, was_cut) = within_limit(text, max);
        assert_eq!(cut, was_cut);
        assert_eq!(
            pieces,
            toolcrab_tts::prepare(kept, &prepare_options(Language::En)),
            "{max}"
        );
        assert!(!pieces.is_empty());
        assert!(
            shapes
                .iter()
                .all(|shape| *shape == (BlockKind::Text, String::new())),
            "{max}"
        );
        assert_eq!(shapes.len(), pieces.len());
    }
}

#[test]
fn a_blank_block_and_a_bare_marker_say_nothing_and_split_nothing() {
    let (units, _) = shaped(
        &[
            ("Steep it well.\n", Text),
            (" \n\t", Text),
            ("•\n", ListItem),
            ("◦ \n", ListItem),
            ("\n", Heading),
            ("Drink it warm.", Text),
        ],
        MAX_READ_CHARS,
    );
    assert_eq!(
        units,
        [
            unit("Steep it well.", Text, "", true),
            unit("Drink it warm.", Text, "", true),
        ]
    );
    assert_eq!(shaped(&[(" \n", Text)], MAX_READ_CHARS).0, []);
}

#[test]
fn the_cap_cuts_the_blocks_with_the_text() {
    let blocks = [
        ("Brewing tea\n", Heading),
        ("Boil the water. Pour it over the leaves now.\n", Text),
        ("• Wait\n", ListItem),
    ];
    let whole: usize = blocks.iter().map(|(text, _)| text.chars().count()).sum();
    let (units, cut) = shaped(&blocks, whole);
    assert!(!cut, "exactly the limit");
    assert_eq!(units.len(), 3);

    let (units, cut) = shaped(&blocks, 30);
    assert!(cut);
    assert_eq!(
        units,
        [
            unit("Brewing tea", Heading, "", true),
            unit("Boil the water.", Text, "", true),
        ],
        "cut inside a block: its kept part ends a paragraph, the blocks after it are gone"
    );

    let heading = blocks[0].0.chars().count();
    for max in [heading, heading + 1] {
        let (units, cut) = shaped(&blocks, max);
        assert!(cut);
        assert_eq!(
            units,
            [unit("Brewing tea", Heading, "", true)],
            "cut at the end of a block, {max}"
        );
    }
}

#[test]
fn the_first_clause_of_a_heading_is_cut_and_both_halves_stay_a_heading() {
    let (units, _) = shaped(
        &[
            (
                "The quick guide to brewing tea, with every single step explained in plain words\n",
                Heading,
            ),
            ("Boil the water.\n", Text),
        ],
        MAX_READ_CHARS,
    );
    assert_eq!(
        units,
        [
            unit("The quick guide to brewing tea,", Heading, "", false),
            unit(
                "with every single step explained in plain words",
                Heading,
                "",
                true
            ),
            unit("Boil the water.", Text, "", true),
        ]
    );
}

#[test]
fn a_list_marker_is_told_from_the_items_own_words() {
    let cases = [
        ("• Tea", ("•", "Tea")),
        ("◦\u{a0}Tea", ("◦", "Tea")),
        ("-\tTea", ("-", "Tea")),
        ("1. Tea", ("1.", "Tea")),
        ("123) Tea", ("123)", "Tea")),
        ("b. Tea", ("b.", "Tea")),
        ("IV.  Tea", ("IV.", "Tea")),
        ("1234. Tea", ("", "1234. Tea")),
        ("Dr. Who", ("", "Dr. Who")),
        ("viv. Tea", ("viv.", "Tea")),
        ("Tea time", ("", "Tea time")),
        ("Tea", ("", "Tea")),
        ("•", ("", "•")),
        ("", ("", "")),
    ];
    for (item, expected) in cases {
        assert_eq!(list_marker(item), expected, "{item:?}");
    }
}

#[test]
fn a_selection_of_blocks_is_spoken_block_by_block_without_its_bullets() {
    let rig = Rig::new("read-blocks");
    let (text, blocks) = page(&[
        ("Tea\n", Heading),
        ("• Boil\n", ListItem),
        ("• Pour\n", ListItem),
    ]);
    *lock(&rig.sources.selection) = Ok(Found::Text(text, blocks));
    let id = rig.read(Source::Selection).unwrap();
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(rig.spoken(), ["Tea", "Boil", "Pour"]);
    rig.silent();
}
