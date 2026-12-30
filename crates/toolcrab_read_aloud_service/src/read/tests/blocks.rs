//! The blocks of a web selection: each its own paragraph of its kind, a list item's marker shown
//! and not spoken, and a text without blocks prepared as before.

use toolcrab_platform::BlockKind::{Heading, ListItem, Text};

use super::*;

/// A page's text and blocks from its blocks' texts and kinds, in order. A `|` in a block's text
/// is not text: the marker the app reports ends there.
pub(super) fn page(blocks: &[(&str, BlockKind)]) -> (String, Vec<TextBlock>) {
    let mut text = String::new();
    let blocks = blocks
        .iter()
        .map(|&(block, kind)| {
            let (marker, rest) = block.split_once('|').unwrap_or(("", block));
            text.push_str(marker);
            text.push_str(rest);
            TextBlock {
                end: text.len(),
                kind,
                marker: marker.len(),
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
    let (pieces, shapes, cut) = prepared(&text, &blocks, max, Language::En, Portuguese::Brazil);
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
            ("• |Boil the water\n", ListItem),
            ("1. |Pour it over the leaves\n", ListItem),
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
                "1. |Boil the water in a kettle. Let it cool a little. Then pour it slowly.\n",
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
        let (pieces, shapes, cut) = prepared(text, &[], max, Language::En, Portuguese::Brazil);
        let (kept, was_cut) = within_limit(text, max);
        assert_eq!(cut, was_cut);
        assert_eq!(
            pieces,
            toolcrab_tts::prepare(kept, &prepare_options(Language::En, Portuguese::Brazil)),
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
            ("•|\n", ListItem),
            ("◦ |\n", ListItem),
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
        ("• |Wait\n", ListItem),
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
fn a_list_item_is_split_at_the_marker_the_app_reports_and_nowhere_else() {
    let (units, _) = shaped(
        &[
            ("A. Smith said hello.\n", ListItem),
            ("1. |+ 5 points for weeding.\n", ListItem),
            ("•\u{a0}|Rake the beds.\n", ListItem),
            ("2.|\u{a0}Water the roses.\n", ListItem),
            ("Tea|", ListItem),
            ("C. Ronaldo scored.", ListItem),
        ],
        MAX_READ_CHARS,
    );
    let spoken = |text: &str| {
        let pieces =
            toolcrab_tts::prepare(text, &prepare_options(Language::En, Portuguese::Brazil));
        assert_eq!(pieces.len(), 1, "{text:?}");
        pieces[0].text.clone()
    };
    assert_eq!(
        units,
        [
            unit("A. Smith said hello.", ListItem, "", true),
            unit(&spoken("+ 5 points for weeding."), ListItem, "1.", true),
            unit("Rake the beds.", ListItem, "•", true),
            unit("Water the roses.", ListItem, "2.", true),
            unit("C. Ronaldo scored.", ListItem, "", true),
        ],
        "no marker reported: every word spoken; a marker as long as its block: the block says \
         nothing; a no-break space on either side of the marker's end is trimmed"
    );
}

#[test]
fn a_marker_off_a_char_boundary_strips_nothing_and_one_past_its_block_takes_all_of_it() {
    let text = "Été au jardin.\nTea";
    let blocks = [
        TextBlock {
            end: text.find('\n').unwrap() + 1,
            kind: ListItem,
            marker: 1,
        },
        TextBlock {
            end: text.len(),
            kind: ListItem,
            marker: 40,
        },
    ];
    let (pieces, shapes, _) = prepared(
        text,
        &blocks,
        MAX_READ_CHARS,
        Language::En,
        Portuguese::Brazil,
    );
    let spoken: Vec<&str> = pieces.iter().map(|piece| piece.text.as_str()).collect();
    assert_eq!(
        spoken,
        ["Été au jardin."],
        "inside 'É': all of it kept; past \"Tea\": the item says nothing"
    );
    assert_eq!(shapes, [(ListItem, String::new())]);
}

/// Reads of the live check's fixture (`toolcrab_platform`'s
/// `macos/selection/fixtures/article.html`) as the real entry gives them: text, block ends and
/// reported markers.
#[test]
fn reads_of_the_live_fixture_keep_every_word() {
    let read = |text: &str, blocks: &[(usize, BlockKind, usize)]| {
        let blocks: Vec<TextBlock> = (blocks.iter())
            .map(|&(end, kind, marker)| TextBlock { end, kind, marker })
            .collect();
        let (pieces, shapes, _) = prepared(
            text,
            &blocks,
            MAX_READ_CHARS,
            Language::En,
            Portuguese::Brazil,
        );
        (pieces.into_iter().zip(shapes))
            .map(|(piece, (_, marker))| (piece.text, marker))
            .collect::<Vec<_>>()
    };
    let said = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
        (pairs.iter())
            .map(|&(text, marker)| (text.into(), marker.into()))
            .collect()
    };
    assert_eq!(
        read(
            "A. Smith said hello.\n• Rake the beds.",
            &[(21, ListItem, 0), (39, ListItem, 4)]
        ),
        said(&[("A. Smith said hello.", ""), ("Rake the beds.", "•")]),
        "a selection from past the bullet"
    );
    assert_eq!(
        read(
            "Garden notes\n• A. Smith said hello.\n• Rake the beds.",
            &[(13, Heading, 0), (38, ListItem, 4), (56, ListItem, 4)]
        ),
        said(&[
            ("Garden notes", ""),
            ("A. Smith said hello.", "•"),
            ("Rake the beds.", "•")
        ])
    );
    assert_eq!(
        read(
            "Water the roses.\nJ. Brown planted beans.\nThe end.",
            &[(17, ListItem, 0), (41, ListItem, 0), (49, Text, 0)]
        ),
        said(&[
            ("Water the roses.", ""),
            ("J. Brown planted beans.", ""),
            ("The end.", "")
        ]),
        "a list with no markers"
    );
    assert_eq!(
        read(
            "A. Ames sowed peas.\nB. Beans.",
            &[(20, ListItem, 0), (29, ListItem, 3)]
        ),
        said(&[("A. Ames sowed peas.", ""), ("Beans.", "B.")]),
        "words that read as the item's marker, the marker itself unselected"
    );
}

#[test]
fn a_selection_of_blocks_is_spoken_block_by_block_without_its_bullets() {
    let rig = Rig::new("read-blocks");
    let (text, blocks) = page(&[
        ("Tea\n", Heading),
        ("• |Boil\n", ListItem),
        ("• |Pour\n", ListItem),
    ]);
    *lock(&rig.sources.selection) = Ok(Found::Text(text, blocks));
    let id = rig.read(Source::Selection).unwrap();
    assert_eq!(rig.ended(id), Outcome::Finished { cut: false });
    assert_eq!(rig.spoken(), ["Tea", "Boil", "Pour"]);
    rig.silent();
}
