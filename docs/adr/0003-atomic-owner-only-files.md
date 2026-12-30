# 0003. Data files are written to a new temporary file and renamed

- Status: Accepted
- Date: 2026-12-28

## Context

[ARCHITECTURE.md](../../ARCHITECTURE.md#4-the-feature-contract) says that saves write a temporary
file, flush it, rename it and sync the directory. Files are the owner's only. This record keeps the
details that make this hold on every OS.

## Decision

- A leftover `<path>.toolcrab-tmp` is removed first, and the temporary file is always created new. A
  stale one may have looser permissions or be a link, and a new file never writes through one. The
  `<path>.tmp` of a release up to 0.5.0 goes too: it can hold clipboard history. The form of the name
  is decided in [0138](0138-uninstall-quits-the-app-first.md).
- `create_file` reports a taken name as `AlreadyExists` on every OS. Windows answers "access
  denied" where a folder has the name; `unique_temp` needs the common error to try the next name.
- `replace_if_unchanged` refuses a read-only file itself. On Unix a rename would replace it anyway,
  and the user locked it on purpose.
- `sync_all` is enough before the rename. On macOS it is `F_FULLFSYNC`, which also flushes the
  drive's cache.
- The target is not removed before the rename: `std::fs::rename` replaces an existing file on Unix
  and on Windows.
- The directory is synced after the rename, to make the rename itself durable. An error there is
  ignored: the new content is in place, and some file systems cannot sync a directory.

## Consequences

- Each save waits for the disk, so it does not belong in a hot path.
- Removing the target first would open a moment without any file.
- After a power loss on a file system without directory sync, the old content can be back.

## Code

Paths are under `crates/toolcrab_platform/src/`.

- `owner_only.rs`: `create_file`, `write_atomically`, `replace_if_unchanged`, `unique_temp`,
  `Temp::write`, `Temp::rename_over`.
