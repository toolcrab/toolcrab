# 0041. File names are matched by bytes, and doubtful cases take the common meaning

- Status: Accepted
- Date: 2026-12-28

## Context

A search compares each typed word with the names of all files in the index, also across the Latin
and Cyrillic scripts (`shkaf` finds `Шкаф`). The kind of a file comes from its extension only, and
an extension has one kind.

## Decision

- `Translit::starts_in` goes over the bytes of a name with one branch in the loop: the conditions
  are joined with `&`, not `&&`. This is much faster than going by letters.
- A word also matches a name in which a number follows it at once (`Шкаф1`), but only when that
  part of the name ends after the number. With more after the number it is likely a piece of a
  random name.
- `.ts` is code. It is also a video container, but far more often TypeScript.

## Consequences

- The byte loop is harder to read. A rewrite with `chars()` or `&&` is a loss of speed, not a
  cleanup.
- A `.ts` video does not show when the user searches for videos.

## Code

- `toolcrab_launcher/src/service/translit.rs`: `Translit::starts_in`, `Translit::starts_as`.
- `toolcrab_launcher/src/service/files/kind.rs`: `EXTENSIONS`.
