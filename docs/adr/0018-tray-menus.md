# 0018. The tray reports clicks and shows its menu only on demand

- Status: Accepted
- Date: 2026-12-28

## Context

Toolcrab opens its own popover on a left click of the tray icon and a menu on a right click. AppKit
and the Linux StatusNotifier hosts each have their own idea of when a menu opens.

## Decision

- **macOS:** a status item that has a menu shows it on every click. So the menu is set only for a
  right click, opened with a simulated click, and removed again. A left click still reaches the
  app.
- **Linux, menu opened:** `TrayEvent::MenuOpened` comes from the host's `AboutToShow(0)`. The host
  also sends one when it first loads the menu, so the event can arrive without the user.
- **Linux, no watcher yet:** `create_tray` tells ksni to assume that a host is there. A watcher
  that is missing at the start (a locked screen) is then waited for instead of refused.

## Consequences

- On Linux, work done at `MenuOpened` must be harmless when nobody opened the menu.
- A Linux tray that was created may show no icon until a watcher comes.

## Code

Paths are under `crates/toolcrab_platform/src/`.

- `macos.rs`: `ClickTarget::clicked`.
- `linux/tray.rs`: `Item::menu_about_to_show`, `create_tray`.
