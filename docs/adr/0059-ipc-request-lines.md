# 0059. Every IPC client gets a readable answer

- Status: Accepted
- Date: 2026-12-28

## Context

The IPC protocol is one JSON object per line, with a limit on the length of a line. A client may be
of another app version, may end its lines with `\r\n`, or may send more than the limit. It should
always get an answer it can show.

## Decision

- **Version first.** `protocol::answer` checks `version` before anything else. A client of another
  version gets that clear message instead of a confusing one about some field.
- **The limit excludes the line ending.** `read_line` reads at most `max + 1` bytes. For a line of
  exactly `max` bytes that ends in `\r\n` this stops right before the `\n`, so the reader looks one
  byte ahead. When that look fails (a socket that timed out), the line counts as too long, so it
  is still answered.
- **Drain, then answer.** After a line that is too long the server first reads past the rest of it.
  The client may still be writing, and it reads our answer only after it finished.

## Consequences

- Request parsing must stay loose until the version is checked. A stricter parser in front would
  bring the confusing messages back.
- An oversized request costs the server the time to read it, up to the limit in
  `skip_rest_of_line`.

## Code

- `toolcrab_ipc/src/protocol.rs`: `answer`.
- `toolcrab_ipc/src/lines.rs`: `read_line`, `skip_rest_of_line`.
- `toolcrab_ipc/src/server.rs`: `serve`.
