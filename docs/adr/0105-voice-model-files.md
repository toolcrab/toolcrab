# 0105. Voice model files change only in a known order

- Status: Accepted
- Date: 2026-12-28

## Context

The read-aloud service remembers whether the voice model's files are present. Its start, a later
look, a download and a deletion all touch the same folder on threads of their own. A stopped
service can still be deleting or downloading while a new one starts.

## Decision

- The start thread takes the folder's `Claim` before it looks at the disk, because a deletion or a
  download of a stopped service may still change the files.
- A deletion is refused until the start thread has finished. Its look at the disk would overwrite
  what the deletion finds.
- `look_again` only corrects "present" to "gone", and only when no deletion runs. A deletion since
  the look knows better.
- `VoiceModel::stop` unloads the model on a thread of its own and does not leave it to the last
  drop: a deletion may hold the holder too. The unload stops the helper process and waits for it to
  exit.

## Consequences

- A result read from the disk is old by the time the lock is taken. New code must check the state
  again under the lock before it stores one.
- A deletion right after the start gets an error and must be asked again.

## Code

- `crates/toolcrab_read_aloud_service/src/lib.rs`: `start`, `VoiceModel::look_again`,
  `VoiceModel::delete`, `VoiceModel::stop`.
