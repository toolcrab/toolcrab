# 0056. A change that may touch the current window is deferred

- Status: Accepted
- Date: 2026-12-28

## Context

GPUI lends a window, an entity or a global out while it runs a handler of it. Until that handler
returns, the same window cannot be updated or closed from inside. Many of our handlers do reach
back to their own window: a click in the island collapses the island, a switch in the main window
shows an alert on it, a click in the popover opens the main window, which closes the popover.

## Decision

Code that may run inside a window's own event handling, and that updates, opens or closes windows,
does so through `cx.defer`, so it runs after the handling is over.

- **Attention items.** `attention::refresh` defers, as the change may come from a click in the
  island. The list's button, Home's item and the island's item (`IslandView::choose`) defer the
  action, as it may open or update any window, this one included. The quick button defers its
  click, as `collapse` updates the island's window.
- **The main window.** The alert of a feature that fails to start waits until the switch's own
  handling is over. The action `ShowTool` is deferred, as the main window cannot be updated from
  its own click.
- **Closing.** `main_window::close_overlays` and `PopupWindow::close` defer. A close from inside
  the busy window would fail, and the overlay would then be forgotten while it is still open.
- **All windows at once.** `glass::set` defers, as the change often comes from the settings in one
  of the windows it has to reach.
- **A lent global.** The pill's `need_changed` reads the pill's global, which is lent out while
  `Pill::handle` runs, so it is deferred too.
- **A running interceptor.** Finishing a hotkey recording may drop the keystroke interceptor, which
  must not happen while it runs. That step is deferred as well.

## Consequences

- The effect comes after the handler returns, so code after the call must not expect it.
- Removing such a `defer` can look harmless: it only fails when the call comes from that very
  window. Test the change from a click in each window that leads to it.

## Code

- `toolcrab/src/attention.rs`: `refresh`, `button`, `QuickButton::render`.
- `toolcrab/src/home.rs`: `HomeView::render_attention`.
- `toolcrab/src/features.rs`: `toggle_feature`.
- `toolcrab/src/main_window.rs`: `close_overlays`.
- `toolcrab/src/pill.rs`: `Pill::handle`.
- `toolcrab_ui/src/feature.rs`: `UiRegistry::run`.
- `toolcrab_ui/src/glass.rs`: `set`.
- `toolcrab_ui/src/hotkeys.rs`: `listen_with`.
- `toolcrab_ui/src/panel.rs`: `PopupWindow::close`.
- `toolcrab_island/src/ui/mod.rs`: `IslandView::choose`.
