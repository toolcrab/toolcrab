# 0009. The X11 clipboard is a conversation, not a store

- Status: Accepted
- Date: 2026-12-28

## Context

X11 keeps no clipboard data. The app that owns the selection `CLIPBOARD` answers each request for
each format, and the owner can change at any time. Large data comes in chunks (the INCR protocol).

## Decision

**Reading and watching**

- `convert_selection` asks at `CURRENT_TIME`, so a copy that lands during a read answers the rest
  of it. `read_within` therefore compares `OWNER_EVENTS` before and after and reads again. It does
  not use `CHANGES`, which moves only once the burst of the new copy has settled.
- When a burst settles, the watch asks who owns the clipboard, to leave out Toolcrab's own claims.
  If the question fails, the burst counts as a change. The broken connection then stops the watch.
- When the watch opens, it reads the names of the offered targets, never the data. That is enough
  to keep a password concealed that was copied before the start and is put back later.

**Protocol**

- The delete of the INCR property, done by `take`, also asks the owner for the first chunk.
- A request that names no property comes from an obsolete client. The answer then goes to the
  property named after the target (ICCCM 2.2).

**Clearing**

- X11 has no empty clipboard. To clear it, Toolcrab owns it with nothing on offer, and `is_empty`
  tells that from a copy that Toolcrab cannot read.

## Consequences

- A read during fast copying can give up and count as empty.
- The property of an INCR transfer must not be read without the delete, or the transfer hangs.
- After a clear Toolcrab stays the owner of the clipboard until the next copy.

## Code

Paths are under `crates/toolcrab_platform/src/`.

- `linux/clipboard.rs`: `X11Clipboard::read`, `X11Clipboard::read_within`, `X11Clipboard::clear`,
  `X11Clipboard::is_empty`, `open_watch`, `watch`, `Serving::answer`, `Reader::fetch`.
- `linux/selection.rs`: `reread`, `holds_nothing`.
