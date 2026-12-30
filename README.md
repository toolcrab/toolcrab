# Toolcrab

Toolcrab is a small desktop utility for macOS, Windows and Linux, written in Rust with GPUI and
gpui-component. It keeps a searchable clipboard history, sets the volume of each app that plays
sound, turns speech into text on your computer, shows buttons by the text you select on macOS
and Windows (copy, paste, read aloud, translate, summarize), and bundles a few other everyday
tools. Most actions are also commands for the terminal (`toolcrab …`), and AI agents get the
ones you allow (`toolcrab mcp`).

Project page and downloads: <https://toolcrab.github.io/toolcrab/>

Toolcrab lives in the tray: the menu bar on macOS, the notification area on Windows, the
panel's status icons on Linux. Launching it (on macOS also clicking its Dock icon) opens the
main window with the tools and the settings. Closing the window keeps the app running.

**Status:** early. Builds for macOS (Apple silicon, 14.4 or later), Windows (x64, ARM64) and
Linux (x86_64, aarch64; .deb and AppImage, Ubuntu 24.04 or newer) are on the
[releases page](https://github.com/toolcrab/toolcrab/releases). From 0.1.3,
the macOS app is signed with a Developer ID and notarized by Apple, so it opens with a normal
double click. On macOS, open the `.dmg` and drag Toolcrab to Applications in its window
(0.1.3 and earlier come as a `.zip`: unzip it and move the app there). With Homebrew: `brew install --cask toolcrab/tap/toolcrab` (the [tap](https://github.com/toolcrab/homebrew-tap) follows the latest release; the app still updates itself). The Windows and Linux builds are not signed yet: see [CHANGELOG.md](CHANGELOG.md)
for how to open them. You can also build from source (below).

To remove Toolcrab, run `toolcrab uninstall` on macOS or Linux. It asks first, then takes this copy
of Toolcrab out of your agents, quits it, removes its entries in the system, deletes the models and
updates it downloaded and last removes the app. Your settings, history and recordings stay.

- **macOS:** `/Applications/Toolcrab.app/Contents/MacOS/toolcrab uninstall` moves the app to the
  Trash.
- **Linux, AppImage:** run the AppImage file itself with `uninstall`; the file is deleted.
- **Linux, `.deb`:** run `toolcrab uninstall`, then `sudo apt remove toolcrab`.
- **Windows:** use the normal uninstaller; it does the same clean-up first, the downloaded models and
  updates included.

Another copy of Toolcrab keeps its entries, so run it from each copy you remove. If you delete the
app another way (the Trash, `brew uninstall --cask toolcrab` with Homebrew, only
`sudo apt remove toolcrab`), a window usually asks whether to remove what is left in your agents and
at login, and the downloaded models and updates. The steps, the options and the limits:
[docs/cli.md](docs/cli.md#removing-toolcrab).

## Features

| Feature | What it does |
| --- | --- |
| Clipboard history | Text, links, images and files, newest first, with search and pinned entries. Choosing an entry can paste it into the active app. |
| Launcher | The installed apps and Toolcrab's own actions (keep awake, a timer, the colour picker) as tiles, the most used first. A few letters find one, also with a small typo; a click or Enter opens or runs it. All / Apps / Actions / Files filter the list, a microphone button takes the search by voice (with Dictation on), and a hotkey opens it in the centre of the screen (Settings → Launcher). It also finds files by name in your Desktop, Documents and Downloads and in the folders you add, lists them by time, with a strip of bars to pick one, and offers the latest ones to continue with. The launcher window shows a picture of the selected file, and on macOS you can drag a file out into another app; see below. |
| Audio mixer | Each app that uses audio, with its own volume (0 to 200 %), mute, left/right balance and a live level. An equalizer with presets, ten sliders or up to 10 points on a graph (macOS, Windows): one per app, and a master one for every app without its own (off by default). Save up to 12 curves as your own presets, under names you choose. Rows or vertical strips in the island and the main window (Settings → Audio); the tray panel always shows rows. |
| Per-app output | Play one app on a chosen output device; switch the system output device and set its balance. |
| Mute buttons | Mute all sound (the system output mute) and the microphone. |
| Keep awake | Keeps the display and the system awake while it is on. |
| Colour picker | A loupe, several text formats, a contrast check and a history. |
| System monitor | CPU, GPU, memory and swap with a short history, and the models Ollama or LM Studio have loaded. |
| Timers | Several countdowns at once, kept on wall-clock time across sleep and restarts, with a notice and a sound. |
| Media controls | Play / pause, next and previous, like the keyboard's media keys. |
| Dictation | Speak, and the speech becomes text on this computer (whisper.cpp). See below. |
| Read aloud (Mac with Apple silicon) | Reads the selected text or the clipboard aloud in a voice on this computer. See below. |
| Buttons at the selection (macOS, Windows) | Copy, Paste (the clipboard over the selection, in text you can edit), Read aloud, Translate and Summarize next to the text you select in any app, grouped by service; a service with several actions shows its pinned ones and a "…" menu of all of them, and ⚡ chooses what happens at every selection. Translate and Summarize open a small window where the answer grows, with Undo, Cancel, a language menu, and Copy, Paste and Read aloud for the text shown (the last two where they can work). Read aloud is on a Mac with Apple silicon only; on Windows Translate and Summarize are slower than on a Mac. |
| Text | The text model on this computer (Gemma 4 E4B by default, through llama.cpp), downloaded once in Settings → Text model. Translate and Summarize at a selection and Dictation's text actions run on it. |
| Processes and ports | What listens on a port and what uses CPU or memory, with a safe Stop (then Force stop). |
| Homebrew (macOS, Linux) | The packages you installed and which are outdated, with Upgrade and Update Homebrew after a confirmation. It checks on open, on Refresh and every few hours, with `brew outdated` / `brew info`, after `brew update` when the package index is older than the check interval (6 hours unless you change it). It never installs or upgrades by itself. |

**Clipboard passwords.** A copy that looks like a password, a token or a private key (also
inside longer text, such as `password=…` lines) is not saved by default. The bar above the
history can keep it for 10 seconds. `[clipboard] passwords` can instead save it masked, and
optionally delete it after 5 minutes ([details](docs/configuration.md#clipboard-passwords)).
Copies an app marks as concealed or transient (a password manager, for example) are never
saved, and a likely password Toolcrab copies back is marked concealed too, so other clipboard
managers skip it.

**Files in the launcher.** From the first time you open the launcher, it searches the names of the
files in your Desktop, Documents and Downloads folders; before that it reads no folder. macOS may
ask you about each of the three then. One that does not exist is left out. Settings → Launcher
switches the search off or changes the folders, and an opening never undoes that. A folder you add
there before the first opening joins the three, and all of them are searched at once. The search
reads the names, dates and sizes of what is in them, never the content, and downloads nothing from
the cloud. That list is kept in memory only; Toolcrab stores just which files you opened from the
launcher (at most 500), how often and when last, to put them higher and to offer them again. A click
or Enter opens a file; one that could run something is shown in its folder instead. The best match
stands on top, the others under headings by time; a click on a heading, or on a bar of the strip
above the files, lists the files of that time alone. All and Files also understand a phrase in any
of ten languages, such as `pdf from last week about the invoice`: one kind of file, told by its
extension, and one time (today, yesterday, the day before yesterday, the past 7 days, last month, a
month by name, this week, month or year, last year, the weekend, a weekday as in `on friday` and
`since friday`, a number of days, weeks or months as in `3 days ago` and `last 2 weeks`, or a year
as in `from 2023`; a year alone, as in `invoice 2023`, stays a part of the name); the other words
must be in the name. The row Understood shows both, and a click on one, or double quotes around the
words, makes them a part of the name again. When a phrase finds no file, the whole text is searched
as a name. A word it does not know stays in the name, so the list can be empty. Before you type,
Files offers up to five files you opened, changed or added in the last 30 days; Settings → Launcher
turns that off. On macOS you can drag a file from its row into another app. In the launcher window a
pane beside the list shows the selected file with its date, its size and a picture. The system makes
that picture on this computer (Quick Look on macOS; on Linux only one it already has; none on
Windows), and nothing is sent anywhere. Before you type, it shows only after you press an arrow key.
The launcher never asks for the picture of a file that is still in the cloud. Hidden files and some
folders, such as `node_modules`, are left out; Settings → Launcher lists them. There is no command
for it: neither the CLI nor an agent can search or open your files through the launcher
([settings](docs/configuration.md)).

**Dictation.** Press the button or a hotkey, speak, stop. The text is copied, pasted into the
app in front, pasted and sent with Enter, or first shown in a small panel to edit. The list of
dictations has search, tags, editing, Try again and the recording to play back (kept 7 days by
default; the text stays). A dictation pasted into another app is tagged Prompt and deleted
whole, text included, after 7 days, unless Settings → Dictation → Keep prompts says Forever. Text actions such as "Clean up", "Summarize" and "Translate" rewrite
a dictation with a local language model (llama.cpp); you can change them and add your own.
Replacements ("heard → written", with built-in spellings of product names) fix words. Voice
commands such as "new line" or "stop recording" work in every dictation language out of the
box; add your own phrases and your own commands. The models are downloaded once from Hugging
Face, when you ask for them; after that nothing leaves the computer.

**Read aloud.** The module is on: the quick strip of the tray popover and the island has Read
selection and Read clipboard on a Mac with Apple silicon, and nothing is downloaded until you
ask for the voice model in Settings → Read aloud (about 630 to 900 MB, once; for non-commercial
use only, CC BY-NC 4.0). Turn it off in Settings → Modules. Pause reading (Resume reading while
paused) and Stop reading show in the quick strip by themselves while a reading runs. Until the
voice model can read (not downloaded, still downloading, starting) the two buttons are greyed
out and their tooltip says why. A short sound says that the reading starts, another one when
there is nothing to read or it failed, and a third at the end when the text was cut (after
20,000 characters). When a reading is refused or fails, a system notification also says why, so
VoiceOver reads the reason. Read selection reads the text selected in the app you were in; an
app that gives its text only through Copy needs Copy first, then Read clipboard. On macOS, Read
aloud among the buttons at a selection, and the quick action of Settings → Selection set to Read
aloud (`[selection] quick_action = "read_aloud"`), start a reading too. While a reading
runs, a player bar shows at the bottom centre to the end; until the first sound, after a move
until that part sounds, and when the sound ran out before the next part is made, it shows
"Preparing speech…" with a spinner. A heading is read
apart from the text under it, also on web pages. The bar shows the language, the whole text in a
scrolling area that follows the part being read, marked (a click on a sentence goes to the part
it is in), and a place line with a counter such as "3 / 12"; a click on the line goes to that
part. Its buttons are Previous, Repeat, Speed (the speeds of Settings), Pause / Resume and Stop,
with Close at the top right. The bar never takes the keyboard focus. A reading that ends while
the pointer is over the bar leaves it up with its text, for Repeat, until 2 seconds after the
pointer left it; Close or Escape takes it away (Escape in other apps needs Accessibility). It
takes the place of a dictation's review. When the bar goes, the review comes back with its text
if the app you dictated into (or Toolcrab) is in front; if another app is in front by then, the
review closes as on a switch of apps, and the text stays in the dictation list. A new recording
ends the reading. A reading paused for 5
minutes ends by itself. While a reading sounds, other apps play quieter (Lower other apps while
reading aloud, with Per-app audio on). Settings → Read aloud also sets how long the voice model
stays in memory, the reading speed (0.5× to 2×), the language of text whose own cannot be told
(English, German, Spanish, French, Italian, Portuguese, Russian, Ukrainian) and, under Voices,
one voice per language with a play button (Play sample) at the right of the row, greyed out
until the voice model is ready; every voice's sample is a recording built into the app, so Play
sample plays at once without loading the voice model; a new voice applies from the next reading. Agents can see whether it can read and manage the voice
model, and stop a reading, but never start, pause or move one, or see the text.

**Where it shows:**

- **Tray popover:** a left click on the tray icon opens a quick strip of buttons, one tab per
  feature, and Settings, Quit and "Open in window". Without a tray (a Linux desktop with no
  status icons) the app runs with its main window and its hotkeys.
- **The island:** a black shape on the notch, a thin strip at the top centre on screens
  without one (a Mac without a notch, Windows, Linux). It opens like the iPhone's
  Dynamic Island, with its own quick strip, widgets and the tabs you choose. Closed, it shows
  short notices ("Copied", the volume). A running timer and keep awake show in the tray icon
  (the menu bar on a Mac) instead; `[island] activities_in = "island"` moves them to the island.
- **Main window:** laid out like System Settings. Tools has Home (your name, read from the
  system and never saved; system info, attention items and widgets) and one page per running feature; Settings has General, Modules (one switch per
  feature) and a page per feature. While nobody can see the window it reads nothing from the
  system.
- **Attention:** a warning icon with a count while something needs you, such as Homebrew
  updates, a missing permission or a speech model to download. A click lists them.
- **Updates:** Settings → About checks GitHub for a new version. The Windows installer, the AppImage and the macOS app update in place after you confirm; the macOS app does so from a folder you can write, such as Applications, and only after it checked the new app's Developer ID signature and notarisation. The `.deb`, and a macOS app run from Downloads or the disk image, open the download page. Dragging the app to Applications in the `.dmg` window is the normal way in; a copy started from elsewhere offers once to move itself there.
- **Launch at login:** on by default (Settings → General). Toolcrab then starts with only its
  tray icon; `toolcrab --background` does the same by hand. Where no tray icon shows within a
  few seconds (GNOME without the AppIndicator extension), it opens its main window instead.

### What differs per OS

Toolcrab asks the system at start what it offers. What the system lacks is hidden or shown
as "Not available on this system", never a switch that does nothing. `toolcrab doctor` prints
what this system offers.

| | macOS | Windows | Linux |
| --- | --- | --- | --- |
| Per-app volume | needs macOS 14.4 | above 100 % needs build 20348 and `audio.boost_above_100` (adds 20–40 ms delay) | PulseAudio or PipeWire (`pipewire-pulse`) |
| Default device, per-app output | yes | undocumented Windows interfaces; hidden when missing | yes |
| Equalizer per app and master | needs macOS 14.4 | needs build 20348 (adds 20–40 ms delay) | no |
| Media controls go to | the system's media keys | the current media session | the MPRIS player |
| Play / pause per mixer row | no | yes | yes |
| Homebrew | yes | no | yes |
| Colour loupe | system loupe | Toolcrab's own | desktop portal |
| Clipboard history | yes | yes | needs X11 or XWayland; on Wayland only XWayland apps name their app |
| Island | yes | yes | X11 session, or GNOME on Wayland (through XWayland) |
| Hide windows from screen capture | yes | yes | no |
| Dictation panel at the text caret | yes | yes | no |
| Read aloud | Apple silicon | no | no |
| Buttons at the selection | yes | where the app tells Windows its selected text (not the VS Code editor); not in apps run as administrator | no |
| Hotkeys, pasting | yes | yes | through the desktop portal, where it offers them |
| Keep awake | yes | yes | through the desktop portal, else the session's screensaver interface (KDE, Xfce) |

On Linux the hotkeys need the desktop portal's global shortcuts (GlobalShortcuts). Desktops
whose portal lacks them, such as Xfce, Cinnamon, MATE and i3, get no Toolcrab hotkeys: the
hotkey rows in Settings say "The desktop offers no global shortcuts." Everything else works
from the tray, the island and the main window, and the commands the hotkeys run are also in
the CLI, so the desktop's own keyboard settings can bind one, such as
`toolcrab dictation toggle` or `toolcrab island open clipboard`.

## Requirements

- macOS 14.4 or later, Windows, or a Linux desktop with X11 or XWayland.
- The Linux packages need Ubuntu 24.04 or newer. They are built on Ubuntu 24.04 (glibc 2.39), so
  another distribution needs glibc 2.39 or newer: Debian 13 works, Debian 12 and Ubuntu 22.04
  do not.
- The AppImage holds only the program and, like the `.deb`, takes its libraries from the
  system: where one is missing it does not start. On Debian / Ubuntu they come with
  `sudo apt-get install libasound2t64 libfontconfig1 libfreetype6 libwayland-client0 libx11-6
  libx11-xcb1 libxcb1 libxkbcommon0 libxkbcommon-x11-0 libvulkan1 mesa-vulkan-drivers`.
  Elsewhere, install the packages that hold `libasound.so.2`, `libfontconfig.so.1`,
  `libfreetype.so.6`, `libwayland-client.so.0`, `libX11.so.6`, `libX11-xcb.so.1`, `libxcb.so.1`,
  `libxkbcommon.so.0`, `libxkbcommon-x11.so.0` and `libvulkan.so.1`, and a Vulkan driver for the
  graphics card.
- Rust. `rust-toolchain.toml` pins the version, and `rustup` installs it on the first build.
- CMake, a C and C++ compiler and libclang, to build whisper.cpp and llama.cpp from source:
  - macOS: the Xcode Command Line Tools and CMake (`brew install cmake`).
  - Linux (Debian / Ubuntu, as CI): `sudo apt-get install pkg-config cmake libclang-dev
    libasound2-dev libfontconfig-dev libfreetype6-dev libwayland-dev libx11-dev
    libx11-xcb-dev libxcb1-dev libxkbcommon-dev libxkbcommon-x11-dev`.
  - Windows: the MSVC C++ build tools, CMake and LLVM (for libclang).

## Build and run

```sh
cargo run -p toolcrab           # start the app from the build directory
cargo test --workspace          # run the tests
```

The bundle carries the speech helper `toolcrab-tts` beside the app (macOS only for now). A dev
run with `cargo run -p toolcrab` has it only after `cargo build -p toolcrab_tts_helper`, or with
`TOOLCRAB_TTS_HELPER` set to a helper elsewhere.

On macOS, build a signed bundle:

```sh
scripts/create-dev-cert.sh      # once per machine: a self-signed "Toolcrab Dev" identity
scripts/bundle.sh               # build target/debug/Toolcrab.app (--release for a release build)
scripts/bundle.sh --optimized   # the same dev bundle with release-optimised binaries (speed, audio)
open target/debug/Toolcrab.app
```

macOS remembers privacy permissions per app signature. Without the dev identity
`scripts/bundle.sh` signs ad hoc, and every rebuild asks for the permissions again. The script
adds one certificate to your login keychain only.

- **App icon:** the source is `bundle/icon/toolcrab.png` (1024×1024). After replacing it, run
  `scripts/make-icon.sh` to regenerate `bundle/icon/Toolcrab.icns`.
- **Linux:** after `cargo build`, `scripts/install-linux-dev.sh` installs a desktop entry and
  the icon of the debug build for your user; `--remove` takes them away.
- **Windows:** the build makes `toolcrab.exe` (the app, also started by MCP clients) and
  `toolcrab-cli.exe` (the same commands for a terminal window).
- **Tests on Linux and Windows:** the tests of English UI texts and the golden files hold the
  macOS words. Run them with `TOOLCRAB_OS_WORDS=macos`, as CI does.

Only one instance runs at a time. A second start finds the first on its socket (a named pipe
on Windows) and exits. Opening the bundle again shows the running app's main window.

## Permissions

| OS | Permission | Needed for | Without it |
| --- | --- | --- | --- |
| macOS | Accessibility | pasting an entry or a dictation into the active app; media keys; placing the dictation panel at the caret; Read selection; the buttons at a selection and the quick action of Settings → Selection | choosing an entry only copies it; the media buttons say what they need; Read selection sounds its error cue and a notification says why; the buttons and the quick action do nothing and the island warns |
| macOS | Screen & System Audio Recording | other apps' volume and levels (the audio is never recorded or stored) | the mixer points to this pane |
| macOS | Microphone | dictation and the microphone level, asked at the first recording | no dictation; the dictation and the mixer point to this pane |
| macOS | General → Login Items | starting at login (on by default) | the General page and the island say it is off; the button opens Login Items |
| macOS | Files & Folders | the launcher's file search, asked when a searched folder that macOS protects (Desktop, Documents, Downloads, another disk) is first read, for the first three at the first opening of the launcher, which stays open while you answer | the files in that folder are not found; the launcher (under All and Files), Settings → Launcher and Settings → General name the folder, also one inside another folder of the list, with a button to this pane; find Toolcrab in its list and allow it. The launcher's second button, “Don't search these folders”, takes the refused folders out of the list instead |
| Linux | desktop portal (asked once) | pasting into other apps, hotkeys | those are off |
| Linux | the desktop's screenshot portal | picking a colour | a refused pick changes nothing and a notice says why |
| Linux | the desktop's startup apps | starting at login (on by default) | the General page and the island say it is off; the button turns it back on |
| Windows | Microphone access, and Let desktop apps access your microphone | dictation and the microphone level | a recording that does not open says the microphone is blocked; the dictation and the mixer point to this page |
| Windows | Startup apps | starting at login (on by default) | the General page and the island say it is off; the button turns it back on |
| Windows | none | the buttons at a selection and the quick action of Settings → Selection | — |

On macOS the panes are in System Settings → Privacy & Security. Toolcrab shows the
Accessibility prompt only when you click a button for it. A button that asks for a
permission shows the system's prompt while the system can still show one, and otherwise opens
that permission's pane; a permission you grant there shows in Toolcrab within a second,
without a restart. The General page's Permissions group lists every permission the features
you turned on need, and the island warns about each one that is missing. While macOS
refuses a folder the launcher searches, the group also has the row "Files and folders", which
names it and has the button to the Files & Folders pane; the island does not warn about it. The
launcher and Settings → Launcher name each refused folder too: one of the list, or Desktop,
Documents or Downloads inside one of them. A folder inside one of
these three goes by the name of that one, as in System Settings.
Everything else needs no permission.

**Known issue:** on recent macOS the Accessibility pane may not list Toolcrab after the
prompt. Add it by hand: click "+" in that pane and choose `Toolcrab.app`. After an update
the pane may show Toolcrab as on while the new build is not allowed (macOS counts each build
as another app); the Accessibility rows then say to remove it with "−" and press Allow again.

## Configuration

Settings live in `config.toml`: `~/Library/Application Support/toolcrab/` on macOS,
`$XDG_CONFIG_HOME/toolcrab/` (usually `~/.config/toolcrab/`) on Linux, `%APPDATA%\toolcrab\`
on Windows. The settings pages write it; you can edit it by hand while the app is stopped. For
example:

```toml
[features]
processes = false              # every feature is on unless listed as false

[clipboard]
passwords = "expire"           # "skip", "expire", "mark" or "off"

[dictation]
hotkey = "ctrl+opt+cmd+d"
after_stop = "review"          # "paste", "paste_and_send" or "review"
```

The file locations, data folders, backups, an example of the keys and every id:
[docs/configuration.md](docs/configuration.md).

**Log.** Toolcrab writes problems and a start line per run to `toolcrab.log` in its state folder (at most about 2 MB),
never your clipboard, dictations, typed text or settings values. About → Log shows the file
(its folder on Windows) and copies its last lines; About → Report a problem opens a GitHub bug
page with the last log lines that fit, which you read before you submit; `toolcrab doctor` prints the path. Details: [docs/configuration.md](docs/configuration.md#log). `toolcrab settings list` lists all settings
with their descriptions.

## CLI and MCP

With the app running, `toolcrab --help` lists the commands (`toolcrab-cli` in a Windows
terminal). `toolcrab --version`, `toolcrab doctor`, `toolcrab report`,
`toolcrab disconnect-agents` and `toolcrab uninstall` work without the app.

```sh
toolcrab clipboard list --limit 5    # the five newest clipboard entries
toolcrab audio set Music 50          # play Music at half its volume
toolcrab timer start 10m Tea         # a ten-minute timer named "Tea"
toolcrab settings set island.open_delay_ms 1200
toolcrab window open --page island   # the main window on the Island settings page
```

`toolcrab mcp` is an MCP server over stdin / stdout for desktop AI agents. The Agents tab (in
the menu-bar panel, the island and the main window, right after Dictation) connects Claude
Code, Claude Desktop, Codex, OpenCode and Hermes Agent with one button, and shows the last
calls of each connected agent; an orange dot on its icon means no agent is connected yet.
Toolcrab works in the Codex CLI and the Codex IDE extension, which share
`~/.codex/config.toml`; the ChatGPT app's chat does not load local MCP servers. Settings →
Agents has the same rows with Disconnect and the switches. Claude Code's card can also show
its 5-hour and weekly usage and running sessions, through a status line and hooks that Connect
adds to Claude Code's settings (Remove takes them out for good). Each agent needs your
permission, reads the clipboard history only if you allow it, and cannot change privacy
settings, reveal passwords or stop processes until you turn on a switch.

Every command, the exit codes, connecting agents by hand, permissions and the MCP protocol:
[docs/cli.md](docs/cli.md).

## Adding a language

1. `crates/toolcrab_ui/locales/<code>.yml`: every key of `en.yml` (including the
   `gpui_component` block), the same `%{placeholders}`, and the plural forms CLDR wants for
   the language. `cargo test -p toolcrab_ui i18n` lists what is missing.
2. `crates/toolcrab_ui/src/i18n.rs`: an entry in `LANGUAGES` (code, native name, lproj
   folder) and, if the OS tags need it, a line in `system_language`.
3. `bundle/lproj/<lproj>.lproj/InfoPlist.strings`: every usage description of
   `bundle/Info.plist` in the language.
4. `docs/configuration.md`: the code in the `language =` comment.

## Not yet

- No signed Windows or Linux builds.
- No track title or artwork for the media controls (macOS gives apps none).
- No native Wayland backend: on Linux the clipboard and the island work through X11 / XWayland.
- Homebrew: no search, install, uninstall or `brew doctor`. A cask whose upgrade asks for a
  password fails in the app; "Open Terminal" copies the command to run it there.

## Project layout and contributing

The crates and how they fit together, and how to add a feature: [ARCHITECTURE.md](ARCHITECTURE.md).
Changes per version: [CHANGELOG.md](CHANGELOG.md). Reporting a vulnerability:
[SECURITY.md](SECURITY.md).
Code signing policy and how to verify a download: [CODE_SIGNING.md](CODE_SIGNING.md).

## Support Toolcrab

Toolcrab is free and open source, with no paid features. If it is useful to you, a donation helps
its development.

[Monobank jar](https://send.monobank.ua/jar/5dT98qVKc)

<details>
<summary>QR code and card number</summary>

<img src="site/assets/donate-qr.svg" width="180" alt="QR code of the Monobank jar link">

Card number: `4874 1000 3596 0924`

</details>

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
