# 0040. Only the first click of a series counts in the launcher

- Status: Accepted
- Date: 2026-12-28

## Context

A click in the launcher often changes what is under the pointer: another tile, another chip,
another control, or the next folder in the settings. The second click of a double click then lands
on something the user did not aim at. The time guard of the tiles (`Guard`,
[ARCHITECTURE.md, section 6](../../ARCHITECTURE.md#6-ui-surfaces)) does not cover it: a slow
double click outlasts the guard.

## Decision

- The click handlers of tiles, file headings, the button that hides the recent files, chips of
  what was understood, bars of the time strip and the remove buttons of folders act only when
  `click_count()` is 0 or 1.
- 0 is a first click too: macOS counts the release of a long press so. The test is therefore
  `<= 1` or `> 1`, never `== 1`.

## Consequences

- Two fast clicks meant for two things at one place count as one.
- A new control that moves, goes or is replaced after a click needs the same check.

## Code

- `toolcrab_launcher/src/ui/mod.rs`: `LauncherSection::click`.
- `toolcrab_launcher/src/ui/files.rs`: `render_file_heading`, `render_hide_recent`,
  `render_chip`, `render_bar`.
- `toolcrab_launcher/src/ui/folders.rs`: `line`.
