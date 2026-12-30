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
- Under the narrow card of a failed Homebrew operation stand the reason, if `brew` could not run, and
  the button of the log. The button has its own line: in the narrowest island the card has no room for
  it, and "Hide log" is long in some languages.
- The controls and the time line of an open dictation row go under the buttons, across the whole
  row. The player and the learned lines get the full width.
- The player of an open dictation row has no `min_w_0`. It never shrinks under Play, the shortest
  bar and the time, so the buttons wrap to a line of their own and do not cover the time.
- A row or a section grows with its failure sentence, and gives the room back when the sentence
  goes. The sentence says what to do, so it is never cut
  ([0140](0140-failures-say-why-in-the-apps-language.md)).
- A process that listens on several ports has a row for each. Its stop shows in one of them only: the
  row where Stop was clicked, or, when that port closes, another row of the process. The other rows
  have no Stop meanwhile. The section grows by one sentence, and a click on an answer has one target.
- The controls of an attention row, of a stopped process's row and of a settings row with a custom
  control go under the text when they leave it less than 100 points. The three rows share one
  constant, so they change over at the same text width. In the narrowest island the Ukrainian
  Force stop and Cancel left the sentence 17 points.
- Beside its control, the text of such a settings row takes at most 60 % of the row. With the
  control under it, at the right edge, the text takes the whole row, so a long description needs
  fewer lines. The control's column therefore takes at least 40 % of the row; a maximum width on
  the text would also hold after the wrap.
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

- `crates/toolcrab_audio/src/ui/mod.rs`: `problem_height`.
- `crates/toolcrab_color/src/ui/mod.rs`: `ColorSection::render`, `pick_failure_height`.
- `crates/toolcrab_dictation/src/ui/section.rs`: `DictationSection::top`, `DictationSection::row`,
  `DictationSection::open_parts`, `failures_height`, `top_failures_height`, `wanted_height_in`.
- `crates/toolcrab_dictation/src/ui/panel.rs`: `lines_over`.
- `crates/toolcrab_dictation/src/ui/replacements.rs`: `bounded`.
- `crates/toolcrab_dictation/src/ui/voice_phrases.rs`: `render`.
- `crates/toolcrab_homebrew/src/ui/mod.rs`: `HomebrewSection::render_row`,
  `HomebrewSection::wanted_height`, `HomebrewSection::render_failure`.
- `crates/toolcrab_processes/src/ui/mod.rs`: `ProcessesSection::render_flow`,
  `ProcessesSection::render_row`, `ProcessesSection::sentence_row`.
- `crates/toolcrab_processes/src/ui/logic.rs`: `stop_row`.
- `crates/toolcrab_timer/src/ui/mod.rs`: `TimerSection::render_row`, `QuickTimer::render`.
- `crates/toolcrab_text/src/window.rs`: test
  `the_right_group_fits_beside_the_left_group_in_every_locale`.
- `crates/toolcrab_ui/src/lib.rs`: `tokens::ROW_TEXT_MIN_WIDTH`. Its users are
  `crates/toolcrab_ui/src/attention.rs`: `row`, `row_height`;
  `crates/toolcrab_ui/src/settings_page.rs`: `custom_row`; and
  `crates/toolcrab_processes/src/ui/mod.rs`: `ProcessesSection::sentence_row`.
