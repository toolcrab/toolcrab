# 0125. Hermes is read by mcp get --json, and every change is confirmed by a status read

- Status: Accepted
- Date: 2026-12-29

## Context

Toolcrab registers its MCP server in Hermes Agent with Hermes' own CLI. Its commands are made for a
person at a terminal: they ask questions, and their exit codes do not tell what happened. The facts
here were measured on Hermes 1.1.2 on Linux, with no terminal, on 2026-12-28:

- `mcp add` starts the server, then asks "Enable all N tools?". With the null device as stdin it
  reads the end of input, prints "Cancelled.", saves nothing and exits with 0. With a pipe that stays
  open it waits for ever.
- `mcp add` and `mcp remove` exit with 0 also when they did nothing.
- `mcp list` cuts the command to 25 characters and `...`. `mcp list --json` has no arguments.
  `mcp get toolcrab --json` has the whole command, all arguments and `enabled`. Each takes about
  0.35 s.
- A normal add takes about 1 s. With a server that exits at once it takes 8 s. With one that never
  answers it takes 36 s, as Hermes itself waits for 30 s.

## Decision

**Status**

- `mcp get toolcrab --json` is the only source. Connected means our command, exactly our arguments
  and `enabled: true`.
- One rule compares the program and all arguments for every agent (`starts_server`). An entry named
  for another agent, or with an argument our server refuses, is `Stale`, and Update repairs it.
- For the agents but Hermes these forms count as ours too: `mcp`, as written before 0.1.0, and either
  form with the `--full` that a user may add by hand. Update would drop that flag. Every release
  since 0.1.0 wrote `mcp --agent <id>`.
- Our entry with `enabled: false` is a state of its own, `Status::Disabled`, and not "stale": the
  command is right, so the row offers Connect and not Update.
- A missing entry is exit code 1 with "not found in config" on stdout. Any other answer is not
  understood, and nothing is changed.

**Add**

- It gets exactly one line end on stdin, then the end of input. That takes the default answer of
  each question: yes to "Enable all N tools?", no to "Save config anyway?" and "Overwrite?".
- Its time limit is 45 s, over Hermes' own 36 s, so that the user reads Hermes' reason and not "did
  not end in time".
- When nothing was saved, the error keeps Hermes' own line from stdout (`hermes_refusal`). Hermes
  writes nothing to stderr there.
- A stale or turned-off entry is removed first, because the line end refuses to overwrite. When the
  add then fails, the old entry is gone. The row shows the error and a Connect button. The owner
  chose this on 2026-12-28.

**Confirming**

- A status read after the add and after the remove decides whether they worked.

**Input of a child process**

- stdin is a pipe that is filled and closed before the program starts, so it can neither block nor
  stay open. `INPUT_CAP` is 512 bytes, a bound chosen to be below what any OS holds in a pipe. Only
  macOS and Linux were run.

## Options considered

- **Read the table of `mcp list`.** With our arguments, a path of more than 20 characters cannot be
  read. The standard path on macOS has 50.
- **Read or write `config.yaml`.** It needs a YAML parser. The file has about 2,500 lines, mostly
  comments, and even Hermes' own save changes them.
- **Answer `y`.** After a failed connection it saves an entry that is turned off.
- **Put the old entry back when the add fails.** That add starts the old program too, and fails when
  the program is gone.
- **Keep the limit of 15 s.** The user would learn only that the add did not end.

## Consequences

- With a server that never answers, the row says "Connecting…" for up to 36 s.
- A new option of `toolcrab mcp` that users may add by hand needs its form in `starts_server`.
- From Hermes' source, not from a run: a server that offers no tools is asked "Save config anyway?"
  with yes as the default.
- When Hermes changes a question or its default, the confirming read finds it. Check the new version
  by hand then, and note it here.
- The known limits are in [0116](0116-known-limit-hermes-before-1-0.md),
  [0117](0117-known-limit-hermes-broken-config.md) and
  [0118](0118-known-limit-hermes-masked-path.md).

## Code

- `crates/toolcrab/src/agents/connect.rs`: `prepare`, `starts_server`, `hermes_status`,
  `hermes_refusal`, `HERMES_ADD_TIMEOUT`, `connect`, `disconnect_owned`.
- `crates/toolcrab/src/agents.rs`: `stdin_of`, `INPUT_CAP`.
