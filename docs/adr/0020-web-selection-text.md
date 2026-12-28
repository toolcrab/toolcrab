# 0020. A web selection is rebuilt from the page, and only with proof

- Status: Accepted
- Date: 2026-12-28

## Context

Chrome reports a selection's text with errors. It can glue a heading to the next block. Where
automatic hyphenation splits words, it counts offsets in the page text but cuts its drawn text
there, one unit off for each drawn hyphen. So characters are put in front and cut off the end.
Its text markers, which allow a repair, have habits of their own.

## Decision

**When**

- The repair is asked for whatever breaks the text has: a glued heading can sit beside a paragraph
  break that was kept. Outside web content this costs one attribute call that answers nothing.

**Walking the text markers (`blocks`)**

- The two ends of the range are put in text order first. Chrome's range runs from where the
  selection was begun, so from its end when it was made upwards.
- Chrome finds no paragraph end from inside a paragraph's text, only from the marker before the
  paragraph. The walk goes to the paragraph's start, one marker back, and asks from there.
- A marker at a paragraph's edge lies in the paragraph, not in a leaf, and is counted in the text
  of its leaves. `leaf_at` takes the paragraph's only child and gives up when there are more.
- A last leaf with the same page text as the first may be the first, even when `ax::same` does not
  tell it. Its start then counts as inside the leaf.
- Two markers at one place may come in either order. The text between them decides: none means the
  same place, and the list marker counts as selected.

**Repairing the ends (`selection_text.rs`)**

- Nothing is put back or dropped without proof from the text. A browser that draws hyphens but
  cuts nothing fits the pattern too when the text repeats, so `end_of` restores nothing then.

## Consequences

- With repeating text the early start cannot be told from the true one, and one character too many
  may stay in front ("ti" is read as "tti"; "e" of "here", the last "о" of "молоко"). This is an
  accepted limit.
- When a leaf is read as two and a character of two UTF-16 units is cut at both ends, the half in
  front stays as U+FFFD.
- The tests run every selection of their fixtures and list exactly the ones still read wrong. A
  longer list is a regression; a shorter one is a gain to record.
- The live cases compare the repaired text, not what Chrome gives. For "и" after three drawn
  hyphens Chrome gives "к", which lies wholly before the word; for " и к" it gives "‐ки ", of
  which only a space is left after the part in front is dropped.

## Code

Paths are under `crates/toolcrab_platform/src/`.

- `macos/selection.rs`: `selected_text`, `blocks`, `leaf_at`, `list_marker`.
- `selection_text.rs`: `end_of`, `start_of`, `within_leaf`.
- `selection_text.rs`, tests:
  `a_selection_in_one_leaf_read_as_two_leaves_reads_nothing_new_in_front_of_it`,
  `a_selection_on_into_another_leaf_never_reads_a_character_in_front_of_it`.
- `macos/selection/live.rs`: `cases`, the live test page.
