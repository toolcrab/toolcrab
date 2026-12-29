# 0055. Telling the user's copies from our own

- Status: Accepted
- Date: 2026-12-28

## Context

The clipboard history polls a change count. The system tells neither when a copy was made nor, in
most cases, by which app. Toolcrab also writes to the clipboard itself, from several threads: when
the user chooses an entry, and with copy on select. The watcher must not take such a write for a
copy, and our write must not replace a copy the user just made.

## Decision

**Seeing a copy**

- The count is compared for inequality, not for growth: it also goes down when the pasteboard server
  restarts.
- Each poll asks for the front app before it reads the count. A copy that this poll sees was then
  made with this app or the one of the poll before in front.
- The watcher sleeps on a channel. Dropping the sender wakes it at once, so a stop never waits for a
  poll interval.

**The source app**

- Toolcrab's own write names no source: the app in front did not copy it.
- An image or a files copy is stored without its app. The front app is no reliable author of those:
  a screenshot over Slack is not Slack's.

**Our own writes** are guarded by the one lock `own_write`.

- Copy on select holds it from its look at the clipboard until its write is remembered, so the
  watcher cannot take the write for a copy.
- Right before the write it compares the change count again. If another copy came in meanwhile, that
  one is the user's and is never overwritten.
- While a press of an app's Copy is awaited, the watcher skips the poll and keeps its old count. It
  sees the change again once the copier is done, as our own write or as the user's copy.
- A stop of the service clears `live` under the same lock. A selection copy that held the lock wrote
  already, and any later one never will.
- A stopped clipboard posts no notice either, neither "Copied" nor "Not saved". The lock is free
  before the copy is recorded, so a stop can fall in between. "Not saved" tells about a history that
  runs; with the clipboard off nothing is saved anyway.
- A likely password we put back is written with the concealed mark, so other clipboard managers and
  Universal Clipboard skip it too.

## Consequences

- Every new write to the clipboard must go through `own_write`, or it shows up in the history as a
  copy.
- The watcher must not update its count when it skips for an awaited press.
- A stop in the instant between the last look at `live` and the notice still lets that one through.
  The owner accepted this limit on 2026-12-29.
- Images and files have no app name in the history. The app rules still apply to them.

## Code

- `toolcrab_clipboard/src/service/mod.rs`: `ClipboardService`, `Drop for ClipboardService`,
  `Worker::run`, `Worker::record`.
- `toolcrab_clipboard/src/service/select_worker.rs`: `copy`, `record`.
- `toolcrab_clipboard/src/commands.rs`: `handle`.
