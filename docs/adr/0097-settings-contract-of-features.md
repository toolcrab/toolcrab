# 0097. What a feature's settings contract says

- Status: Accepted
- Date: 2026-12-28

## Context

Each feature declares its settings, their allowed values and what applies a change without a
restart. The declarations are part of the golden files, compared byte for byte
([ARCHITECTURE.md, section 11](../../ARCHITECTURE.md#11-testing)). The settings page of a machine
can offer less, as some values need a capability.

## Decision

- The declared values of a setting are the full list on every system, because the golden file is
  the same everywhere. Only the page filters them by the machine's capabilities. The tests of "After
  stopping" and of the review hotkey protect this.
- In `live`, `None` means that a change does not apply live. A setting that needs no action still
  returns an empty function: `[homebrew] attention`, as every window is redrawn after a change, and
  `[text] translate_to`, as it is read when a selection is translated.
- A toggle of a colour format starts from the list that is shown, not from the saved one.
  Unchecking a default format then keeps the other defaults.

## Consequences

- An agent or the CLI can set a value that this machine's page does not offer.
- An empty function in `live` is a statement, not a leftover. Do not turn it into `None`.

## Code

- `crates/toolcrab_dictation/src/ui/contract.rs`: tests
  `paste_and_send_is_offered_only_with_the_paste_keys_and_declared_everywhere`,
  `the_review_hotkey_row_shows_only_in_review_and_is_declared_everywhere`.
- `crates/toolcrab_homebrew/src/ui/contract.rs`: `live_for`.
- `crates/toolcrab_text/src/ui_contract.rs`: `TextFeatureUi::live`.
- `crates/toolcrab_color/src/ui/contract.rs`: `formats_toggled`.
