# 0039. A look at a chosen folder neither downloads nor blocks

- Status: Accepted
- Date: 2026-12-28

## Context

The file search reads folders the user chose. Some of their content may exist only in the cloud,
and some may be on a disk that never answers. Even a look at the metadata has effects there:

- On macOS a look at an item in a folder that is not downloaded downloads that folder's listing.
- A look at a mount that does not answer blocks for ever.
- Some Windows disks (RAM disks) cannot tell the real path of a folder.

What the search skips is in [ARCHITECTURE.md, section 6](../../ARCHITECTURE.md#6-ui-surfaces)
("What is not read", "What has no picture"). This ADR holds the order of the steps.

## Decision

- A chosen folder is looked at from the top: `look_at` goes over its ancestors from the root down
  and stops at the first one that is only in the cloud. It never looks at the chosen folder first.
- The thread that gets the pictures of files forbids downloads for itself before its first look
  at a file, because that look alone can download the listing of the file's folder.
- When the look at a file fails for another reason, no picture is asked for: the file may be in the
  cloud.
- An item is compared with the mounts that may not answer before its metadata is asked for. This
  holds in the plan (`plan_around`) and in the walk (`Finder::item`).
- When the system cannot tell the real path of a chosen folder, the chosen path is taken as the
  real one. The folder stays usable.

## Consequences

- The order of the checks is the protection. A new `metadata`, `symlink_metadata` or
  `canonicalize` call placed before them can start a download or hang the thread.
- The real path is used to find folders chosen twice or inside each other. On a disk that cannot
  tell it, two spellings of one folder may count as two folders.

## Code

- `toolcrab_launcher/src/service/files/roots.rs`: `look_at`, `plan_around`, `mounts_below`.
- `toolcrab_launcher/src/service/files/walk.rs`: `Finder::item`, `forbid_downloads`; test
  `a_mount_that_can_go_away_is_never_looked_at`.
- `toolcrab_launcher/src/service/files/preview.rs`: `Worker::work`.
