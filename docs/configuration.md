# Configuration

The settings pages write `config.toml`. You can also edit it by hand while the app is stopped.
A missing key takes its default. Keys the app does not know are kept.

`toolcrab settings list [section]` lists every setting with its type, default, value and
description; `toolcrab settings set` changes one while the app runs (see [cli.md](cli.md)).

## Where the files are

| | Settings (`config.toml`) | Data (clipboard history, dictations, models) |
| --- | --- | --- |
| macOS | `~/Library/Application Support/toolcrab/` | the same folder |
| Linux | `$XDG_CONFIG_HOME/toolcrab/` (usually `~/.config/toolcrab/`) | `$XDG_DATA_HOME/toolcrab/` (usually `~/.local/share/toolcrab/`) |
| Windows | `%APPDATA%\toolcrab\` | `%LOCALAPPDATA%\toolcrab\` |

Only your user can read these folders: file modes on macOS and Linux, the user profile's
permissions on Windows. They are not encrypted.

**Removing Toolcrab.** `toolcrab uninstall` deletes the downloaded models (`models` in the data
folder) and the downloaded updates, and leaves the other folders with your settings, history and
recordings. The updates are in `~/Library/Application Support/toolcrab/updates` on macOS, in
`$XDG_CACHE_HOME/toolcrab/updates` (usually `~/.cache/toolcrab/updates`) on Linux and in
`%LOCALAPPDATA%\toolcrab\cache\updates` on Windows. If you delete the app another way on macOS or
Linux, "Remove them" in the window that then asks deletes the same. The Windows uninstaller deletes
the same too. Delete by hand what else you do not need. The steps:
[Removing Toolcrab](cli.md#removing-toolcrab).

**Backups (macOS only).** Toolcrab excludes the clipboard history (`toolcrab/clipboard`: the
history, its images and formatting) and the downloaded models (`toolcrab/models`) from Time
Machine, and sets the flag again at every start. Restoring a backup or moving to a new Mac
brings no clipboard history back. Other backup tools may ignore the flag. It does not reach
APFS local snapshots, and without FileVault anyone with the disk can read the folder.
`config.toml` and the other data are backed up as usual. Linux and Windows exclude nothing.

## Log

Toolcrab writes what goes wrong while it runs to `toolcrab.log` in the state folder:

| | Log file |
| --- | --- |
| macOS | `~/Library/Application Support/toolcrab/log/toolcrab.log` |
| Linux | `$XDG_STATE_HOME/toolcrab/log/toolcrab.log` (usually `~/.local/state/toolcrab/log/`) |
| Windows | `%LOCALAPPDATA%\toolcrab\state\log\toolcrab.log` |

The app and `toolcrab mcp` write it; other CLI commands print to the terminal only. Past 1 MB
the file becomes `toolcrab.log.1` (replacing the one before) and a new one starts, so the log
never takes more than about 2 MB. Each line is
`2026-11-30T12:34:56Z LEVEL [thread] target: message (file.rs:123)`, in UTC: `[thread]` only
for a named thread other than `main` (such as `[dictation]`), `(file.rs:123)`, the place in the
source that logged it, only on `WARN` and `ERROR` lines. A message line is cut at 2000
characters, and a library's source path reads from its crate on
(`gpui-0.3.12/src/window.rs:2136:22`). Each run starts with one line naming the version, OS and install kind, such as
`Toolcrab 0.1.2 started (macOS 15.1 (aarch64), app bundle)`, followed by the running
features, the tray icon, the language, the screen count, each permission (granted or missing)
and the capabilities this session lacks. After that, one `INFO` line tells each step of what
the app does: a feature started or stopped, the hotkeys registered, a dictation's recording
started and stopped (its length) and decoded (model, language, length and character count), a
text action run (model, time, characters in and out), a model download, the default sound
device changing (its kind, such as `Bluetooth`), an update check, download or install, the
clipboard history opened (entry count) or a likely password skipped, an MCP client connecting
and each tool call (the command, ok / refused / failed, and its time). These lines hold counts,
ids, times and names of apps and models, never the words. `toolcrab doctor` prints the path; About → Log → Show log shows the file (macOS and
Linux; Open log folder on Windows opens its folder) and Copy last lines copies the last 100 lines
(at most 16 KB). About → Report a problem → Open GitHub copies this system's details and the last log lines to
the clipboard and opens an empty GitHub bug form; paste them there and read them before you
submit. Nothing is in the link.

The log never holds clipboard contents, dictation text, typed text, settings values, window
titles, tokens or passwords, device names or the computer's name. Your home folder is written as
`~`, and your user name and each word of your full name (of three letters or more) as `<user>`
wherever they stand as a whole word; quoted text in a message is blanked.

By default Toolcrab logs from `INFO` and other libraries (GPUI and the rest) from `WARN`.
`TOOLCRAB_LOG=debug` or `TOOLCRAB_LOG=trace` logs more of Toolcrab's own records; a
`TOOLCRAB_DEBUG_…=1` switch (such as `TOOLCRAB_DEBUG_TIMING=1`) turns on `debug` for the output
it gates. Every line also goes to stderr, so a start from a terminal shows it there.

## Example

```toml
config_version = 2             # written by the app, not by you (see below)
theme = "system"               # "system", "light" or "dark"

