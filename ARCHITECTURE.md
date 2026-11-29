# Architecture

This document describes how Toolcrab is put together. It follows the code; where a detail is
not here, the module header (`//!`) of the file in question is the next place to look.

## 1. Overview

Toolcrab is one binary built from a Cargo workspace. The main ideas:

- **One crate per feature.** The clipboard, the audio mixer, the timer and so on each live in
  their own crate. A feature crate has a `service` module with the logic (threads, state,
  files; it must not import gpui) and a `ui` module with its GPUI views. The crate root
  (`lib.rs`) holds the feature's `Feature` implementation and its commands.
- **The binary wires them.** `crates/toolcrab` constructs every feature, registers it, builds
  the windows from the features' views, and stores the settings. Feature crates do not know
  about each other or about the windows that show them.
- **Every action is a command.** A feature describes its actions as `CommandSpec`s and runs
  them in `Feature::handle`. The same commands serve the UI, the CLI (`toolcrab …`) and the
  MCP server (`toolcrab mcp`), so all three get the same validation and the same errors.
- **OS calls live in one place.** `toolcrab_platform` wraps macOS, Linux and Windows behind
  one portable API, and nearly all `unsafe` code and FFI is in that crate (the few exceptions
  are listed in section 7).
- **Dictation runs on the machine.** `toolcrab_speech` (whisper.cpp) and `toolcrab_llm`
  (llama.cpp) are portable engine crates without UI; the `toolcrab_dictation` feature drives
  them. Their only network access is the download of a model the user asked for.

## 2. Crate dependencies

Derived from the `[dependencies]` of each `crates/*/Cargo.toml` (dev-dependencies left out;
several crates use `toolcrab_core` with the `test-support` feature in their tests).

```mermaid
flowchart TD
    app["toolcrab (binary)"]
    subgraph features["feature crates"]
        clipboard[toolcrab_clipboard]
        audio[toolcrab_audio]
        awake[toolcrab_awake]
        color[toolcrab_color]
        monitor[toolcrab_monitor]
        processes[toolcrab_processes]
        homebrew[toolcrab_homebrew]
        timer[toolcrab_timer]
        media[toolcrab_media]
        island[toolcrab_island]
        dictation[toolcrab_dictation]
    end
    secret[toolcrab_secret]
    speech[toolcrab_speech]
    fetch[toolcrab_fetch]
    update[toolcrab_update]
    llm[toolcrab_llm]
    ipc[toolcrab_ipc]
    core[toolcrab_core]
    platform[toolcrab_platform]
    pulse[pulse-native]
    ui[toolcrab_ui]
    cli["toolcrab_cli (toolcrab-cli)"]

    app --> features
    app --> ipc
    app --> core
    app --> platform
    app --> ui
    ipc --> core
    ui --> core
    ui --> platform
    core --> platform
    platform -- Linux --> pulse
    clipboard & audio & awake & color & monitor & processes & homebrew & timer & media & island & dictation --> core
    clipboard & audio & awake & color & monitor & processes & homebrew & timer & media & island & dictation --> ui
    clipboard & audio & awake & color & monitor & processes & homebrew & timer & media & island & dictation --> platform
    clipboard --> secret
    dictation --> speech
    dictation --> llm
    speech --> fetch
    update --> fetch
    update --> core
    update --> platform
```

