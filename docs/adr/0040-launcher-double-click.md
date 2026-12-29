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
  `click_count()` is 0 or 1. The test is one for the whole app: `toolcrab_ui::clicks`.
- 0 is a first click too: macOS counts the release of a long press so. The test is therefore
  `<= 1`, never `== 1`.
- The remove button of a folder has the path in its element id, not the line's number: a press on
  one folder and a release over the one that moved there is no click.

- The buttons outside the launcher that remove an entry of a list follow the same rule: Cancel and
  Dismiss of a timer, Delete of a clipboard entry, the remove button of an app rule and Dismiss of
  an attention item. Each has the entry's own id in its element id.
- So do the buttons that move, replace or change an entry of a list: Keep, "Never save from", "Always
  delete passwords from", Pin and "paste as plain text" of a clipboard entry and the entry itself,
  the undo bar over the clipboard list, the action of an attention item, the cross of a colour,
  pause and resume of the timer in front, Upgrade of a package, the width of a monitor card, the
  balance and equalizer buttons of a mixer row, the button and the trash of a model's row, the
  answers and actions of an agent's row, the same actions and those of the usage bridge on the
  Agents tab, and the update buttons of the About page.
- "Try asking" on the Agents tab opens on every card at once, so its title and the examples, which
  a click copies, follow the rule too.
- A button on a clipboard entry stops every click, the later ones too: a click that goes on reaches
  the entry under it, which copies and pastes that entry.
- The confirm of a process's stop follows it too: "Force stop" is replaced by its own confirm at the
  same place, so a double click would answer the question it asks.
- The settings switches and check boxes that `toolcrab_ui::settings_page` draws follow it too: a
  button above can remove its row, and the next row's switch then lies under the pointer. A double
  click on a switch toggles it once. Their handler is not told the click number, so the later
  presses are kept from them; Space and Enter work as before.

## Consequences

- Two fast clicks meant for two things at one place count as one.
- A new control that moves, goes or is replaced after a click needs the same check, from
  `toolcrab_ui::clicks`.

## Code

- `toolcrab_ui/src/clicks.rs`: `is_first`, `first_click`, `first_press`.
- `toolcrab_ui/src/settings_page.rs`: `switch_field`, `checkbox_field`.
- `toolcrab_launcher/src/ui/mod.rs`: `LauncherSection::click`.
- `toolcrab_launcher/src/ui/files.rs`: `render_file_heading`, `render_hide_recent`,
  `render_chip`, `render_bar`.
- `toolcrab_launcher/src/ui/folders.rs`: `line`.
- `toolcrab_timer/src/ui/mod.rs`: `TimerSection::render_row`, `QuickTimer`.
- `toolcrab_clipboard/src/ui/mod.rs`: `row_click`, `delete_click`, also for the cards.
- `toolcrab_clipboard/src/ui/app_rules.rs`: `table`.
- `toolcrab_ui/src/attention.rs`: `row`.
- `toolcrab_ui/src/model_block.rs`: `state_row`.
- `toolcrab_color/src/ui/mod.rs`: `ColorSection`.
- `toolcrab_homebrew/src/ui/mod.rs`: `HomebrewSection::render_row`.
- `toolcrab_monitor/src/ui/mod.rs`: `MonitorSection::render_card`.
- `toolcrab_audio/src/ui/mod.rs`: `MixerSection`, the extra rows of an app.
- `toolcrab/src/settings_window/agents_page.rs`: `row_button`, for `once_group`, `action_button`,
  `bridge_buttons` and `permission_items`.
- `toolcrab/src/settings_window/about_page.rs`: `action_button`.
- `toolcrab/src/agent_hub/view.rs`: `action_button`, `install_button`, `remove_button`, `try_block`.
- `toolcrab_processes/src/ui/mod.rs`: `ProcessesSection::render_flow`.
