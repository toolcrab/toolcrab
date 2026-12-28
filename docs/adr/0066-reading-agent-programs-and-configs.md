# 0066. Reading the shell, CLIs and config files of coding agents

- Status: Accepted
- Date: 2026-12-28

## Context

The app connects itself to coding agents of other vendors. It has to see the environment those
agents see, read the output of their CLIs, and edit their JSON files with comments without touching
the rest. The contract of each part is in
[ARCHITECTURE.md, Agent registration](../../ARCHITECTURE.md#agent-registration).

## Decision

**The login shell**

- It gets no input. A start-up file that asks a question gets end of file instead of waiting.
- Variables are read with `printenv`, not by expanding `$NAME`. `printenv` sees only exported
  variables, as an agent started from the shell does.

**CLI output**

- The fixture `codex_status_json` has the shape of `codex mcp get --json` as verified on Codex
  0.172.0. After a format change, verify the new shape on a real CLI and note its version here.

**JSON with comments**

- Removing a member also removes its line break, unless code after the cut would then join a line
  that ends in a `//` comment. The comment would swallow that code.
- Our parser ends a line comment at a lone CR too, because the agents' parsers do.

## Consequences

- A variable that a shell file sets without `export` is not found, which matches what the agent
  gets.
- The JSONC parser must follow the agents' parsers, not a stricter reading of the format.

## Code

- `toolcrab/src/agents.rs`: `RealSystem::login_shell`.
- `toolcrab/src/agents/detect.rs`: `login_shell_env`.
- `toolcrab/src/agents/connect.rs`: test fixture `codex_status_json`.
- `toolcrab/src/agents/jsonc.rs`: `remove`, `Parser::trivia`.
