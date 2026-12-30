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

- How Hermes is read and changed is in [0125](0125-hermes-status-and-confirmation.md).
- The fixture `codex_status_json` has the shape of `codex mcp get --json` as verified on Codex
  0.172.0. After a format change, verify the new shape on a real CLI and note its version here.

**An entry that is turned off**

- Our entry with its switch off is `Status::Disabled`. An entry with another command is `Stale`,
  whatever its switch says.
- Codex tells the switch as `enabled` in `codex mcp get --json`. Without the field the entry is on,
  which is Codex's own default. A value that is no boolean is not understood, and nothing is changed.
  Codex 0.172.0 never answers so: it refuses to load a config with such a value.
- Codex has a second field, `disabled_reason`. With `enabled: false` and a reason, an entry with our
  current command is `Status::Blocked`: the row shows the reason, and Connect changes nothing.
  Replacing the entry would lose its own settings and end in the same state. A reason that is no text
  is not understood.
- With another command such an entry is `Stale`, as it is without a reason. The rule may allow our
  current path and block only the old one; removing and adding the entry then turned it on (Codex
  0.180.0). If Codex still blocks the new entry, Update ends in `Error::Blocked` with the reason.
- An administrator can also turn the entry off without a reason, by `enabled = false` in
  `/etc/codex/managed_config.toml` (seen on Codex 0.180.0). The answer is the same as for the user's
  own switch, so the entry is `Disabled` and Connect is offered. The entry is still off after the add.
  The error then says that the agent keeps it off and that another config file may be the cause. It
  does not say "try again", which cannot help here.
- `disabled_reason` is `null` for an entry the user turned off (Codex 0.172.0 and 0.180.0). It is a
  text, `requirements (/etc/codex/requirements.toml)`, for an entry that the administrator's
  `[mcp_servers]` list in that file does not allow. This was seen on Codex 0.180.0 on Linux, and the
  fixture `CODEX_BLOCKED` is that answer. An entry that is off by both the user and the rule gives the
  same text. The file `requirements.toml` in `CODEX_HOME` has no effect (0.172.0).
- OpenCode's switch depends on the place of the entry: `disabled` under `mcp.servers` (2.x), `enabled`
  under `mcp` (1.x). Without it the entry is on, a value that is no boolean counts as off, and of a
  repeated key the last one counts. OpenCode 2.4.0 does the same with each of these.
- Which entry counts depends on the version (`config_file::Reads`), and the other entry has no say:

  | OpenCode | With both places filled | Only `mcp.servers` filled |
  | --- | --- | --- |
  | 2.x | `mcp.servers`; `mcp` when 2.x drops that one as invalid | read |
  | 1.x since 1.18.24 | `mcp` | read |
  | before 1.18.24 | the whole file is refused | the whole file is refused |

  1.x since 1.18.24 reads either switch in either place, and `enabled` wins over `disabled`.
- The version comes from `opencode --version`. It takes about 0.05 s (2.4.0 on macOS), needs no
  network and starts no server. 1.x prints `1.19.6` and 2.x prints `opencode v2.6.7`, so the first
  word that is a version counts. It is asked at most once for each status and each Connect, off the
  UI thread, and only when it matters: when the versions would read this file differently, or when
  Connect or Update would add the server. A current or turned-off entry in `mcp` alone needs no run.
  It is not cached, so an upgrade counts at the next status.
- When the versions would read the file differently, a version that is not told makes the status
  `Unknown`, with the reason, and Connect changes nothing. "Connected" could name an entry that this
  OpenCode does not read. An OpenCode that refuses the file is `Problem::TooOld`, which names 1.18.24, also when the file holds only other servers.
