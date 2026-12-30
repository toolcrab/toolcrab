# 0043. The launcher calls the host outside of a view update

- Status: Accepted
- Date: 2026-12-28

## Context

`host::store` and `host::show_settings` go into the app's shell, which may look at any section or
change the page of the main window. gpui panics when a view is read while it is being updated.

## Decision

A section never calls the host while its own view is being updated.

- When an opening chooses the folders for the user, `choose_for_user` runs in `render`, so it
  stores them through `cx.defer`.
- The card's button that leads to the settings defers `host::show_settings`. The click may come
  from the main window, which is about to change page.
- The card's button that stores the folders, and the button that hides the recent files, use a
  plain click handler. It calls `host::store` first and updates the view afterwards.

## Consequences

- These handlers cannot be turned into `cx.listener`, which runs inside an update of the view.
- A deferred call runs a little later, so the code after it must not expect its effect.

## Code

- `toolcrab_launcher/src/ui/card.rs`: `LauncherSection::choose_for_user`,
  `LauncherSection::render_card`.
- `toolcrab_launcher/src/ui/files.rs`: `LauncherSection::render_hide_recent`.
