# 0123. The real-model suite tells known failures from new ones

- Status: Accepted
- Date: 2026-12-29

## Context

`real_translate.rs` runs the shipped Translate and Summarize instructions on a real Gemma 4 model.
It needs a model file, so it is run by hand and not in CI. One summary case fails on Gemma 4 E4B: two
fair sentences of five make 67.9 % of the text with the language known and 67.1 % with it unknown.
The limit is 67 %. A suite that is red by design hides a new failure.

## Decision

- A case names the checks it is known to fail, by model and in the exact words of the report
  (`Case::known`).
- The report shows four results: passed, failed as known, passes now, failed. Only a check that is
  not named makes the run fail.
- A known failure that passes is shown but does not fail the run. The margin is 0.1 to 0.9 points,
  so the result may differ between machines. That is an assumption; it was not measured.
- The owner accepted the known failure on Gemma 4 E4B and this assumption on 2026-12-29.

## Options considered

- **Raise the limit.** It would weaken the check for every other case and model.
- **Change the text of the case.** It would hide a real result of this model.

## Consequences

- A new failure of the same case, by another check or on another model, still fails the run.
- When the wording of a check or its limit changes, the known failure no longer matches and the run
  fails. The entry is then judged again.
- When the report says "passes now" on every machine, remove the entry.

## Code

- `crates/toolcrab_dictation_service/tests/real_translate.rs`: `Case`, `verdict`, `run`.