[features]                     # every feature is on unless listed as false
processes = false

[general]
hide_from_capture = "clipboard"  # keep windows out of screenshots, recordings and screen
                                 # sharing: "clipboard" (while they show clipboard history),
                                 # "always" or "never"; "always" while config.toml
                                 # cannot be read, until you set it, and for a value
                                 # Toolcrab does not know
language = "system"              # "system" (the first system language Toolcrab has) or a
                                 # language code: en, uk, ru, de, es-419, es-ES, fr-CA,
                                 # fr-FR, it, ja, pt-BR, tr
launch_at_login = true           # start at login with only the tray icon
window_background = "glass"      # macOS only: what is behind the content of the windows:
                                 # "solid", "transparent", "blur" or "glass" (the default,
                                 # also for a value Toolcrab does not know); "glass" shows
                                 # as "blur" before macOS 26; always solid while the
                                 # system's Reduce Transparency or Increase Contrast is on
window_opacity = 70              # macOS only: how dense that background is, in percent:
                                 # 60 to 100 in steps of 5, 70 by default; a whole number
                                 # between two steps counts as the nearest step, one
                                 # outside as 60 or 100; "solid" ignores it

[clipboard]
hotkey = "ctrl+opt+cmd+v"      # opens the popover on the clipboard tab; "" for none
paste_on_select = true
passwords = "skip"             # a copy that looks like a password: "skip" (not saved),
                               # "expire" (saved, deleted after 5 minutes), "mark" (saved),
                               # "off" (no detection: saved like any text)
password_signal = true         # island notice and attention indicator for such copies
privacy = false                # hide every entry's content until you point at it; on
                               # while config.toml cannot be read, until you set it

[clipboard.apps]               # per-app rules, by bundle id; while config.toml cannot
                               # be read, no new copy is recorded until Start fresh
"com.example.PasswordApp" = "never"      # never save what is copied there (images too)
"com.example.Browser" = "passwords"      # save it, except what looks like a password
                                         # (adds to "expire" and "mark"; nothing with "off")

[selection]                    # what happens by itself when you select text (Settings →
                               # Selection); macOS and Windows, not Linux
quick_action = "nothing"       # "nothing"; "copy": the selection goes to the clipboard at
                               # once, as if you had copied it (needs the Clipboard module
                               # on); or "read_aloud": the selection is read aloud at once
                               # (needs the Read aloud module on with its voice model).
                               # Text Toolcrab cannot read comes by pressing the app's own
                               # Copy, only over a clipboard that is empty, Toolcrab's or
                               # kept by the history
