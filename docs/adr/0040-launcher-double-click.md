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
- Every other button of the launcher follows the rule too: the filter chips, Refresh, "Try again",
  the microphone (a double click starts to listen and does not stop), the button of the line about
  the speech model, both buttons of the notice about refused folders, "More folders" of the card,
  the button that opens the launcher window, and Add folder, Refresh, Stop and the way to the
  system's settings on the settings page.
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
- A button on a clipboard entry stops its first click, which would else reach the entry under it and
  copy and paste that entry. The later clicks of the row do go on to the entry, which takes only a
  first click too, so both must keep the rule.
- The other buttons of the clipboard follow the rule too: the eye of a likely password, Open, privacy
  mode, the rule menus of the settings page and the button that shows the config file. "Clear all"
  asks for a second click, and a double click is not one, however slow. The two arrows that turn the
  pages of the cards take each click.
- Every button of the Homebrew section follows the rule. A question, a refusal and the status of an
  operation share one place, so the later clicks on a confirm would press a button of the status card.
- Every button of the timer section and of its quick item follows it too, the presets and Start among
  them: a double click starts one timer. "+1 minute" takes each click of a row that began on it, and
  has the timer's id in its element id, so it never adds to another timer.
- Every other button of the mixer follows the rule too: the mutes, also those of the quick strip, the
  microphone's level, play and pause, the resets, the sort, the device controls, the chips and the
  mode of an equalizer, a strip's name and its select button, "Remove point" and the kinds of a
  point, a line of a device menu, and the buttons of the presets. Only "Add point" takes each click:
  each one adds a point. "Remove point" does not, since the next point takes over the selection.
- "Previous" and "next" of the media controls take each click, as each one skips a track. Play / pause
  takes the first, and so do all three while they ask for the permission. The island can show the
  quick strip's group and the panel's widget at once, so their buttons have different element ids.
- Read aloud: a click on the text of the player goes to that part once, as the text then scrolls and
  another part lies under the pointer. Pause / Resume, Repeat, Stop and Close, the lines of the speed
  menu and of the voice menus, a voice's sample button and the buttons of the quick strip take the
  first click too. "Previous" takes each click, as each one can go one part further back.
- The confirm of a process's stop follows it too: "Force stop" is replaced by its own confirm at the
  same place, so a double click would answer the question it asks.
- The settings switches and check boxes that `toolcrab_ui::settings_page` draws follow it too: a
  button above can remove its row, and the next row's switch then lies under the pointer. A double
  click on a switch toggles it once. Their handler is not told the click number, so the later
  presses are kept from them; Space and Enter work as before.
- So do the switches and check boxes built directly: the automatic text actions and a row's tags in
  the dictation, the folders of the launcher's card.
- So do the button that confirms the folders of the launcher's card, and Add and the cross of a
  dictation row's tag popover: the card or the popover goes, and what was under it lies under the
  pointer.
- A button that opens a popover or a menu follows it too: a double click opens it and leaves it open.

## Consequences

- Two fast clicks meant for two things at one place count as one. So a Cancel pressed at the same place
  within the double-click time after the click that started a text action does nothing. The owner
  accepted this limit on 2026-12-29.
- The rule holds for every click handler, and Clippy checks it:
  [0141](0141-every-click-handler-says-first-or-each.md).

## Code

- `toolcrab_ui/src/clicks.rs`: `is_first`, `first_click`, `first_press`, `OnFirstClick`.
- `toolcrab_ui/src/settings_page.rs`: `switch_field`, `checkbox_field`.
- `toolcrab_launcher/src/ui/mod.rs`: `LauncherSection::render_tile`.
- `toolcrab_launcher/src/ui/files.rs`: `render_file`, `render_file_heading`,
  `render_hide_recent`, `render_chip`, `render_bar`, `reveal_button`.
- `toolcrab_launcher/src/ui/folders.rs`: `line`.
- `toolcrab_launcher/src/ui/card.rs`: `render_card`, `render_box`.
- `toolcrab_dictation/src/ui/section.rs`: `DictationSection::tag_menu`.
- `toolcrab_dictation/src/ui/text_actions.rs`: `render_auto`.
- `toolcrab_timer/src/ui/mod.rs`: `TimerSection`, `QuickTimer`.
- `toolcrab_clipboard/src/ui/mod.rs`: `row_click`, `delete_click`, also for the cards.
- `toolcrab_clipboard/src/ui/app_rules.rs`: `table`.
- `toolcrab_ui/src/attention.rs`: `row`.
- `toolcrab_ui/src/model_block.rs`: `state_row`.
- `toolcrab_color/src/ui/mod.rs`: `ColorSection`.
- `toolcrab_homebrew/src/ui/mod.rs`: `HomebrewSection`.
- `toolcrab_monitor/src/ui/mod.rs`: `MonitorSection::render_card`.
- `toolcrab_audio/src/ui/mod.rs`: `MixerSection`.
- `toolcrab_audio/src/ui/graph_view.rs`: `GraphView::add_button`, `GraphView::remove_button`.
- `toolcrab/src/settings_window/agents_page.rs`: `row_button`, for `once_group`, `action_button`,
  `preview_button`, `bridge_buttons` and `permission_items`.
- `toolcrab/src/settings_window/about_page.rs`: `action_button`, `draw_panel`.
- `toolcrab/src/agent_hub/view.rs`: `action_button`, `install_button`, `remove_button`, `try_block`.
- `toolcrab_processes/src/ui/mod.rs`: `ProcessesSection::render_flow`.
- `toolcrab_read_aloud/src/ui/player.rs`: `PlayerView::text_area`.
