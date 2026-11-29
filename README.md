# Toolcrab

Toolcrab is a small desktop utility for macOS, Windows and Linux, written in Rust with GPUI
and gpui-component. It keeps a clipboard history you can search
and paste from, shows which apps are playing sound and changes their volume, turns speech into
text on your computer, and bundles a few
other everyday tools. Every action is also a command for the terminal (`toolcrab …`) and for
AI agents (`toolcrab mcp`). Launching it (on macOS also clicking its Dock icon)
opens the main window, which shows the tools at a larger size and the settings, where features
can be turned on and off. Closing the window keeps the app running with its tray icon (the
menu bar on macOS, the notification area on Windows, the panel's status icons on Linux).

**Status:** early. The repository is public and the code builds and runs on macOS, Windows
(x64 and ARM64) and Linux (x64 and ARM64). There are no releases yet: installers and a signed
release build are in preparation, and the macOS app is not notarised. For now, build it from
source (below).

What changed in each version: [CHANGELOG.md](CHANGELOG.md).

## Features

- **Clipboard history**: text, links, images and files, newest first, with search and pinned
  entries. Choosing an entry can paste it into the active app. A copy that looks like a
  password, a token or a private key (also inside longer text, such as `password=…` lines) is
  not saved by default: the bar above the history can keep it for 10 seconds, and the closed
  island says "Password not saved". `[clipboard] passwords` can instead save it marked: shown
  as dots (an eye shows it in that window), with Keep and Delete, highlighted in amber, hidden
  from search, the CLI and MCP, and with `"expire"` deleted 5 minutes after the copy unless you
  keep or pin it; the attention indicator counts such copies. A copy you keep (from the bar or
  the entry) is a normal entry: shown in full, also to the CLI and agents. With `"off"`
  nothing is detected and Toolcrab saves passwords and tokens like any other text. Copies a password
  manager marks as concealed, and copies an app marks as transient or auto-generated
  ([nspasteboard.org](http://nspasteboard.org) on macOS, `ExcludeClipboardContentFromMonitorProcessing`
  and `CanIncludeInClipboardHistory=0` on Windows, `x-kde-passwordManagerHint` on Linux), are
  never saved; a likely password Toolcrab copies back is marked concealed, so other clipboard
  managers skip it too.
- **Audio mixer**: the apps that use audio, each with its own volume (0 to 200 %), mute and
  left/right balance, and a live level per app. A row's balance button lights up while the
  balance is off centre or its slider is open; it opens a slider under the row. In a narrow
  mixer (the popover) each app takes two lines: a live spectrum of the
  app's sound (low to high frequencies) and the buttons go under the slider.
- **Per-app output**: play one app on a chosen output device; switch the system output device.
  The button next to the device sets its left/right balance; it lights up while the balance is
  off centre and is hidden for devices without one (mono, many HDMI and Bluetooth devices).
- **Mute buttons**: mute all sound (the system output mute) and mute the microphone.
- **Keep awake**: keeps the display and the system awake while it is on.
- **Colour picker**: the system loupe (on Linux the desktop portal's picker, on Windows a loupe
  of Toolcrab's own), several text formats, a contrast check and a history.
- **System monitor**: CPU, GPU, memory and swap, with a short history graph per card, and the
  models that local runners (Ollama, LM Studio) have loaded.
- **Timers**: several countdowns at once, kept on wall-clock time across sleep and restarts,
  with a notice and a sound at the end.
- **Media controls**: play / pause, next and previous, sent like the keyboard's media keys (on
  Linux to the MPRIS player, on Windows to the current media session). On Linux and Windows
  the mixer's rows also get the app's own play / pause.
- **Dictation**: press the button or a hotkey, speak, stop; the speech becomes text on this
  computer (whisper.cpp) and is copied, pasted into the app in front, pasted and sent with
  Enter, or first shown in a small panel to edit. A list of the dictations by day with search,
  tags, edit, Try again and the recording to play back (kept for 7 days by default; the text is
  kept). Text actions such as "Clean up", "As a prompt" and "Summarize" rewrite a dictation
  with a local language model (llama.cpp), by hand or after each stop; you can change them and
  add your own. Replacements ("heard → written", with built-in spellings of product names) and
  voice commands such as "new line" or "stop recording" (English, Ukrainian, Russian, plus your
  own). The speech and text models are downloaded once, from Hugging Face, when you ask for
  them; after that nothing leaves the computer.
- **Processes and ports**: what listens on a port and what uses CPU or memory, for the current
  user, with a safe Stop (then Force stop).
- **Homebrew** (macOS and Linux): the installed formulae and casks and which are outdated, with Upgrade (one or
  all) and Update Homebrew, each after a confirmation, and a status card with the log. The
  list is read when you open it, with Refresh, and in the background every few hours (only
  `brew outdated` / `brew info`, never `brew update` by itself). The list and the update
  counts show the packages you installed; formulae Homebrew pulled in only as dependencies
  appear with "Show dependencies" (the CLI marks them).
- **Attention**: a small warning icon with a count at the top of the tray panel (and in
  the island's quick strip) while something needs you, such as Homebrew updates, a missing
  Accessibility permission (macOS) or a speech model still to download; a click lists them and
  leads to each.
- **Tray popover**: a left click on the tray icon opens a quick strip of buttons, one tab
  per feature, and a footer with Settings, Quit and "Open in window". A right click shows
  Settings and Quit. Without a tray (a Linux desktop that shows no status icons) the app runs
  with its main window and its hotkeys.
- **The island**: a black shape on the notch (or a capsule in the menu bar on screens without
  a notch; a thin strip at the top centre on Windows and Linux) that opens like the iPhone's
  Dynamic Island. It has its own quick strip, a widget
  panel (CPU, GPU, memory, media controls, timer, output device) and the tabs you choose. The
  closed island shows short notices ("Copied", the volume) and activities (keep awake).
- **Main window**: laid out like System Settings, in two modes. Tools starts with Home, then
  lists the running features and shows one at the window's width; Settings has General,
  Modules (one switch per feature) and a page per feature. Home shows your name (read from
  the system, never saved), the Toolcrab version, the OS version, processor, model, memory and
  uptime, anything that needs your attention, and its own widget panel (the same widgets as
  the island, any number of rows). While nobody can see the window (closed, minimised,
  hidden, fully covered or on another Space) it pauses: nothing in it reads the system until
  it shows again.
- **Launch at login** (on by default, Settings → General): Toolcrab starts with only its
  tray icon when you log in (a LaunchAgent on macOS, an autostart entry on Linux, a `Run`
  value on Windows); `toolcrab --background` starts it the same way by hand.
- **CLI**: `toolcrab <feature> <command> …` talks to the running app.
- **MCP server**: `toolcrab mcp` lets desktop AI agents list and run every command.

### What differs per OS

Toolcrab asks the system once at start what it offers. A feature or an option the system lacks
is hidden or shown as "Not available on this system", never a switch that does nothing;
`toolcrab doctor` prints what this system offers.

- **macOS**: everything above except the mixer's per-app play / pause. Per-app volume needs
  macOS 14.4.
- **Windows**: no Homebrew. Per-app volume above 100 % needs Windows build 20348 or later and is
  off until you turn on `audio.boost_above_100`, because it delays the app's sound by 20–40 ms.
  Choosing the default output or input and playing one app on another output use undocumented
  Windows interfaces; when they are missing or stop working, those controls are hidden.
- **Linux**: no hiding of windows from screen capture, and the dictation panel cannot open by
  the text caret. The clipboard history needs an X server (an X11 session or XWayland; on
  Wayland only copies from XWayland apps name their app, for the per-app rules). The island
  needs Toolcrab's windows on X11: an X11 session, or GNOME on Wayland, where they run through
  XWayland. Sound goes through PulseAudio or PipeWire (`pipewire-pulse`). Hotkeys,
  pasting, keep awake and the colour picker go through the desktop portal and show only where
  the portal offers them.

## Requirements

- macOS 14.4 or later, Windows, or a Linux desktop with X11 or XWayland.
- Rust; the version is pinned in `rust-toolchain.toml`, so `rustup` installs it on the first
  build.
- For dictation, whisper.cpp and llama.cpp are built from source: CMake, a C and C++ compiler
  and libclang (bindgen generates their bindings) on every OS.
  - macOS: the Xcode Command Line Tools and CMake (for example `brew install cmake`).
  - Linux (Debian / Ubuntu, as CI installs them): `sudo apt-get install pkg-config cmake
    libclang-dev libasound2-dev libfontconfig-dev libfreetype6-dev libwayland-dev libx11-dev
    libx11-xcb-dev libxcb1-dev libxkbcommon-dev libxkbcommon-x11-dev`.
  - Windows: the MSVC C++ build tools, CMake and LLVM (for libclang).

## Build and run

```sh
cargo run -p toolcrab           # start the app from the build directory
cargo test --workspace         # run the tests
```

On macOS:

```sh
scripts/create-dev-cert.sh     # once per machine: a self-signed "Toolcrab Dev" signing identity
scripts/bundle.sh              # build target/debug/Toolcrab.app (add --release for a release build)
open target/debug/Toolcrab.app # start the app from the bundle
```

The signing identity exists because macOS remembers privacy permissions (such as audio
capture) per app signature. Without it `scripts/bundle.sh` signs ad hoc, and every rebuild
looks like a new app that asks again. The script adds one certificate to your login keychain
only.

The app icon's source is `bundle/icon/toolcrab.png` (1024×1024). After replacing it, run
`scripts/make-icon.sh` to regenerate `bundle/icon/Toolcrab.icns`, which the bundle uses.

On Linux, `scripts/install-linux-dev.sh` (after `cargo build`) installs a desktop entry and the
icon of the debug build for your user, so the dock shows the icon and the app grid can start it;
`--remove` takes them away. On Windows the build makes `toolcrab.exe` (the app, also started by
MCP clients) and `toolcrab-cli.exe` (the same commands for a terminal window).

The tests that check English UI texts and the golden files hold the macOS words; on Linux and
Windows run them with `TOOLCRAB_OS_WORDS=macos`, as CI does.

Only one instance runs at a time: a second start finds the first one on its socket (a named
pipe on Windows) and exits. Opening the bundle again from the Dock, Finder or `open` reaches
the running app instead, which shows its main window.

## Permissions

On macOS Toolcrab needs three permissions, each only for some features:

- **Accessibility** (System Settings → Privacy & Security → Accessibility): to paste a
  clipboard entry into the active app (a synthetic ⌘V) and to send the media keys. Toolcrab
  shows the system prompt only when you click a button for it (in Settings, or on the media
  controls). Without it, choosing an entry
  only copies it, and the media buttons say that they need Accessibility.
- **Audio capture** (System Settings → Privacy & Security → Screen & System Audio Recording):
  to change the volume of other apps and to show their levels. Toolcrab does not record or
  store this audio. Without it the mixer shows a notice that points to this pane.
- **Microphone** (System Settings → Privacy & Security → Microphone): for dictation, asked at
  the first recording. A dictation's pasting into the app in front needs Accessibility too.

Listing apps, the system volume, the mute buttons, the colour loupe, the system monitor and
the process list need no permission.

On Linux the desktop portal asks once, in its own dialog, before Toolcrab may paste into other
apps or register its hotkeys. On Windows dictation needs microphone access for desktop apps
(Settings → Privacy & security → Microphone).

**Known issue:** on recent macOS the Accessibility pane may not list Toolcrab after the
prompt. Add it by hand: click "+" in that pane and choose `Toolcrab.app`.

## Configuration

Settings live in `config.toml`: `~/Library/Application Support/toolcrab/` on macOS,
`$XDG_CONFIG_HOME/toolcrab/` (usually `~/.config/toolcrab/`) on Linux, `%APPDATA%\toolcrab\` on
Windows. The settings pages
write it; you can also edit it by hand while the app is stopped. A missing key takes its
default, and keys the app does not know are kept. The data (the clipboard history, the
dictations, the downloaded models) is in the same folder on macOS, in `$XDG_DATA_HOME/toolcrab/`
(usually `~/.local/share/toolcrab/`) on Linux and in `%LOCALAPPDATA%\toolcrab\` on Windows. On
macOS and Linux these folders and their files are readable by your user only (on Windows they
are private through the user profile's permissions); they are not encrypted.

On macOS the clipboard history folder (`toolcrab/clipboard`: the history, its images and
formatting) and the downloaded models (`toolcrab/models`) are excluded from Time Machine
backups, set again at every start: restoring a backup,
or moving to a new Mac from one, brings no clipboard history back. Other backup tools may ignore that
flag. The exclusion does not reach APFS local snapshots of the disk, and without FileVault
anyone with the disk can read the folder. `config.toml` and the other tools' data are backed
up as usual. On Linux and Windows nothing is excluded from backups.

```toml
theme = "system"               # "system", "light" or "dark"

[features]                     # every feature is on unless listed as false
processes = false

[general]
hide_from_capture = "clipboard"  # keep windows out of screenshots, recordings and screen
                                 # sharing: "clipboard" (while they show clipboard history),
                                 # "always" or "never"
language = "system"              # "system" (the first system language Toolcrab has) or a
                                 # language code: en, uk, ru, de, es-419, es-ES, fr-CA,
                                 # fr-FR, it, ja, pt-BR, tr
launch_at_login = true           # start at login with only the tray icon

[clipboard]
hotkey = "ctrl+opt+cmd+v"      # opens the popover on the clipboard tab; "" for none
paste_on_select = true
passwords = "skip"             # a copy that looks like a password: "skip" (not saved),
                               # "expire" (saved, deleted after 5 minutes), "mark" (saved),
                               # "off" (no detection: saved like any text)
password_signal = true         # island notice and attention indicator for such copies
privacy = false                # hide every entry's content until you point at it

[clipboard.apps]               # per-app rules, by bundle id
"com.example.PasswordApp" = "never"      # never save what is copied there (images too)
"com.example.Browser" = "passwords"      # save it, except what looks like a password
                                         # (adds to "expire" and "mark"; nothing with "off")
# A copy is counted for the app it names as its source, else for the app in front; when you
# switched apps since the last check (0.8 s), both apps' rules apply, the stricter one wins.

[popover]
quick = ["audio.output_mute", "audio.mic_mute", "awake.keep", "color.pick"]

[island]
hotkey = "ctrl+opt+cmd+i"      # none by default
sections = ["audio", "clipboard"]   # absent: audio, else clipboard, else the first tab
quick = ["audio.output_mute", "monitor.gpu"]
widgets = ["cpu", "memory", "media", "timer"]
wide_widgets = ["media"]

[window]
home_widgets = ["cpu", "gpu", "memory", "media"]   # absent: cpu, gpu, memory; [] for none
home_wide_widgets = ["media"]

[monitor]
cards = ["gpu", "cpu", "memory"]
wide = ["gpu"]

[processes]
agent_stop = false             # let MCP agents stop processes (processes.stop)

[agents]                       # what MCP agents may do; agents cannot change these over MCP
privacy_write = false          # let agents change privacy settings (passwords, privacy mode,
                               # screen capture, app rules, the clipboard or island on / off)
reveal_passwords = false       # let agents read likely passwords in full (clipboard get --reveal)
                               # and copy them (clipboard copy)

[agents.permissions.codex]     # one per agent (unnamed: every agent without a known id);
decision = "allowed"           # allowed or denied; absent: not asked yet
clipboard_reads = false        # may it read the clipboard history (clipboard list / get)

[homebrew]
check_every_hours = 6          # background check; 0 = only on open and Refresh
attention = true               # count the updates in the attention indicator

[dictation]
hotkey = "ctrl+opt+cmd+d"      # starts and stops a dictation; none by default
languages = ["en", "uk"]       # the languages you dictate in (default: en)
model = "turbo-q5_0"           # speech model: "turbo-q5_0", "turbo" or "small-q5_1"
after_stop = "paste"           # "paste", "paste_and_send" (then Enter) or "review" (edit first)
audio_days = "7"               # keep recordings "1", "7", "30" days or "forever"; text stays
text_model = "gemma-4-e4b"     # for text actions: "gemma-4-e2b", "gemma-4-e4b" or "gemma-4-12b"
auto_actions = ["clean_up"]    # text actions run after each stop (see dictation.actions)
```

`toolcrab settings list dictation` lists every dictation setting with its description.

Widget ids (for `[island] widgets` and `[window] home_widgets`): `cpu`, `gpu`, `memory`,
`media`, `timer`, `output`; a widget shows only while its feature runs.

Quick-strip ids: `audio.output_mute`, `audio.mic_mute`, `awake.keep`, `color.pick`,
`monitor.gpu`, `monitor.memory`, `timer`, `media`, `audio.output`, `clipboard.privacy`,
`dictation.dictate`. The timer and the media
controls also show by themselves while a timer exists or something plays. Feature ids for
`[features]`: `clipboard`, `audio`, `island`, `awake`, `color`, `monitor`, `processes`,
`homebrew`, `dictation`, `timer`, `media`. The island is on by default only where its closed
shape hides nothing: in a notch, or as a thin strip over a desktop panel.

## CLI and MCP

With the app running, `toolcrab --help` (or
`target/debug/Toolcrab.app/Contents/MacOS/toolcrab --help`; in a Windows terminal
`toolcrab-cli --help`) lists the commands. `toolcrab --version` (or `-V`) prints the version
without the app. `toolcrab doctor` runs without the app and prints
what this system offers, without personal data, for a bug report. A few examples:

```sh
toolcrab clipboard list --limit 5   # the five newest clipboard entries
toolcrab clipboard app-rule com.apple.Notes never   # stop saving text copied in Notes
toolcrab clipboard get <id> --reveal  # show a likely password (masked in list and get)
toolcrab audio set Music 50         # play Music at half its volume
toolcrab timer start 10m Tea        # a ten-minute timer named "Tea"
toolcrab awake on                   # keep the computer awake
toolcrab dictation toggle           # start or stop a dictation
toolcrab dictation list --query invoice   # the dictations that mention "invoice"
toolcrab processes ports 3000       # what listens on ports matching 3000
toolcrab homebrew outdated          # the outdated Homebrew packages (checks first if needed)
toolcrab homebrew refresh           # read the Homebrew lists again, then list the outdated ones
toolcrab settings list clipboard    # the clipboard settings: type, default, value, access
toolcrab settings get island.open_delay_ms        # one setting
toolcrab settings set island.open_delay_ms 800    # change it; it applies at once
toolcrab settings reset island.open_delay_ms      # back to the default
toolcrab capabilities               # modules, every command with what it changes, every setting
toolcrab audio device-balance -20   # move the output device's balance a little to the left
toolcrab island open clipboard      # open the island on its clipboard tab (as its hotkey does)
toolcrab island close               # close it, like Esc
toolcrab island status              # closed, peek or open, the tab shown, the tabs it has
toolcrab popover open timer         # open the menu-bar panel on the timer tab
toolcrab popover close              # close it
toolcrab window open homebrew       # the main window on the Homebrew tool (or `home`)
toolcrab window open --page island  # the main window on the Island settings page
toolcrab window close               # close the main window (Toolcrab keeps running)
toolcrab attention list             # what the attention indicator shows: id, count, text
toolcrab widgets list island        # the island's widgets: position, width, shown or why not
toolcrab widgets add home media     # add the media controls to Home, at half width
toolcrab widgets remove island timer
toolcrab widgets move home gpu 1    # put the GPU card first on Home
toolcrab widgets wide island media on   # full width (off: half)
toolcrab agents log                 # what agents changed, and what was refused
toolcrab agents permit codex allowed --clipboard-reads   # allow an agent (or denied, forget)
toolcrab events list --since 12     # what happened after event 12 (timer done, clipboard change, module on/off)
```

The widget commands store `[island] widgets` / `wide_widgets` or `[window] home_widgets` /
`home_wide_widgets` the way `settings set` does, and refuse what the panel's buttons refuse
(a widget twice, a position past the end, a change that pushes a widget out of the island's
two rows). Quick-strip toggles have their own commands (`audio mute-all`, `audio mic-mute`,
`awake`, `color pick`, `media play-pause`, …) or a setting (`clipboard.privacy`); which items
a strip shows is `settings set popover.quick …` / `island.quick`.

`settings set` takes the value as text (an agent may also send JSON: `true`, `800`,
`["gpu", "cpu"]`): `true` / `false`, a whole number, a word, or a list
as comma-separated words (`toolcrab settings set monitor.cards gpu,cpu,memory`). A setting
without a section is named alone (`theme`); features are `features.<id>`. A change goes
through the same code as the Settings window, so it shows at once and is saved; the result
says when a setting needs a restart (the hotkeys). Tables such as `[clipboard.apps]` keep
their own commands (`clipboard app-rule`).

Add `--json` for the raw result. Exit codes: 0 ok, 1 command error, 2 usage error, 3 the app
is not running.

`toolcrab mcp` is an MCP server over stdin / stdout. Point a desktop agent at the `toolcrab`
binary with the argument `mcp`, optionally followed by `--agent <id>` (`claude_code`,
`claude_desktop`, `codex`, `opencode` or `hermes`) so the agent log on the Agents page names
the agent; without it the calls show as an unnamed agent. Settings → Agents has a row for Claude Code, Claude
Desktop, Codex, OpenCode and Hermes Agent: whether it is installed and connected, and a Connect,
Update (the entry points at another path, e.g. after the app moved) or Disconnect button. The
server is registered as `toolcrab`; restart Claude Desktop after connecting it. "Show what will
change" shows, without changing anything, the command or entry Connect uses, with a Copy button,
so you can also do it by hand. Update (like the correction of a stale Claude Desktop entry)
writes Toolcrab's standard arguments, so a `--full` you added by hand is not kept. A
registration made before agent names existed (plain `mcp`) keeps working and counts as
connected, but runs as an unnamed agent: allow "Unnamed agents", or disconnect and connect
again.

Each agent needs your permission. Pressing Connect or Update allows that agent; Disconnect
forgets it. An agent you have not allowed yet (connected by hand, or registered by an older
Toolcrab) gets every call refused, and Toolcrab asks you once, in the attention indicator:
"Allow Codex to use Toolcrab?". Choosing it opens Settings → Agents, where the agent's row has
Allow and Deny. An allowed agent may do everything the switches below allow, except read the
clipboard history: its row has "May read clipboard history" for that. A denied agent's row
shows Denied with Allow. Agents without a known name share one row, "Unnamed agents", shown
only while it has an answer or a question. Only you change these, in that page or with
`toolcrab agents permit`; agents cannot through `toolcrab mcp`. An agent that can run shell
commands could still run the `toolcrab` CLI or edit the settings file, and the name an agent
goes by is what the program that starts `toolcrab mcp` says it is: the permission keeps
well-behaved agents apart and is not a security boundary.

When an allowed agent's call is refused only because it reads the clipboard history or needs a
switch that is off, Toolcrab asks you instead: the call waits at the top of Settings → Agents
(and in the attention indicator) with Allow once and Dismiss; a call about a clipboard entry
shows which one, a likely password as dots. Allow once lets the agent send that same call one
time within 5 minutes; nothing is saved and the switches stay as they are.

An allowed agent may delete clipboard entries (`clipboard.delete`, `clipboard.clear`), but
nothing it deletes is lost at once: for 5 minutes the clipboard history shows a bar such as
"Codex deleted 3 entries" with Undo, and the attention indicator lists it and opens the
history. Undo puts the entries back in their places with their pins; after 5 minutes, or when
Toolcrab quits, they are gone for good.

The commands Connect runs, to do it by hand:

```sh
claude mcp add --scope user toolcrab -- /Applications/Toolcrab.app/Contents/MacOS/toolcrab mcp --agent claude_code
codex mcp add toolcrab -- /Applications/Toolcrab.app/Contents/MacOS/toolcrab mcp --agent codex
opencode mcp add --global toolcrab -- /Applications/Toolcrab.app/Contents/MacOS/toolcrab mcp --agent opencode
hermes mcp add toolcrab --command /Applications/Toolcrab.app/Contents/MacOS/toolcrab --args mcp --agent hermes
```

and for Claude Desktop (and other clients that read this shape) this entry in
`claude_desktop_config.json`:

```json
{ "mcpServers": { "toolcrab": { "command": "/Applications/Toolcrab.app/Contents/MacOS/toolcrab", "args": ["mcp", "--agent", "claude_desktop"] } } }
```

The config locations on Windows and Linux come from the agents' documentation and are not
verified yet; if Connect fails there, use the command or entry above with the path of your
`toolcrab` program.

The MCP server offers three
tools, so the list stays small in the agent's context: `list_commands` (the commands by group,
as names, with the first sentence of their description and the effect of each that is not
read-only, or with their input schemas),
`run_readonly` (runs a read-only command and refuses others) and `run_action` (runs any
command). A command is named as `clipboard.list` or `clipboard_list`; when the app rejects its
arguments, the error carries that command's input schema. `toolcrab mcp --full` offers one tool
per command instead, named after the command with `_` for `.`, for example `clipboard_list` or
`timer_start`. Each call goes through the same socket as the CLI, as the same request in both
modes.

The server speaks both MCP eras, chosen per request: the `initialize` handshake (protocol
versions 2024-11-05 to 2025-11-25) and the stateless revision 2026-07-28 (`server/discover`,
then `tools/list` and `tools/call` with the protocol version in each request's `_meta`).

- **Discovery.** `initialize` (and `server/discover`) returns short `instructions` for the agent: what Toolcrab is,
  what it can do with the modules that are on and how to start (all in the first 512
  characters), then which modules are on and what agents cannot do by default. The command
  `toolcrab.capabilities` (run with `run_readonly`; the tool `toolcrab_capabilities` with
  `--full`; `toolcrab capabilities` in the terminal) gives everything in one answer: the version, the
  modules (on / off), every command with its parameters and annotations, and every setting
  with its value and allowed values; it holds no clipboard content.
- **Annotations.** With `--full`, every tool has a `title` and MCP `annotations`
  (`readOnlyHint`, `destructiveHint`, `idempotentHint`, `openWorldHint`), from the class each
  command declares:
  read only (list, get, status), idempotent (set a volume, a setting, a rule), changes
  (toggles, start a timer, pin by index) or destructive (delete, clear, reset, cancel, stop a
  process). Only the two Homebrew reads are open-world: `brew` downloads its package index
  when it has no copy yet. In the default compact mode the hints are fixed: `list_commands` and
  `run_readonly` are read-only, `run_action` is destructive, and both run tools are open-world.
  They are hints for the agent's client, not a guard.
- **What agents cannot do by default.** Anything until you allow them (above), and read the
  clipboard history until you allow that for the agent. Change privacy settings, turn the island off (it shows
  what agents do) or edit the clipboard's app rules (allowed with
  `[agents] privacy_write = true`); read a likely password in full with
  `clipboard.get` and `reveal`, or put one on the clipboard with `clipboard.copy`, where any
  app can read it (both allowed with `[agents] reveal_passwords = true`; without it the entry
  stays masked in every answer); stop a process (`[processes] agent_stop = true`
  offers the command, and the app checks the switch again on each call). The three switches are on
  Settings → Agents. Agents cannot change them over MCP; the CLI may do everything. An agent
  reads a dictation's text (`dictation.get`) only with the same "May read clipboard history"
  permission, and never starts a recording or runs a text action: those commands are the
  user's only.
- **What the user sees.** Each agent call that changes something, each password an agent
  reads in full, and each call the guard refuses, shows a short notice on the closed island
  ("Agent changed", "Agent revealed", "Agent blocked"; calls
  less than 2 s apart share one notice, "Agent 3 changes") and goes into a log of the last 500
  calls, kept across restarts (the newest 50 shown by `toolcrab agents log` or the command
  `agents.log`). A row has
  the time, the agent, the command, a summary and ok or refused (also every call of an agent you
  have not allowed or have denied); the summary never holds clipboard text
  or the value of a privacy or agent setting. Other read-only calls (an entry the user kept,
  a masked password) and the CLI's calls are not logged.
- **Events.** There is no push channel, so an agent polls `events.list` (`toolcrab events
  list`) with `since` set to the `next` of its last answer. The app keeps the newest 200 events
  of this run in memory: `timer.done` (id and label), `clipboard.changed` (at most one a second,
  never any content) and `feature.changed` (module id, on); `missed` says some were dropped.
  Each answer carries `run`: a different `run` than last time means the app restarted, so start
  again without `since`. An agent gets `clipboard.changed` only if it may read the clipboard
  history (`clipboard_reads`).
- **Results.** A successful call returns one JSON object as text and, for clients on MCP
  2025-06-18 or newer, also as `structuredContent`, the same JSON: an object as is, any other
  value (a list, a number) as `{"result": <value>}`. A result with an embedded image has no
  `structuredContent`. No tool declares an output schema.
- **Errors.** A failed call is a tool result with `isError: true` and one text that says what
  failed and what to do next (for example, ask the user to start Toolcrab when it is not
  running; the server never starts it). Malformed requests and unknown tools are JSON-RPC
  errors.

Homebrew is read only for the CLI and agents (`homebrew.outdated`, `homebrew.refresh`);
upgrades run only from the app's buttons. This is a guard against mistakes, not a sandbox: the
app believes the caller kind a client declares only from its own program, but any program of
your user, and an agent that can run shell commands, can run the CLI, edit `config.toml` or read
the history files as well.
Text the password check did not mark, and a copy you kept, is plain for agents too.

## Adding a language

1. `crates/toolcrab_ui/locales/<code>.yml`: every key of `en.yml` (including the
   `gpui_component` block), the same `%{placeholders}`, and the plural forms CLDR wants for
   the language; `cargo test -p toolcrab_ui i18n` lists what is missing.
2. `crates/toolcrab_ui/src/i18n.rs`: an entry in `LANGUAGES` (code, native name, lproj
   folder) and, if the OS tags need it, a line in `system_language`.
3. `bundle/lproj/<lproj>.lproj/InfoPlist.strings`: every usage description of
   `bundle/Info.plist` in the language.
4. `README.md`: the code in the `language =` comment above.

## Not yet

- No track title or artwork for the media controls: Toolcrab reads no track details (macOS gives
  apps none).
- No releases yet: no signed and notarised macOS build and no installers; they are in
  preparation.
- No native Wayland backend: on Linux the clipboard and the island work through X11 / XWayland.
- Homebrew: no search, install or uninstall, no `brew doctor`. A cask whose upgrade asks for
  a password fails in the app; "Open Terminal" copies the command to run it there.

## Project layout

| Crate | What it holds |
| --- | --- |
| `toolcrab` | The app binary: the list of features, tray, popover, island glue, main window, CLI, MCP |
| `toolcrab_core` | `Feature`, `Registry`, commands, settings, notices; no UI, no OS |
| `toolcrab_platform` | The OS calls behind one portable API: macOS (Core Audio, AppKit, pasteboard, libproc, …), Linux (X11, D-Bus portals, MPRIS, PulseAudio, procfs) and Windows (Win32, COM, WinRT) |
| `pulse-native` | A client for the PulseAudio native protocol (PulseAudio and PipeWire's `pipewire-pulse`), used by the Linux backend |
| `toolcrab_ipc` | JSON lines over a Unix socket (a named pipe on Windows) between the app and its CLI / MCP server |
| `toolcrab_ui` | The UI contract each feature implements (`FeatureUi`), shared UI pieces: size tokens, sections, quick items, settings pages, drag to reorder |
| `toolcrab_clipboard` | Clipboard history |
| `toolcrab_audio` | Per-app volume, output devices, mute |
| `toolcrab_awake` | Keep awake |
| `toolcrab_color` | Colour picker |
| `toolcrab_monitor` | System monitor |
| `toolcrab_processes` | Processes and listening ports |
| `toolcrab_homebrew` | Homebrew packages, upgrades and updates |
| `toolcrab_timer` | Timers |
| `toolcrab_media` | Media controls |
| `toolcrab_dictation` | Dictation: recordings, their list, delivery, text actions, replacements, voice commands |
| `toolcrab_speech` | Speech to text: microphone capture, cutting at pauses, whisper.cpp, the speech model catalog and downloads |
| `toolcrab_llm` | The local language model for text actions, over llama.cpp |
| `toolcrab_island` | The island window and its pure state machine |
| `toolcrab_cli` | `toolcrab-cli`: the console entry for terminals on Windows, forwards to `toolcrab.exe` |
| `toolcrab_secret` | The "likely password" check of copied text |

See [ARCHITECTURE.md](ARCHITECTURE.md) for how the pieces fit together and how to add a
feature.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or
  <http://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or <http://opensource.org/licenses/MIT>)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion
in the work by you, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.

Third-party parts with their own licences are listed in
[THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md) (whisper.cpp, llama.cpp, the models downloaded
at run time, …) and [THIRD-PARTY-THEMES.md](THIRD-PARTY-THEMES.md) (the colour themes).