read_only = true               # with a quick action: text that cannot be edited, in every
                               # app
fields = false                 # with a quick action: text in text fields, in every app.
                               # Windows cannot tell fields from other text: on, every
                               # selection counts; off, only in the apps set to
                               # "everywhere" (at first, the terminals)
buttons = true                 # Copy, Paste, Read aloud, Translate and Summarize buttons
                               # next to the text you select, in every app; they close by
                               # themselves after 6 seconds. Translate and Summarize need
                               # the text model (Settings → Text model). The buttons are
                               # grouped by service; they show below the selection in an
                               # app that shows a panel of its own above it (Claude's
                               # desktop app), and also at a click that selects a field's
                               # whole text (a browser's address)
button_size = "compact"        # those buttons: "compact" or "large"
pinned = []                    # the ids of the text actions shown as buttons (the ticks
                               # of Settings → Selection), e.g. ["text.translate",
                               # "text.summarize"]; the others are in the … menu; empty:
                               # the first one

[selection.apps]               # the quick action per app, keyed like [clipboard.apps]:
"com.apple.Terminal" = "everywhere"      # every selection there, in text fields too
"com.example.Editor" = "off"             # none there
                               # absent: this system's terminals as "everywhere"; a table
                               # you write replaces that list

[launcher]
hotkey = "ctrl+opt+cmd+a"      # opens or closes the launcher window in the centre
                               # of the screen; none by default
files = false                  # search the names of the files in the folders below; while
                               # it is off no folder is read. Absent (the default): off until
                               # the launcher is first opened, which turns it on. An opening
                               # never turns on a written false, and one by an agent chooses
                               # nothing: neither this nor the folders
folders = ["/Users/me/Documents"]   # those folders, as absolute paths, with the folders
                               # inside them; a network disk inside one needs an entry of
                               # its own. Absent (the default): the next opening of the
                               # launcher writes your Desktop, Documents and Downloads
                               # folders here, those that exist, unless files = false is
                               # written; until then nothing is searched. A folder added in
                               # Settings before that is written after those three. Adding
                               # one there also writes files = true if files is absent.
                               # [] searches nothing, and with files = true Files in the
                               # launcher offers those three folders. A removed one takes the opened files in it
                               # out of launcher/usage.json: at once, or when the launcher is
                               # turned on again. One removed while the app is closed (or
                               # with the launcher off until the app closes) does so only
                               # when files are searched and every folder left in the list
                               # can be read. On Windows write paths in single quotes:
                               # 'C:\Users\me\Documents'. An agent can read both settings
                               # but not change them
recent = true                  # with an empty field, Files in the launcher offers up to 5 files
                               # you opened, changed or added lately; false: none until you
                               # type. An agent can read it but not change it

[popover]
quick = ["launcher.window", "audio.output_mute", "audio.mic_mute", "awake.keep", "color.pick"]

[island]
hotkey = "ctrl+opt+cmd+i"      # none by default
sections = ["audio", "clipboard"]   # the island's tabs in this order, not [general]
                                    # tab_order; absent: dictation, agent_hub, clipboard
                                    # and audio
                                    # (those that run; none of them: the first tab)
quick = ["launcher.window", "audio.output_mute", "monitor.gpu"]
widgets = ["cpu", "memory", "media", "timer"]
wide_widgets = ["media"]
activities_in = "tray"         # where a running timer and keep awake show: "tray" (the tray /
                               # menu bar icon) or "island" (beside the notch)
tray_attention = false         # true: an info, warning or error sign beside the tray icon
                               # while something needs attention

[agent_hub]
claude_usage = true            # Claude Code's usage limits and sessions in the Agents tab,
                               # through a status line and hooks in Claude Code's settings
try_asking = false             # hide the example requests under a connected agent's card

[window]
home_widgets = ["cpu", "gpu", "memory", "media"]   # absent: cpu, gpu, memory; [] for none
home_wide_widgets = ["media"]

