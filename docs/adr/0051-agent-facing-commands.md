# 0051. What agents are told about commands, and what their calls may do

- Status: Accepted
- Date: 2026-12-28

## Context

Coding agents reach the app through the MCP server. They see only the texts, schemas and
annotations we give them, and they act on them without a person reading along. The checks of an
agent's call are in
[ARCHITECTURE.md, section 5](../../ARCHITECTURE.md#agent-checks-for-callermcp-only-agent_logdispatch-runs-the-permission-first).
This ADR keeps the reasons for smaller choices.

## Decision

**Texts and schemas**

- For `unavailable`, `agent_error` suggests no retry. The app's message says whether the command
  ran, and a retry could do it twice.
- The first 512 characters of the `instructions` stand alone and have no room left. The sentence
  about copy on select therefore is not in "It covers" but comes after them.
- The `value` parameter of `settings.set` has no JSON Schema `type`, on purpose: an agent may send
  the JSON type itself. Its description says what is taken.
- `list_commands` answers with JSON without whitespace. The list is long and read by a model, not a
  person.

**Annotations**

- The run tools of the compact mode are all open-world, `run_readonly` too, because the Homebrew
  reads may download its index.
- Pinning a clipboard entry is `Changes`, not `Idempotent`. It moves the entry, so the same index
  then names another one, and a repeat would hit that one.

**Protocol versions**

- A `server/discover` request without a version claim is a legacy request and gets
  `METHOD_NOT_FOUND`. Modern clients fall back on that.

**Effects of a call**

- The permission is checked before a command closes the open panels: a refused call must not close
  the user's panels.
- An agent's command runs inside `toolcrab_core::as_agent`. Features read this mark: clipboard
  deletes are held so the user can bring them back, and dictation stops and retries never press
  Enter.
- `run_as` keeps its agent check in the branch without an agent's record. Only the CLI comes there
  today; the guard stays for any other caller.

## Consequences

- A new sentence in the first 512 characters of the instructions pushes another one out.
- A command that can be named by an index and changes the order of the list is not `Idempotent`.
- A new path that runs an agent's command must go through `as_agent`, or the undo of its deletes is
  lost without an error.

## Code

- `toolcrab/src/mcp.rs`: `agent_error`, `instructions`, `compact_tools`, `call`; test
  `legacy_requests_answer_as_before_around_modern_ones`.
- `toolcrab/src/settings_commands.rs`: `specs`, `run_as`.
- `toolcrab/src/ipc.rs`: `start`.
- `toolcrab_clipboard/src/commands.rs`: `specs`.
