# Changelog

What changed in each version of Toolcrab, newest first. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the versions follow
[Semantic Versioning](https://semver.org/). A version with a suffix such as `-beta.1` is a
pre-release.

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