[monitor]
cards = ["gpu", "cpu", "memory"]
wide = ["gpu"]

[audio]
listen_mic = false             # the sound panel shows the microphone level (it records while
                               # the panel shows); off: the panel does not listen to the
                               # microphone (a dictation still records when you start it)
allow_call_apps = false        # Zoom, Teams, FaceTime and other call apps can be controlled
                               # like any app and are lowered while a dictation records (may
                               # break echo cancellation); off: never touched
boost_above_100 = false        # Windows: allow per-app volume above 100 % (delays the app's
                               # sound by 20–40 ms; needs build 20348 or later)
master_equalizer_on = false    # one equalizer for every app without its own (macOS 14.4,
                               # Windows from build 20348). While it is not flat, Toolcrab
                               # captures the sound of these apps and plays it again: the
                               # sound can crackle under heavy load, and it can come a little
                               # late (20–40 ms on Windows, where the volume mixer also shows
                               # these apps at about 0 %). A line in the master's equalizer
                               # row says so while it plays.
                               # Off: the master's curve is kept but not played. When this
                               # line is missing and a master that is not flat is saved from
                               # an older version, Toolcrab turns it on at the start
layout = "strips"              # the mixer in the island and the main window: "strips"
                               # (vertical faders side by side) or "rows" (one line per
                               # app); the tray panel always shows rows
strip_scroll_to_panel = true   # strips: selecting a strip scrolls to its panel with the
                               # balance and the equalizer
                               # The equalizers are not in this file: they are kept in
                               # audio/volumes.json and set with audio.equalizer and
                               # audio.master_equalizer (macOS 14.4, Windows from build
                               # 20348; not on Linux)
                               # Per app: equalizer (a preset id, "custom" or "points";
                               # absent: follows the master), equalizer_custom (10 whole dB
                               # values) and equalizer_points (at most 10 of { hz, db, q,
                               # kind }). At the top the same for the master:
                               # master_equalizer, master_equalizer_custom and
                               # master_equalizer_points. Also at the top, your own
                               # presets: equalizer_presets, each { id, name, bands } or
                               # { id, name, points }; who plays one has "saved:<id>" as
                               # its equalizer. Set them with audio.preset_save,
                               # audio.preset_rename and audio.preset_delete
                               # The points of the equalizer's Points mode: hz 20 to 20000
                               # (whole Hz), db -12 to 12 in steps of 0.5, q 0.3 to 6 (higher
                               # is narrower; a shelf at most 0.71), kind "peak", "low_shelf"
                               # or "high_shelf"

[processes]
agent_stop = false             # let MCP agents stop processes (processes.stop)

[agents]                       # what MCP agents may do; agents cannot change these over MCP
privacy_write = false          # let agents change privacy settings (passwords, privacy mode,
                               # screen capture, app rules, the clipboard or island on / off)
reveal_passwords = false       # let agents read likely passwords in full (clipboard get --reveal)
                               # and copy them (clipboard copy)

[agents.permissions.codex]     # one per agent (unnamed: every agent without a known id)
decision = "allowed"           # allowed or denied; absent: not asked yet
clipboard_reads = false        # may it read the clipboard history (clipboard list / get)

[homebrew]
check_every_hours = 6          # background check; 0 = only on open and Refresh
attention = true               # count the updates in the attention indicator

[update]                       # Toolcrab's own update; agents may read these, never change them
check = true                   # look for a new version now and then (GitHub's release list)
check_every_hours = 24         # 1 to 168
automatic = false              # download and prepare a new version without asking; the
                               # restart is still asked
move_declined = ""             # macOS: the copy whose "Move to Applications?" got Not now

[dictation]
hotkey = "ctrl+opt+cmd+d"      # starts and stops a dictation; none by default
languages = ["en", "uk"]       # the languages you dictate in (default: en)
model = "turbo-q5_0"           # speech model: "turbo-q5_0", "turbo" or "small-q5_1"; a new
                               # install picks turbo-q5_0 on Apple silicon with 8 GB or
                               # more, small-q5_1 elsewhere
