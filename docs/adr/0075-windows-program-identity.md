# 0075. Program version and identity on Windows and Linux

- Status: Accepted
- Date: 2026-12-28

## Context

Windows reads the version of a program from its version resource, and groups windows and
notifications by the process's AppUserModelID. Both have limits that the other systems do not have.

## Decision

- The numeric version in the resource takes four numbers. A pre-release part of the package version
  therefore stands only in the text field `ProductVersion`.
- `cx.set_app_identity` is called on Linux only. It names the app on its system notifications, which
  else show the program's name. On Windows the same call would also set the AppUserModelID of the
  process.

## Consequences

- Two pre-releases of one version have the same numbers and differ only in `ProductVersion`.
- The `cfg` around `set_app_identity` must stay when the call is touched.

## Code

- `toolcrab/build.rs`: `embed_windows_resources`.
- `toolcrab/src/main.rs`: `main`.
