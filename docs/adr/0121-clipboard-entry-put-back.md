# 0121. A clipboard entry put back goes by the serial of its copy

- Status: Accepted
- Date: 2026-12-29

## Context

An entry can leave the history and come back: the undo of a delete, a delete by an agent that the
user takes back, or a held copy that the user keeps. Meanwhile the history changes. The list is in
copy order, newest first, and that order is saved.

An entry's copy time does not give this order: it has a precision of one second, and the clock can
be set back or forward between two copies.

## Decision

- The history gives every copy a serial, higher than all before it. A copy of content already in
  the history gives its entry a new serial, as it moves the entry to the top. Loaded entries get
  serials from their order in the file, below those of all copies made after the load.
- A taken entry keeps its serial. Put back, it goes below every entry with a higher serial and
  above every entry with a lower one. The copy time plays no part.
- A held copy that was never in the history gets its serial when it is held
  (`History::taken_new`).
- Serials live in memory only. An undo does not outlive the running service, and the saved order is
  enough to number the entries again, so the format of `history.json` does not change.

## Options considered

- **The copy time alone, or as the fallback of another rule.** With the copy times 50, 200, 190
  (newest first; the clock was ahead for the two older copies), the first entry older than the
  oldest one is the newest, so the oldest entry came back on top. A search from the end repairs
  this case and breaks others: the newest entry, with time 50, would come back at the bottom.
- **The neighbour after the entry, by id and copy time.** Exact only while that neighbour is there
  and was not copied again. Otherwise it needs the copy time, and a neighbour copied again within
  the same second cannot be told from the old copy.
- **Both neighbours, or the index and the length of the list.** Exact in more cases, but both
  neighbours can go or be copied again, and an index says nothing about which entries changed.
- **A serial saved with each entry.** It changes the file format and gives nothing: the order in
  the file already holds the same knowledge.

## Consequences

- An entry put back is always in its exact place in copy order, whatever the clock did and whatever
  was copied again, deleted, evicted or put back meanwhile, in any order. The limit on unpinned
  entries applies after that.
- The list and its serials change together, so every insert and removal goes through the helpers of
  `History`.

## Code

- `crates/toolcrab_clipboard/src/service/history.rs`: `History`, `History::put_back`,
  `History::taken_new`.
