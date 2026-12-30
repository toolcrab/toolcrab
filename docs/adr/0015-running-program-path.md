# 0015. The path of the running program may be temporary or a link

- Status: Accepted
- Date: 2026-12-28

## Context

Launch at login and the AppImage update need the lasting path of Toolcrab. Both macOS and AppImage
can run the program from another place than the file the user installed.

## Decision

- On macOS no login item is written while the program's path contains `/AppTranslocation/`.
  Gatekeeper runs an app from Downloads in a temporary copy that is gone after a restart. The error
  asks the user to move the app to the Applications folder.
- On Linux `$APPDIR` is made canonical before the running binary is looked for under it. The mount
  path in `$APPDIR` may run through a link; the running binary's path does not.
- On Linux no login entry is written for a program inside the mount of an AppImage whose file is gone. The
  program is a file only while the app runs, so the entry would start nothing after it. Removing the entry
  stays allowed.

## Consequences

- A user who starts Toolcrab from Downloads cannot turn on launch at login until the app is moved.
- Any new comparison with the running binary's path must make the other side canonical first.

## Code

Paths are under `crates/toolcrab_platform/src/`.

- `macos/login_item.rs`: `render`.
- `own_program.rs`: `own_appimage`, `appimage_program`, `in_lost_appimage`.
