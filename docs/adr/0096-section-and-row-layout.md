# 0096. Sections and rows keep their size and columns in every state

- Status: Accepted
- Date: 2026-12-28

## Context

A section is shown on several surfaces, and the main window scrolls it. A row shows different
buttons and texts in each state, and the labels have a different width in each language.

## Decision

Sections:

- The colour section takes the height of its content, so that a scrolling parent can scroll it.
- In the dictation section, the paused line stands in the hint's place, so the section keeps its
  height.
- In the boxed list of replacements the rows carry the padding, not the box. The scrollbar then
  keeps to the box's edge.

Columns:

- The action column of a Homebrew row holds an invisible copy of every variant, stacked in one grid
  cell. The column is as wide as the widest variant in any locale.
- A finished timer has empty slots in place of pause / resume and +1 min, so the time and the
  buttons keep their columns.
- A timer's pin stands beside the close button in every state, as the clipboard's pin does.
- The quick strip gives the timer slot a fixed width, and the time takes what the buttons leave. A
  finished timer still ends with its close button at the edge.

Narrow room:

- A long "old → new" version of a Homebrew package gets its own line, so the name and the action
  keep their room.
- The controls and the time line of an open dictation row go under the buttons, across the whole
  row. The player and the learned lines get the full width.
- The player of an open dictation row has no `min_w_0`. It never shrinks under Play, the shortest
  bar and the time, so the buttons wrap to a line of their own and do not cover the time.
- Built-in voice phrases are one flex item each, so lines break between phrases. A phrase that is
  too long wraps itself.

Tests:

- `t!` reads one locale for the whole process. The text window's layout test checks the other
  locales through the row's own measures, with the drawn Translate button.

## Consequences

- A new button variant of a Homebrew row needs an invisible copy in the same cell.
- Adding `min_w_0` to the dictation player looks harmless and brings the overlap back.
- The layout test does not draw the other locales, so a drawing that ignores the row's measures is
  not caught.

## Code

- `crates/toolcrab_color/src/ui/mod.rs`: `ColorSection::render`.
- `crates/toolcrab_dictation/src/ui/section.rs`: `DictationSection::top`, `DictationSection::row`,
  `DictationSection::open_parts`.
- `crates/toolcrab_dictation/src/ui/replacements.rs`: `bounded`.
- `crates/toolcrab_dictation/src/ui/voice_phrases.rs`: `render`.
- `crates/toolcrab_homebrew/src/ui/mod.rs`: `HomebrewSection::render_row`.
- `crates/toolcrab_timer/src/ui/mod.rs`: `TimerSection::render_row`, `QuickTimer::render`.
- `crates/toolcrab_text/src/window.rs`: test
  `the_right_group_fits_beside_the_left_group_in_every_locale`.
