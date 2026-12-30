# CLI and MCP

Most actions of the app are commands; agents get the ones you allow. The CLI (`toolcrab <feature> <command> …`) and the MCP
server (`toolcrab mcp`) send the same requests to the running app over its socket (a named
pipe on Windows).

## CLI

`toolcrab --help` lists the commands while the app runs. The binary is `toolcrab` inside the
bundle on macOS (`target/debug/Toolcrab.app/Contents/MacOS/toolcrab` for a dev build) and
`toolcrab-cli` in a Windows terminal.

These run without the app:

- `toolcrab --version` (or `-V`) prints the version.
- `toolcrab doctor` prints what this system offers, without personal data, for a bug report,
  and the path of the log file ([configuration.md](configuration.md#log)).
- `toolcrab report` prints the details of the newest error report (or this system's details),
  with the last lines of the log, and opens an empty GitHub issue form to paste them into;
  nothing is in the link. `--print` prints the details and the form's link without opening it.
- `toolcrab disconnect-agents` takes this copy of Toolcrab out of every agent on this computer,
  Claude Code's status line and hooks too (your own status line comes back). Unlike Disconnect in
  Settings → Agents, it leaves what another copy of Toolcrab in another folder registered, as long
  as that copy's program is still there (an entry whose program is gone is removed), and it keeps
  the access you gave each agent. It prints one line per agent and exits 1 when one failed, with
  the reason on stderr. It also looks into the config files of an agent whose program is missing, and
  exits 1 when you must delete an entry there by hand.
- `toolcrab uninstall [--integrations-only] [--dry-run] [--yes]` removes this copy of Toolcrab from
  this computer: from the agents, from the system and last the program itself. See
  [Removing Toolcrab](#removing-toolcrab).

`doctor` and the app's commands take `--json` for the raw result.

| Exit code | Meaning |
| --- | --- |
| 0 | ok |
| 1 | command error |
| 2 | usage error |
| 3 | the app is not running |

### Examples

```sh
# Clipboard
toolcrab clipboard list --limit 5                  # the five newest entries
toolcrab clipboard app-rule com.apple.Notes never  # stop saving what is copied in Notes
toolcrab clipboard get <id> --reveal               # show a likely password (masked in list and get)

# Launcher
toolcrab launcher list                             # the installed apps, the most used first (never Toolcrab's actions)
toolcrab launcher list saf --limit 5               # the five best matches for "saf", each with its id
toolcrab launcher open com.apple.Safari            # open an app by its id (on macOS a running one comes to the front)

# Audio, timer, keep awake, dictation, read aloud, text, processes, Homebrew
toolcrab audio set Music 50                        # play Music at half its volume
toolcrab audio device-balance -20                  # move the output device's balance a little left
toolcrab audio equalizer Music bass_boost          # more bass for Music (`flat` turns it off)
toolcrab audio equalizer Music --bands 4,3,2,0,0,0,0,1,2,3  # Music's own curve, dB from 31 Hz up
toolcrab audio equalizer Music --points 100:3:1.0,2500:-4:2.0  # up to 10 points, each hz:db[:q[:kind]]; kind is peak, low_shelf or high_shelf
toolcrab audio equalizer Music default             # Music follows the master equalizer again
toolcrab settings set audio.master_equalizer_on true  # let the master equalizer play (off by default)
toolcrab audio master-equalizer rock               # every app without its own equalizer plays Rock
toolcrab audio preset-save Night --app Music       # save what Music plays as your own preset "Night"
toolcrab audio equalizer Spotify --saved Night     # Spotify plays your preset "Night"
toolcrab audio presets                             # your own presets, their kind and who uses them
toolcrab timer start 10m Tea                       # a ten-minute timer named "Tea"
toolcrab timer pin 1                               # keep timer 1 in the list once it is done
toolcrab awake on                                  # keep the computer awake
toolcrab dictation toggle                          # start or stop a dictation
toolcrab dictation list --query invoice            # the dictations that mention "invoice"
toolcrab read_aloud read-clipboard                 # read the clipboard's text aloud
toolcrab read_aloud stop                           # stop the reading
toolcrab read_aloud pause                          # pause the reading; toolcrab read_aloud resume goes on
toolcrab text status                               # the text models' files and which one is chosen
toolcrab text model-download                       # download the chosen text model (or name one)
toolcrab text model-cancel                         # stop that download; the next one resumes it
toolcrab text model-delete gemma-4-e2b             # delete a text model's downloaded file
toolcrab processes ports 3000                      # what listens on ports matching 3000
toolcrab homebrew outdated                         # outdated packages (checks first if needed)
toolcrab homebrew refresh                          # read the Homebrew lists again, then list them

# Settings
toolcrab settings list clipboard                   # type, default, value, access
toolcrab settings get island.open_delay_ms
toolcrab settings set island.open_delay_ms 1200    # applies at once
toolcrab settings reset island.open_delay_ms       # back to the default
toolcrab capabilities                              # modules, every command and what it changes, every setting

# Windows and panels
toolcrab island open clipboard                     # open the island on a tab, as its hotkey does
toolcrab island close                              # like Esc
toolcrab island status                             # closed, peek or open; the tab shown; its tabs
toolcrab popover open timer                        # the menu-bar panel on the timer tab
toolcrab popover close
toolcrab launcher_window open                      # the launcher in the centre of the screen, as its hotkey does
toolcrab launcher_window close
toolcrab window open homebrew                      # the main window on a tool (or `home`)
toolcrab window open --page island                 # the main window on a settings page
toolcrab window close                              # Toolcrab keeps running

# Widgets
toolcrab widgets list island                       # position, width, shown or why not
toolcrab widgets add home media                    # at the end, at half width
toolcrab widgets remove island timer
toolcrab widgets move home gpu 1                   # the GPU card first on Home
toolcrab widgets wide island media on              # full width (off: half)

# Attention, agents, events
toolcrab attention list                            # id, count, text
toolcrab agents log                                # what agents changed, and what was refused
toolcrab agents permit codex allowed --clipboard-reads   # or denied, forget
toolcrab events list --since 12                    # what happened after event 12

# Toolcrab's own update
toolcrab update status                             # state, offered version, download progress, last error
toolcrab update check                              # look for a new version now
toolcrab update install                            # download it (or skip, later, cancel)
toolcrab update restart                            # quit and start the downloaded version
                                                   # (macOS: swaps the app bundle in place)

# Quit and remove
toolcrab app quit                                  # quit the app; agents cannot do this over MCP
toolcrab uninstall --dry-run                       # what removing Toolcrab would do; changes nothing
```

In the answer of `update status`, `stranded` is `true` while an installed macOS app is not in its
place but beside it under a hidden name (`.toolcrab-old-Toolcrab`; `.toolcrab-update-old` from
releases up to 0.5.0), as after an update or a move to Applications that could neither put the new
app in place nor put the installed one back. It looks at the app this copy runs from and at
`Toolcrab.app` in `/Applications` and `~/Applications`. It is read from the disk at each call, so it
stays `true` when a later check clears `error` or sets another one, and turns `false` once the app is
back in its place. Elsewhere it is always `false`.

### Removing Toolcrab

`toolcrab uninstall` works without the app and asks before it changes anything. The question names
what goes, the downloaded models and updates too, and says that your settings, history and
recordings stay. It does this, in this order:

1. It takes this copy of Toolcrab out of every agent: Claude Code's status line and hooks (your own
   status line comes back; when it cannot be read, Toolcrab's is removed all the same and the
   command says where to set yours again) and the MCP server entries. For Claude Code it looks at
   the user scope and at the local scope of the home folder.
2. It deletes the backups (`*.toolcrab-backup`) and unfinished copies (`*.toolcrab-tmp`) that
   Toolcrab left beside the agents' config files. A backup stays while its file still has Toolcrab
   in it.
3. It quits the app and ends its helper processes. If the app cannot be quit, the steps below are
   not done; only the folders of step 9 are still named.
4. Linux and Windows: it gives other apps the volumes and output devices back that Toolcrab changed.
   An app that is closed is named and keeps them until you set them yourself.
5. It removes Toolcrab's entries in the system: the start at login, on macOS and Linux the
   background job that notices when Toolcrab is deleted (see below), and on Linux the entry in the
   apps menu with its icon. An entry that starts another program stays and is named.
6. macOS: it resets Toolcrab's permissions in Privacy & Security, so a new install asks for them
   again. When it finds another copy of the app, which has the same permissions, they stay and that
   copy is named.
7. macOS app and AppImage: it removes what updates left beside the app. An old app goes to the
   Trash, prepared update files are deleted. An app that may be the only copy stays and is named.
8. It deletes the models and updates that Toolcrab downloaded; a new install can download them again.
   A folder that is a link to another place stays and is named: delete what it leads to yourself.
9. It prints a line with the path for each of Toolcrab's own folders that stays, because your
   settings, history or recordings can be in it. Delete such a folder by hand if you do not need it.
   See [Where the files are](configuration.md#where-the-files-are).
10. It removes the program: the macOS app goes to the Trash, an AppImage is deleted. A `.deb` stays:
    run `sudo apt remove toolcrab`. A development build or a copy put there by hand stays too. On
    Windows, remove an installed Toolcrab with its own uninstaller, which runs
    `toolcrab uninstall --yes` first and then removes the program. When a step of the command fails,
    the uninstaller says what is left to do by hand and goes on. A silent uninstall writes that only
    to its log, when it was started with `/LOG`.

| Option | What it does |
| --- | --- |
| `--integrations-only` | only steps 1 and 2; the app runs on |
| `--dry-run` | prints one line per item, changes nothing and does not ask; it wins over `--yes` |
| `--yes` | does not ask; needed when there is no terminal to ask in |

What another copy of Toolcrab in another folder added stays, so run the command from each copy you
remove. The downloads are shared: a copy that stays has to download its models again. Run it as the
person who uses Toolcrab: with `sudo` it is refused on macOS and Linux, with exit code 2, and
changes nothing.

It prints a line for each item as its step ends, and at the end repeats on stderr the lines that
need you. The exit code is 1 when a step failed or something is left that you have to remove by
hand, such as the entry of an agent whose program was not found (Hermes Agent, or a Codex entry that
names no program). After a failed step, such as downloaded models that could not be deleted, the
program itself stays, so that you can run the command again. Answering no also gives 1.

`--dry-run` runs no agent's program. "Would be checked" means that only the removal itself can tell
what is there; "would not be removed" means that you will have to delete that entry by hand.

**Deleting Toolcrab without the command.** On macOS and Linux Toolcrab notices when it was deleted
another way: moved to the Trash, `apt remove`, a deleted AppImage. A window then asks whether to
remove its MCP server entries in the agents, Claude Code's status line and hooks, the start at login,
and the downloaded models and updates. "Remove them" removes these and nothing else: your settings,
history and recordings stay. "Keep everything" changes nothing and ends the question. Without an
answer it comes back at the next login. The window does not come while another Toolcrab AppImage is in
the folder of the deleted one. Toolcrab sets this up when it starts, and only while there
is something to clean up; downloaded models or updates alone are enough. It is not there:

- on macOS for a copy without the developer's signature, such as one you built yourself, and on
  Linux for a program that is neither the installed `.deb` nor an AppImage;
- on Linux without a systemd user session: use `toolcrab uninstall` there;
- for a user of the computer who never started Toolcrab.

### Equalizer commands

`audio equalizer`, `audio master-equalizer` and the preset commands work on macOS 14.4 and later and on Windows from
build 20348. Elsewhere, as on Linux, they answer that the command is not available.

- `--points` takes up to 10 points: 20 to 20000 Hz, -12 to 12 dB in steps of 0.5, and `q`, the
  width, from 0.3 to 6 (higher is narrower; a shelf goes up to 0.71). `--bands` and `--points`
  cannot go together.
- `audio master-equalizer` is refused while the setting `audio.master_equalizer_on` is off.
- Your own presets have names, and the commands take a name in any case:
  - `audio preset-save <name>` takes exactly one source: `--app <app>` (the curve the app's row
    shows in the mixer), `--master` (what the master plays), `--bands` or `--points`. The curve of
    an app or the master must not be flat, and it plays the new preset afterwards. For an app that
    the master leaves out (`master_left_out`), the row shows the master's curve as a starting
    point, so that curve is saved. An empty `--points` saves a flat preset.
    A name that is taken is refused, unless you add `--replace`: then every app that uses the
    preset plays the new curve at once. An answer means that the preset is stored. If the app or
    the master does not play it, the answer has `not_playing`: `why`, and `in_use`, which is `true`
    when it still chose the preset and plays it once it can.
  - `audio preset-rename <preset> <name>` changes only the name.
  - `audio preset-delete <preset>` deletes it. The apps and the master that use it keep its sound
    as their own curve or points, which replaces the ones they had. Agents need `run_action` for
    it.
  - Saving, renaming and deleting answer `"written": false` when the change could not be saved to
    disk: a restart of Toolcrab may undo it. Otherwise the field is absent.
  - `--saved <name>` on `audio equalizer` and `audio master-equalizer` plays a preset. It cannot
    go together with a preset id, `--bands` or `--points`.
  - You can save up to 12 presets. A name has 1 to 24 characters and cannot be the name of a
    built-in choice, such as `rock` or `custom`.
- `audio list --json` gives for each app:
  - `equalizer`: the app's own choice, `default` while it follows the master, or `saved` for one
    of your own presets.
  - `equalizer_saved`: the name of that preset, else `null`.
  - `equalizer_bands` and `equalizer_points`: what it plays. For an app that follows the master
    they are the master's, or flat while the master does not reach the app.
  - `equalizer_points_left_out`: points that are too high for the sample rate of the app's output,
    so they are not played.
  - `master_left_out`: `true` when the app follows the master, but the master leaves its sound as
    it is, because the app does not play on the default output device or there is no output device.
  - `reason`: why the app cannot be controlled, or why a part of its setting is not heard.
- `audio status --json` shows the master as saved (`master_equalizer`, `master_equalizer_bands`,
  `master_equalizer_points`, and `master_equalizer_saved`, the name of your own preset if it
  plays one), and whether it plays (`master_equalizer_on`). All five are `null` where there is no
  equalizer.

### Settings from the CLI

- `settings set` takes the value as text: `true` / `false`, a whole number, a word, or a list
  as comma-separated words (`settings set monitor.cards gpu,cpu,memory`). An agent may also
  send JSON (`true`, `800`, `["gpu", "cpu"]`).
- `launcher.folders` takes one absolute path, commas and spaces included, or several as a JSON
  list (`settings set launcher.folders '["/Users/me/Documents", "/Volumes/Work"]'`). It replaces
  the whole list.
- A key without a section is named alone (`theme`). Features are `features.<id>`.
- A change goes through the same code as the Settings window: it shows at once and is saved.
  The result says when a setting needs a restart (the hotkeys).
- Tables such as `[clipboard.apps]` have their own commands (`clipboard app-rule`).
- The widget commands store `[island] widgets` / `wide_widgets` or `[window] home_widgets` /
  `home_wide_widgets`. They refuse what the panel's buttons refuse: a widget twice, a position
  past the end, a change that pushes a widget out of the island's two rows.
- Quick-strip buttons have their own commands (`audio mute-all`, `audio mic-mute`, `awake`,
  `color pick`, `media play-pause`, …) or a setting (`clipboard.privacy`). Which buttons a
  strip shows is `popover.quick` / `island.quick`.

## MCP server

`toolcrab mcp` is an MCP server over stdin / stdout. Its server name is `toolcrab`. It never
starts the app.

### Connecting an agent

The Agents tab (menu-bar panel, island, main window) lists every supported agent with one
Connect each, the installed ones first; an agent not found on this computer keeps its Connect
disabled and says so. Once one is connected, the others wait under "Show more". A connected
agent gets a card with its status (Update when it is registered with another command), whether it
may read the clipboard history and its last three calls from the agent log. An orange dot on the
tab's icon means an agent is installed and nothing is connected yet. Toolcrab works in the Codex CLI and
the Codex IDE extension, which share `~/.codex/config.toml`; the ChatGPT app's chat does not
load local MCP servers (with the ChatGPT desktop app installed, Codex's row says so). A
question waiting for your answer is answered in Settings → Agents.

### Claude Code usage and sessions

Claude Code's card can show its 5-hour and weekly usage (percent used, when each resets;
yellow from 75 %, red from 90 %) and the sessions running now: project folder, model, context
fill and running subagents, the same in the menu-bar panel, the island and the main window.
The usage comes from Claude Code itself (only for Pro, Max and Ultra subscribers, after the
session's first reply); Toolcrab never reads Claude Code's credentials or calls Anthropic.

In the same step, Connect for Claude Code adds a status line and four hooks to Claude Code's user
settings, `~/.claude/settings.json` (or `$CLAUDE_CONFIG_DIR/settings.json`); its "Show what
will change" shows them too. A Claude Code connected without them gets them the first time the
Agents tab is shown. Remove turns this off for good (`[agent_hub] claude_usage = false` in the
config): Toolcrab never adds them by itself again, and the card offers "Show usage and
sessions" to turn it back on. What is added:

```json
{
  "statusLine": {
    "type": "command",
    "command": "[ ! -x /Applications/Toolcrab.app/Contents/MacOS/toolcrab ] || exec /Applications/Toolcrab.app/Contents/MacOS/toolcrab claude-status-line"
  },
  "hooks": {
    "SessionStart": [{ "hooks": [{ "type": "command", "command": "[ ! -x /Applications/Toolcrab.app/Contents/MacOS/toolcrab ] || exec /Applications/Toolcrab.app/Contents/MacOS/toolcrab claude-hook" }] }],
    "SessionEnd": [ … the same … ],
    "SubagentStart": [ … the same … ],
    "SubagentStop": [ … the same … ]
  }
}
```

Every other key and byte of the file stays (a copy is kept as `settings.json.toolcrab-backup`).
Hooks you already have for those events stay; Toolcrab's group is added after them. A status
line of your own is kept in Toolcrab's data folder (`claude-status-line.json`) and only its
`command` is replaced, so `padding` and `refreshInterval` stay. `toolcrab claude-status-line`
then runs your command with the same input and prints its output unchanged; without one it
prints `Opus · 5h 23% · week 41%`. On macOS and Linux each command does nothing once
Toolcrab's program is gone, so a removed Toolcrab leaves no failing hook, only an empty status
line until you remove them. Toolcrab 0.2.1 wrote the bare `…/toolcrab claude-hook`: it still
counts as connected, and the next write (Connect again, or Update after the app moved) puts it
in this form, keeping your saved status line. Windows keeps the bare form
(`C:/Users/me/AppData/Local/Programs/Toolcrab/toolcrab.exe claude-hook`, forward slashes for
Git Bash, which Claude Code uses there), and the uninstaller removes it.

`toolcrab claude-status-line` and `toolcrab claude-hook` read Claude Code's JSON on stdin, hand
the running app the session id, the project folder's name (never the path), the model name, the
context and usage percents and the subagents' ids and types, wait at most 150 ms for it, never
start it, print nothing on errors and always exit 0. The hook prints nothing, as Claude Code
adds a SessionStart hook's output to the conversation. No prompt, transcript or message is
read.

The app keeps this in memory only: nothing is written to disk or to its log. A session goes
away on SessionEnd, or after 30 minutes without a status line or hook (3 hours while subagents
run), since the status line runs only while a session is active. A usage window goes away when
its reset time passes.

Remove (in the card, or Settings → Agents under Claude Code) takes Toolcrab's status line and
hooks out, puts your own status line back byte for byte and removes an event list or the
`hooks` object it left empty. Disconnect of Claude Code removes them too. Update shows when they
point at another path (the app moved) or only part of them is there. A `settings.json` that is
not valid JSON is not touched; the card shows the error.

Remove also changes nothing when it needs your saved status line but `claude-status-line.json` in
Toolcrab's [data folder](configuration.md#where-the-files-are) cannot be read or is broken; the error names the file.
Repair the file, or delete it, then use Remove again. After a deletion Remove takes Toolcrab's
status line and hooks out, but your earlier status line is not put back. In the same case Disconnect
of Claude Code still disconnects it, leaves the status line and hooks, and says so.

Settings → Agents has a row per known agent. It shows whether the agent is installed and
connected, with Connect, Update and Disconnect. Update shows when the entry is registered with
another command: another program path, for example after the app moved, or other arguments. Every
argument counts. For every agent but Hermes Agent, an entry with `--full` added and one with plain
`mcp` still show as connected. Disconnect stands beside Update, and beside the Connect of an entry
that is turned off.
"Turned off in Codex" (or OpenCode, Hermes Agent) means that the entry is right but switched off in
the agent, which then does not start it. Connect turns it on again: in OpenCode's config file it
changes only the switch, in Codex and Hermes Agent it removes the entry and adds it anew, so
settings you added to it are dropped. When Codex gives a reason why it keeps the entry off, the row
shows that reason and offers only Disconnect; Toolcrab leaves the entry as it is. When that entry
holds an old path of Toolcrab, the row offers Update. When an entry stays off after Connect, the row
says that another config file of the agent may be the cause. "Show what will
change" shows the command or entry Connect uses, with Copy, or names the file where it only turns the entry on, without changing anything.
For OpenCode it is there only when Connect or Update has something to do, and for Claude Code not
when Update would refuse to change the entry. Update writes Toolcrab's standard arguments, so a `--full`
you added by hand is dropped. Claude Desktop loads the entry when it starts and then runs
`<Toolcrab> mcp --agent claude_desktop` as its child: its row asks for a restart while Claude
Desktop runs without that server (after Update, without one of the new path). The row reads
the running processes again when the page or tab is shown and when Claude Desktop calls.

`--agent <id>` names the agent in the agent log and in its permission. Without it the calls
count as "Unnamed agents". A registration from before agent names (plain `mcp`) keeps working
as an unnamed agent: allow "Unnamed agents", or disconnect and connect again.

| Agent | `--agent` id | What Connect runs |
| --- | --- | --- |
| Claude Code | `claude_code` | `claude mcp add --scope user toolcrab -- <toolcrab> mcp --agent claude_code` |
| Codex | `codex` | `codex mcp add toolcrab -- <toolcrab> mcp --agent codex` |
| OpenCode | `opencode` | 2.x: `opencode mcp add --global toolcrab -- <toolcrab> mcp --agent opencode`; 1.17.0 and later 1.x: the same without `--global`; older versions cannot be connected |
| Hermes Agent | `hermes` | `hermes mcp add toolcrab --command <toolcrab> --args mcp --agent hermes` |
| Claude Desktop | `claude_desktop` | the entry below in `claude_desktop_config.json` |

`<toolcrab>` is the path of the `toolcrab` program, on macOS
`/Applications/Toolcrab.app/Contents/MacOS/toolcrab`. Claude Desktop, and other clients that
read this shape:

```json
{ "mcpServers": { "toolcrab": { "command": "/Applications/Toolcrab.app/Contents/MacOS/toolcrab", "args": ["mcp", "--agent", "claude_desktop"] } } }
```

The config locations on Windows and Linux come from the agents' documentation and are not
verified yet. If Connect fails there, run the command or add the entry by hand.

### Permissions

- **Each agent needs your permission.** Connect or Update allows the agent; Disconnect
  forgets it. Toolcrab refuses every call of an agent you have not allowed yet (connected by
  hand, or by an older Toolcrab) and asks you once in the attention indicator ("Allow Codex
  to use Toolcrab?"). That opens Settings → Agents, where the row has Allow and Deny.
- **Clipboard history is separate.** An allowed agent reads the clipboard history, and a
  dictation's text (`dictation.get`), or copies or pastes one (`dictation.copy`,
  `dictation.paste`, and `dictation.retry`, which delivers it once transcribed), only with
  "May read clipboard history" on its row (`clipboard_reads`).
- **Unnamed agents** share one row, shown only while it has an answer or a question.
- **Only you change permissions**, on that page or with `toolcrab agents permit`. Agents
  cannot through `toolcrab mcp`.
- **Allow once.** When an allowed agent's call is refused only for the clipboard permission or
  a switch that is off, the call waits at the top of Settings → Agents (and in the attention
  indicator) with Allow once and Dismiss. A call about a clipboard entry shows which one, a
  likely password as dots. Allow once lets the agent send that same call once within
  5 minutes; nothing is saved and the switches stay as they are.

What an allowed agent cannot do until you turn on a switch (Settings → Agents, or
`config.toml`):

| Action | Switch |
| --- | --- |
| Change privacy settings, turn the clipboard or the island off (the island shows what agents do), edit the clipboard's app rules | `[agents] privacy_write` |
| Read a likely password in full (`clipboard.get` with `reveal`), or put one on the clipboard (`clipboard.copy`), where any app can read it; otherwise it stays masked in every answer | `[agents] reveal_passwords` |
| Stop a process (`processes.stop`); the app checks the switch again on each call | `[processes] agent_stop` |

Agents never change these switches over MCP. Agents never start a recording or run a text
action; those commands are the user's only. The same goes for opening an app
(`launcher.open`) and for starting, pausing, resuming or moving a reading aloud and for its voice
samples. Over MCP, `launcher.list` gives an agent the installed apps without how often you open
them, but an agent that runs `toolcrab launcher list` in a shell counts as you and sees it.
An agent may open the launcher window, but only your click or Enter there opens an app or a file
or runs one of the listed actions. The launcher's file search has no command, neither for the CLI
nor for agents. Over MCP an agent can read `launcher.files`, `launcher.folders`, with the paths
of the folders, and `launcher.recent`, but not change them. When an agent opens the launcher, no
folders are chosen; that waits for your own opening.
Of a reading, an agent may only stop it. An agent may stop a recording, but not with `ending` `paste_and_send`, which would press Enter in
the app in front. An agent's stop never presses Enter in any other way either: a stop with no
`ending` that `dictation.after_stop` (`paste_and_send`) would send, and an agent's
`dictation.retry` of a dictation stopped to be sent, only paste. The ending is fixed when the
agent calls, so a later change of `after_stop` does not move it. Homebrew is read only for the
CLI and agents (`homebrew.outdated`, `homebrew.refresh`); upgrades run only from the app's
buttons. Agents may read `update.status` and run `update.check`; installing, skipping, putting
off, cancelling and restarting an update are the user's only, and so are the `[update]`
settings.

**Deleting is undoable.** An allowed agent may delete clipboard entries (`clipboard.delete`,
`clipboard.clear`). For 5 minutes the history shows a bar such as "Codex deleted 3 entries"
with Undo, and the attention indicator lists it. Undo puts the entries back in their places
with their pins. After 5 minutes, or when Toolcrab quits, they are gone.

When the history cannot be saved, the answer to `clipboard delete` or `clipboard clear` has
`"written": false`: the entries are deleted only until Toolcrab restarts. `damaged_files_left` is
the number of damaged history files that are still on disk; they may hold deleted text. Your own
`clipboard clear` deletes the damaged files that were kept aside and counts them in
`damaged_files_deleted`; an agent's leaves them.

**Not a security boundary.** The permission keeps well-behaved agents apart. The name an
agent goes by is what the program that starts `toolcrab mcp` says it is. The app believes the
caller kind a client declares only from its own program, but any program of your user, and
an agent that can run shell commands, can run the CLI, edit `config.toml` or read the history
files. The CLI may do everything. Text the password check did not mark, and a copy you kept,
is plain for agents too.

### What you see

- Each agent call that changes something, each password an agent reads in full, and each
  refused call shows a notice on the closed island: "Agent changed", "Agent revealed",
  "Agent blocked". Calls less than 2 s apart share one notice ("Agent 3 changes").
- The agent log keeps the last 500 calls across restarts. `toolcrab agents log` (command
  `agents.log`) shows the newest 50. A row has the time, the agent, the command, a summary and
  ok or refused; every call of an agent you have not allowed or have denied is logged too. The
  summary never holds clipboard text or the value of a privacy or agent setting.
- Other read-only calls (an entry you kept, a masked password) and the CLI's calls are not
  logged.

### Tools

By default the server offers four tools, so the list stays small in the agent's context:

| Tool | What it does | MCP hints |
| --- | --- | --- |
| `list_commands` | The commands by group: name, first sentence of the description, the class of each that is not read-only; or their input schemas | read-only |
| `run_readonly` | Runs a read-only command, refuses others | read-only, open-world |
| `run_change` | Runs a read-only, idempotent or changes command, refuses destructive ones | not destructive, open-world |
| `run_action` | Runs any command; meant for destructive ones | destructive, open-world |

A command is named `clipboard.list` or `clipboard_list`. A refused command's error names the
tool that runs it. When the app rejects the arguments, the error carries that command's input
schema.

In Claude Desktop, choose **Always allow** for `run_change` and leave `run_action` on ask: the
agent then switches Awake on or starts a timer without asking you, and still asks before it
deletes, clears or stops something. A change can still lead to a removal later: a shorter
`timer.keep_done`, or `timer.unpin` of a finished timer, lets Toolcrab remove finished timers
once that keep period has passed, and a smaller `color.history_limit` drops the oldest colours.
Which tool runs a command never changes what Toolcrab itself allows an agent.

`toolcrab mcp --full` offers one tool per command instead, named with `_` for `.`
(`clipboard_list`, `timer_start`). Each has a `title` and MCP `annotations` (`readOnlyHint`,
`destructiveHint`, `idempotentHint`, `openWorldHint`) from the class the command declares:

| Class | Examples |
| --- | --- |
| read only | list, get, status |
| idempotent | set a volume, a setting, a rule |
| changes | toggles, start a timer, pin by index |
| destructive | delete, clear, reset, cancel, discard a recording, remove a replacement or a voice phrase, stop a process |

Open-world are the two Homebrew reads (a check runs `brew update` first when the package index
is older than the check interval, and `brew` downloads its index when it has no copy yet), the dictation's model downloads, `text.model_download`, `read_aloud.model_download`, `update.check` and `report.open`. The hints are for the agent's client, not a guard. Both modes send the same request
to the app.

### Reporting a bug through an agent

When a command fails in a way that may be Toolcrab's own fault (an internal error such as a
file that cannot be written, no answer in time, a broken talk with the app), the error the
agent gets ends with one line: "If this looks like a Toolcrab bug, ask the user whether to
report it; if yes, run report.open with a title and details." A refusal, bad arguments, an
unknown command or an app that is not running never carry it.

If you say yes, the agent runs `report.open` (class changes, open-world; through `run_change`)
with a short title, what it did, what it expected and the error text, and optionally the
command that failed. As Settings → About → Report a problem does, Toolcrab copies the report
to your clipboard and opens an empty GitHub bug form in your browser: the title, a section
"Reported through an AI agent (agent name)" with the agent's text, this system's details and
the last log lines.

- **Nothing is sent**: the link holds none of it. Paste the details into the form, read them,
  then press Submit new issue.
- The agent's text loses your home folder and your names, as the log does. Its description
  tells it to leave out clipboard content, dictated text, file contents and secrets.
- The title is kept to about 80 plain characters, the details to about 600; longer text ends
  with "(cut: the agent's text was longer)".
- **One form per agent a minute.** A second call within the minute opens no tab, copies
  nothing and returns the same link. The agent log shows the call as `report.open`, without the text.
- No terminal command runs `report.open`: it is for agents. In a terminal, `toolcrab report`
  opens the same form with the newest error report.

### Protocol

- **Versions.** Chosen per request: the `initialize` handshake (2024-11-05 to 2025-11-25) or
  the stateless 2026-07-28 revision (`server/discover`, then `tools/list`, `tools/call`,
  `prompts/list` and `prompts/get` with the protocol version in each request's `_meta`).
- **Discovery.** `initialize` and `server/discover` return short `instructions`: what Toolcrab
  is, what it can do with the modules that are on and how to start (all in the first 512
  characters), then the modules that are on, where the user turns on copy on select (only
  with the Clipboard module on, on a system that has it) and what agents cannot do by default.
  `toolcrab.capabilities` (`toolcrab_capabilities` with `--full`) returns in one answer the
  version, the modules (on / off), every command with its parameters and annotations, and
  every setting with its value and allowed values. It holds no clipboard content.
- **Events.** There is no push channel. An agent polls `events.list` with `since` set to the
  `next` of its last answer. The app keeps the newest 200 events of this run in memory:
  `timer.done` (id, label), `clipboard.changed` (at most one a second, no content; only for an
  agent with `clipboard_reads`), `feature.changed` (module id, on) and `update.changed` (state,
  as `update.status` names it). `missed` says some were
  dropped. Each answer carries `run`; a new `run` means the app restarted, so start again
  without `since`.
- **Results.** A successful call returns one JSON object as text. For clients on 2025-06-18 or
  newer it is also `structuredContent`: an object as is, any other value as
  `{"result": <value>}`. A result with an embedded image has no `structuredContent`. No tool
  declares an output schema.
- **Errors.** A failed call is a tool result with `isError: true` and one text that says what
  failed and what to do next (for example, ask the user to start Toolcrab). Malformed requests
  and unknown tools are JSON-RPC errors.