after_stop = "paste"           # "paste", "paste_and_send" (then Enter) or "review" (edit first);
                               # decided when you stop, a later change is for the next one
audio_days = "7"               # keep recordings "1", "7", "30" days or "forever"; text stays
prompt_days = "7"              # a dictation pasted into another app is tagged Prompt and
                               # deleted whole, text included, "1", "7", "30" days after
                               # its last paste, from the list too; "forever" keeps it;
                               # for both, another word, a value that is not a string or
                               # a config file that cannot be read (until you set it)
                               # deletes nothing
auto_actions = ["clean_up"]    # text actions run after each stop (see dictation.actions);
                               # where the panel cannot show (KDE, sway Wayland) the result,
                               # or after a failure the text as it stands, is pasted
send_preview = false           # with "paste_and_send" and auto_actions: show the result for
                               # 2 seconds before it is pasted and sent; a value that is not
                               # true or false counts as true
duck_others = true             # other apps play quieter while a dictation records (needs
                               # per-app audio; music production apps are not changed, call
                               # apps only with [audio] allow_call_apps)
duck_percent = 20              # 0 to 100: percent of each app's own volume while lowered;
                               # 0 = silent

[read_aloud]                   # only where the voice model runs (a Mac with Apple silicon)
keep = "five_minutes"          # how long the voice model stays in memory after it reads:
                               # "at_once", "five_minutes" (without a reading) or
                               # "while_running" (while the app runs); an idle model goes
                               # sooner when another model needs the memory
speed_percent = 100            # 50 (half as fast) to 200 (twice as fast); the pitch stays;
                               # a value out of range reads at 100
default_language = "auto"      # for text whose language cannot be told: "auto" (the app's
                               # language when the voices speak it, else "en") or one of
                               # "en", "de", "es", "fr", "it", "pt", "ru", "uk"
duck_others = true             # other apps play quieter while a reading sounds; a pause
                               # gives them back (needs per-app audio; music production apps
                               # are not changed, call apps only with [audio] allow_call_apps)
duck_percent = 20              # 0 to 100: percent of each app's own volume while lowered;
                               # 0 = silent
voice_<language> = "auto"      # one per language: voice_en, voice_de, voice_es, voice_fr,
                               # voice_it, voice_pt, voice_ru, voice_uk; the voice the
                               # language is read in: "auto" (the recommended one, its
                               # first female voice) or the id of one of its voices, such
                               # as voice_ru = "ru-m2"; any other word reads as "auto";
                               # a change applies from the next reading
portuguese_numbers = "auto"    # whose number words Portuguese is read with: "auto" (by the
                               # system's first language: Portugal's for pt-PT and the regions
                               # Unicode CLDR groups with it, else Brazil's), "brazil" (16 is
                               # "dezesseis") or "portugal" ("dezasseis"); any other word
                               # reads as "auto"; a change applies from the next reading

[text]
model = "gemma-4-e4b"          # the text model the text actions run on: "gemma-4-e2b",
                               # "gemma-4-e4b" or "gemma-4-12b"
keep = "five_minutes"          # how long the text model stays in memory after it answers:
                               # "at_once", "five_minutes" (without an answer) or
                               # "while_running" (while the app runs); an idle model goes
                               # sooner when another model needs the memory
translate_to = "auto"          # the language a selected text is translated into: "auto"
                               # (the first of the system's languages that is not the
                               # text's own) or the language code last picked in the
                               # text window's Translate menu; any other word reads as "auto"

[color]
history_limit = 50             # 1 to 500: colours the history keeps; older ones are dropped;
                               # a value that is not a whole number, or a config file that
                               # cannot be read (until you set it), keeps 500

