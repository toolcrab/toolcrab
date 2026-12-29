# 0117. Known limit: with a broken Hermes config the status may be out of date

- Status: Accepted
- Date: 2026-12-29

## Context

When `config.yaml` of Hermes has a formatting error, `hermes mcp get toolcrab --json` still exits
with 0. Its answer comes from the last good copy, which Hermes keeps in `backups/config/` in its
folder. The JSON does not say so. Only stderr has a warning. This was seen on Hermes 1.1.2.

Toolcrab reads the exit code and the JSON. So the row can show a state that the file no longer has:
"connected" after the entry was deleted, or the reverse.

## Decision

Toolcrab shows what Hermes answers. The owner accepted this limit on 2026-12-28.

It is not fixed now because the answer holds nothing dependable to detect the case by. The warning
is text for people.

The proper fix is in Hermes: a field in the JSON that says the answer comes from a backup. Toolcrab
then shows the status as unknown and names the broken file.

## Options considered

- **Show Hermes' stderr as a note whenever it is not empty.** It lost because any other warning of
  Hermes would show up on the row too.

## Consequences

- While the file is broken, the row may be wrong. Hermes itself warns about the file at each run.
- What Hermes' add and remove do with a broken file was not measured. The status read that confirms
  them has the same limit.
- We look again when Hermes marks such an answer in its JSON or its exit code, or when a user
  reports a wrong status.

## Code

- `crates/toolcrab/src/agents/connect.rs`: `hermes_status`.
