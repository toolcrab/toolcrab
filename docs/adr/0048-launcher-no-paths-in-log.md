# 0048. File paths reach the log neither from us nor from a library

- Status: Accepted
- Date: 2026-12-28

## Context

No log line may give the name or path of a user's file. Section 6 of
[ARCHITECTURE.md](../../ARCHITECTURE.md#6-ui-surfaces) says so for opening a file. Paths can also
come in by ways that are easy to miss: the `ignore` crate logs some itself, error texts of the
system may hold one, and so do some of our own enum values.

## Decision

- The `ignore` crate gets no job in which it would log a path. All its standard filters are off,
  and hidden items are left to our `SkipRules`.
- `WalkBuilder::current_dir` is set to the root of the walk. Nothing uses it, but without it the
  crate looks up the current folder and logs it.
- `FolderState` is logged with `{:?}` only where it is the state of a walk. Those hold no path,
  while `Inside` and `SameAs` do.
- When the system's window to choose a folder fails, the log line leaves the error out. Its text
  comes from the system and may hold a path.

## Consequences

- The log says that something failed, but not for which folder.
- `current_dir` and `standard_filters(false)` look useless or replaceable and must stay.
- An update of the `ignore` crate needs a look at what it logs.

## Code

- `toolcrab_launcher/src/service/files/walk.rs`: `read_folders`.
- `toolcrab_launcher/src/service/files/service.rs`: `Files::read`.
- `toolcrab_launcher/src/service/files/skip.rs`: `SkipRules`.
- `toolcrab_launcher/src/ui/folders.rs`: `take_answer`.