- Evidence: 2.4.0 was run in a scratch home. The 1.x rows are from the source of 1.19.6
  and 1.18.23 (`packages/opencode/src/config/v2-compat.ts`, first in 1.18.24, and `config.ts`), and
  runs of 1.x on Linux gave the same. OpenCode's
  [guide to 2.x](https://opencode.ai/v2/migrate-v1.md) says that a valid 2.x value wins there.
- Claude Desktop's entries have no switch, by the schema in the app 20.3155.2.

**What Connect does**

- The command that adds the server to OpenCode depends on its version. `connect::opencode_add` is the
  only place that decides it, for Connect and for the preview:

  | OpenCode | Command | Entry it writes in the global file |
  | --- | --- | --- |
  | 2.0.0 and later | `opencode mcp add --global toolcrab -- …` | `mcp.servers.toolcrab` |
  | 1.17.0 to the last 1.x | `opencode mcp add toolcrab -- …` | `mcp.toolcrab` |
  | before 1.17.0 | none: `mcp add` only asks questions | |

  1.x has no `--global`: it prints its help and exits with code 1. 2.x without `--global` writes the
  file of the project. This was seen in runs on Linux of 1.16.2, 1.17.0, 1.18.23, 1.18.24, 1.19.6,
  2.0.0 and 2.6.7.
- An OpenCode before 1.17.0, or one whose version is not told, gets no Connect and no Update. The row
  keeps the status that the file shows and says why. A `Stale` entry can still be disconnected, and
  it is not removed for an add that cannot follow.
- `opencode mcp list` is never used as a check: on 2.x it leaves a server running. The config file is
  read instead.
- For the agents whose CLI adds the server, `connect::plan` decides it once for each agent and
  status. `connect` acts on the plan and the
  preview in the settings describes it, so the two cannot say different things.
- `connect::replaced_scope` finds the scope of a Claude Code entry that needs an update, for Update and
  for the preview: `check` reads Claude Code's file once more for it, and when Update would refuse (no
  scope Toolcrab changes holds the entry, or the file cannot be read) the preview shows no commands.
- A turned-off OpenCode entry is turned on in its file: only the value of the switch changes
  (`Plan::TurnOn`). Removing and adding it would drop the other fields of the entry. Our entry in the
  other place is turned on too, so that a change of the version does not turn the server off.
- A turned-off Codex or Hermes entry is removed and added (`Plan::Replace`). The CLI of Codex 0.172.0
  has no command that turns an entry on.
- Claude Desktop is not covered by the plan. `config_file::plan_add` merges the command and the
  arguments into its file and keeps the other fields of the entry.

**What a row offers**

- Every registered entry can be disconnected from its row in the settings. A `Stale` or `Disabled`
  one offers Disconnect beside Update or Connect. Without it the user had to turn a server on only to
  remove it. A `Blocked` one offers only Disconnect, because Connect cannot help.
- Update or Connect stays at the edge, where every row has its button. Disconnect is the optional one
  and stands further in.
- The Agents tab does the same, but offers no Disconnect on a connected agent.

**JSON with comments**

- Removing a member also removes its line break, unless code after the cut would then join a line
  that ends in a `//` comment. The comment would swallow that code.
- Our parser ends a line comment at a lone CR too, because the agents' parsers do.
- A lone surrogate escape (`"\ud83d"`) is read as U+FFFD and is no syntax error: JavaScript writes one
  when it cuts a text in the middle of an emoji. Edits go by byte spans, so the file keeps the escape.

## Consequences

- A variable that a shell file sets without `export` is not found, which matches what the agent
  gets.
- The JSONC parser must follow the agents' parsers, not a stricter reading of the format.
- `Plan::Replace` writes a new entry through the agent's CLI. Only `Plan::TurnOn` keeps the other
  fields of the old one. So Connect on a turned-off Codex or Hermes entry loses the fields that the
  user added by hand. The owner accepted this limit on 2026-12-29.
- A new status gets its case in `connect::plan` and in `agent_rows::offered`. An agent with another
  way to connect gets its case in `connect::plan`.

## Code

- `toolcrab/src/agents.rs`: `RealSystem::login_shell`.
- `toolcrab/src/agents/detect.rs`: `login_shell_env`.
- `toolcrab/src/agents/connect.rs`: `parse_status`, `opencode_add`, `Version`, `check`,
  `opencode_reads`, `Plan`, `plan`, `turn_on`, `replaced_scope`; tests
  `opencode_status_follows_the_installed_version`,
  `the_opencode_version_tells_the_command_that_adds`,
  `connect_runs_the_command_of_the_opencode_version_and_reads_what_it_writes`, `codex_status_json`,
  `codex_status_reads_the_switch`, `CODEX_BLOCKED`,
  `update_replaces_an_old_codex_entry_that_a_rule_turned_off`.
- `toolcrab/src/agents/config_file.rs`: `Reads`, `release`, `opencode_status`, `taken`, `turned_off`,
  `plan_turn_on`, `OPENCODE_PLACES`.
- `toolcrab/src/settings_window/agent_rows.rs`: `offered`, `preview`, `error_text`.
- `toolcrab/src/agents/jsonc.rs`: `remove`, `Parser::trivia`, `Parser::escape`.
