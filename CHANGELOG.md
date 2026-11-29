# Changelog

What changed in each version of Toolcrab, newest first. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the versions follow
[Semantic Versioning](https://semver.org/). A version with a suffix such as `-beta.1` is a
pre-release.

## [Unreleased]

## [0.1.1] - 2026-11-29

### Fixed

- On macOS, "Allow" for pasting and the island's warning about the missing Accessibility
  permission open System Settings at Accessibility, instead of doing nothing when macOS
  shows no prompt. "Allow" for the microphone does the same: when its prompt was already
  shown, System Settings opens at Microphone.
- A permission you grant in the system's prompt or settings shows in Toolcrab within a
  second, on the settings pages, the media buttons and the island too, not only in the
  dictation's setup.
- On Windows, a microphone turned off in Privacy & security shows in the dictation's setup
  as blocked, with a button to that page, instead of only an error when the recording fails.

## [0.1.0] - 2026-11-29

### Added

- A double-tap hotkey can name a side: `right_cmd+right_cmd` reacts to the right key only.
  Recording a double tap in Settings keeps the side you pressed; on macOS the dictation
  suggestions offer Right ⌘ twice.

### Changed

- Paste-and-send with text actions after stopping sends the text at once by default; the
  two-second preview before sending is a setting (Show the text before sending).
- A voice command is recognised when the speech model writes a word of it a little
  differently, such as "stop recordings and send".

## [0.1.0-beta.2] - 2026-11-29

### Added

- In-app update. Toolcrab looks for a new version from time to time and when you ask. The
  Windows installer and the AppImage update in place; the `.deb` and macOS open the download
  page. Settings → About shows the state, the release notes and the buttons, with "Later" and
  "Skip this version", and the settings to check less often or not at all.
- Error reports. When Toolcrab hits an error, it keeps a report on your computer. Settings →
  About shows it, and "Report on GitHub" opens a prefilled issue page that you read before you
  submit it; nothing is sent automatically. `toolcrab report` does the same from the terminal.
- `update.*` commands for the terminal and for AI agents. Agents may read the status and ask
  for a check; installing, skipping and the `[update]` settings are only yours to change.
- A code signing policy (`CODE_SIGNING.md`): what is signed, by whom, what Toolcrab connects
  to, and how to verify a download.

### Changed

- A shorter README; the settings are described in `docs/configuration.md` and the commands in
  `docs/cli.md`.

### Known limits

- Updates are not signed with a project key yet; a download is checked against the release's
  `SHA256SUMS` only.
- 0.1.0-beta.1 has no updater: update a copy of 0.1.0-beta.1 by hand once, from the releases
  page. From this version on, Toolcrab updates itself.

## [0.1.0-beta.1] - 2026-11-29

The first public pre-release. Known limits:

- The builds are not signed yet. macOS blocks the downloaded app the first time: open System
  Settings → Privacy & Security and choose Open Anyway. Windows warns about an unknown
  publisher: choose More info, then Run anyway.
- No automatic update yet: download a new version from the releases page.

### Added

- Clipboard history: text, links, images and files, with search and pinned entries. Choosing
  an entry can paste it into the app in front. Copies that look like a password are not saved
  by default.
- Audio mixer: each app that plays sound with its own volume (up to 200 %), mute, left/right
  balance and a live level. Play one app on another output device, or switch the system output
  device.
- Dictation: speak, and the speech becomes text on your computer, then is copied, pasted or
  shown first for editing. A list of your dictations with search, and text actions such as
  "Clean up" and "Summarize" that run on a local language model. The models are downloaded
  once, when you ask for them; after that nothing leaves the computer.
- More tools: mute buttons for the sound and the microphone, keep awake, a colour picker, a
  system monitor, timers, media controls, processes and ports, and Homebrew updates (macOS and
  Linux).
- The island: a shape at the top of the screen (on the notch on a Mac that has one) with quick
  buttons, widgets and short notices.
- A tray icon with a quick panel, and a main window with your tools and the settings, where
  each feature can be turned on or off.
- Launch at login, on by default.
- Every action is also a command for the terminal (`toolcrab …`) and for AI agents
  (`toolcrab mcp`). Agents need your permission first.
- 12 languages for the interface.
- Installers: macOS on Apple silicon (a .zip with the app, macOS 14.4 or later), Windows x64
  and ARM64 (an installer for your user only), Linux x86_64 and aarch64 (.deb and AppImage).