[timer]
sound = true                   # a system sound when a timer ends
default_minutes = 25           # 1 to 1440: what the quick-strip button starts
presets = [5, 10, 15, 25, 45]  # minutes of the preset buttons, at most 8; each
                               # is an action in the launcher too
keep_done = "1d"               # a finished timer leaves the list "1h", "1d" or "7d" after
                               # it ended (or after its end was announced, when that was
                               # later: sleep, app closed); "forever" keeps it until you
                               # remove it; a pinned timer (timer.pin) always stays, and
                               # an unpinned one goes that long after the unpin; another
                               # word, or a config file that cannot be read (until you set
                               # it), keeps them all
```

## Config version

The app writes the top-level `config_version`: the number of migration steps applied to the
file (a missing key is 0). When a new version renames or removes a key, its steps change the
file at start: the old file is kept beside it as `config.toml.v<old version>` (such as
`config.toml.v0`; `.1`, `.2` and so on when that name is taken), then the changed one is saved.
When that copy cannot be made, nothing is saved and an attention item says changes apply for
this session only; its Try again makes the copy, then saves. A file the steps leave as it is,
and a new install, get the number with the next save. A file of a newer version is left as it
is.

## Hotkeys

A `hotkey` is modifiers and one key joined by `+`, in any order and case: `ctrl+opt+cmd+v`,
`shift+f5`. One modifier named twice is a double tap of it, on either side: `opt+opt`.
`left_` or `right_` before both names makes it that key's only: `right_cmd+right_cmd` reacts to
the right Command key and not to the left one. Double taps work on macOS and Windows.

## Clipboard passwords

A copy that looks like a password, a token or a private key (also inside longer text, such as
`password=…` lines or a link like `postgres://user:password@host`) is handled by
`[clipboard] passwords`:

| Value | What happens |
| --- | --- |
| `skip` (default) | Not saved, and an earlier unpinned copy of the same text that was saved unmarked (say, while detection was off) is deleted too. The bar above the history can keep it for 10 seconds; the closed island says "Password not saved". |
| `mark` | Saved and marked: shown as dots (an eye shows it in that window), with Keep and Delete, highlighted in amber, hidden from search, the CLI and MCP. |
| `expire` | Like `mark`, and deleted 5 minutes after the copy unless you keep or pin it. |
| `off` | No detection: saved like any other text. |

- The attention indicator counts such copies (`password_signal`).
- A copy you keep, from the bar or the entry, is a normal entry: shown in full, also to the
  CLI and agents.
- Copies an app marks as concealed, transient or auto-generated are never saved, whatever the
  value: [nspasteboard.org](http://nspasteboard.org) types on macOS,
  `ExcludeClipboardContentFromMonitorProcessing` and `CanIncludeInClipboardHistory=0` on
  Windows, `x-kde-passwordManagerHint` on Linux.
- A likely password Toolcrab copies back is marked concealed, so other clipboard managers skip
  it too.

**App rules.** A copy counts for the app it names as its source, else for the app in front.
When you switched apps since the last check (0.8 s), both apps' rules apply and the stricter
one wins.

## Ids

| Used in | Ids |
| --- | --- |
| `[features]` | `clipboard`, `launcher`, `audio`, `island`, `awake`, `color`, `monitor`, `processes`, `homebrew`, `dictation`, `agent_hub`, `timer`, `media`, `read_aloud`, `text` |
| `[popover] quick`, `[island] quick` | `launcher.window`, `audio.output_mute`, `audio.mic_mute`, `awake.keep`, `color.pick`, `monitor.gpu`, `monitor.memory`, `timer`, `media`, `audio.output`, `clipboard.privacy`, `dictation.dictate`, `read_aloud.read_selection`, `read_aloud.read_clipboard` |
| `[island] widgets`, `[window] home_widgets` | `cpu`, `gpu`, `memory`, `media`, `timer`, `output` |

- A widget shows only while its feature runs.
- The timer and the media controls also show in a quick strip by themselves while a timer
  exists or something plays.
