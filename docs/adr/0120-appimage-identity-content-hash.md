# 0120. An AppImage's identity is a hash of its content

- Status: Accepted
- Date: 2026-12-29

## Context

An update puts the new AppImage in place of the running one. The user, or another updater, may have
replaced that file since Toolcrab started. Our update must not overwrite such a file. So the worker
takes the file's identity at the start and compares it right before the replacement. The identity
lives in memory only.

No set of metadata answers "is this the same content?" everywhere. A file rewritten in place with
the same length keeps the device, the inode and the length. A program can set the modification time
back. Times have steps, up to two seconds on FAT, and some file systems give no change time of their
own.

## Decision

`FileId` is the SHA-256 of the whole file. When it differs from the one taken at the start, or either
of the two could not be taken, the update stops with `Failure::FileChanged` and leaves the file as it
is.

- The hash of the installed file is the last check before the rename, after the check of the new
  file.
- The metadata (device, inode, length, modification time, change time on Unix) is read before and
  after the hash. When it differs, the file was written meanwhile and has no identity.

The file is read once per start and once per restart into a new version, on the update worker's
thread. An AppImage of 0.5.0 has 39 MB; SHA-256 of that size took less than 0.1 s on an Apple
Silicon Mac.

## Options considered

- **Device, inode, length and modification time.** It does not see a rewrite in place that has the
  same length and restores the old time, or that falls within one time step of the file system.
- **The same with the change time of Unix.** A program cannot set it, but it has time steps too, and
  a file system may only repeat the modification time there. `chmod` or a new hard link changes it,
  so it would also refuse a good update.
- **A hash of a part of the file.** It does not see a change in the other parts.

## Consequences

- `touch`, `chmod` or a copy of the same content over the AppImage does not refuse the update: no
  other content is lost.
- Each start of an AppImage reads the whole file once. On a slow disk the worker answers its first
  request only after that; the window does not wait for it.
- A write between the last hash and the rename is not seen, and neither is one during the hash in a part
  already read when the file's times do not show it. The owner accepted this limit on 2026-12-29.

## Code

- `crates/toolcrab_update/src/service/system.rs`: `FileId`, `steady`.
- `crates/toolcrab_update/src/service/mod.rs`: `Core::replace`.
