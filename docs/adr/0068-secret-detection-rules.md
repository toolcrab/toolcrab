# 0068. Rules of the secret detector

- Status: Accepted
- Date: 2026-12-28

## Context

Every copied text is judged, whatever its length: is it likely a password, a token or a key? The
detector (`toolcrab_secret`) knows token shapes, looks for credentials such as `password=…`, and asks
zxcvbn how much of a word looks random. What it gets wrong on purpose is in
[Accepted mistakes of the secret detector](0067-secret-detection-accepted-mistakes.md).
The tests named `old_filter_…` cover the rules of the older filter of the clipboard history, which
moved into this crate.

## Decision

- **One text, one verdict.** A copy that is judged twice must not be hidden once and shown once. The
  tests check that ordinary names on both sides of the length limits get a steady verdict.
- **Linear time.** `has_credential_assignment` keeps the start of the current argument from match to
  match. A scan of the whole argument for each match would be quadratic.
- **Short dates are not trusted.** In a piece shorter than 6 characters, a date that zxcvbn finds
  counts as random, because most groups of four digits read as some day, month and year.
- **The end of a value in a link.** It is `;`, `&` or `#`. After a key that follows a `;` only
  another `;` ends it, as in `jdbc:sqlserver://host;user=sa;password=…`.
- **GitLab tokens** have 20 characters after the prefix, or a longer body with
  `.<version>.<checksum>` after it.
- **Slack app tokens** need a digit after `xapp-`, as in `xapp-1-…`. `xapp-gtk3-module` is a package.

## Consequences

- A new rule must not rescan the text for each match, and must not depend on anything but the text.
- A new token shape needs a check against package and project names with the same prefix.

## Code

- `toolcrab_secret/src/lib.rs`: `is_random_word`, `has_credential_assignment`, `known_token`.
- `toolcrab_secret/src/tests.rs`: `ORDINARY_NAMES`.