`toolcrab_platform` depends only on `pulse-native` (on Linux); `toolcrab_core` depends on
`toolcrab_platform` only, for the capabilities behind `Feature::available`; `toolcrab_ui`
depends on `toolcrab_core` (for `Command` and `Settings` in the UI contract) and
`toolcrab_platform`. `toolcrab_speech` depends only on `toolcrab_fetch`, for its downloads;
`toolcrab_update` on `toolcrab_fetch` (HTTP), `toolcrab_core` (`VersionedFile`) and
`toolcrab_platform` (`spawn_detached`, `AppDirs`);
`toolcrab_secret`, `toolcrab_fetch`, `toolcrab_llm`, `pulse-native` and `toolcrab_cli` depend
on no other Toolcrab crate (`toolcrab_llm`'s tests use `toolcrab_speech`). A feature crate never depends on another feature crate or on the binary: what one
feature needs of another goes through `toolcrab_ui` (the media controls read the mixer's apps
through `toolcrab_ui::playback`).
`toolcrab_awake` uses `toolcrab_platform` only for `keep_awake`.
`toolcrab_homebrew` uses `toolcrab_platform` only to open a URL or the terminal and to send
SIGTERM to the `brew` child it started.

## 3. Crates

| Crate | Responsibility |
| --- | --- |
| `toolcrab` | Entry point (`main.rs`: menus), the one list of features (`features.rs`), tray and hotkeys (`tray.rs`), popover (`popover.rs`, `popover/`), island glue (`island.rs`), widget panels, quick strip, main window with its Home (`home.rs`) and the Settings window (`settings_window.rs`, `settings_window/`), attention indicator (`attention.rs`), the settings commands (`settings_commands.rs`), the window and widget commands (`ui_commands.rs`), CLI client, MCP server, the agents it can be registered in (`agents.rs`), `toolcrab doctor` (`doctor.rs`: what this system offers, without the app and without personal data). Outside `features.rs` it names only the clipboard, for the agent guard around its content (`events.rs`, `settings_commands.rs`, `attention.rs`, `mcp.rs`, `settings_window/agents_page.rs`); the surfaces iterate the `UiRegistry` |
| `toolcrab_core` | `Feature`, `Registry`, `CommandSpec` / `Command` / `CommandError` / `Caller` / `CallerId` / `AgentLabel`, `Settings` and the settings registry (`setting`), atomic file writes, a feature's versioned JSON file (`VersionedFile`), the sampler lease (`lease`), the `notice` channel; knows nothing about UI or the OS |
| `toolcrab_platform` | Portable access to OS services and the session's `capabilities()`; the backends in `src/macos/`, `src/linux/` and `src/windows/` |
| `pulse-native` | A dependency-free client for the PulseAudio native protocol (PulseAudio and PipeWire's `pipewire-pulse`): devices, streams, volumes, routing, change events, recording; the Linux audio backend's transport |
| `toolcrab_ipc` | JSON lines over a Unix socket (a named pipe on Windows): server (in the app), client (CLI, MCP), line reader |
| `toolcrab_ui` | The UI contract (`feature`: `FeatureUi`, `UiRegistry`; `host`: the app's side; `settings_page`: declared pages and their renderer; `attention`: the model; `playback`; `capture`: the capture mode), size tokens, `Section`, `QuickItem`, `ShowSection`, the quick-strip layout, the two-column layout (`layout`), drag to reorder (`sortable`), extra icons, the UI texts in the user's language (`i18n`, `locales/`) |
| `toolcrab_clipboard` | Clipboard history: watcher thread, history, password modes and holds, store, popover and island views |
| `toolcrab_audio` | Apps that use audio, per-app volume taps, level meters, output devices and balance, mute |
| `toolcrab_awake` | Keep awake through the platform's `keep_awake` (a `caffeinate` child on macOS) |
| `toolcrab_color` | Colour picker: loupe, formats, contrast, history |
| `toolcrab_monitor` | CPU, GPU, memory, swap, loaded local models |
| `toolcrab_processes` | The current user's processes and listening ports, safe stop |
| `toolcrab_homebrew` | Installed and outdated Homebrew packages; upgrade one, upgrade all, update, one at a time, with a log |
| `toolcrab_timer` | Countdown timers on wall-clock time |
| `toolcrab_media` | Media controls: play / pause, next, previous sent like the media keys; a quick item and a widget that read the mixer's apps through `toolcrab_ui::playback` |
| `toolcrab_island` | The island: pure state machine, spring and geometry (`service`), the window (`ui`) |
| `toolcrab_dictation` | Dictation: the recordings and their list, delivery (copy, paste, paste and send, review), text actions, replacements, voice commands, tags, retention, the model files; the section, the recording panel, the settings page (section 8) |
| `toolcrab_speech` | Speech to text, portable and without UI: microphone capture (cpal), the wav recording and its playback, cutting at pauses (Silero through whisper.cpp), language choice, Whisper decoding, the speech model catalog and its downloads (through `toolcrab_fetch`) |
| `toolcrab_fetch` | HTTPS over ureq and rustls, portable and without UI: a file downloaded with resume and installed only when its size and SHA-256 match (`download`, `File`), and a small capped text request with an ETag (`Http::get_text`); every request says `User-Agent: Toolcrab/<version>` |
| `toolcrab_update` | The in-app update, without UI: the pure core (version order, the release list and the choice, the install kind and the plan per system, `SHA256SUMS`, the state machine and its timer, notes as lines) and `service`, the worker thread `toolcrab-update` that checks, downloads, checks the file and prepares or starts the install (section 9) |
| `toolcrab_llm` | A local language model over llama.cpp for the text actions: load a GGUF model, stream an answer, cancel, unload; the shipped models' turn format; a scripted `fake` engine for other crates' tests |
| `toolcrab_cli` | `toolcrab-cli`, the console entry for terminals on Windows: runs `toolcrab.exe` with the same arguments and exits with its code; std only |
| `toolcrab_secret` | The one "likely password" check of a copied text: PEM keys, token shapes (alone or inside text), credential lines and flags, random mixes, zxcvbn; pure, no UI or OS |

## 4. The feature contract

All of this is in `toolcrab_core` (`src/lib.rs`, `src/commands.rs`, `src/settings.rs`).

**`Feature`** is one independent piece of the app:

- `id()` is the stable id used in the config and as the command prefix (`"clipboard"`);
  `name()` and `description()` are the English texts agents and the CLI see
  (`toolcrab.capabilities`); the Modules settings page shows `features.<id>.name` and
  `features.<id>.description` from the locale files.
- `start()` and `stop()` acquire and release what the feature needs. A failed `start` leaves
  the feature stopped.
- `commands()` lists the feature's `CommandSpec`s while it runs; `handle(Command)` runs one.
- Threading contract: every method runs on the main (UI) thread and must not block. Slow work
  belongs on the feature service's own thread.

**`Registry`** holds the features and whether each runs:

- `register` adds a feature in the stopped state.
- `sync(enabled)` starts every enabled feature that is not running and stops every running one
  that is disabled. It is idempotent and returns the start errors; the other features are still
  synced.
- `features()` returns a `FeatureInfo` (`id`, `name`, `description`, `running`,
  `private_switch`) per feature, which the Modules settings page turns into one switch each.
  `Feature::private_switch` makes the `[features]` switch a `Privacy` setting (the clipboard,
  the island).
- `commands()` returns the built-in `commands` spec plus the specs of the running features.
- `dispatch(Command)` routes by the part of the name before the first dot, checks that the
  feature runs and knows the command, validates the arguments against the spec, then calls
  `handle`.

**Commands.** A `CommandSpec` has a `name` (`<feature id>.<command>`, such as
`clipboard.list`), a one-line `description`, `params`, a small subset of JSON Schema
(`string`, `integer`, `boolean`, `enum`, `minimum` / `maximum`, `required`; a parameter
without `type` takes any JSON value, only `settings.set`'s `value`), and an `effect`
(`ReadOnly`, `Idempotent`, `Changes`, `Destructive`) declared next to the command, from which
MCP derives its tool annotations. The extra key
`x-positional` lists the parameters the CLI takes as plain words; `"x-open-world": true`
(`CommandSpec::reaching_out`) marks a command that may reach outside this Mac, MCP's
`openWorldHint` (only Homebrew's two reads: `brew` downloads its index when it has none);
`"x-private-flag": "<param>"` (`CommandSpec::private_when`) marks a read that is private
when that boolean argument is true, for the agent log. MCP strips the `x-` keys from the
tool schema. What the app does around a call is declared on the spec too, in `Rules` (kept
in the app, never serialized): `logs(LogArgs)` says what an agent log row shows of the
arguments (`Safe`: flags, numbers and schema words, also for an undeclared command; `All`;
`Setting` for `settings.set` / `reset`), `gated(Gate)` names a switch an agent's call needs
(always, for a private read, or when an argument names a likely password) with its refusal,
and `clears_screen(delay)` makes the app close its panels first (`color.pick`; only for a call
the agent's permission lets run). A test fails
when a logged command (not `ReadOnly`, or a private read) declares no `LogArgs`, and lists
the non-`All` ones and the gates as reviewed. A `Command` is a name plus a
JSON object of arguments. A `CommandError` has a stable `ErrorCode` (`unknown_feature`,
`feature_not_running`, `unknown_command`, `invalid_args`, `failed`, `unavailable`,
`unsupported`, `agent_not_allowed`, `agent_denied`, `confirmation_needed`) and a message.

A command that finishes later (a colour pick waits for a click) answers at once with
`{"poll": {"command": …, "args": …}}`. The CLI and the MCP server ask again every 250 ms, for at
most 120 s, until the answer has no `poll` (`crates/toolcrab/src/poll.rs`).

**Settings.** `Settings` is the whole `config.toml`: `theme`, a `[features]` table (id →
enabled; a missing id means enabled) and everything else as raw TOML. A feature reads its own
section with `section::<T>(id)`; the core does not know its keys. `set_key` changes one key and
keeps the others, also keys this version does not know. Saving goes through
`write_atomically` (temp file, `sync_all`, rename, directory sync), so neither a reader nor a
power loss sees a half-written or empty file.

**The settings registry** (`src/setting.rs`). Every user-facing setting is declared once as a
`SettingSpec`: section and key, `Kind` (bool, integer with a range, enum words, text with an
optional check, a list of words from a known set, a list of numbers, or a table that only its
own command changes), the default, a one-line description, its label and place (a Settings
page, somewhere else in the app, or only the config file), a `Protection` and, when a change
does not apply at once, when it does. Each feature crate declares its settings next to its
settings struct (`toolcrab_clipboard::settings()` …) and hands them over in
`FeatureUi::settings`; the binary collects them in the order of the features' settings pages
with its own (`theme`, one `[features]` switch per feature, `[general]`, the quick strips, the
widget panels) in `settings_commands::all`, and the core adds the `[agents]` switches. What
applies a stored change at once is `settings_commands::live` for the app's sections and
`FeatureUi::live(key)` for a feature's. Pure
functions do the rest: `find` (a `section.key` name, with errors that list what exists),
`parse_text` (CLI text to the JSON type), `validate` (the one check every writer uses),
`read`, `write`, `describe` and the agent guard `check_write`. Tests in the binary compare
the registry with the code mechanically: the keys of every settings struct
(`testing::field_names`, which reads a derived `Deserialize`'s field list) plus a short list
of keys read by hand must equal the registry's keys; every default validates and reads like
the struct default; every enum word round-trips through the module's parser.

**Protection.** `Open` settings may be written by agents; `Privacy` ones (the password mode
and signal, privacy mode, hiding from capture, the app rules, the clipboard feature switch,
and the island's, since the island shows the user what agents do) only while
`[agents] privacy_write` is on; `AgentSwitch` ones (`[agents]`, `[processes] agent_stop`)
never. Reading is always allowed. The per-agent records `[agents.permissions.<key>]`
(`setting::AgentPermission`: `decision` allowed / denied, absent while not asked;
`clipboard_reads`, off by default) are one `AgentSwitch` table setting, `agents.permissions`,
placed on the Agents page rows; `settings.set` refuses it for everyone, its command
`agents.permit` passes `check_write` (so the CLI may, an agent never), and the window writes it
through `permission::store`. `[agents]` is read key by key: a switch that is not a boolean is
off, a record that does not parse is "not asked" for its key alone, and storing a record
replaces whatever its key held (other keys, readable or not, are kept). The three agent switches name
the Settings page "Agents" as their place; that page lists every registry setting placed on
it and reads each switch the way the guard does (a broken key reads as off there too).

**Enabling and disabling.** At start the binary calls `registry.sync` with
`island::feature_enabled`, which is `[features]` plus one special case: the island defaults to
on only on a screen with a notch. The Modules page calls `set_feature_enabled`, which saves
`[features]`, syncs again, and saves the feature as off when it fails to start.

**The UI contract** (`toolcrab_ui::feature`). Each feature crate implements `FeatureUi` next
to its `Feature` (in `src/ui/contract.rs`) and `HasUi` on the `Feature` type, so
`features.rs` registers both with one line per feature (`app.add(…)`; a feature without UI:
`add_headless`, today only the island, which is the app's own surface). Every method has a
default; a feature declares only what it shows:

| Method | What the app does with it |
|---|---|
| `init`, `install` | key bindings at start; models (its `<Name>Ui` global) and the saved settings applied, before the features start |
| `section`, `first_height`, `build_section` | its tab in the popover and the island and its tool in the main window (`SectionSpec`: title key, whether it shows clipboard content, which decides hiding from capture) |
| `quick_items`, `quick_shape`, `quick_shape_now`, `build_quick`, `automatic_quick` | its quick items (`QuickSpec`: id, title key, rank, default, the commands that do the same for agents) and those that show by themselves now |
| `widgets`, `build_widget` | its widgets (`WidgetSpec`: name, English title, title key, rank, on Home by default) |
| `attention`, `attention_rank`, `needs_accessibility` | its attention items and their place; whether it needs Accessibility now |
| `observe_attention`, `observe_quick` | when the attention row, the sidebar badges or the island's strip are rebuilt |
| `has_badge`, `badge` | the count after its tool's name in the sidebar |
| `hotkey` | a global hotkey that opens the popover on its section |
| `settings`, `settings_page`, `live` | its registry settings, its declared Settings page, what applies a change |

Ranks are plain numbers in the declarations (quick items 10–100, widgets 10–60, pages 30–100,
attention 10–20) that keep the order the app had; a new feature picks a free one. The
running app keeps the instances in a `UiRegistry` global; `features::uis()` gives the same
declarations without a running app (the settings registry, the command specs, tests).

**The host** (`toolcrab_ui::host`). The binary installs one `Host` before any feature UI runs:
plain functions for the settings (read a section or its defaults, logged once; change and
save), the user's store of a registry setting (`settings.set`'s check, store and apply), the
command dispatch, whether a feature runs, opening a tool or a settings page, closing the
panels before a screen sample, the config path, and a section's width before it is measured.
A feature crate reaches the app only through these.

**Declared settings pages** (`toolcrab_ui::settings_page`). A `PageSpec` has an id (the
feature id), the key of its name, an icon, a rank and `groups(&Settings)`, which builds the
groups and rows from the current settings (a row that shows only while another setting is
on). A row has a label and a description (`Text`: a key, a setting's registry label or
description, or a text already in the user's language) and a `Control`: switch, checkbox,
dropdown, number, input (each bound to its registry setting; dropdowns and inputs are capped
in a horizontal row) or `Custom` (a read-only text, a button, the clipboard's app-rules list),
drawn by the feature. One renderer (`PageSpec::render`) draws every declared page; every
control writes through `host::store`. The Modules and Agents pages stay hand-written
(`settings_window/modules_page.rs`, `agents_page.rs`); General and Island are declared by the
app (`settings_window/app_pages.rs`).

## 5. Command flow

The CLI and the MCP server are the same `toolcrab` binary started with arguments; they never
start GPUI. They talk to the running app over `~/Library/Application Support/toolcrab/toolcrab.sock`
(mode 0600). The wire format is one JSON object per line:
`{"version": 1, "command": "clipboard.list", "args": {…}, "caller": "cli"}`, answered with
`{"version": 1, "ok": true, "result": …}` or `{"version": 1, "ok": false, "error": {"code": …, "message": …}}`.

```mermaid
sequenceDiagram
    participant Client as CLI or MCP client
    participant Conn as IPC connection thread
    participant Main as GPUI main thread
    participant Reg as Registry
    participant Feat as Feature

    Client->>Conn: request line (JSON)
    Conn->>Main: (Command, reply channel)
    Main->>Reg: dispatch(command)
    Reg->>Reg: find feature, validate args
    Reg->>Feat: handle(command)
    Feat-->>Reg: result or error
    Reg-->>Main: Result
    Main-->>Conn: reply (10 s timeout)
    Conn-->>Client: response line (JSON)
```

- `toolcrab_ipc::Server` has one accept thread and one short-lived thread per connection.
  Features may only be touched on the main thread, so `crates/toolcrab/src/ipc.rs` sends each
  command with its caller through a channel to a GPUI task, which calls
  `settings_commands::dispatch`: the `settings.*` commands run there, everything else goes to
  `Registry::dispatch` (and `commands` lists both). A command whose spec declares
  `clears_screen` (the colour pick, so the loupe never samples a panel) first closes the
  popover and the island and waits the declared delay. If the main thread does not answer within
  10 s, the error is `unavailable`: a command it had not started by then is skipped and never
  runs late (the message says so); one already started finishes, and the message says its
  result is unknown, so a client must not resend a command that changes something blindly.
- **Caller kind.** `caller` is `"cli"` or `"mcp"`; `toolcrab mcp` sends `"mcp"`, and a request
  without the field counts as the CLI, so older clients keep working with protocol version 1
  (an older app ignores the field). The client declares it, and the server believes it only
  from toolcrab's own program: on each connection to the socket (0600, the user's only) it
  reads the peer's user and process (`getpeereid` and `LOCAL_PEERPID` on macOS, `SO_PEERCRED`
  on Linux). A peer of another user is closed without an answer. A peer whose program,
  canonicalized, is not the server's own (read once when it starts, the same way as a peer's),
  or whose user or program cannot be read, has every request handled as an unnamed agent
  (`Caller::Mcp`, no label), whatever it claims; a debug build also takes a program of its own
  file name (the re-signed dev bundle). On Windows the pipe admits only the user and SYSTEM,
  so the server does not check the user; it reads the client's program
  (`GetNamedPipeClientProcessId`, `QueryFullProcessImageNameW`) and compares it ignoring letter
  case, and only that program path decides.

  This is not a boundary against a program of the same user: it can run our CLI, or open the
  socket and `exec` toolcrab with it, and its requests then come from our program. It only
  stops another program from speaking the raw socket as the user. A program of ours started
  from another path than the running app's (macOS running a quarantined app from a translocated
  path while the CLI is started by its real path) is handled as an unnamed agent, and so is a
  long-running client whose program file an update replaced, until it restarts. So the guard
  below holds only for an agent that reaches the app through `toolcrab mcp` alone; an agent
  with a shell can run the CLI, edit `config.toml` or read the history files, and the guard
  stops mistakes, not a determined agent.
- **Agent label.** `toolcrab mcp --agent <id>` adds `"agent": "<id>"` to each request of the
  session. The app cuts it to `AgentLabel`'s form (ASCII letters, digits, `_`, `-`, at most 32)
  and drops it from a `"cli"` request; `toolcrab_ipc::answer` hands the handler a `CallerId`
  (the kind and the optional label). A request without the field is an unnamed agent, and an
  older app ignores the field (the request struct takes unknown fields), so old and new shims
  and apps mix. The label stays a claim of the program that started the shim, even from our
  own program: it names the agent in the log and picks its permission record below. That keeps well-behaved
  agents apart; it is no security boundary against a hostile local program, which can claim
  any label.
- **Agent permission** (`crates/toolcrab/src/agents/permission.rs`), for `Caller::Mcp` only,
  in `agent_log::dispatch` before anything else: the label's record key (a known `AgentId`, else
  one shared `unnamed`) and its record give `decide`'s verdict. Not asked yet: refused with
  `agent_not_allowed` ("the user has not allowed <agent> to use Toolcrab yet … once they allow it
  in Toolcrab (Settings → Agents), try again"), and the app asks the user once per key
  (`Questions`, in memory). Denied: refused with `agent_denied`. Allowed: the call goes on to the
  guard below (an agent gets the intersection), except that a call that reads content
  (`CommandSpec::reads_content_in(args)`: always for a command declared `reads_content`, today
  `clipboard.list`, `clipboard.get` and `dictation.get`; and for one declared
  `reads_content_with(property)` when the call gives that property, not null, today
  `dictation.list` with `query`, a search whose answer quotes what the user said;
  `clipboard.copy` writes the pasteboard, `clipboard.apps` lists rules, neither returns history
  content) is refused (`Refused:`, which the user may allow once, below) while the record's
  `clipboard_reads` is off. A `user_only` command is never offered to agents, and the guard
  refuses an agent's call of it whatever the switches say, with no Allow once:
  `dictation.toggle` and `dictation.start` (an agent never starts a recording); `agents.permit`
  is refused by the guard of the table it edits (`settings_commands::check_table_command`).
- **Settings commands** (`crates/toolcrab/src/settings_commands.rs`). `settings.list
  [section]`, `settings.get <key>`, `settings.set <key> <value>` and `settings.reset <key>`
  work on the registry. `set` and `reset` parse and validate the value, pass
  `check_write` for the caller, store it with `setting::write` inside `settings::update` and
  then call the key's apply function (`live`: `island::apply_open_on_hover`, `timer::apply`,
  `apply_secret_settings`, …; `[features]` goes through `set_feature_enabled`), and redraw
  every window. The Settings window writes through the same path without the agent guard
  (`change_by_user`: validate, store, apply), so a control holds no setter of its own; it
  offers only values that pass (a number field clamps to the spec's range, the presets field
  stores the presets the timer uses, a list drops words this version does not know). The
  Modules page calls `set_feature_enabled` directly (its alert names the start error), and the
  app rules table changes through the clipboard handle, like `clipboard.app_rule`. The answer says
  when a setting needs a restart. `set` takes the value as text (parsed like the CLI's) or,
  from an agent, as a JSON boolean, number or list; null and objects are refused. A table
  setting refuses `set` and names its command.
- **Agent guard for feature commands** (`check_agent_command`, for `Caller::Mcp` only): it
  reads the spec's declared gates (`settings_commands::declared` finds a spec whether its
  feature runs or not) and knows no command by name. A call of a command that edits a
  protected table (the `Kind::Table` setting names it, `clipboard.app_rule`) passes
  `check_write`; `clipboard.get` with `reveal` (`When::ReadsPrivate`) needs
  `[agents] reveal_passwords`, and so does `clipboard.copy` of an entry still marked as a
  likely password (`When::NamesPrivate("entry")`: the text would reach the pasteboard, where a
  shell agent reads it; the clipboard's `names_likely_password` says whether the entry is
  marked, so the feature never sees the caller; `by_lasting_name` first rewrites an index to
  the entry's id from one snapshot, so the guard and the handler mean the same entry while the
  history moves); `processes.stop` (`When::Always`) needs `[processes] agent_stop`. Each gate
  reads its switch with its owner's function, so a broken section reads as off. Every other clipboard answer masks a likely password for every
  caller (`list`, a query, `get` without `reveal`) or carries no text (`pin`, `unpin`,
  `delete`, `clear`). An entry the user kept (`SecretMark::Kept`, from "Keep" on the bar or
  "Keep: not a password") is a normal entry: never masked, and agents read it without any
  switch. A refusal says what, why and where the user allows it. An agent's `clipboard.delete`
  and `clipboard.clear` run inside `toolcrab_clipboard::service::as_agent` (the same dispatch,
  validation and answer as a user's): the entries leave the history for every reader, but the
  service holds them and their files for `AGENT_UNDO_WINDOW` (5 minutes) so the user can bring
  them back (`ClipboardHandle::agent_delete`, `undo_agent_delete`, `end_agent_delete`). One
  hold at a time: the same agent's next delete adds to it, another agent's ends it first.
  The clipboard UI shows the hold as `Banner::AgentDelete` above the history (a never-save or
  password bar, which lasts seconds, shows instead while it lasts; `shown_banner`) and as the
  clipboard's `clipboard.agent_delete` attention item (left out of an agent's `attention.list`);
  its own timer ends the bar at `until`, as ending a hold sends no change. The app hands the
  model agents' names (`set_agent_names`). Undo puts the whole hold back, then applies the
  limit once. Not every way an agent makes entries go is held: unpinning while the unpinned part
  is full lets the limit drop the oldest entry, and turning the clipboard feature off or
  changing the password rule (both need the user's privacy-write switch) ends or bypasses the
  hold. An entry whose place marker is gone at undo returns at its old index, which may be
  above newer copies.
- **Allow once** (`crates/toolcrab/src/agents/once.rs`): an allowed agent's call refused only by
  `clipboard_reads` (`Verdict::Confirm`) or by gates (`check_agent_call`; not by a table's
  guard, not with invalid arguments) becomes a request in memory (agent key, command, the
  log's summary, the rules, when; the arguments, with a clipboard entry by its lasting name,
  only to match) and is refused with `confirmation_needed`, saying to send the same call again
  once the user allows it. An allowed request is a grant the next identical call uses up,
  passing those rules only, and only while every rule refusing the call then is one the request
  showed; a call refused by more rules asks anew with them. A granted call runs with the
  compared arguments, so a clipboard command acts on the entry the user saw, by its id. A call
  to a feature that is not running asks nothing and gets the plain refusal. Requests wait 5
  minutes, at most 5 per agent key (beyond that the plain refusal); a grant lasts 5 minutes; a
  dismissed call does not ask again for 5 minutes. Nothing is saved, and a change of the agent's
  record (`permission::store`) drops its requests, grants and dismissals. The user answers on
  the Agents page (`once::waiting`, `allow`, `dismiss`); a row shows the log's summary and, for
  a call that names a clipboard entry, that entry as the clipboard rows show it (a likely
  password as dots; `agent_rows::once_row`), or that it is gone (no Allow once then), and
  whether it asks to `reveal` a password; none of it reaches the agent or the log. One
  attention item (`agents.once`) leads there while any request waits. A command that agents do
  not see while its switch is off (stopping processes) never reaches Allow once: the user turns
  the switch on instead.
- **Window commands** (`crates/toolcrab/src/ui_commands.rs`), run in the app like the settings
  commands: `island.open [section]`, `island.close`, `island.status`, `popover.open
  [section]`, `popover.close`, `window.open [tool | --page]`, `window.close [main]`,
  `widgets.list|add|remove|move|wide`, and `attention.list`.
  Each reuses what the UI runs: the island hotkey's `Event::Hotkey` (only while not open) and
  `collapse`, the tray click's `toggle_app` (only when it opens or switches the tab), the main
  window's `show_tool` / `show_settings` / `raise_or_open` / `close` (its close button; the
  app keeps running, and a window that is not open answers "was not open"), the attention
  model's `current` (`attention.list` gives each item's id and count and its English text,
  whatever the app's language), and for widgets the pure
  `widgets::edited` (the panel's rules) stored through `settings_commands::change`, so the
  check, the guard and the live apply are those of `settings.set`. A test
  (`every_ui_action_in_a_central_list_has_a_command_or_a_setting`) maps every quick-strip
  item to its commands or setting and checks that every section, settings page, widget and
  feature can be reached by a command.
- `toolcrab.capabilities` (also in `settings_commands.rs`) answers with the version, the
  features (on / off), the running commands and the settings commands with their annotations,
  and `settings.list`; only registry keys are read, so no clipboard content and no unknown
  config key is in it. `toolcrab capabilities` prints it as text.
- **Agent log** (`crates/toolcrab/src/agent_log.rs`). `ipc.rs` runs every command through
  `agent_log::dispatch`, which calls `settings_commands::dispatch` for the CLI and
  `settings_commands::dispatch_agent` for agents and, for `Caller::Mcp` only, records the call when it succeeded and changed something (its spec's `Effect` is not
  `ReadOnly`) or read something private (`CommandSpec::reads_private`: the spec's
  `x-private-flag` names a boolean argument that is true, today only `clipboard.get` with
  `reveal`; it stays `readOnlyHint`, since it changes nothing), or the guard refused it (a
  `failed` error starting with `Refused:`); the
  pure `seen` decides (a refusal is a `failed`, `agent_not_allowed`, `agent_denied` or
  `confirmation_needed` error starting with `Refused:`). A row (time, agent label, command, summary, ok / refused) goes into a ring
  of 500, also appended to `<state>/agents-log.jsonl` (one JSON row per line, the owner's only,
  rewritten with the newest 500 once it holds over 1000 lines; read back at start) and read
  with `agents.log` (the newest 50); the summary shows only what the spec's `LogArgs`
  allow (`settings.set` the value only of an `Open` setting, the clipboard commands `Safe`:
  only flags, numbers and schema words). A row names its agent by the `AGENTS` name of a known
  label, "Unknown agent (<label>)" for a label this build does not know, else "Unnamed agent".
  A command name that is not declared (the permission refuses before names are checked) is
  logged on one line and cut to 64 characters, so an agent cannot forge rows. Each row also posts the `agents.changed` notice to the island's
  notifier (dropped while the island is off, which an agent needs `privacy_write` for); calls
  less than 2 s apart form one run, and the notice counts the run ("revealed" for a lone
  private read, never "changed").
- **Events** (`crates/toolcrab/src/events.rs`). `events.list` is an app-level, read-only
  command an agent polls; nothing is pushed, since the MCP server asks the app one request at a
  time. A global ring keeps the newest 200 events of this run in memory (never on disk),
  numbered from 1 per run. Each answer carries `run`, the app's start time in Unix seconds: a
  different `run` means a restart, and the agent starts again without `since`. `since` is the
  cursor (`next` of the last answer; one past the newest returns nothing) and `missed` says the
  ring dropped some after it. `feature.changed` (id, on) comes from `features::set_feature_enabled`, by the
  running state before and after the sync; `timer.done` (id and the label `timer.list` shows)
  and `clipboard.changed` come from observing the timer and clipboard models, which already
  bring their service's changes to the main thread: a timer seen running or paused that is now
  done, and a change of the history's entry ids or pins while the clipboard feature runs (a
  change within a second of the last `clipboard.changed` moves that event to a new number, so
  none are closer than a second and the last of a burst is never lost). No event carries
  content. An agent without the "May read clipboard history" right (`clipboard_reads`) gets no
  `clipboard.changed`: `next` still moves past them and `missed` counts only what it may see. The call is not logged (`seen`: read-only).
- The socket also keeps a second instance out: the app starts the server before any feature,
  and exits if another instance answers on the socket.
- The CLI (`cli.rs`) first asks for `commands`, then builds the `Command` from argv using the
  specs only: `--key value`, bare `--flag` for booleans, `x-positional` words, and short forms
  such as `toolcrab awake on` (for an on / off `set` command) or `toolcrab audio output <device>`
  (for `audio.set_output`). Exit codes: 0 ok, 1 command error, 2 usage error, 3 app not running.
- The MCP server (`mcp.rs`) speaks JSON-RPC 2.0 over stdin / stdout, one message per line. It
  answers both the `initialize` handshake (versions 2024-11-05 to 2025-11-25) and the
  stateless revision 2026-07-28, chosen per request: a request whose `params._meta` names
  `io.modelcontextprotocol/protocolVersion` is modern (`respond_modern`: `server/discover`,
  `tools/list`, `tools/call`, results with `resultType` and `serverInfo` in `_meta`), every
  other one takes the handshake path unchanged; the session keeps no era. It
  builds its command list from `all_features()` without the app running and runs every call
  through the same socket. By default (`Mode::Compact`) it offers three tools:
  `list_commands`, `run_readonly` (only commands whose `effect` is read only) and `run_action`;
  both run tools take the command as `clipboard.list` or `clipboard_list` and send the app the
  request the command's own tool would. An `invalid_args` answer gets the command's input
  schema appended. `toolcrab mcp --full` (`Mode::Full`) offers one tool per command, named
  after it with `_` for `.`. `--agent <id>` (either order with `--full`) labels the session;
  any value is taken in its cut form, so an id from a newer app does not stop the start, and
  a missing value or a repeated flag is a usage error.
  A command with a `When::Always` gate (`processes.stop`) is offered only while its switch is
  on (`CommandSpec::offered_to_agents`, `[processes] agent_stop = true`, read at the start;
  the app checks it again per call). Homebrew offers
  only its two read commands; upgrades have no command and run from the section's buttons.
  A `user_only` command (`agents.permit`) is never offered. `initialize`, `server/discover`,
  `tools/list` and `list_commands` are answered by the shim itself, so an agent not allowed yet
  still sees the tools; its calls get the app's refusal as a tool error.
  The four settings commands, `toolcrab.capabilities`, the window commands, `agents.log` and
  `events.list` are offered to agents too. Each
  full-mode tool gets a `title` and `annotations` from its `effect` (the three compact tools have
  fixed ones), only for the protocol versions that define them
  (annotations since 2025-03-26, the tool `title` since 2025-06-18; the version agreed in
  `initialize` is kept per session; 2026-07-28 requests always get the newest tool shape). `initialize` also returns `instructions`, built from the
  config file at the start: what the modules that are on let an agent do and how to start
  (kept within the first 512 characters, which some clients show alone), the modules that
  offer tools and are on, how to discover the rest, what agents may not do by default. The
  first sentence of each command description is what `list_commands` shows by default and
  what some clients show before loading a tool: it starts with the action, stands alone and
  has at most 80 characters (a test checks the length for every command). `list_commands` answers
  in JSON without whitespace. A successful call returns one JSON object as text and, for
  protocol versions since 2025-06-18, also as `structuredContent`, the same JSON: an object as
  is, any other value as `{"result": <value>}` (older versions get the same text only). A
  result with an embedded PNG has no `structuredContent`, since some clients keep only that
  and would lose the image. No tool declares an `outputSchema`. A failed call is a tool result with `isError: true`
  whose text adds the next step to the app's message (`agent_error`); "not running" tells the
  agent to ask the user to start Toolcrab. JSON-RPC errors are only for malformed messages and
  unknown tools.

The UI uses the same path without the socket: views get `crate::dispatch` as a callback, which
calls `Registry::dispatch` directly (the agent guard is for socket callers only). Some fast
paths (a volume slider, a mute button) call the feature's handle, using the same method the
matching command uses.

Every volume or mute change Toolcrab makes to an app, the speakers or the microphone goes
through `toolcrab_audio::service::mute_at_zero`: 0 % mutes the row, a volume above 0 unmutes
it, and unmuting at 0 brings back the volume it had before Toolcrab took it to 0 (in memory
only, per device; else 100 % for an app, a device stays at 0). A slider drag that ends at 0
remembers the volume before the drag, or the memory it began with when it began at 0; a drag is
a pointer or a finger on the slider, an accessibility step is a change of its own. Outside
changes arrive in snapshots that only show the state, so they never trigger the rule; a device
shown above 0 after it was shown at 0 forgets its volume before 0.

## 6. UI surfaces

```mermaid
flowchart LR
    tray["Tray icon (tray.rs)"] -->|left click or a feature's hotkey| popover
    tray -->|right click menu| mainWin
    subgraph popover["Popover (popover.rs)"]
        pq["Quick strip (quick.rs)"]
        pt["Tabs: one section each"]
        pf["Footer: Settings, Quit, Open in window"]
    end
    subgraph islandWin["Island (toolcrab_island::ui, island.rs)"]
        iq["Quick strip (quick.rs)"]
        iw["Widget panel (widgets.rs)"]
        it["Tabs: chosen sections"]
    end
    subgraph mainWin["Main window (main_window.rs)"]
        mh["Tools mode: Home (home.rs) with a widget panel (widgets.rs)"]
        mt["Tools mode: one section"]
        ms["Settings mode (settings_window.rs)"]
    end
    build["popover::build_sections (FeatureUi::build_section)"] --> pt
    build --> it
    build --> mt
    pf --> mainWin
    islandWin -->|open settings or open in window| mainWin
```

- **Popover** (`crates/toolcrab/src/popover.rs`; `popover/layout.rs` holds its pure placement
  and height decisions, `popover/sections.rs` the section list): a pop-up window under the tray icon with the
  quick strip, a tab strip (when more than one section runs) and a footer with Settings, Quit
  and "Open in window". It opens on the display under the icon (else the primary one). Its height
  is fixed when it opens: the tallest section, at most half of that display's visible area;
  longer lists scroll. A feature that stops or starts while it is open drops or adds its tab.
- **Island** (`crates/toolcrab_island`, glue in `crates/toolcrab/src/island.rs`): one
  transparent, non-activating panel at the top of the screen that stays open for the whole run.
  The black shape is drawn and animated inside it, and the window lets clicks through except
  over the shape. The island crate knows no other feature: the app hands it builders for its
  sections, its quick strip and its widget panel. Only one of popover and island shows at a
  time. Closed, it sits in the notch or is a capsule under the menu bar on macOS; where the top
  centre belongs to other programs (X11, Windows: title bars and tabs of maximised windows) it
  is a thin strip (`TopOfScreen::over_foreign_content`). X11 shapes the window's input to the
  island's zone; macOS and Windows (`WS_EX_TRANSPARENT` on a layered window) let every click
  through and take the pointer on the whole window only while the pointer is on the zone, which
  the global pointer watch reports. On Windows the window is never activated by a click (a
  subclass answers `WM_MOUSEACTIVATE`), takes the foreground only when opened by click or
  hotkey and gives it back on close, and hides while the shell reports a full-screen window or
  a presentation on the primary monitor.
- **Main window** (`main_window.rs`): a normal, resizable window laid out like System
  Settings, with a sidebar and two modes. Tools mode lists Home first (always there, the
  choice when nothing else is asked for or the chosen tool stops), then the sections of the
  running features, and shows the chosen one at the window's width. Home (`home.rs`) shows
  the user's full name (`toolcrab_platform::user_full_name`, else the short name; only drawn,
  never stored), "Toolcrab <version>", the facts of `toolcrab_platform::machine_facts` (macOS
  version, chip, model identifier, memory, read once when Home is made; the uptime is worked
  out from the boot time at each draw), the attention items as buttons, a divider and the Home
  widget panel. Settings mode shows the settings pages from
  `settings_window.rs` (General, Modules, Agents, then the Island page and the features'
  declared pages by rank). Agents shows
  "Connect agents" (below, **Agents**), then the agent switches and the newest agent log rows. A row pinned at the
  bottom of the sidebar switches the mode. Toolcrab is a regular Dock app: launching it,
  clicking its Dock icon or opening it again from Finder (`toolcrab_platform::on_reopen`, an
  Apple event handler, since the island is always on screen) opens the window in Tools mode;
  the tray menu, the popover footer and the island open it too, and every way of showing it
  closes the popover and the island (deferred, since the click comes from their windows).
  Closing it keeps the app running. The menu bar (`main.rs`) has the app menu (Settings… ⌘,, Hide, Quit), Edit for the
  text fields and Window (⌘M, ⌘W). The popover and the island are non-activating panels, so
  opening them never brings the main window forward; the island stays on screen when the app
  is hidden.

**Sections.** A feature's `FeatureUi::build_section` gives a `toolcrab_ui::Section`: `id`,
`title_key` (a UI text key, looked up when drawn), `icon`, a view, a height function, a focus
function and an optional preferred island width. `popover::build_sections(ids, presentation,
close, …)` builds them for the popover, the island and the main window through the
`UiRegistry`; an id with no section is left out with a message, never shown as another
section. The sections are the features with a `SectionSpec`, in registration order. `Presentation` (`Popover`, `Island`, `Window`) lets a section choose
another view (the clipboard shows cards in the island); `Window` is the popover's view at the
window's width. The tab order is one list for both,
`[general] tab_order`; the island shows only the sections that `[island] sections` names
(default: `audio`).

**Quick strip** (`crates/toolcrab/src/quick.rs`). A `QuickItem` is a toggle, a small
indicator or a group of buttons, with a `QuickShape` (kind and width) known before it is drawn.
Consecutive items of one kind share a container. The items are the features' `QuickSpec`s by
rank. `quick::decide` picks the ids to show: the user's choice from `[popover] quick` or
`[island] quick` (default: the items declared `default`, today output mute, mic mute, keep
awake, privacy mode; a saved list is kept as saved), only for running features, then the
automatic items that are not chosen (`FeatureUi::automatic_quick`: the timer while a timer
exists, the media controls while something plays or played in the last ten minutes), by rank.
In the island, an automatic item is not added while the widget panel shows its widget.

**`ShowSection`** is a callback a quick item gets to open a tab of the panel it sits in (the
timer item opens the timer section). It returns false when that panel does not show the
section.

**Widget panels** (`crates/toolcrab/src/widgets.rs`): compact views the features declare
(`WidgetSpec`, built by `FeatureUi::build_widget`; today the CPU, GPU and memory cards, the
media controls, the timer and the output device), in two columns (`toolcrab_ui::layout`), with "+", remove,
half / full width and drag to reorder. One widget set and one panel view serve two places
(`Place`): the island (at most two rows; `[island] widgets` lists them in order and
`[island] wide_widgets` the full-width ones; absent means none; while the panel is empty, a
"+" at the end of the island's quick strip adds one) and Home (any number of rows, the page
scrolls; `[window] home_widgets` and `[window] home_wide_widgets`; absent means `cpu`, `gpu`,
`memory`, an empty list stays empty).

**Notices.** Features post a timed `Notice` ("Copied", the volume) or a lasting `Activity`
(keep awake) to a `toolcrab_core::notice::Notifier`. The island connects to it while it runs;
with the island off, items are dropped. Their texts are `Label`s: a UI text key (with its
values and, for a plural, the count) or plain text such as a device name; the island looks a
key up when it draws it (`toolcrab_island::ui::label_text`), so `toolcrab_core` needs no
UI crate and a lasting activity follows a language change. A notice that the user may mute
names its `[island]` switch (`Notice::island_switch`: "Copied" names `notify_copy`, the volume
and output notices `notify_volume`); `IslandSettings::allows` reads that switch, so neither
the island crate nor its glue knows another feature's notice kinds. A notice without a switch
(the agent notice, the password notices) always shows.

**Attention** (`crates/toolcrab/src/attention.rs`). Things the user should act on, which,
unlike notices, stay until their cause is gone and lead somewhere. The model is pure
(`toolcrab_ui::attention`): items
(`source`, `severity` Warning or Error, `text`, `target`: open a tool, ask for
Accessibility, or show a file), set per source, each source replacing its own items. Producers
are computed when drawn, each source in rank order: the features' (`FeatureUi::attention`):
Homebrew (the update count of top-level packages, unless
`[homebrew] attention = false`, or an error when the last check failed), the clipboard (the
count of entries marked as likely passwords while `SecretSettings::signals_attention`, never
their text, and the entries an agent deleted while they can be brought back,
`clipboard.agent_delete`; both open the clipboard tool); then the app's own: Accessibility
(missing while a feature needs it: pasting, or the media keys) and a `config.toml` that failed to load at start
(`settings.config_broken`, an error naming the kept copy; choosing it shows the copy in Finder
and removes the item, a later save does not), and one question per agent asked about and not
answered yet (`agents.question`, "Allow <agent> to use Toolcrab?", or
`agents.question_unnamed` for the shared record, `permission::attention_items`; the item stores
the agent's key and each language resolves its name, so `attention.list` stays English;
the model has no actions, so choosing it opens the Agents page, where the row has Allow and
Deny). The popover shows a warning icon with the
count in a header row that exists only while there are items (its height is counted when the
popover opens); the island adds it as an automatic quick-strip item; a click lists the items.
The main window's sidebar shows the same Homebrew count next to its row (`FeatureUi::badge`). Outdated
dependencies (a formula whose newest keg says `installed_on_request: false`) count in
neither and are listed only with "Show dependencies". Warning uses the theme's warning
colour, Error the
danger colour; the icon and the count carry the meaning too.

**Row controls.** In a row, card or toolbar, the controls that every item has sit nearest the
anchored edge (trailing controls count from the right, leading ones from the left), and the
controls that only some items have come after them. A fixed control that one item lacks (the
shortcut hint exists only on the first nine rows) keeps its space, so the columns stay straight
from row to row. An absent optional control leaves no element and no gap: no empty wrapper
that still takes a flex gap. The order is the same on every OS and in every place that shows
the item (main window, popover, island cards). The reference is the clipboard's
`render_row` (`crates/toolcrab_clipboard/src/ui/mod.rs`): `[plain] [open] [never] hint star
delete`, where the bracketed buttons are emitted only when they apply.

## 7. Platform layer

`toolcrab_platform` has a portable public API with no OS types, and three backends:
`src/macos/`, `src/linux/` and `src/windows/` (below, under **Portability**). Rules that need
no OS call (screen arithmetic, clipboard formats, portal and session rules, the sound models)
are plain Rust in those folders, so they build and are tested on every OS. What the macOS
backend wraps:

| Area | Module | macOS API |
| --- | --- | --- |
| Tray icon and its menu | `macos.rs` | `NSStatusItem` |
| Reopen (Dock icon, Finder) | `macos.rs` | `NSAppleEventManager` handler for `rapp` |
| Global hotkeys | `hotkey.rs`, `keyboard_layout.rs` | Carbon `RegisterEventHotKey` (no permission); a letter is the key that types it under ⌘ in the layout current at launch (Dvorak moves it, Russian or Greek keep the QWERTY key), else its US position |
| Pasteboard read / write | `pasteboard.rs` | `NSPasteboard`; the source is only the app named in `org.nspasteboard.source`, the front app (`NSWorkspace.frontmostApplication`) is asked apart |
| Keeping a folder out of backups | `backup.rs` | `NSURLIsExcludedFromBackupKey` |
| Paste into the front app | `paste.rs`, `keyboard_layout.rs` | Accessibility check and prompt, synthetic ⌘ + the key that types `v` under ⌘ in the current layout (`TISCopyCurrentKeyboardLayoutInputSource`, `UCKeyTranslate`), else `kVK_ANSI_V` |
| Media keys | `media.rs` | system-defined events at the HID level (needs Accessibility) |
| Audio processes and owners | `audio.rs`, `owner.rs` | Core Audio HAL, responsible process |
| Volume and meter taps | `tap.rs` | process taps and private aggregate devices (macOS 14.4+); a volume tap plays the tap's stereo frames (`Mixdown`) on the device's channels 0 and 1 (counted across interleaved or per-channel buffers), × the app's gain and balance, the far side fading linearly to 0; channels from 2 on stay silent, as macOS plays stereo on a surround device; a mono output gets the mean of left and right and ignores the balance |
| Output devices, mute, volume | `devices.rs`, `mute.rs`, `volume.rs` | HAL device properties |
| Output balance (read and set) | `balance.rs` | AudioToolbox virtual main balance (`vmbc`), else the HAL stereo pan; not watched, read again on a new default device and when the mixer is shown |
| Colour loupe | `color.rs` | `NSColorSampler` |
| Machine load | `monitor.rs` | mach `host_statistics`, sysctl, IOKit `PerformanceStatistics` |
| Preferred languages | `lib.rs` | the `sys-locale` crate (the macOS language list, in order) |
| Keeping the Mac awake | `awake.rs` | a `/usr/bin/caffeinate -di -w <pid>` child (`keep_awake`) |
| Machine facts, user name | `about.rs` | sysctl (`kern.osproductversion`, `hw.model`, `machdep.cpu.brand_string`, `hw.memsize`, `kern.boottime`), `NSFullUserName`, `NSUserName` |
| Processes and ports | `processes.rs`, `../unix.rs` | libproc; `getuid` and signals in the shared Unix module |
| Island window support, hiding from capture | `overlay.rs` | notch geometry, Reduce Motion, pointer and screen watches, window level, `NSWindow.sharingType` (none hides any Toolcrab window from screen capture) |
| File previews, app icons, sounds | `thumbnail.rs`, `icon.rs`, `sound.rs` | Quick Look, app icons, `NSSound` |

The rule is that `unsafe` code and FFI live in `toolcrab_platform`. The exceptions in non-test code
at the time of writing: `toolcrab_ipc` (`transport.rs`: the peer's user and program through `libc` on Unix;
`transport/pipe.rs`: the named pipe through `windows`), `toolcrab_speech` (`whisper.rs`: a
callback whisper.cpp calls before an encode) and the binding crates `whisper-rs` and
`llama-cpp-2`, which carry the C and C++ of whisper.cpp and llama.cpp. No other crate depends
on an `objc2` crate. The OS interactions outside it are `brew` child processes in `toolcrab_homebrew` (never through a
shell, stdin closed, `HOMEBREW_NO_AUTO_UPDATE=1` and `HOMEBREW_NO_ANALYTICS=1`, package names
checked against brew's characters; it looks in `/opt/homebrew`, `/usr/local` and
`/home/linuxbrew/.linuxbrew`, then `PATH`) and, for the agents (below), the login shell that
detection asks, the agent CLIs it runs and the agent config files it edits. OS paths, tools, names and settings URLs live in
the platform crate too: `keep_awake`, `open_terminal`, `open_system_settings(SystemSetting)`,
`os_words()` (the OS's name for messages and `session_critical`, the processes Toolcrab never
stops).

`spawn_detached(command)` (`launch.rs`) starts a program that outlives Toolcrab: stdio null;
on Unix in a session of its own (`setsid` before `exec`), on Windows with
`DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP` (no console). The update starts the Windows
installer and the replaced AppImage through it.

**Agents** (`crates/toolcrab/src/agents.rs`, `agents/detect.rs`, `agents/connect.rs`,
`agents/config_file.rs`, `agents/jsonc.rs`). The table `AGENTS` lists the
AI agents Toolcrab's MCP server can be registered in (Claude Code, Claude Desktop, Codex,
OpenCode, Hermes Agent): id, name, CLI program, route (the agent's CLI, a merge into its config
file, or CLI add with a file-edit remove) and the environment variable that moves its config
(`CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `XDG_CONFIG_HOME`, `HERMES_HOME`). `Agent::config_file`
gives the config file per OS family with that variable applied (only an absolute value counts).
`detect::detect` says per agent whether it is installed, where its program is and how it was
found: `PATH` (on Windows with `PATHEXT`), well-known install folders, on macOS Codex's CLI
inside `ChatGPT.app`, then on macOS and Linux one `$SHELL -lic 'command -v …'` for all programs
still missing (3 s limit, stdin closed; only a line that is an absolute path to a program with
the asked name counts), since a GUI app lacks the shell's `PATH`. Claude Desktop counts as
installed by its app (macOS) or its install or config folder. Detection runs no agent program
and writes nothing; it blocks for up to the shell's limit, so it never runs on the UI thread. It
lives in the binary, not in `toolcrab_platform`: it is knowledge of other vendors' apps for the
MCP server, with no OS API of its own. Every child runs through
`toolcrab_platform::output_within`: the limit applies to the child's exit, both pipes are read
as they come, and the output is returned after a short grace even when a process the child left
behind still holds a pipe (its reader then drains the pipe to its end, so that process never
gets SIGPIPE); a timeout too long for the clock means no limit. All OS access goes through the `System` trait (`RealSystem`,
`FakeSystem` in tests) and the OS family is a parameter, so every rule is tested for macOS,
Linux and Windows on any machine. `connect::{status, connect, disconnect}` register the server
as `toolcrab` with the command `<Toolcrab's CLI> mcp --agent <id>` (`connect::server_args`, the
agent's stable id) by the agent's route. Claude Code, Codex
and Hermes go through their CLI (`connect::args` builds each command line; `parse_status` reads
`claude mcp get`, `codex mcp get --json` and `hermes mcp list`); Claude Desktop through its
config file; OpenCode adds by `opencode mcp add --global` and is checked and removed in its file
(both `mcp.servers.toolcrab` and `mcp.toolcrab` are read and removed). Verified by hand on
macOS: the Codex 0.172.0 formats, and that OpenCode 2.4.0's `mcp add --global` writes
`mcp.servers.toolcrab` into `opencode.json`; the Claude Code and Hermes formats are assumed, and
every Windows and Linux location comes from documentation. Status is not connected, connected,
stale (the name `toolcrab` with another command or without `mcp` as the first argument; extra
arguments such as `mcp --full` count as connected, and so does an entry from before `--agent`,
which is not rewritten and runs as an unnamed agent until it is disconnected and connected
again) or unknown with the reason (a run or the file). Connect and disconnect are idempotent; on the CLI routes connect removes a stale entry
first and confirms the add with a status, while Claude Desktop's stale entry is corrected in
place (only `command` and `args`; a value that is not an object is replaced). Each run goes
through `System::run`: the detected program, arguments as a list without a shell (on Windows a
`.cmd` or `.bat` shim runs through `cmd.exe` with std's argument escaping), stdin closed, the
user's home as working folder (so no agent writes a project config), `PATH` made of the
program's folder, then the known install folders, then the inherited `PATH`, the rest of the
environment inherited, a limit of 20 s for a status and 15 s for a change. An error keeps the
program, exit code and at most 300 characters of stderr (never stdout, which may print the
config); an exit 0 whose answer is not understood is an error too.
`config_file` edits JSON as text, never by parse and serialise: `jsonc` reads JSON with comments
(a `//` comment ends at a line feed or a lone CR, as in the agents' parsers) and trailing commas,
numbers by the JSON grammar, keeping every value's byte span, and splices one member in or out,
copying the neighbours' indent, line ending, colon and comma style, so every other byte stays
(every object a removal empties stays, as `{}`). `plan_add` (Claude Desktop only) and
`plan_remove` are pure and give `Change { path, before, after }` for a preview; each plan is
re-read before it is offered (strict JSON for Claude Desktop, the entry reads back, nothing
outside the splices changed). It refuses, changing nothing, a file that is not UTF-8 or does not
parse (the error names line and column, never content), a non-object on the path and a
duplicated key. `apply` refuses a read-only config file before writing anything, copies the old
text to `<file>.toolcrab-backup` (overwritten each time, through `write_atomically`), then
`System::replace_file` (`toolcrab_platform::owner_only::replace_if_unchanged`, which shares
`write_atomically`'s temp-and-rename core; the temp is removed on failure, never after its
rename) writes a temp file named uniquely per process and call (a name left by a crashed run
is skipped for the next) beside the target (a link's target, the link kept) with the old permissions, reads the file
again and refuses if it changed since the plan (Claude Desktop rewrites its config while
running), and renames. A missing file is created (owner-only) only in an existing folder; a
blank file counts as empty. It blocks, so never on the UI thread.
The Settings page Agents is the caller (`settings_window/agents_page.rs`, `agent_rows.rs`). Its
`AgentsModel` is one GPUI entity the app owns (a global made on first use, `AgentsModel::shared`),
so an operation finishes after the window closed and a reopened window shows the same state
without detecting again; the first draw of the page starts
`detect::detect`, then one `connect::status` per installed agent, each on GPUI's background
executor and independent of the others, and writes each result into the model. Refresh (only while nothing
runs) does it again; Connect, Update and Disconnect run one at a time per agent, then re-check
only that agent; nothing polls. The program given to agents is the path that starts it again
(`toolcrab_platform::lasting_program`: the running binary, on Linux the AppImage it runs from); when it is unknown, the rows say connecting needs the installed app.
`agent_rows::row` turns what is known of an agent into its row without GPUI: the status (checking,
not installed, not connected, connected, needs update, unknown, connecting, disconnecting), the
one button, a note (the last error as a localised sentence, a vendor CLI's stderr excerpt
included but never logged, "Restart Claude Desktop" after it was connected, or why the status
is unknown) and "Show what will change": the command line `connect` would run
(`connect::add_args`, POSIX- or PowerShell-quoted), after the removal for a row that needs an
update (`connect::remove_args`, or for OpenCode a sentence naming the file it edits), for
OpenCode with the file it writes, and for
Claude Desktop only Toolcrab's entry (`config_file::desktop_entry`, the text `plan_add` writes into
a new file) and its file, never the file's other content; each with a Copy button.
Connect and Update pressed in the page are the user allowing that agent: `agent_rows::before_run`
stores it allowed with the defaults (an allowed agent keeps its clipboard switch) before the
operation runs, and `after_run` puts back the record from before when it fails; a Disconnect
that succeeded forgets the record. Each undo or forget happens only while the record is still
what the press left, so a decision made while it ran is kept; every write goes through
`permission::store`, which also drops the agent's waiting question. `agent_rows::permission_row` gives an agent's permission
under its row when it is not the obvious default: a question waiting (Allow, Deny), Denied
(Allow), or for an allowed agent the switch "May read clipboard history". An "Unnamed agents"
row shows only while the shared record exists or its question waits, with Forget beside the
answers.

### Portability

The code has backends for macOS, Linux and Windows; a new OS adds one behind `cfg`. What the portable API looks like:

**Capabilities per session.** `toolcrab_platform::capabilities() -> Capabilities` says, for
each function (tray, background clipboard watch, the app a copy came from, capture hiding,
synthetic paste, global hotkeys, media keys, per-app volume, the per-app boost above 100 %
(`app_boost`) and whether it waits for a switch because it delays the sound (`delayed_boost`),
one app on another output (`app_output`), choosing the default output (`output_choice`) and
input (`input_choice`), colour pick, keep awake, machine
load, processes, overlay windows, a pointer watch over the whole screen (`global_pointer`),
whether Homebrew can exist on the OS), `Support::Available`, `Limited(key)` (works, the key of
the text that says the limit) or `Absent`. The backend probes them once, at the first call:
on Linux the same OS offers different functions per session (GNOME on Wayland has no layer
shell and no clipboard data control, KDE and wlroots have both; the portals differ per
desktop). macOS offers every function but per-app playback, the output level and
`delayed_boost` (launch at login as `login_item` says); Linux and Windows probe each one
(`probe` in `capabilities.rs`). A function found not to work while running (an undocumented
interface that changed) is withdrawn for the run (`withdraw`); `capabilities()` leaves it out
from then on and the UI, which reads it when it draws, hides it. The audio service asks
`capabilities()` each time too, so a withdrawn `app_output` ends the routes at the next re-plan
and `audio.app_output` answers as on a system that never had it. A function the
backend lacks returns the typed error `Unsupported` (inside `anyhow`, `is_unsupported`;
"not available on this system: <what>"), never a silent `Ok` or a made-up value; a read
without an error documents its "unknown" value. Permissions are a `Permission`
(`NotNeeded`, `Granted`, `Missing { can_request }`).

Who asks:

- Each `Feature::available` reads its capability (`usable`: available or limited) and
  `Feature::limit` its limit. `Registry::sync` never starts an unavailable feature, so it
  offers no command; MCP leaves its tools out; the Modules page shows its switch disabled
  with "Not available on this system", or the limit after the description.
- Without capture hiding the Clipboard page says so in place of the mode, and the windows do
  not call the platform. Without the source app the app-rules row says so, and the rules fail
  closed: where the OS cannot tell which app made a copy, the strictest rule of the table
  applies to every copy (one "Never save" keeps every unknown copy out of the history).
- Without a tray the app runs with its main window and its hotkeys.
- Without `global_pointer` (X11) the island closes when the pointer leaves it, offers no hover
  key and learns of the pointer from its own window's events on its zone.
- The test seam: a feature's own tests run it on any OS (`cfg!(test) || capability`).

**Folders** (`app_dirs() -> AppDirs { config, data, state, cache, runtime }`):

| Kind | macOS | Linux (`xdg_dirs`) | Windows (`windows_dirs`) | Holds |
| --- | --- | --- | --- | --- |
| config | `~/Library/Application Support/toolcrab` | `$XDG_CONFIG_HOME/toolcrab` | `%APPDATA%\toolcrab` | `config.toml`, a broken config's copy |
| data | same | `$XDG_DATA_HOME/toolcrab` | `%LOCALAPPDATA%\toolcrab` | `clipboard/` (history, images, formatting), `color/` (picked colours), `dictation/`, `models/` (speech models, `models/text/` the text models) |
| state | same | `$XDG_STATE_HOME/toolcrab` | `…\toolcrab\state` | `audio/volumes.json`, `timer/timers.json`, `agents-log.jsonl` |
| cache | same | `$XDG_CACHE_HOME/toolcrab` | `…\toolcrab\cache` | nothing yet |
| runtime | same | `$XDG_RUNTIME_DIR/toolcrab` (else the data folder) | none: IPC is a named pipe | `toolcrab.sock` |

History and logs are data or state, never config. The mappings are pure functions of the
environment, tested on every OS. `owner_only` is the one place that makes folders and files
the owner's only (`create_dirs`, `create_file`, `make_owner_only`; 0700 / 0600 on Unix,
`Unsupported` elsewhere until a backend sets access rules); `toolcrab_core::write_atomically`
uses it, and `settings::init` calls `make_owner_only` on every folder once.

**IPC endpoint.** `toolcrab_ipc::Endpoint` is `UnixPath(PathBuf)` (the socket in the runtime
folder) or `Pipe(String)` (Windows, `\\.\pipe\toolcrab-<user SID>`; `Unsupported` elsewhere).
Lines end in `\n`; the reader also accepts `\r\n`.

**Geometry.** A window of Toolcrab's own is placed on one display, in that display's own
coordinates (`LocalRect`: logical points from its top-left corner, y down), and the
`Display` says its `DisplayId` and `scale`. Only the backend and `Display::to_global` /
`to_local` turn that into the OS's global coordinates (`ScreenRect`; on macOS points from the
primary display's top-left, y down): Wayland has none and Windows scales each monitor on its
own. The popover is placed this way (`popover::layout::place`; a test proves it lands on the
same pixel as the old global maths, with displays left, right and above the primary and
different scales). The tray anchor is an `Option`: a system that gives no click position
(Ubuntu opens the menu on a single click) gets `fallback_anchor`, the top-right corner of the
primary display, which is never taken for the icon: a press there closes the popover. The island still places itself on the primary display, whose own
coordinates are the global ones on macOS.

**App identity.** `toolcrab_platform::AppId { kind, value }` names an app: `Bundle` (a macOS
bundle id), `Desktop` (a Linux desktop-file or Flatpak id), `Aumid` (a Windows
AppUserModelID) or `Exe` (an executable path). Its text form is the bare value for a bundle id
and `desktop:` / `aumid:` / `exe:` before the others (a bundle id that starts with one of
those or `bundle:` is written `bundle:<id>`, so every id reads back as itself), so macOS text
(the config's `[clipboard.apps]` keys, the CLI and MCP fields `bundle_id`, `source_app`,
`app`) reads as before. Its JSON is that text as a string, so `audio/volumes.json` and
`clipboard/history.json` stay version 1, byte for byte as before for bundle ids, and an older
build reads them.

**Processes.** A process id is a `Pid(u32)` (Windows ids are u32; every Unix pid fits);
`stop_process(pid, StopMode)` asks it to close (`AskToClose`: SIGTERM on macOS, WM_CLOSE on
Windows) or ends it (`Force`: SIGKILL, TerminateProcess). On Windows a process with no
visible, unowned top-level window cannot be asked to close (the stop fails and says to force
it); its user is a fixed id (`process_table::OUR_UID` for the current user's processes, which
`current_uid` returns), and its working directory is not read. The processes feature keeps its
own model and its JSON in i32 and converts at its source.

**Machine load.** `system_sample()` reads CPU ticks (only their deltas count, so the unit is
the OS's), memory, pressure, swap and the GPU: macOS from mach, sysctl and IOKit; Linux from
`/proc/stat`, `/proc/meminfo` and sysfs or `nvidia-smi` (`linux/monitor.rs`, `linux/gpu.rs`);
Windows from `GetSystemTimes` (100 ns; kernel time includes idle), `GlobalMemoryStatusEx` and
the PDH counter `\GPU Engine(*)\Utilization Percentage`, whose instances sum per adapter and
engine type, the busiest counting (`windows/load.rs`, `windows/sampler.rs`). The query stays
open between samples, so the first gives no GPU value; Windows has no pressure and its swap is
not read. `gpu_sample` is a one-time probe (sysfs or `nvidia-smi` on Linux, adding the PDH
counter on Windows) that a test build never runs.

**Colour pick.** `pick_color` calls back once with sRGB 0..1 or `None` (cancel or failure).
macOS shows `NSColorSampler` (`macos/color.rs`); Linux asks the portal's `PickColor` on the
`toolcrab-color` thread (`linux/color.rs`). Windows has no system loupe, so the
`toolcrab-color` thread draws its own (`windows/color.rs`): low-level mouse and keyboard hooks,
a topmost click-through window beside the pointer with the magnified screen, `GetPixel` at the
click, in device pixels (per-monitor DPI aware thread). The rules are plain Rust in
`windows/loupe.rs`: the click that picks is swallowed (press and release), Esc and a right
click cancel, other keys pass; the loupe flips to stay on the monitor and never covers the
pixels it magnifies. One pick at a time; the hooks, the window and the DCs are removed before
the callback on every way out, and a test build never installs them. `open_system_settings`
opens `ms-settings:privacy-microphone` and, for audio capture, `ms-settings:apps-volume`
(`windows/settings.rs`).

**Media controls.** `send_media_key` is a system-defined HID event on macOS (needs
Accessibility), an MPRIS call on Linux (`linux/media.rs` picks the player) and, on Windows,
the current media session's `Try…Async` call (`GlobalSystemMediaTransportControlsSessionManager`,
`windows/media.rs`), else the media key itself through `SendInput` when no session holds it or
it refuses. `media_players` / `command_player` (per-app play / pause, `per_app_playback`) are
the MPRIS players on Linux and the media sessions on Windows, which give no pid: a session is
named by its AppUserModelID's app part and the app's display name (`windows/media_names.rs`),
and the mixer matches it to a row by those words (`toolcrab_audio` `players.rs`, with the
OS-neutral `media::short_name`); a hashed id (Firefox's) names no app. The Windows WinRT calls
run on the thread `toolcrab-media` (MTA); callers wait within `media::BUDGET` /
`LIST_BUDGET`, as on Linux. A test build offers neither function on Windows.

**Sound on Windows.** `windows/audio.rs` is one worker thread (`toolcrab-audio-com`, COM in
the multithreaded apartment) that owns every COM object; the `AudioSource` methods,
`output_mute` and `input_mute` send it jobs and wait at most 5 s for the answer. Devices come
from `IMMDeviceEnumerator` (active render / capture endpoints, the `eConsole` default, the
friendly name, the form factor as the icon), volume, mute and balance from
`IAudioEndpointVolume` (the balance is the left / right channel scalars, computed as on Linux
by `balance_of_sides` / `sides_with_balance`), the processes from the sessions of every active
render endpoint (pid 0, the system sounds, is left out; an active session is playing), and a
process's app from its exe (`apps::owning_app`). The default device is set through the
undocumented `IPolicyConfig` (`CPolicyConfigClient`, every role). Both pickers
(`output_choice`, `input_choice`) are offered only when a check at the first capability read
(on a thread of its own) creates it and finds its method table in the implementing module
(`default_device` in `toolcrab doctor`); a switch that fails for one device (an HRESULT that is not
the interface's) is only an error, after which the UI shows the real default again; only
interface-level evidence (E_NOTIMPL / E_NOINTERFACE / an RPC failure, or every call returned S_OK
and the default still had not changed after 2 s while the device stayed active) withdraws both for
the run (`capabilities::withdraw`): the input picker and the
output-device quick item disappear and the output picker only names the device (no menu), with
one stderr line. A changed method order under the same interface id cannot be detected
and may crash the call. One app on another output (`app_output`) goes through the undocumented
`IAudioPolicyConfig` (`RoGetActivationFactory("Windows.Media.Internal.AudioPolicyConfig")`,
the 21H2-and-later interface id, then the older one; `SetPersistedDefaultAudioEndpoint` /
`GetPersisted…` at slots 25 / 26 with the long `\\?\SWD#MMDEVAPI#{id}#{e6327cad-…}` device path,
console and multimedia role). It is offered only when the same kind of check finds the factory
and its slots 0–27 in one module (`app_device` in `toolcrab doctor`). A tap whose output is not
the default output sets that device for each of its processes, notes what each app (by exe path,
compared without case: Windows keeps the choice per exe, across runs) had before in the ledger
first, and gives it back when the last tap routing it ends; several taps may route one app (the last
route written wins). A route whose last tap ended is given back after 1 s unless a new tap routes
the app again (a rebuilt tap; a device already set is not set again), and at once when another tap
plays the app on the default or no volume tap is left (quit). A route to the device that is the
default is
not made (the tap follows the default); the service's tap target tells a chosen device from the
default it follows (`TapTarget::routed`), so when the default moves off the chosen device the tap
is rebuilt and routed. While none of a row's apps plays on the chosen device 400 ms after the route
and one plays elsewhere (it opened a device explicitly, or resumed an old stream), its
`TapMeter::kept_device` makes the row show that device (no error; `app_output` stays offered);
the route stays, and the row shows the chosen device again once an app of it plays there or the
recorded device goes away. A route the system refuses for one app (a process the audio service does not
know, E_INVALIDARG) leaves that app unrouted with one stderr line; only interface-level evidence
(E_NOTIMPL / E_NOINTERFACE / an RPC failure, or Set returned S_OK and the device did not read back)
withdraws `app_output` for the run (the app device buttons disappear, one stderr line; the tap goes
on unrouted). An app whose processes all ended before the give-back, or that
a crash left routed, is given back once one of its processes plays while Toolcrab runs.
`ClearAllPersisted…` is never called (it would wipe the user's own choices in the Sound
settings). `IMMNotificationClient` and
the volume callbacks of the default output and input only send the worker a token; it merges a
burst as `merge_burst` does and also reads every 3 s, and pushes a snapshot only when it changed.
The sessions are cached per endpoint and kept current by `IAudioSessionNotification` (new
sessions) and `IAudioSessionEvents` (state, volume, disconnect), which also only send a token;
on a session a boost holds, a volume change from elsewhere or the start of playing also sets the
hush atomic, and a change of state has the worker read the sessions at once; a new session sets
it only when its pid is a boosted app's (published in atomics); a tapped app's (also published)
has the worker read at once, so the tap holds it before it plays long at its own volume; while a
boost runs another process's does too, and stops a boost whose process tree it is in; Toolcrab's own
volume writes carry a context GUID so their notifications are ignored. A tap
(per-app volume) holds the sessions of its processes, the newest hold owning a session: up to
100 % the gain is the session volume (`ISimpleAudioVolume`, balance through
`IChannelAudioVolume`), with no delay. The gain and balance travel through the `TapMeter`
atomics, applied every 20 ms while a tap runs, when the levels (`IAudioMeterInformation`; the
microphone's from a capture stream run only while asked for) are read too. Above 100 %
(`app_boost`, Windows build 20348 and later) `windows/audio_boost.rs` runs a thread per process
tree under MMCSS: the session is lowered to -60 dB (`QUIET`), its sound is captured with a
process loopback (`ActivateAudioInterfaceAsync`) and played again on the endpoint its playing
sessions are on (refused when they are on more than one) × gain / session volume for the blocks captured (by
their QPC timestamps) from 60 ms after the lowering, as the engine applies a volume 30–40 ms late; earlier blocks heard (by their render queue)
before that point only top the app, still playing itself, up to the gain, those heard after it
play × gain / the volume before the lowering, and the session is lowered only once the copy has played for
50 ms and is not hushed, so the copy is heard when the app goes quiet, and counts as lowered only
when every held session that plays (live state) took `QUIET`; no block plays while it is louder than
`GUARD` times the expected level. A copy block mixed `GONE` (10 ms) or more after the lowering is taken as heard
alone, the app's own sound being out of the mix by then. The copy comes 20–40 ms late, so `delayed_boost` keeps it
behind the setting `audio.boost_above_100` (off: the range ends at 100 %). Every session volume
changed is listed with what it had in `<state>/audio/changed-sessions.json` while the list is
not empty, and given back when its tap ends; a boosted session also gets it back while it plays
nothing, because Windows keeps an idle session's volume (not an expired one's) for the app's next
run. What a crash or a close mid-sound left is given back when the app plays again while Toolcrab
runs (`give_back_app_volumes` starts the audio worker at launch when the list exists). Windows
errors are `TapError::Failed { step, status }`, never `Refused`. A boost
that is refused (a helper process in the tree plays on its own, sessions on several endpoints,
Toolcrab in the tree) or fails (capture or playback) leaves the app at 100 % and is tried again
after 5 s; while an app's sound may still be moving to another device (several endpoints, or not yet
on the device its tap routed it to, for less than 400 ms; a playing stream moves in 30–40 ms) the
boost instead waits, retrying every 50 ms with no problem shown, and never plays its copy where the app no longer plays; meanwhile the
worker sets a `BoostProblem` on the tap's `TapMeter`, which reaches
`AudioApp::boost_problem` above 100 % and unmuted, and the row shows the reason instead of the boost colour. The plain
rules are in `windows/audio_model.rs` and `windows/session_model.rs`. A test build reaches none
of it.

**OS words.** A UI text that names a thing of the OS (the file manager, the settings app, the
terminal, the menu bar, the computer, the modifier glyphs) takes `toolcrab_platform::os_words()`:
a placeholder (`%{os}`, `%{cmd}`, `%{alt}`, `%{shift}` …) where the word keeps its form in every
language, or a per-OS key (`<key>.macos` / `<key>.others`) where its case or article changes.
The English of the registries (settings, features, commands), which `settings.list`, the CLI
and MCP print, takes them the same way through `i18n::english(macos, others)`.
The macOS texts are byte for byte what they were (a test renders them in all 12 languages
against a fixture). `TOOLCRAB_OS_WORDS=linux` (or `windows`, `macos`) renders the texts with
another OS's words; the tests that check English texts and the golden files hold the macOS
words, so on other systems they run with `TOOLCRAB_OS_WORDS=macos` (CI sets it).

**Key names.** In-app key bindings use `toolcrab_ui::primary!("q")`: `cmd-q` on macOS,
`ctrl-q` elsewhere. In the config's hotkeys `cmd` (also `super`, `win`, `meta`) is the
platform key (Command, Super, Windows), and `primary` is `cmd` on macOS and `ctrl` elsewhere;
old configs read as before. A combination another app holds is the typed `HotkeyTaken`
(on macOS only `eventHotKeyExistsErr`; any other refusal is a plain error), and the Settings
row of that hotkey says so while its text is the one that was tried.

**Launch at login.** `[general] launch_at_login` (on by default) is kept in step with the OS's
entry at each GUI start and each change (`crates/toolcrab/src/login_item.rs`, never from a CLI
command and never in a test build: capability `launch_at_login` is absent there). The entry
runs this program with `--background` (by `lasting_program`, so inside an AppImage the
AppImage file, not its temporary mount), which opens no window; a second start with it
exits quietly. A stale path is rewritten; an entry the system switched off is left so while the
setting is on, and removed when it is turned off. Every build (dev or release) shares one
entry, named after the release app (`ENTRY_ID` `org.toolcrab.Toolcrab`, `ENTRY_NAME`
`Toolcrab`), as it shares the config: it starts the build last started with the setting on.
Nothing is written for a program that is not a file now (replaced or moved while running: the
row shows the error, the old entry stays), and the start's reconcile is skipped when the config
failed to load (its defaults would re-register an entry the user switched off). The shared part (`login_item.rs`: the state,
the action table, the file helpers) is plain Rust; the formats are per OS. macOS: a
LaunchAgent `~/Library/LaunchAgents/<ENTRY_ID>.plist` (`ProgramArguments` = the bundle's
executable, `RunAtLoad`, `AssociatedBundleIdentifiers`), never loaded with `launchctl`, so it
takes effect at the next login; macOS's own switch in Login Items cannot be read without
`launchctl`. Linux: an XDG autostart entry `$XDG_CONFIG_HOME/autostart/<ENTRY_ID>.desktop`;
`Hidden=true` or `X-GNOME-Autostart-enabled=false` (a desktop's startup-apps tool) reads as
switched off by the system. Windows: the value `Toolcrab` under `HKCU\...\CurrentVersion\Run`;
Task Manager's switch is read from `...\Explorer\StartupApproved\Run` (an odd first byte is off)
and never written; Toolcrab's own record there is deleted with the `Run` value, so a stale
"off" never shadows a later switch-on. `toolcrab.exe` is a GUI-subsystem program (no console
flash from Explorer or the `Run` value): a CLI run joins its parent's console and fills the std
handles that are missing (`windows::console`), an `mcp` run uses the pipes it was given, and a
GUI start never joins and clears console std handles. `toolcrab-cli.exe` (`crates/toolcrab_cli`)
is the console entry for terminals: it runs `toolcrab.exe` with the same arguments and waits.
MCP clients start `toolcrab.exe mcp` directly over pipes.

**Linux backend** (`src/linux.rs`, `src/linux/`). `session::detect` is a pure function of the
environment (`XDG_SESSION_TYPE`, `WAYLAND_DISPLAY`, `DISPLAY`, `XDG_CURRENT_DESKTOP` →
`Session { protocol, desktop, xwayland }`; Wayland when `WAYLAND_DISPLAY` is set, as GPUI
picks). `session::backend` sends the app's windows through X11 on GNOME on Wayland with
XWayland (`gpui_platform` is built with both `wayland` and `x11`), since GNOME's compositor lets
no client place its windows or keep them on top. The clipboard watch needs an X server
(`x11_reachable`: an X11 session or XWayland) and the island windows on X11
(`overlay_windows_for`: an X11 session, or GNOME on Wayland as above); `linux/wayland.rs` is
only a placeholder, so without them these are absent. What it wraps:

| Area | Module | Linux API |
| --- | --- | --- |
| Tray icon | `tray.rs` | StatusNotifierItem (`ksni`), shown by a StatusNotifierWatcher (KDE, GNOME's AppIndicator extension); no icon frame, so the popover uses `fallback_anchor` |
| Displays, popover panel, island overlay, focused window, keyboard map | `x11.rs`, `screens.rs` | `x11rb`: RandR monitors, `_NET_WORKAREA`, input shaping, each on a short connection (the overlay keeps one on the UI thread) |
| Clipboard and the copy's app | `clipboard.rs`, `selection.rs`, `source.rs` | the X11 CLIPBOARD selection, owner changes through XFIXES, INCR transfers; the owner's `_NET_WM_PID` (under XWayland only an active X window names an app: `Limited`) |
| Global hotkeys | `portal.rs`, `shortcuts.rs` | the GlobalShortcuts portal (the user confirms the keys), on `toolcrab-portal` |
| Paste into the front app | `paste.rs`, `remote_desktop.rs` | the RemoteDesktop portal (one dialog, then a restore token), Ctrl+V in a short session on `toolcrab-paste` |
| Keep awake | `awake.rs` | the portal's Inhibit, else `org.freedesktop.ScreenSaver.Inhibit` |
| Colour pick | `color.rs` | the portal's `Screenshot.PickColor` (version 2 on) |
| Media keys, per-app play / pause | `media.rs` | MPRIS on the session bus (`playerctld` first when it runs) |
| Sound: devices, mutes, balance, per-app volume and meters | `audio.rs`, `audio/` | the PulseAudio native protocol through `pulse-native` (PulseAudio or `pipewire-pulse`); what a tap changed is given back when it ends (`audio/restore.rs`) |
| Machine load, GPU, facts | `monitor.rs`, `gpu.rs`, `machine.rs`, `os_release.rs` | `/proc`, sysfs or `nvidia-smi`, DMI or the device tree, `/etc/os-release` |
| Processes and ports, apps | `processes.rs`, `procfs.rs`, `apps.rs`, `desktop_entry.rs`, `icon_theme.rs` | procfs; an app by its Flatpak sandbox, systemd unit, `GIO_LAUNCHED_DESKTOP_FILE` or executable, its icon from the icon theme |
| Files, terminal, sounds, thumbnails | `files.rs`, `programs.rs`, `sound.rs`, `thumbnail_cache.rs` | `xdg-open`, `org.freedesktop.FileManager1`, `xdg-terminal-exec` or `x-terminal-emulator`, `canberra-gtk-play` / `pw-play` / `paplay`, the shared thumbnail cache |
| Reduce motion, user name, launch at login, startup notification | `motion.rs`, `user.rs`, `login_item.rs`, `startup.rs` | the portal's Settings (else GNOME's or KDE's key), `getpwuid_r`, an XDG autostart entry, the X11 startup-notification message |

Each of these is probed at the first `capabilities()` call (`bus_support`: the bus, the portal's
interfaces, the watcher) and offered only where it answers. Capture hiding, the caret position
and `delayed_boost` are absent on Linux.

**Windows backend** (`src/windows.rs`, `src/windows/`). The tray icon is a notification-area
icon (`Shell_NotifyIconW`) owned by a hidden window on its own thread; the displays come from
the monitors' work areas (`monitors.rs`); the hotkeys run on their own thread (`hotkeys.rs`); a
paste is a synthetic Ctrl+V (`paste.rs`); the clipboard is read and written in its own formats
(`clipboard.rs`, rules in `formats.rs`); keep awake is a power request (`awake.rs`); the island
is GPUI's pop-up window made a layered, never-activated overlay (`overlay.rs`, rules in
`overlay_model.rs`), hidden from capture with `WDA_EXCLUDEFROMCAPTURE` from Windows 10 2004;
the machine load, processes, colour loupe, media sessions, sound and launch at login are
described below. The rules (screen arithmetic, the tray glyph and menu model, key numbers,
clipboard formats, app names, load arithmetic, the process table, the loupe, the settings
pages, the media session names, the sound model, the per-app volume and the overlay) are plain
Rust, so they build and are tested on every OS. Homebrew and opening a terminal are absent on
Windows.

**CI** (`.github/workflows/ci.yml`): a Linux job (ubuntu-24.04: fmt, clippy, tests), a
Windows job (windows-latest: clippy, tests) and a macOS job (macos-latest: clippy, tests) run on
every push to main and every pull request; on Linux and Windows the tests run with
`TOOLCRAB_OS_WORDS=macos`. The Linux job installs the libraries GPUI, cpal (ALSA) and
whisper.cpp (CMake, libclang) build against.

A new OS backend implements, in `src/<os>/` behind `cfg`, the functions whose capability it
turns on (and only those), returns `Unsupported` from the rest, probes its `capabilities()`,
gives its `OsWords` (with `session_critical`), `app_dirs` and its IPC endpoint, converts between its global
coordinates and a display's own, and adds its OS's target dependencies in
`toolcrab_platform/Cargo.toml`. Still open on Linux: a native Wayland backend (clipboard
through the data-control protocols, the island through wlr-layer-shell; `linux/wayland.rs` is
a placeholder) and packaging beyond the desktop entry and icon in `bundle/linux/`, which
`scripts/install-linux-dev.sh` installs for a debug build.

## 8. Dictation, speech and text models

Three crates: `toolcrab_speech` and `toolcrab_llm` are engines with no UI, no settings and no
per-OS code; `toolcrab_dictation` is the feature (`service` without gpui, `ui` with it). The
dictation needs no capability, so it runs on every OS; what it does with the text depends on
`synthetic_paste`, `app_activation`, `caret_position` and `overlay_windows`, and its options
that need one are hidden where it is absent.

**Speech** (`toolcrab_speech`). `capture_cpal` opens the default input device in its default
config and downmixes to mono in the audio callback; a lock-free ring (`rtrb`) carries it to the
writer thread (`recorder`, `toolcrab-dictation-writer`), which resamples to 16 kHz (`resample`,
a box filter down, linear up) and writes `audio.wav` (`wav`: 16 kHz mono 16-bit PCM, data chunk
last, so a file a crash left without its header fixed still reads to its last write) and
reports gaps and silence. `pipeline::transcribe_window` turns a window of that audio into
chunks: the Silero detector (`Vad`) finds the speech, `cut` splits it at pauses and merges short
pieces, the Whisper `Recognizer` decodes each final chunk, `filter` drops what Whisper invents
on silence or noise, and `language` picks each chunk's language among the chosen ones,
borrowing from confident chunks when a detection is weak. Both engines are whisper.cpp
(`whisper.rs`, through `whisper-rs`); the traits in `engine.rs` let the tests use fakes.
`playback` plays a recording back through cpal on a feeder thread. `models` is the catalog
(three Whisper models and the Silero detector, each with its exact size, SHA-256 and a URL
pinned to a repository commit) and `suggest` (the large turbo model on Apple silicon with
enough memory, else the small one where cores and memory allow, else not recommended);
`download` is `toolcrab_fetch::download` for a catalog model. `languages` lists
the offered languages with a quality tier from the Whisper paper.

**Text models** (`toolcrab_llm`). `Engine` loads a GGUF model, streams the answer to a system
instruction and a user text, cancels, and unloads by dropping it (`llama.rs`, over
`llama-cpp-2`); `model` writes the Gemma 4 turn format itself, since llama.cpp's template engine
does not know it; `clean` removes thought channels and template markers from an answer. `fake`
is a scripted engine for other crates' tests.

**Downloads** (`toolcrab_fetch`). `download` writes `<name>.part`, resumes it with `Range`
(restarting when the server ignores it), stops on a cancel flag between reads, reports
progress in 1 MiB steps, and renames the file into place only when its size and SHA-256
match; a damaged `.part` is removed, a broken one kept for the next call. The speech and the
text models both go through it (`toolcrab_speech::download`). `Http::get_text` is a small JSON
request (`Accept: application/vnd.github+json`, `If-None-Match` from a stored ETag, a body cap
of 1 MiB, a 304 and the `x-ratelimit-reset` time returned as data). ureq follows up to 10
redirects, keeps the request's headers across them, and has no cookie jar or compression
here; the requests carry no header beyond `User-Agent: Toolcrab/<version>`, `Accept`, and
`Range` or `If-None-Match`. `trait Http` lets the tests use fakes.

**Build.** whisper.cpp and llama.cpp are built from source with CMake, and bindgen needs
libclang. `vendor/whisper-rs-sys` (`[patch.crates-io]`, changes in `vendor/whisper-rs-sys.patch`)
builds whisper.cpp against the ggml of `llama-cpp-sys-2`, so the program has one ggml, and skips
an encode of input the state has just encoded. On macOS both are built with Metal; on Linux and
Windows they run on the CPU, without OpenMP.

**The feature** (`toolcrab_dictation`). Threads:

- `toolcrab-dictation`, the controller (`service/mod.rs`): owns the dictations, every store
  write, the `Outlet` (pasteboard and the app in front) and playback; takes calls, recorder and
  player events, worker reports and download progress, and publishes a `Snapshot` after each
  change, which the `ui` model receives through a channel and a GPUI task.
- `toolcrab-dictation-worker` (`worker.rs`): decodes one `Job` at a time, while the dictation
  records (each chunk once a pause makes it final) and after the stop, then a draft of the
  unfinished end when asked (`drafts.rs` paces drafts by how long they take and stops them on
  slow hardware). It keeps the engines loaded while jobs come and drops them after 5 minutes
  without one.
- `toolcrab-dictation-rewrite` (`running.rs`): one text action at a time, beside the worker;
  a chain runs its actions in order, each result a version of its own (`Dictation::versions`,
  so Undo steps back one action), and a name the result corrects becomes a replacement. The
  text model stays loaded as `[dictation] text_model_keep` says (`holder.rs`).
- `toolcrab-dictation-calls` (`calls.rs`): runs the changing commands in order off the main
  thread; a command answers at once with a call number and `dictation.status --call` gives the
  answer.

Pure parts, each tested alone: `dictation.rs` (one dictation and every change to it),
`deliver.rs` (nothing, copy, or copy and paste), `review.rs` (`after_stop = review` and
continuing a dictation), `replacements.rs` and `builtin.rs` (the user's pairs and the shipped
`starter.tsv`, the user's winning), `voice.rs` (a known phrase at the end of a final chunk does
its command; phrases in `phrases.tsv`, plus the user's own), `actions.rs` (the built-in
`clean_up`, `as_prompt`, `summarize` and the user's own), `tags.rs` (the built-in `PROMPT` tag),
`retention.rs` (audio removed after `audio_days`, prompt dictations after `prompt_days`, the
text kept), `recovery.rs` (a dictation a quit or crash interrupted goes back to Pending at the
next start) and `filter.rs` (`dictation.list` filters and search). The store (`store.rs`) is one
folder per dictation, `sessions/<id>/dictation.json` (rewritten atomically) beside its
`audio.wav`, plus `state.json`, `tags.json`, `replacements.json`, `voice_phrases.json`,
`voice_commands.json` and `actions.json`; there is no index, the list is a scan of the folders.
While a dictation records the machine is kept awake (where `keep_awake` exists) and the closed
island shows an activity.

The UI: the section (`ui/section.rs`, one view for the popover, the island and the main
window), the quick-strip button `dictation.dictate`, the recording panel (`ui/panel.rs`: at the
bottom centre or by the text caret; the level, the draft, Stop and Cancel; in review the text
to edit with Paste and send, Paste and Copy), the global hotkey, the tray mark while it records,
attention items (the speech model missing, a language heard to add) and the settings page
(languages, models, replacements, text actions, voice commands). Agents never record and never
run text actions: `dictation.toggle`, `dictation.start` and the text-action and review
commands are `user_only`.

## 9. Polling, threads and state

- **Main thread.** GPUI runs on the main thread; every `Feature` method and every
  `Registry::dispatch` runs there. Tray and hotkey callbacks arrive inside AppKit event
  handling on macOS, and on their own threads on Linux (ksni, the portal) and Windows, and are
  forwarded through a channel to a GPUI task.
- **Service threads.** Each feature that does slow work owns a thread: the Homebrew worker
  reads the lists on the first show, on Refresh and every `check_every_hours` of wall-clock
  time, sleep included (the first timed check 30 s after the start), and runs one operation at
  a time; stopping it kills a running read at once and gives a running operation SIGTERM, then
  SIGKILL after 3 s; the clipboard watcher
  checks the pasteboard every 800 ms and asks for the front app each time: a copy that names
  no source gets the strictest app rule of the app in front at this poll and at the one before
  ("never" over "passwords"), and is named after the one in front now; the audio service
  has a controller thread that creates
  and removes taps, next to the platform's HAL watcher thread (HAL listeners only send a
  message; the watcher merges bursts and does all HAL reads); the timer has a waiter thread that
  sleeps until the nearest end (no ticking); the monitor and processes samplers read the system
  on their own threads. On Windows the island's pointer watch polls the cursor and the mouse
  buttons on `toolcrab-pointer` (every 16 ms while the pointer moves or a button is held, every
  100 ms after it rested for a second; no system-wide hook), and its screen watch looks at the
  monitors and the shell's full-screen state every 500 ms on `toolcrab-screens`; both end when
  the island drops its watch.
- **Update worker** (`toolcrab_update::service`, thread `toolcrab-update`). Everything runs
  through `machine::step`; the world comes in only through `toolcrab_fetch::Http` and the
  service's `System` (clock, `update.json`, `<cache>/updates/`, file identity and
  writability, detached start, the wait), both faked in its tests. An `Install::Unmanaged`
  copy (debug, `cargo run`, `target/`, a hand-placed file) sends no request at all. Timed
  checks: the first 30 s after the start, then `machine::due` from the saved last check; a
  failed check is tried again after 1 h, a rate limit (403 / 429 with a future reset) at its
  reset, at most 24 h away; the wait is at most 60 s at a time, since it stands still while
  the computer sleeps. The list is `GET <api>/repos/toolcrab/toolcrab/releases?per_page=10`
  with the saved ETag (sent only when the running version is the one that saved it); a 304
  keeps the cached release. A download first fetches `SHA256SUMS` and passes it through
  `trusted_sums` (the place for a signature check; none yet), then `toolcrab_fetch::download`
  with the hash listed and the size from the release list. Windows: the installer waits in
  `<cache>/updates/`; Restart records `pending` in `update.json` first, then starts the
  installer detached (`/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /RELAUNCH=1 /LOG=…`) and
  the caller quits; the installer's Restart Manager closes what is left, and its
  `RelaunchAsked` `[Run]` entry starts the new version. AppImage: the file downloads as
  `.<asset>.part` beside the AppImage (same file system), gets the old file's mode and is
  renamed over it, unless the AppImage's identity (device, inode, size) changed since the
  start; then the state is Ready, and Restart records `pending` and starts the AppImage
  detached with `--after-update` (`AFTER_UPDATE_ARG`) for the caller to quit. A folder that
  cannot be written, a release without this system's file or `SHA256SUMS`, the `.deb` and
  the macOS app only offer the release page. At the next start, when the running version is the
  `pending` one or newer, the state is Updated and `<cache>/updates/` is emptied; otherwise
  InstallFailed. Files of another version in `<cache>/updates/` are removed
  at the start and when a download starts. The `Status` snapshot carries no text from the
  network (`Failure` is an enum) and is published through an `OnChange` callback.
- **Leases: read only while visible.** The monitor and processes samplers run only while
  someone holds a lease (6 s). Every drawn view, and every command, renews it, so the sampler
  sleeps when nothing shows its numbers; both run on `toolcrab_core::lease` (`Lease`,
  `SamplerThread`). The audio level meters work the same way with a 600 ms
  lease: the mixer renews it about 12 times a second while it is drawn and stops when it has not
  been drawn for 250 ms, so meter taps go away within a second after the mixer is hidden. The
  80 ms timers of the mixer (33 ms while a level indicator moves) and the media controls end
  when their view has not been drawn for 250 ms, and the next draw starts them again; other redraw timers (the timer's second,
  Homebrew's running operation, a process stop) are set from a draw and so end with it too.
- **The main window polls only while in use.** In use means the window is open and
  presented (`Window::is_visible`, from `NSWindow.occlusionState`: not minimised, not hidden
  with the app, not fully covered, not on another Space); being the key window does not
  matter. Otherwise Tools mode draws a "Paused" notice instead of Home or the tool, so their
  views are not drawn and every lease above runs out (within 6 s for the samplers, under a
  second for the meters); the window redraws on each visibility change
  (`observe_window_visibility`), so everything is read again at once when it shows again.
  Settings mode has nothing that polls and is always drawn. Closing the window drops its views; the session keeps only
  the last mode, tool, settings page and bounds.
- **From services to views.** A feature crate's `ui` model is a GPUI entity around the
  service's handle. The service signals changes through a channel; a GPUI task receives them
  and refreshes the model, which redraws the views.
- **Real-time audio.** A tap's IO block runs on the audio server's real-time thread. It reads
  the gain and the balance and writes levels through atomics only, and never allocates or
  locks. It maps the tap's frames onto the device's layout frame by frame, with one limiter
  factor for all output buffers (`Mixdown`, pure and tested without hardware). While a narrow mixer is drawn (its spectrum meters), it also copies the mono mix of
  each buffer into a fixed ring of atomics in `TapMeter`; the mixer asks again with each level
  read (600 ms lease), and the FFT (`toolcrab_audio::service::spectrum`) runs on the UI
  thread. Otherwise the IO block only checks that lease.

## 10. Configuration and data

On macOS everything lives under `~/Library/Application Support/toolcrab/`
(`toolcrab_platform::app_dirs()`: the config folder holds `config.toml`, the runtime folder the
socket, the data folder the rest; on macOS they are one):

| Path | What |
| --- | --- |
| `config.toml` | All settings; loaded once at start, saved on each change |
| `toolcrab.sock` | The IPC socket while the app runs |
| `clipboard/history.json`, `clipboard/images/`, `clipboard/rich/` | Clipboard history, images as PNG, formatting of text copies (RTF / HTML) |
| `audio/volumes.json` | Remembered app volumes and balances by app (`AppId`) (apps at 100 %, not muted and centred are left out) |
| `color/history.json` | Picked colours |
| `timer/timers.json` | Timers, written after every change |
| `dictation/` | One folder per dictation (its record and, for `audio_days`, its audio) and the remembered language, tags, replacements, voice phrases and commands, text actions (section 8) |
| `models/` | The speech models (`toolcrab_speech::models`), downloaded by `dictation.model_download`; kept out of backups |
| `update.json` (state folder) | The update's last check, ETag, the cached release on offer, the skipped and snoozed versions, the pending install (`toolcrab_update::service::Saved`) |
| `updates/` (cache folder) | The downloaded Windows installer and its `install.log` |
| `models/text/` | The text models (`toolcrab_dictation::service::text_model`), downloaded by `dictation.text_model_download` |

On Linux and Windows the same files are spread over the config, data and state folders of the
table under **Portability** (section 7).

The folders and everything in them are the owner's only: `toolcrab_core::write_atomically`
and `keep_copy` make files 0600 and folders 0700 (`toolcrab_platform::owner_only`; on Windows
they are created plainly, private by the user profile's inherited ACL), and at
start `settings::init` takes the group's and others' bits off each folder and every entry
inside (`make_owner_only`; links are never followed). The files are not encrypted. At every start the clipboard service makes
`clipboard/` if missing and asks `toolcrab_platform::exclude_from_backup` to set
`NSURLIsExcludedFromBackupKey` on it (the flag lives in the folder's metadata, so a remade
folder loses it); the dictation does the same for `models/` when it starts. A failure is one
line on stderr and the service runs anyway, and an OS without the flag (Linux, Windows:
`BackupExclusionError::Unsupported`) logs nothing. Everything else is backed up.

An entry the clipboard holds for an undo (one slot for "never save" and a held password, a
separate one for an agent's deletes) is already gone from `history.json`; its files stay until
the undo ends, the service stops, or, after a crash, the next start deletes the files no saved
entry owns.

The four JSON files above and `update.json` are read and written through `toolcrab_core::VersionedFile`: a
missing file is empty; a broken one or one of another version is moved to `<name>.broken`
(`.broken.1`, … when taken, never replaced) and the feature starts empty, with an error naming
both paths.

A config file that fails to load is first copied to `config.toml.broken` (then `.broken.1`,
`.2`, …; an existing copy is never replaced, the same content is kept once) and the app uses
the defaults, which the next save writes over it; when no copy can be made, nothing is saved.
A broken feature section falls back to that section's defaults with a one-line message on
stderr; `[clipboard]` falls back key by key instead (`Settings::section_by_key`), so one bad
key does not drop the app rules. The binary reads every section through
`settings::section` / `settings::section_by_key`, which log a broken section once and again
only when its problem changes (or after it was read fine), not at every draw.

## 11. Testing

- **Pure logic in small functions.** Most decisions are free functions without I/O, tested
  directly: `quick::decide`, the island state machine and spring, the mixer order, the monitor
  card layout, colour parsing, the password classifier, the CLI parser, the MCP protocol handling.
  Tests cover edges and boundaries, not only the usual case.
- **Fakes for the OS.** Services reach the OS through traits, so tests use fakes:
  `FakeSource` (audio, monitor, processes), `FakePasteboard`, `FakeSpawner`, `FakeClock`,
  `FakePicker`, `FakeStopper`, `FakeRunner` (Homebrew: every upgrade and update is tested
  only against it); the MCP server takes a `Backend` (`FakeBackend` in tests); the
  HAL watcher's listener bookkeeping is tested against `FakeHal`; agent detection, the
  agent CLI runs and the config file edits against `FakeSystem` (in-memory files; the atomic
  write, permissions, links and backup also in a temporary folder); the dictation against fake
  speech engines, `FakeOutlet` and `toolcrab_llm::fake` (scripted answers, failures and
  delays without a model). `toolcrab_core::testing`
  (feature `test-support`) offers a temporary directory guard to all crates.
  `toolcrab_core::lease::Lease::with_clock` takes a fake clock, so the lease's end is tested
  to the nanosecond without waiting; each versioned store pins its JSON file byte for byte.
- **Golden outputs.** `settings.list` (defaults), `toolcrab.capabilities` and the `--full`
  MCP tool list are pinned byte for byte in `crates/toolcrab/src/snapshots/` (one JSON item
  without whitespace per line; `TOOLCRAB_BLESS=1 cargo test` rewrites them after a meant change), the agent log row
  and notice of every logged command and each refusal text in the tests themselves.
- **Ignored tests for the real system.** A few `#[ignore]` tests read this machine (devices,
  machine numbers, processes, ports, Homebrew's read-only lists), write the real
  pasteboard, or download and run the real models (`toolcrab_speech` downloads,
  `crates/toolcrab_llm/tests/real_models.rs`), for a manual comparison.
  Run them with `cargo test --workspace -- --ignored`.

## 12. Localisation

- **Where.** `toolcrab_ui::i18n`, since every crate with a view depends on `toolcrab_ui`.
  One `rust_i18n::i18n!` there compiles `crates/toolcrab_ui/locales/<code>.yml` in (a
  `build.rs` rebuilds on a change); one directory, because `rust-i18n`'s own `t!` looks the
  text up in the calling crate and would need a copy of every file per crate. The app's
  `t!("area.screen.name", name = value)` and `tn!(key, count, …)` macros look up in that one
  backend from any crate. A key kept as data is written `key!("…")` and looked up when drawn:
  `Section::title_key`, `QuickItem::title_key`, monitor card titles. `Feature::name` and
  `description` stay English (the commands print them); the Modules page looks up
  `features.<id>.name` / `.description`, and each page's `label_key` (`settings.pages.<id>`) its name. Setting
  specs stay English too (`settings.list`); the Settings window takes a setting's row title
  from `settings.specs.<name>.label` (`toolcrab_ui::settings_page::setting_label`, also `_description`
  and `_restart` where it shows those), and a test keeps each such English text equal to the
  registry's. `Widget::title` (the `widgets.list` JSON) and the agent log's command lines stay
  English beside UI functions (`Widget::label`, `agent_log::recent_labels`). `rust-i18n` also holds the current locale, which gpui-component's
  own texts follow, so one `set_locale` switches both.
- **Toolkit texts.** gpui-component ships only en, ru, pt-BR and zh-*. `i18n::init` (called
  once in `main`, guarded by a `Once`; the toolkit panics on a second extension) does what
  `rust_i18n::extend!(gpui_component)` does: the toolkit looks a text up in our backend
  first, under `gpui_component.<its key>`. The locale files carry the ten keys our windows can
  show (`i18n::TOOLKIT_KEYS`: a text field's Cut / Copy / Paste / Select All, the number
  field's Increment / Decrement for VoiceOver, the Settings search placeholder, its two
  no-result texts and Reset All); the menu words equal the file's `menus.edit` ones. Tests
  check that each is a real toolkit key, that every language has it and that the toolkit
  reads ours for every locale code (also `es-419`, `fr-CA`, …), falling back to our English.
- **Bundle.** `bundle/lproj/<lproj>.lproj/InfoPlist.strings` (`i18n::Language::lproj`: `es`
  for Spain, `fr` for France) holds the usage descriptions of `bundle/Info.plist` per
  language; `scripts/bundle.sh` copies them into `Contents/Resources` and lints them, and
  `CFBundleDevelopmentRegion` is `en`. A test in `language.rs` checks that every language has
  its folder with every `NS…UsageDescription`.
- **Files.** `en.yml` is the source and the fallback. Keys are `area.screen.name`, texts are
  whole sentences with named placeholders (`%{label}`). A plural key has one form per CLDR
  category (`one`, `few`, `many`, `other`, …) and gets `%{count}`; `tn!` picks the form by
  `icu_plurals` for the first locale of the fallback chain that has the key, so an English
  fallback uses the English rule.
- **Languages.** `i18n::LANGUAGES` lists the twelve Toolcrab knows (`en`, `uk`, `ru`, `de`,
  `es-419`, `es-ES`, `fr-CA`, `fr-FR`, `it`, `ja`, `pt-BR`, `tr`) with their native names;
  `available()` keeps those with a file (all twelve have one; a test checks it). `[general] language` (`crates/toolcrab/src/language.rs`)
  is `"system"` or one of those codes; its enum words, and the select on the General page,
  list only languages with a file. `i18n::resolve` maps the choice and the OS languages
  (`toolcrab_platform::preferred_languages`, in order) to a locale: the first OS language
  Toolcrab has, Spanish of Spain and plain `es` as `es-ES`, other Spanish as `es-419`,
  `fr-CA` alone, other French as `fr-FR`, every Portuguese as `pt-BR`; else English. A change
  sets the locale, sets the menu bar again (`cx.set_menus`), gives the tray menu new titles
  (`Tray::retitle`, same items) and redraws every window; views look texts up when drawn (an
  input sets its placeholder again when it differs). There is no custom Dock menu. The items
  macOS adds itself (the Dock's menu, Services, dictation, Enter Full Screen) and the usage
  descriptions follow the macOS language list among the app's lproj folders, not this
  setting; Toolcrab does not override `AppleLanguages`.
- **Tooltips.** Every tooltip text goes through `toolcrab_ui::tooltip::text`, which breaks a
  long one into lines of at most 300 pt (the popover is 332 pt wide; the tooltip has a 12 pt
  margin) at spaces and between Chinese / Japanese characters, from estimated glyph widths:
  gpui-component's tooltip has no width limit and its `Button::tooltip` takes only a string.
  A short trailing key hint such as `(⌘P)` stays with the word before it; a word wider than
  a line (a path) breaks after `/`, `\`, `-`, `_` or `.`, else at the limit. After every theme
  change `tooltip::apply_theme` sets the toolkit's tooltip surface (`tokens.popover`, which
  menus do not use) to the window background lifted by 0.18 lightness in a dark theme and
  shaded by 0.035 in a light one; the tooltip keeps the theme's border, shadow and text colour.
- **Formats.** Each kind shown in the UI has one function in `toolcrab_ui::i18n`: `bytes`,
  `percent` / `percent_fine`, `ratio`, `clock`, `minutes`, `ago` (relative), `age`
  (compact), `count`, `pixels`; each fills a `format.*` key, so units and number formatting
  have one place.
- **Not translated:** commands and their descriptions, setting specs, JSON keys and answers,
  CLI tables, config keys, logs, and errors returned to the CLI or MCP. Where the UI shows the
  same fact, the code keeps a structured value and the UI maps it to its own key: the timer's
  `DurationError`, the colour picker's `ParseError`, Homebrew's `Refusal` and `CheckError`,
  the audio `Denial` and tap errors,
  the processes stop `Reason` (each `Display` is the unchanged command text); a text shared
  with a command has an English function for it and a UI one (`remaining_text` /
  `remaining_label`).
- **Checks** (`toolcrab_ui::i18n` tests): every locale file is a known language and passes
  `check` against English (no missing or unknown key, every placeholder of the English text,
  every plural form CLDR wants for that language, no form it does not use); every literal key
  of a `t!` / `tn!` / `key!` / `Label::key` / `Label::plural` call in the non-test code of
  `crates/` is in `en.yml`, and every key there is used (the `features.*` keys, made from an
  id, are checked against `Feature::name` / `description` by a test in the app). Tests never
  change the global locale: they assert through English or pass a locale to `text_in` /
  `plural_in`.
- **Converted:** every crate's UI, the notices (also the agent notice), the menus and the
  window titles. Still English: the details of an error a feature returns when it fails to
  start (shown under a translated title).

## 13. How to add a feature

Say the feature is "snippets" (saved texts to paste).

1. Make the crate `crates/toolcrab_snippets` (the workspace takes every `crates/*`) and add
   `toolcrab_snippets = { path = "crates/toolcrab_snippets" }` to the root `Cargo.toml`'s
   `[workspace.dependencies]` and `toolcrab_snippets.workspace = true` to
   `crates/toolcrab/Cargo.toml`. It may depend on `toolcrab_core`, `toolcrab_ui` and
   `toolcrab_platform`, never on another feature crate or the binary.
2. In `src/lib.rs`: `pub const ID: &str = "snippets";`, the `Feature` (id, English name and
   description, `start` / `stop`, `commands` with their `effect` and `Rules`, `handle`), the
   settings struct and `pub fn settings() -> Vec<SettingSpec>` (each with its page
   `"Snippets"`), and the service on its own thread if it does slow work.
3. In `src/ui/contract.rs`: a `SnippetsUi(pub Entity<SnippetsModel>)` global, a
   `SnippetsFeatureUi { handle }` implementing `FeatureUi` with what the feature shows
   (`install`, `section` + `first_height` + `build_section`, `quick_items` with free ranks
   and their `actions`, `widgets`, `attention`, `settings` returning `crate::settings()`,
   `settings_page` with its rows and a free rank, `live` for each key), and
   `impl HasUi for SnippetsFeature`. Rows with per-item controls follow **Row controls**
   (section 6).
4. In `crates/toolcrab/src/features.rs`, `all_features`: one line,
   `app.add(toolcrab_snippets::SnippetsFeature::default());` (its place is its place in the
   Modules page, the tab order and the command list).
5. UI texts: `features.snippets.name` / `.description`, the section and quick item titles,
   `settings.pages.snippets` and the `settings.specs.snippets.*` labels, in all 12 files of
   `crates/toolcrab_ui/locales/` (`i18n::check` and the scan tests say what is missing).
6. Bless the golden files that list it, after reading the diff: `TOOLCRAB_BLESS=1 cargo test`
   rewrites `crates/toolcrab/src/snapshots/` (`ui_features.jsonl`, `ui_sections.jsonl`,
   `ui_quick.jsonl`, `ui_widgets.jsonl`, `ui_pages.jsonl`, `ui_settings_pages.jsonl`, and
   `settings_list.jsonl`, `capabilities_commands.jsonl`, `mcp_tools.jsonl` for its settings
   and commands).

The tests then check the rest: a registered feature without a `FeatureUi` fails unless it is in
`features::HEADLESS`; a registry setting without a row on a declared page fails unless it is in
`NO_SETTINGS_CONTROL`; a quick item without commands, a logged command without `LogArgs`, or a
setting without a live apply fail too. Nothing else in the binary names the feature.

## 14. Conventions

- Commit messages follow Conventional Commits (`feat(scope): …`, `fix(scope): …`).
- The code is kept free of clippy warnings (`cargo clippy --workspace --all-targets -- -D
  warnings`); the few `#[allow(clippy::…)]` are local to one item.
- Every Rust file starts with a `//!` header that says what the module is for. Public items
  have doc comments on their contract (units, defaults, which thread). Inline comments are rare
  and explain why, not what.
- Plain, short English in comments, docs and UI text.
