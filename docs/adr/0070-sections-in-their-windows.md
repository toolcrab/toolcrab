# 0070. How a window shows, focuses and refreshes its sections

- Status: Accepted
- Date: 2026-12-28

## Context

The same section is shown in the popover, the island, the launcher window and the main window. The
window decides what a choice does, who gets the keyboard and when to look at the system again. Some
facts have no change notice: the Accessibility permission, a restart of Claude Desktop, and access
to a folder granted in System Settings. An agent can open a section too, and then the section
chooses nothing for the user (Choosing folders in
[ARCHITECTURE.md, section 6](../../ARCHITECTURE.md#6-ui-surfaces)).

## Decision

**Focus**

- The main window and the popover focus their own root first and the section after it. A section may
  take no focus, and the old section's handle is hidden by then. Nothing drawn would be focused, and
  the window's keys would not work.
- Where the system cannot focus the island's window, the island stops focusing its sections. A
  focused section without keys would show a caret that no typing reaches.

**A choice in the main window** leaves the window open. A clipboard entry is only copied there:
Toolcrab is the active app, so no paste keys are sent. A colour pick starts with the window on
screen.

**Refresh on activation.** When the main window becomes active it looks again:

- The Accessibility state is read on every redraw, and the activation causes one. This covers the
  way back from System Settings.
- The Agents page checks for a restart of Claude Desktop, and Settings checks the refused folders.
- The folders are left out when the launcher's section is built, as it does this by itself, also
  while Settings show.
- A change of visibility only asks for a redraw. The redraw works out `in_use` and pauses or resumes
  the tool.

**Who opened a section**

- `opener::note_shown` redraws the window, as the section on show may have waited for the user.
- When the island's tabs are rebuilt after a change of the settings, no opening is noted for the
  user: the user's change of the tabs opens none of them.
- A click on a tab in an island that opened by hover is not noted as a new opening.

## Consequences

- A fact without a change notice belongs in the activation observer, not in a poll.
- A new way to open or switch a section needs a decision about `note_shown`.

## Code

- `toolcrab/src/main_window.rs`: `MainWindow::new`, `sync_tools`, `go`.
- `toolcrab/src/popover.rs`: `Popover::show`.
- `toolcrab_ui/src/opener.rs`: `note_shown`.
- `toolcrab_island/src/ui/mod.rs`: `Island::reload`, `IslandView::after_step`, `IslandView::show`.
