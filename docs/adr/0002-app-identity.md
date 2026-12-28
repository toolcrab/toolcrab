# 0002. An app is identified past misleading system data

- Status: Accepted
- Date: 2026-12-28

## Context

Toolcrab lists apps, names them and tells which app made a copy. The obvious value the system
gives is sometimes about something else: a launcher, a bridge or a bare file name.

## Decision

- **Windows Start menu:** a shortcut with an id of its own shows what it is only by its target. So
  `listing` checks the entry's name and the shortcut's target for links, documents and
  uninstallers.
- **Windows names:** the description in the version resource is sometimes just the file name (the
  Store Notepad's is "Notepad.exe"). `display_name` drops `.exe` from it too.
- **Linux snaps:** `/snap/bin/firefox` resolves to `/usr/bin/snap`, which runs every snap.
  `Index::build` drops a path that resolves to such a launcher and indexes the unresolved
  absolute path as well.
- **Linux copies under XWayland:** the bridge holds the copy of a Wayland app, so the clipboard's
  owner says nothing about the app. `source_app` then names the active window's app, and only when
  that is a real X client; otherwise the source is unknown.

## Consequences

- A copy from a Wayland app has no source. Clipboard app rules then fail closed
  ([capabilities](../../ARCHITECTURE.md#capabilities)).
- Guessing a source from the bridge's process would name the compositor for every such copy.

## Code

Paths are under `crates/toolcrab_platform/src/`.

- `windows/app_list_model.rs`: `listing`.
- `windows/app_names.rs`: `display_name`.
- `linux/apps.rs`: `Index::build`, `exec_program`.
- `linux/source.rs`: `source_app`.
