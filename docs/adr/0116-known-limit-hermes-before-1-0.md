# 0116. Known limit: Hermes Agent older than 1.0 is not supported

- Status: Accepted
- Date: 2026-12-29

## Context

Toolcrab reads its entry in Hermes with `hermes mcp get toolcrab --json`. The command exists since
Hermes 1.0.0 (2026-12-08). An older Hermes answers with a usage error, exit code 2.

Without a status Toolcrab cannot connect or disconnect: Hermes' add and remove exit with 0 even when
they did nothing, so only a status read tells what happened.

## Decision

An older Hermes is not supported. The status is unknown with `Problem::TooOld`, the row in Settings
says to update Hermes to version 1.0 or newer, and Connect and Disconnect change nothing. The owner
accepted this limit on 2026-12-28.

It is not fixed now because Hermes updates itself, so old versions go away without our work.

The proper fix would be to read `config.yaml` of an old Hermes with a real YAML parser.

## Options considered

- **Read the table of `hermes mcp list`,** which old versions have. It cuts the command to 25
  characters and `...`. The standard path on macOS is longer, so no macOS install could be read.
- **Read `config.yaml`.** It needs a YAML parser for versions that disappear.

## Consequences

- A user who stays on an old Hermes has to update it, or add the server by hand.
- We look again when users report the "too old" row and cannot update Hermes.

## Code

- `crates/toolcrab/src/agents/connect.rs`: `hermes_lacks_get`, `HERMES_NEEDS`, `Problem::TooOld`,
  `registration`.
- `crates/toolcrab/src/settings_window/agent_rows.rs`: the text of the row.
