# 0049. The launcher section measures itself and follows state in render

- Status: Accepted
- Date: 2026-12-28

## Context

The island reads the height that a section wants before it draws the section. The launcher learns
some of its heights only while it draws: the lines of the folder card, of the phrase line, of the
refused folders and of the searched folders.

Some changes also come without an event of their own. A changed setting, a feature turned on or
off and another language only cause a redraw. All sections share one file search, and a new
request replaces the one before it.

## Decision

- When a section changes its wanted height, or takes over a text or a phrase, while it draws, it
  asks for one more frame (`window.request_animation_frame`). The island read the height before
  that change, so only the next frame shows the right one.
- The state of the file search is compared with the last known one in `render`. The actions are
  compared in `render` too, besides the `observe_quick` observers, because a feature turned on or
  off or another language gives no signal.
- A changed state or a new index is followed only in `render`, so a section that is not drawn does
  not ask for files because of it. Its request would take the place of that of the section the
  user sees.
- `lay_out` shows a look at the folders as under way as soon as the section wants one. The section
  asks for the look only when it is drawn, and until then the line would show the old state.

## Consequences

- A height change shows one frame late, and each costs one more frame.
- A new `measure_…` or `follow_…` step in `render` must ask for a frame only when something
  changed; else the section redraws for ever.
- Without that request the island keeps the old size until something else redraws it.

## Code

- `toolcrab_launcher/src/ui/mod.rs`: `LauncherSection::render`, `take_phrase`, `follow_actions`,
  `lay_out`.
- `toolcrab_launcher/src/ui/files.rs`: `LauncherSection::follow_file_state`.
- `toolcrab_launcher/src/ui/card.rs`: `measure_card`; `phrase_line.rs`: `measure_phrase`;
  `refused.rs`: `measure_refused`; `searched.rs`: `measure_searched`; `kept.rs`:
  `restore_search`.
