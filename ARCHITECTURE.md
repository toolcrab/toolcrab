# Architecture

How Toolcrab is put together: the parts, their contracts and the decisions that are not
obvious from the code. For detail, read the `//!` header of the file named here.

## 1. Overview

Toolcrab is one binary built from a Cargo workspace.

- **One crate per feature.** Each feature (clipboard, audio mixer, timer, …) is a crate with a
  `service` module (logic, threads, files; no gpui) and a `ui` module (GPUI views). The crate
  root holds the `Feature` implementation and its commands. The logic of the text model, the
  dictation and Read aloud is in a service crate each instead (section 2).
- **The binary wires them.** `crates/toolcrab` constructs and registers every feature, builds
  the windows from their views and stores the settings. Feature crates know neither each other
  nor the windows that show them.
- **Every action is a command.** A feature declares `CommandSpec`s and runs them in
  `Feature::handle`. The UI, the CLI and the MCP server use the same commands, so they share
  validation and errors. The one exception is a selection action (`SelectionAction`, section 4):
  it is UI only and gets the selected text in process, so the text never passes through command
  arguments or the agent log. Its id has the `<feature>.<what>` form, but it is not a command.
- **OS calls live in one crate.** `toolcrab_platform` wraps macOS, Linux and Windows behind one
  portable API. Nearly all `unsafe` code and FFI is there (exceptions in section 7).
- **Dictation runs on the machine.** `toolcrab_speech` (whisper.cpp) and `toolcrab_llm`
  (llama.cpp) are engines without UI. So is `toolcrab_tts` (text to speech), which drives the
  `toolcrab-tts` helper process over omnivoice.cpp. Their only network access is a model
  download the user asked for.

## 2. Crate dependencies

From the `[dependencies]` of each `crates/*/Cargo.toml` (dev-dependencies left out).

```mermaid
flowchart TD
    app["toolcrab (binary)"]
    subgraph features["feature crates"]
        clipboard[toolcrab_clipboard]
        launcher[toolcrab_launcher]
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
        read_aloud[toolcrab_read_aloud]
        text_module[toolcrab_text]
    end
    secret[toolcrab_secret]
    subgraph services["service crates"]
        text[toolcrab_text_service]
        dictation_service[toolcrab_dictation_service]
        read_aloud_service[toolcrab_read_aloud_service]
    end
    speech[toolcrab_speech]
    fetch[toolcrab_fetch]
    llm[toolcrab_llm]
    tts_engine[toolcrab_tts]
    kit[toolcrab_engine_kit]
    ipc[toolcrab_ipc]
    core[toolcrab_core]
    platform[toolcrab_platform]
    pulse[pulse-native]
    ui[toolcrab_ui]
    cli["toolcrab_cli (toolcrab-cli)"]
    update[toolcrab_update]
    tts["toolcrab_tts_helper (toolcrab-tts)"]

    app --> features
    app --> services
    app --> ipc
    app --> core
    app --> platform
    app --> ui
    app --> speech
    app --> kit
    app --> llm
    app --> fetch
    app --> update
    ipc --> core
    ipc -- Unix --> platform
    ui --> core
    ui --> platform
    ui --> fetch
    ui --> kit
    core --> platform
    platform -- Linux --> pulse
    clipboard & launcher & audio & awake & color & monitor & processes & homebrew & timer & media & island & dictation & read_aloud & text_module --> core
    clipboard & launcher & audio & awake & color & monitor & processes & homebrew & timer & media & island & dictation & read_aloud & text_module --> ui
    clipboard & launcher & audio & awake & color & monitor & processes & homebrew & timer & media & island & dictation & read_aloud & text_module --> platform
    clipboard --> secret
    dictation --> dictation_service
    read_aloud --> read_aloud_service
    dictation_service & read_aloud_service --> core
    dictation_service & read_aloud_service --> platform
    dictation & dictation_service & read_aloud_service --> speech
    dictation_service & text_module --> llm
    dictation & dictation_service & text_module --> text
    text --> llm
    text --> fetch
    dictation_service & speech & llm & text & tts_engine & read_aloud & read_aloud_service --> kit
    read_aloud & read_aloud_service & text_module --> tts_engine
    dictation_service & read_aloud & read_aloud_service & tts_engine & text_module --> fetch
    speech --> fetch
    speech --> platform
    update --> fetch
    update --> core
    update --> platform
```

Rules the diagram encodes:

- `toolcrab_core` depends only on `toolcrab_platform`, for the capabilities behind
  `Feature::available`. It knows nothing about UI.
- `toolcrab_update` uses `toolcrab_fetch` (HTTP), `toolcrab_core` (`VersionedFile`) and
  `toolcrab_platform` (`spawn_detached`, `AppDirs`); the binary starts its worker in `update.rs`.
- `toolcrab_secret`, `toolcrab_fetch`, `toolcrab_engine_kit`, `pulse-native` and
  `toolcrab_cli` depend on no other Toolcrab crate; `toolcrab_llm` only on
  `toolcrab_engine_kit`; `toolcrab_tts` only on `toolcrab_engine_kit` and, for its model
  files, `toolcrab_fetch`; `toolcrab_text_service` only on `toolcrab_llm`, `toolcrab_engine_kit` and
  `toolcrab_fetch`.
- `toolcrab_text_service`, `toolcrab_dictation_service` and `toolcrab_read_aloud_service` are
  service crates: the work without UI and without a `Feature`. A service crate depends on no
  feature crate and not on `toolcrab_ui`; a feature may depend on it as on an engine crate. The
  binary builds each service once (`Services` in `features.rs`), and every user gets a clone of
  that one instance. The module named after a service (`toolcrab_text`, `toolcrab_dictation`,
  `toolcrab_read_aloud`) starts and stops it; while it is off, the service does nothing for
  anyone.
- `toolcrab_tts_helper` depends on no Toolcrab crate and no crate depends on it: it links its
  own ggml (omnivoice.cpp), which must never meet the app's in one binary.
- A feature crate never depends on another feature crate or on the binary. What one feature
  needs of another goes through a service crate or `toolcrab_ui` (the media controls read the
  mixer's apps through `toolcrab_ui::playback`; a field hears one spoken phrase of dictation through
  `toolcrab_ui::phrase`).

## 3. Crates

| Crate | Responsibility |
| --- | --- |
| `toolcrab` | Entry point and menus (`main.rs`), the one feature list (`features.rs`, with the one memory `Budget` the features' model holders share and the three services, `TextService`, `DictationService` and `ReadAloudService`, each built once in `Services` and given to its module, the Text module registered right before dictation; the dictation service also gets the text service), tray and hotkeys, popover, launcher window, island glue, widget panels, quick strip, main window and Home, Settings window, attention, settings / window / widget commands, CLI client, MCP server, agent registration (`agents.rs`), the uninstall (`uninstall.rs`) and the removal watcher (`removal_watcher.rs`; both in section 7), the in-app update (`update.rs`: worker, `update.*` commands, `[update]` settings; `update/view.rs`: About panel and attention items as pure functions of `Status`), `toolcrab doctor` (`doctor.rs`), the buttons at a selection (`pill.rs`, `pill/`). Outside `features.rs` it names the clipboard for the agent guard around its content and for the `[selection]` section the pill shares, and other features by their ids |
| `toolcrab_core` | `Feature`, `Registry`, `CommandSpec` / `Command` / `CommandError` / `Caller`, `Settings` and the settings registry (`setting.rs`), atomic writes, `VersionedFile`, the sampler `lease`, the `notice` channel, the ducking of other apps (`duck`), the shared watch and read of selections in other apps and the press of an app's own Copy (`selection`), the days of lists grouped by day (`calendar`), where a floating panel opens (`PanelPlace`), why something failed (`fault`: `Cause` for the person, `Fault` also with the raw detail for the log; [ADR 0140](docs/adr/0140-failures-say-why-in-the-apps-language.md)) |
| `toolcrab_platform` | Portable OS services and `capabilities()`; backends in `src/macos/`, `src/linux/`, `src/windows/`; the pure `spectrum` analyser shared by the mixer and dictation; the pure `equalizer` (up to 10 peak or shelf bands, the slider presets, a biquad cascade), played by a macOS tap and a Windows boost, and used by `toolcrab_audio`; the paste keeper (`keeper`: copy for a paste, concealed, and put back what the clipboard held), shared by every feature that pastes, with its in-memory `keeper::Board` for tests (feature `test-support`). Each kept copy is recorded with what it stands for (`Pasteboard::keep_earlier`), so two keepers at once never lose the user's clipboard: the second, reading the first one's concealed copy, keeps the user's content instead of nothing. A copy for a paste whose write fails after it may have cleared the pasteboard writes back what the pasteboard held (`keeper::copy_keeping`, as `Pasteboard::put_back` does) and still returns its own error; an error that left the pasteboard untouched (`is_pasteboard_untouched`) writes nothing back. `keeper::RESTORE_DELAY`, from the paste keys to the put-back, is shared by dictation and `toolcrab_ui::paste::paste_text`. `error_kind` gives the `io::ErrorKind` of an OS error on every OS, the `windows` crate's errors included. For the uninstall (section 7): `os_entry` (whose an entry that starts a program is, and what became of its removal), `macos/permissions.rs` (resets the app's permissions with `tccutil`), `process_appimage` (the AppImage a process runs from) and `removal_watch` |
| `pulse-native` | Dependency-free PulseAudio native-protocol client (also PipeWire's `pipewire-pulse`); the Linux audio transport |
| `toolcrab_ipc` | JSON lines over a Unix socket or a Windows named pipe: server, client, line reader |
| `toolcrab_ui` | The UI contract (`feature`, `host`, `settings_page`, `attention`, `playback`, `phrase`, `capture`), who asked for what a window shows (`opener`), size tokens, `Section`, `QuickItem`, layouts, drag to reorder, icons, localisation (`i18n`, `locales/`, also the native names of the speech languages), the floating panel window a feature opens by the caret or at the bottom centre, and the one place the panels share (`panel`: `claim` with `Firmness` `Yields` / `Holds` / `Takes`, `holds`, `on_turn`, `on_ask_back` / `ask_back`, and the frame of the panel window shown there, `shown_panel_frame`), the popup window outside that place (`panel::PopupWindow`: claims nothing, never takes the focus, `close` is safe from its own handlers) and its frame at a text selection (`panel::selection_frame`), the frame of a result window by a text selection (`panel::result_frame`: below it, else above, else the larger side shrunk; by the pointer without a rect), a tooltip in a no-focus window of its own beside a small window (`popup_tip`), the user's plain copy that the pill's and the text window's Copy make (`copy`: `copy_text`, skipped when the clipboard holds exactly that text, written off the main thread by `copy_in_background` through an `OpenBoard`), the paste into the app the user works in (`paste`: whether Paste is offered at a selection, `pastes`, and whether a paste meant for an app goes to the app in front, `pastes_into`; `paste_text`, a concealed copy that keeps what the clipboard held (`keeper::copy_keeping`), the paste keys once the focus left Toolcrab and the put-back `keeper::RESTORE_DELAY` later; a quit before the put-back puts back at once through `flush_pending`, which the app's quit hook calls before `release_put_back`), the one lookup of a registered selection action that is ready, for the pill and the text window (`feature::ready_action`), the top row and its Close shared by the dictation panel and the player bar (`panel_top_row`, `panel_close_button`), the click line to a place in a recording or a reading (`seek::SeekTrack`), the `[general] hide_from_capture` flag of a window (`capture::Flag`), the state row of a model downloaded through `toolcrab_fetch::set` on a Settings page and the choices of its `toolcrab_engine_kit::Keep` (`model_block`), a model that follows a service's changes at most once per `UPDATE_GAP` (`follow`), the hold of Escape while a panel wants it, or of another platform watch whose events carry a payload (`escape::EscapeHold`, `with_payload`), the width of a line of text in the theme's font (`text_width`) and as a window shapes it (`line_width`), the surface of the panels and the pill (`popup_surface`, `tokens::RADIUS_PANEL`), what is behind the content of every window (`glass`: decides the look from the chosen kind, the opacity and the system's settings; `glass::mask`: the shapes the blur is cut to and the glass panes are laid under), the row of text actions under a text, for every window that offers text actions (`action_row`: what fits, "More", the Translate split button and its languages, Undo, Cancel while an action works, filled from a borrowed `Row` view of the window's state; its `view` measures the labels in the window (`Measured`) and paints the buttons (`action_group`), each click going to the window as a `GroupClick`; the line over the row, `line`: the text model to get (`GET_MODEL`) or why the last action gave no text (`failure_text`, the `dictation.action.*` keys), its content painted by `line_content` in the window's own box), the sentence for each `Cause` in the user's language, why something failed and what to do (`fault`), which clicks of a double click a control takes (`clicks`; [ADR 0141](docs/adr/0141-every-click-handler-says-first-or-each.md)) |
| `toolcrab_clipboard` | Clipboard history: watcher, password modes and holds, store, views |
| `toolcrab_launcher` | The module "Launcher": the installed apps with a search and the most used first, opened through the platform (`launch_app`). `service` (no gpui): `launcher` (`Launcher`, one thread that scans and opens the apps and a thread per file that is opened, the OS behind its `System` trait), `files` (the index of the files in the chosen folders, in memory only, and `FileSearch`, one thread that searches it for the newest typed text (`find`: the matches counted by spans of time, a mass of files folded into one) and picks the files to go on with (`recent`), and `Pictures`, one thread that gets the picture of one file (`preview`); on and its folders by `[launcher] files` and `folders`, which the Settings page shows with the state of each folder), `score` (how well a query matches: prefix, initials, substring, letters in order, one typo), `rank` (the order: score, then usage, which loses half its weight every 30 days, then name) and `usage` (the opens per app, action and file; at most 500 files). `ui`: the section (search field, the chips All / Apps / Actions / Files, tiles of apps and actions, rows of files under headings by time, whose cut points `times` computes, the strip of these times above them (`strip`), the kind and the time in a phrase about files (`understand`), the pane of the selected file with its picture (`picture`), the drag of a file out of its row, the card that offers folders while none is chosen), its hotkey, the attention items of an app or a file that did not open and of an action that failed, and the Settings page. Its rules: section 6, "The launcher" |
| `toolcrab_audio` | Per-app volume taps, level meters, output devices, balance, mute; the mixer section in two layouts (`[audio] layout`): rows, and vertical channel strips (`ui/strips.rs`, the default) in the island and the main window (the popover always shows rows, `ui::logic::shown_layout`) |
| `toolcrab_awake` | Keep awake through the platform's `keep_awake` |
| `toolcrab_color` | Colour picker: loupe, formats, contrast, history |
| `toolcrab_monitor` | CPU, GPU, memory, swap, loaded local models |
| `toolcrab_processes` | The user's processes and listening ports, safe stop |
| `toolcrab_homebrew` | Installed and outdated Homebrew packages, upgrades with a log |
| `toolcrab_timer` | Countdown timers on wall-clock time |
| `toolcrab_media` | Play / pause, next, previous; a quick item and a widget |
| `toolcrab_island` | The island: pure state machine, spring and geometry (`service`), the window (`ui`) |
| `toolcrab_dictation` | The dictation feature (section 8): the `Feature` that starts and stops the app's one `DictationService`, the settings registry entries of `[dictation]`, the commands with the thread that runs the changing ones (`calls.rs`), the check of the microphone permission and the UI |
| `toolcrab_dictation_service` | The dictation as a service, without UI (section 8): `DictationService` (its parts made at `start`, the running `DictationHandle` lent to each holder, none while stopped), the runtime behind that handle and its worker, the system's microphone, output, clipboard and folders it runs on (`system.rs`), its store, voice commands, replacements, review and delivery, the probe that hears one phrase, the `[dictation]` settings (`DictationSettings`); `testing` (feature `test-support`): the fakes and the `Rig` for the tests of other crates |
| `toolcrab_read_aloud` | The feature Read aloud: the `Feature` that starts and stops the app's one `ReadAloudService` and gives it the user's voice, speed and language for each reading, the hold that keeps other apps' selections readable, the reading commands and `read_aloud.status`, a text handed over in the app (a selection action), the `[read_aloud]` settings with a voice per language, the quick-strip buttons, the player bar in the one panel place (`ui/player`) and the Settings page; offered only where a tier exists |
| `toolcrab_read_aloud_service` | Reading text aloud as a service (no UI, no settings): `ReadAloudService` (the model made at `start`, `read_text` for a text handed over in the app, nothing read while stopped), the system's output, clipboard and selection it runs on (`system.rs`), the voice model (the set this machine's tier gets, `toolcrab_tts::tier`; its download, cancel and deletion; the holder in the shared memory `Budget`), the reading of the selection, the clipboard or a given text with its cues, its controls (pause, resume, previous, repeat, seek to a unit, a pause that ends after `PAUSE_LIMIT`), the hold that lowers other apps while it sounds (`toolcrab_core::duck`), the languages read and the shipped sample of each voice; `testing` (feature `test-support`): the fakes the feature's tests use |
| `toolcrab_text` | The module "Text": the `Feature` that starts and stops the app's one `TextService` (its maker makes the models folder and keeps it out of backups), the `[text]` settings (`model`, `keep`) it gives the service (`configure`) and the Settings page with their two rows, and `translate_to` (the language last picked in the Translate menu by a selected text, on no Settings page); four commands (`text.status`, `text.model_download`, `text.model_cancel`, `text.model_delete`); two selection actions, Translate (`text.translate`, rank 20) and Summarize (`text.summarize`, rank 30), ready while the chosen model's file is there and overlay windows are usable, each opening the one result window (`window`: placed by `toolcrab_ui::panel::result_frame`, never key, showing the module's name over the text and `toolcrab_ui::action_row`'s row of text actions under it). A click runs the action on the selected text through the text model on a `job` (`window/run.rs`: the plan names the language `toolcrab_tts::text_language` detects, when sure and in the text's script, in the instruction; Translate's target is `prompt::target` of the remembered pick and the system's languages, and without one nothing runs): the window shows the selected text muted with a spinner, then the answer as it grows, then the result; a failure leaves the selected text with a line saying why. The row runs Summarize on the text shown, Translate by its button (into the rule's target for the text shown, `run::by_rule`, the one rule the plan also uses; without one the button only opens its menu and a line asks for a language) or into a language picked in its menu (one flat list in this narrow window; a pick other than the button's target is stored as `translate_to`, its only writer), Undo steps back through the texts the runs replaced (`Work`'s versions) down to the selected text, and Cancel cancels the run; one run at a time. At the row's right, each waiting while a run is at work: Read aloud (offered while the read aloud action was ready as the window showed, `toolcrab_ui::feature::ready_action`; it reads the text shown and the window stays), Paste (offered where the selection's app is known and its place takes text where a paste can work, `toolcrab_ui::paste::system_pastes`; it puts the text shown in place of the selection through `toolcrab_ui::paste::paste_text` only while that app is in front, at the click and again before the keys, and the window closes once the paste started, else stays with its text) and Copy (`toolcrab_ui::copy::copy_in_background`). Its tooltips show in windows of their own (`toolcrab_ui::popup_tip::PopupTips`), as a tooltip drawn inside this small window would be cut. What it shows follows `toolcrab_ui::action_row`'s row model (`field_shows`, `line`, `left`); each run's events reach only its own view, through a cell and a `follow` of their own. The window owns the run in flight: its close button, Copy, a started Paste, Escape (`watch_escape`), a mouse press outside its frame and outside the frame of the panel shown at the one panel place (`watch_pointer`, `toolcrab_ui::panel::shown_panel_frame`) or another app than the selection's coming in front closes it and cancels the run, the next click replaces what it shows and cancels the run, and the app's quit ends the run and waits for it. While it is off, the service shows no model and refuses downloads and deletes, and dictation's text actions find no model |
| `toolcrab_speech` | Speech to text without UI: capture, wav, pause cutting, Whisper, model catalog; the player of synthesized speech; the arbiter of one voice at a time; the cue sounds |
| `toolcrab_fetch` | HTTPS (ureq, rustls): verified resumable downloads, small capped text requests; `Model`, the catalog entry of a model file (the speech and the text catalogs), and its `fetch_file`; `set`: a model as a set of files and its download state, cancel and removal, shared by dictation and text to speech; `testing` (feature `test-support`): the sparse install of a model file and the scripted `FakeFetch` for the model tests |
| `toolcrab_llm` | Local language model over llama.cpp for the text actions; a scripted `fake` engine |
| `toolcrab_text_service` | The local text model as a shared service (no UI): `catalog` (the Gemma 4 files as `toolcrab_fetch::Model`, the model advised or offered per machine memory, `Keep`), `holder` (the text model in a `toolcrab_engine_kit::Holder`, the `TextHolder` trait), `service` (`TextService`: the one owner of the text model's files, their downloads and deletion, the chosen model, the model in memory through a `TextHolder`, one `TextModels` status and subscriptions to it; its parts (folder, fetch, holder) made at `start` and let go at `stop`, a stopped one shows no model; starts no thread of its own), `actions` (the built-in text actions with their shipped prompts, the user's own and their checks; pure) and `prompt` (an instruction's `{LANG}` / `{TARGET}` filled with English language names, the user message, `rewrite_error` from an engine error into `RewriteError`, re-exported from `toolcrab_engine_kit`; the target rule: a selection is translated into the first of the remembered pick and the system's languages that is not the text's own, by its detected language or else its script, `None` when none is left) and `job` (`Job`: one text-model run on a thread of its own, with its cancel flag, its pieces and end as `Event`s and the wait for the thread; dictation's text actions run in one); built once by the binary (`features.rs`) and given to the Text module (`toolcrab_text`), which starts and stops it, and to the dictation service, which uses it and keeps the `Rewriter` seam and the language of a dictation |
| `toolcrab_engine_kit` | What the local engines share, std only: `cpu_threads` (half of the logical cores, 1 to 8), and `hold`: `WallClock` (the system's wall time as a `Clock`), `Holder`, one loaded model at a time, loaded by the first use, unloaded after its `Keep` of idle time on an injected `Clock` (the text model's, the speech model's and dictation's recognition engines' holders); `budget`: `Budget`, one byte limit shared by holders, where a load unloads idle models of the others least recently used first, never a busy one, a lone model over the limit still loads, and a load that cannot fit fails with `NoRoom`; `rewrite`: `RewriteError`, why a text-model run gave no text, here so that the UI's action row (`toolcrab_ui::action_row`) and the text service share it without depending on each other |
| `toolcrab_update` | The in-app update without UI: a pure core (version order, release choice, install kind and plan per system, `SHA256SUMS`, state machine, notes) and `service`, the worker that checks, downloads, verifies and installs (section 9) |
| `toolcrab_tts` | Text to speech without UI: the `Engine` trait (one unit of text in a reference voice to 24 kHz PCM, streamed, cancellable), `ProcessEngine` over the `toolcrab-tts` helper (its own copy of the frame decoder, Stop = kill), `helper_path` (the helper as an absolute path: `TOOLCRAB_TTS_HELPER`, else the file beside the running program), a scripted `fake` engine, `prepare` (input text to pieces with time budgets), `text_language` (which language a whole text is in, unsure as `None`), `models` (`ModelSet`: a voice model and its codec, downloaded as one set through `toolcrab_fetch::set`; the `Q8` and `Q4` sets pinned to one Hugging Face revision, `ModelSet::of(Quant)`), `voices` (the fixed set of 102 reference voices for the eight reading languages, `.rvq` + spoken text + the voice's recorded sample (`.ogg`, made by `scripts/record-voice-samples.sh`) embedded from `voices/<lang>/`; `write_to(dir)` puts a voice's file where the helper reads it), `tier` (quantisation and steps per machine, or not offered) and `hold` (the model in a `toolcrab_engine_kit::Holder`; unload ends the helper). A test-only scripted helper (`testing/fake_helper.rs`) never ships |
| `toolcrab_cli` | `toolcrab-cli`, the Windows console entry: runs `toolcrab.exe` with the same arguments |
| `toolcrab_tts_helper` | `toolcrab-tts`, the text-to-speech helper process over the vendored omnivoice.cpp (`vendor/omnivoice.cpp`), packed by `scripts/bundle.sh` into `Contents/MacOS` beside the app: JSON requests on stdin; binary frames on stdout: one `Ready` once the model is loaded, then `Start`, `Audio` (PCM) and `End` per request; the protocol is in its crate docs. macOS only, a stub elsewhere |
| `toolcrab_secret` | The one "likely password" check of a copied text; pure |

## 4. The feature contract

In `toolcrab_core` (`src/lib.rs`, `src/commands.rs`, `src/settings.rs`, `src/setting.rs`).

**`Feature`.** `id()` is the stable id: the config key and the command prefix. `name()` and
`description()` are English, for the CLI and agents; the UI shows `features.<id>.*` from the
locale files. `start()` / `stop()` acquire and release resources; a failed `start` leaves the
feature stopped. `commands()` lists its specs while it runs; `handle(Command)` runs one.

> **Threading invariant.** Every `Feature` method runs on the main (UI) thread and must not
> block. Slow work belongs on the feature service's own thread.

**`Registry`.** `register` adds a feature stopped. `sync(enabled)` starts and stops features
to match the config; it is idempotent, returns the start errors and still syncs the others.
`dispatch(Command)` routes by the prefix before the first dot, checks the feature runs and
knows the command, validates the arguments against the spec, then calls `handle`. At start
the binary syncs with `island::feature_enabled` (the island defaults to on only with a notch);
the Modules page calls `set_feature_enabled`, which saves the feature as off when it fails to
start.

**Commands.** A `CommandSpec` declares:

| Field | Meaning |
| --- | --- |
| `name` | `<feature id>.<command>`, e.g. `clipboard.list` |
| `params` | A small JSON Schema subset (`string`, `integer`, `boolean`, `enum`, ranges, `required`) |
| `effect` | `ReadOnly`, `Idempotent`, `Changes`, `Destructive`; MCP derives tool annotations from it |
| `x-positional` | Parameters the CLI takes as plain words |
| `x-open-world` | May reach outside the machine (MCP `openWorldHint`): the two Homebrew reads, `text.model_download`, `dictation.model_download`, `dictation.text_model_download`, `read_aloud.model_download`, `update.check`, `update.install` and `report.open` |
| `x-private-flag` | A read that is private when that boolean argument is true (`clipboard.get --reveal`) |
| `Rules` (never serialized) | `logs(LogArgs)` what the agent log shows; `gated(Gate)` a switch an agent's call needs; `reads_content` / `reads_content_with(param)`; `user_only`; `clears_screen(delay)` |

A test fails when a logged command (not `ReadOnly`, or a private read) declares no `LogArgs`.
A `CommandError` has a stable `ErrorCode` (`unknown_feature`, `feature_not_running`,
`unknown_command`, `invalid_args`, `failed`, `unavailable`, `unsupported`,
`agent_not_allowed`, `agent_denied`, `confirmation_needed`) and a message.

A command that finishes later (a colour pick, an app being opened) answers `{"poll": {"command": …, "args": …}}`.
The CLI and MCP ask again every 250 ms for at most 120 s (`crates/toolcrab/src/poll.rs`).

**Settings.** `Settings` is the whole `config.toml`: `theme`, `[features]` (id → enabled; a
missing id means enabled) and the rest as raw TOML. A feature reads its own section; the core
does not know its keys. `set_key` keeps every other key, also keys this version does not know.
Saves go through `write_atomically` (temp, `sync_all`, rename, directory sync), so no reader
and no power loss sees a half-written file.

The load is lenient. An invalid `theme` takes its default, an invalid `[features]` entry reads
as off, and a section read through `host::section` / `read_section` falls back key by key, so
one bad value never resets the others. Two readers are deliberate exceptions on the safe side:
`[processes] agent_stop` reads its section whole, so a bad value there means off, and
`[dictation] send_preview` reads any value that is not a bool as on. The top-level
`config_version` counts the migration steps applied to the file (section 10). Settings that
start from defaults carry the current `config_version`.

**The settings registry** (`src/setting.rs`). Every user-facing setting is declared once as a
`SettingSpec` (key, `Kind`, default, description, label, place, `Protection`, when a change
applies). Feature crates declare theirs next to their settings struct and hand them over in
`FeatureUi::settings`; the binary adds its own in `settings_commands::all`. `validate` is the
one check every writer uses; `check_write` is the agent guard. Tests compare the registry with
the code: the keys of every settings struct must equal the registry's, every default must
validate, every enum word must round-trip.

**Protection.**

| Level | Who may write |
| --- | --- |
| `Open` | Anyone, agents included |
| `Privacy` | Agents only while `[agents] privacy_write` is on. The password mode and signal, privacy mode, capture hiding, the app rules, the clipboard and island feature switches (the island shows the user what agents do) |
| `AgentSwitch` | Never an agent. `[agents]`, `[processes] agent_stop`, and the per-agent records `[agents.permissions.<key>]` |
| `UserOnly` | Never an agent. `[update]`: what changes the installed program is the user's; `[launcher] files`, `folders` and `recent`: so is which folders are searched and whether files from them are offered unasked. An opening of the launcher that an agent caused stores none of them |

Reading is always allowed. The permission records (`decision`, `clipboard_reads`) are one
table setting: `settings.set` refuses it for everyone, `agents.permit` passes `check_write`
(so the CLI may, an agent never), and the window writes it through `permission::store`.
`[agents]` is read key by key and fails closed: a switch that is not a boolean is off, a record
that does not parse is "not asked".

**The UI contract** (`toolcrab_ui::feature`). Each feature crate implements `FeatureUi` in
`src/ui/contract.rs` and `HasUi` on its `Feature`, so `features.rs` registers both with one
`app.add(…)` (`add_headless` for the island only). Every method has a default:

| Methods | What the app does with them |
| --- | --- |
| `init`, `install` | Key bindings; models and saved settings, before the features start |
| `section`, `first_height`, `build_section` | Its tab in the popover and island, its tool in the main window (the launcher: its own window too) |
| `quick_items`, `quick_shape*`, `build_quick`, `automatic_quick` | Its quick items, with the commands that do the same for agents |
| `actions`, `run_action` | What the user can do with one click now, listed by name in the launcher; how its own button runs that command (section 6, "Actions") |
| `widgets`, `build_widget` | Its widgets |
| `attention`, `attention_rank`, `needs_accessibility` | Its attention items |
| `observe_attention`, `observe_quick`, `has_badge`, `badge` | When to rebuild (`observe_quick` also tells of changed `actions`); the sidebar count |
| `hotkey`, `hotkey_action`, `hotkey_opens` | A global hotkey that opens its section, unless the feature handles the press itself; where it opens: the popover, or `Presentation::Centre`, the launcher window, which only the launcher has |
| `selection_actions` | Its actions on a selected text, shown by the popup at a selection after Copy and Paste by `rank` (equal ranks in registry order); each runs in process on the main thread on a `Given`: the text, its blocks and its `Origin` (the app in front, the app it was selected in, whether it takes text, the selection's rect, where the button went up), `None` for a text from no selection |
| `settings`, `settings_page`, `live` | Its registry settings, its declared page, what applies a change at once |

Ranks are plain numbers in the declarations; a new feature picks a free one.
`features::uis()` gives the declarations without a running app (registry, specs, tests).

**The host** (`toolcrab_ui::host`). The binary installs one `Host` before any feature UI runs:
settings read and store, command dispatch, opening a tool or page, closing panels before a
screen sample. A feature crate reaches the app only through it. `host::dispatch` tells only whether
the command succeeded; `host::ask` returns its answer or its refusal (`CommandError`).

**Declared settings pages** (`toolcrab_ui::settings_page`). A `PageSpec` builds groups and rows
from the current settings; each `Control` is bound to its registry setting and writes through
`host::store`. One renderer draws every declared page. Hand-written: Modules and Agents
(`settings_window/modules_page.rs`, `agents_page.rs`); General, Island and Selection are
declared by the app (`settings_window/app_pages.rs`), About last (`about_page.rs`: version,
release notes, the update panel drawn from `update::view::panel`, the `[update]` settings, the
log, Report a problem and Support Toolcrab; a development build shows only its version, the log,
the report and support).

**A second section of one feature.** A feature crate owns one config section, its id, with one
exception: the clipboard crate also owns `[selection]` (`toolcrab_clipboard::SELECTION`,
`SelectionSettings`). It hands those settings over with its own (`selection_specs` in
`FeatureUi::settings`), applies their changes in its `FeatureUi::live` (`settings_commands`
routes the section there) and gives the groups of the Selection page
(`ui::contract::selection_groups`), which the binary declares (`app_pages::selection_page`), as
no feature declares that page. `settings_window::section_needs` gives the page and its settings
the `selection_copy` capability. `[selection]` has a second owner, the binary's buttons at a
selection (`pill/settings.rs`: `buttons`, `button_size`, `pinned`, read as `PillSettings`):
`settings_commands` adds its specs to the registry beside the clipboard's and routes their
changes to `pill::apply`; a change of `quick_action` reaches both owners. `selection_groups`
takes `buttons` from the app for the one Permission row, and `selection_page` adds the pill's
group after the clipboard's (the buttons' switch and size) and, while the buttons are on, a
tick per registered selection action of a service with more than one (`pinned_group`: "Text
actions shown as buttons"), read and written by the pill's own rule (`pill::settings::pinned`,
`pill::settings::pin`).

## 5. Command flow

The CLI (`toolcrab …`) and the MCP server (`toolcrab mcp`) are the same binary; they never
start GPUI. They talk to the running app over the IPC endpoint (section 7), one JSON object per
line:
`{"version": 1, "command": "clipboard.list", "args": {…}, "caller": "cli", "agent": "…"}` →
`{"version": 1, "ok": true, "result": …}` or `{"version": 1, "ok": false, "error": {"code", "message"}}`.
The request struct ignores unknown fields, so old and new clients and apps mix under protocol
version 1.

```mermaid
sequenceDiagram
    participant Client as CLI or MCP client
    participant Conn as IPC connection thread
    participant Main as GPUI main thread
    participant Reg as Registry
    participant Feat as Feature

    Client->>Conn: request line (JSON)
    Conn->>Main: (Command, CallerId, reply channel)
    Main->>Main: agent_log::dispatch: permission, guard, log
    Main->>Reg: dispatch(command)
    Reg->>Feat: handle(command)
    Feat-->>Main: result or error
    Main-->>Conn: reply (10 s timeout)
    Conn-->>Client: response line (JSON)
```

**Dispatch.** `toolcrab_ipc::Server` has one accept thread and a short thread per connection.
`crates/toolcrab/src/ipc.rs` sends each command to the main thread, where
`agent_log::dispatch` → `settings_commands::dispatch` (CLI) or `dispatch_agent` (agents) runs
the app-level commands itself and sends the rest to `Registry::dispatch`. A spec with
`clears_screen` first closes the popover, the island and the launcher window, so the colour
loupe never samples a panel. If the main thread does not answer in 10 s, the error is
`unavailable`: a command not yet started is dropped and never runs late; one already started
finishes and its result is unknown, so a client must not blindly resend a changing command.

The UI calls `Registry::dispatch` directly (`crate::dispatch`); the agent checks apply to socket
callers only. A few fast paths (a volume slider) call the feature handle method the command uses.

**The socket also keeps out a second instance:** the app starts the server before any feature
and exits if another instance answers.

### Trust: who is calling

| Check | Rule |
| --- | --- |
| Peer user | On Unix the endpoint is 0600 and the server reads the peer (`getpeereid` + `LOCAL_PEERPID` on macOS, `SO_PEERCRED` on Linux). Another user's peer is closed without an answer. The Windows pipe admits only the user and SYSTEM |
| Peer program | The `caller` field (`cli` / `mcp`; absent means `cli`) is believed only from Toolcrab's own program (canonical path equal to the server's; Windows: `GetNamedPipeClientProcessId`, compared ignoring case; a debug build also accepts its own file name). Any other peer, or one whose user or program cannot be read, is an unnamed agent (`Caller::Mcp`, no label) |
| Agent label | `toolcrab mcp --agent <id>` adds `agent`. The app cuts it to `AgentLabel` form (ASCII letters, digits, `_`, `-`, ≤ 32) and drops it from a `cli` request. It is a claim: it names the agent in the log and picks its permission record |

This is not a boundary against a program of the same user: it can run our CLI, edit
`config.toml` or read the history files. It stops other programs from speaking the raw socket
as the CLI, and it stops mistakes of agents that reach the app only through `toolcrab mcp`.
A Toolcrab binary started from another path than the app's (a translocated quarantined app,
a client whose file an update replaced) counts as an unnamed agent.

### Agent checks (for `Caller::Mcp` only; `agent_log::dispatch` runs the permission first)

1. **Permission** (`agents/permission.rs`). The label's record key (a known `AgentId`, else one
   shared `unnamed`) gives the verdict. Not asked: `agent_not_allowed`, and the app asks the
   user once per key (an attention item; the Agents page has Allow / Deny). Denied:
   `agent_denied`. Allowed: continue.
2. **Content reads.** A call that reads content (`reads_content`: `clipboard.list`,
   `clipboard.get`, `dictation.get`; `reads_content_with`: `dictation.list` with `query`) is
   refused while the record's `clipboard_reads` is off. `clipboard.copy` and `clipboard.apps`
   return no history content. `launcher.list` gives an agent the apps by name, without how often
   each was opened, and never the launcher's actions.
3. **User-only.** A `user_only` command (`dictation.toggle`, `dictation.start`, the text-action
   and review commands, `launcher.open`, `launcher.open_status`, `read_aloud.read_selection`, `read_aloud.read_clipboard`,
   `read_aloud.read_result`, `read_aloud.pause`, `read_aloud.resume`, `read_aloud.previous`,
   `read_aloud.repeat`, `read_aloud.seek`, `read_aloud.play_sample`, `update.install`,
   `update.skip`, `update.later`, `update.restart`, `update.cancel`, `agents.permit`) is never
   offered to agents and always refused, with no Allow once. An agent never starts a recording
   or a reading.
4. **Guard** (`settings_commands::check_agent_command`). It reads the spec's declared gates and
   knows no command by name. A table-editing command (`clipboard.app_rule`) passes
   `check_write`. `clipboard.get --reveal` and `clipboard.copy` of an entry still marked as a
   likely password need `[agents] reveal_passwords`; `processes.stop` needs
   `[processes] agent_stop`. Each gate reads its switch through its owner, so a broken section
   reads as off. `settings.set` / `reset` pass `check_write` for the key's `Protection`.

A refusal says what, why and where the user allows it, and starts with `Refused:`.

**Allow once** (`agents/once.rs`). A call of an allowed agent refused only by step 2 or by a
gate becomes a request in memory and is answered `confirmation_needed`. When the user allows it
on the Agents page, the next identical call passes those rules once. Invariants:

- A grant covers only the rules the request showed; a call refused by more rules asks anew.
- A granted clipboard call acts on the entry the user saw, by its lasting id, not by index.
- Requests and grants last 5 minutes, at most 5 waiting per agent key; a dismissal mutes the
  call for 5 minutes. Nothing is saved; a change of the agent's record drops them all.
- The row may show the entry (a password as dots); none of it reaches the agent or the log.

**Clipboard content for every caller.** Every clipboard answer masks a likely password (unless
revealed above) or carries no text. An entry the user kept (`SecretMark::Kept`) is a normal
entry. An agent's `clipboard.delete` / `clear` runs in `service::as_agent`: the entries leave
the history for every reader, but the service holds them and their files for
`AGENT_UNDO_WINDOW` (5 minutes) so the user can undo (one hold at a time; shown as a banner and
the `clipboard.agent_delete` attention item). The hold does not cover every way an agent makes
entries go: unpinning into a full history, or turning off the feature or changing the password
rule (both need `privacy_write`).

### App-level commands

| Commands | File | Notes |
| --- | --- | --- |
| `settings.list / get / set / reset` | `settings_commands.rs` | Parse, validate, `check_write`, store inside `settings::update`, apply (`live`), redraw. The Settings window uses the same path without the guard (`change_by_user`), so no control has its own setter. A table setting refuses `set` and names its command |
| `island.*`, `popover.*`, `launcher_window.*`, `window.*`, `widgets.*`, `attention.list`, `app.quit` | `ui_commands.rs` | Reuse the UI's own actions; `widgets.*` store through the `settings.set` path; `app.quit` is `user_only`. A test checks every section, page, widget, quick item and feature is reachable by a command or setting |
| `toolcrab.capabilities` | `settings_commands.rs` | Version, features, commands, settings; only registry keys are read, so no content or unknown config key |
| `agents.log` | `agent_log.rs` | The newest 50 rows |
| `events.list` | `events.rs` | Polled; see below |
| `update.status / check / install / skip / later / restart / cancel` | `update.rs` | Agents may read the status and ask for a check; the rest are `user_only`. The About page's buttons go through the same `update::request` and its state check (`fits`) |

**Agent log** (`agent_log.rs`). For agents only, a row is recorded when a call succeeded and
changed something (not `ReadOnly`), read something private, or was refused. Rows go to a ring
of 500 and to `<state>/agents-log.jsonl` (owner-only, trimmed to 500 past 1000 lines). The
summary shows only what the spec's `LogArgs` allow (`settings.set` shows the value only of an
`Open` setting). An undeclared command name is cut to one line of 64 characters, so an agent
cannot forge rows. Each row posts an `agents.changed` island notice; calls < 2 s apart form one
run.

**Events** (`events.rs`). `events.list` is polled: the MCP server asks one request at a time,
so nothing is pushed. A ring of the newest 200 events, in memory only, numbered per run. Each
answer carries `run` (a new value means a restart: drop `since`), `next` and `missed`. Events:
`timer.done` (id, the timer's label), `clipboard.changed` (at most one per second, the last
of a burst kept), `feature.changed` (feature, on) and `update.changed` (state). No event
carries clipboard content. An agent without `clipboard_reads` gets no
`clipboard.changed`, and `missed` counts only what it may see.

### CLI and MCP clients

- **CLI** (`cli.rs`) asks for `commands`, then builds the `Command` from argv using the specs
  only (`--key value`, `--flag`, `x-positional` words, short forms like `toolcrab awake on`).
  Exit codes: 0 ok, 1 command error, 2 usage error, 3 app not running. `toolcrab uninstall`
  (section 7) is no command but a word of the command line only: it runs without the app, no agent
  can call it, and it refuses root.
- **MCP** (`mcp.rs`) speaks JSON-RPC 2.0 over stdio. It answers the `initialize` handshake
  (2024-11-05 to 2025-11-25) and the stateless 2026-07-28 revision, chosen per request by
  `params._meta`. It also serves two ready-made prompts (`prompts/list`, `prompts/get`: `tour`,
  `shortcuts`). It builds the tool list from `all_features()` without the app, so an agent
  not yet allowed still sees the tools; calls go through the socket.
  - `Mode::Compact` (default): `list_commands`, `run_readonly` (only `ReadOnly` commands),
    `run_change` (all but `Destructive`), `run_action` (any). The run tools differ only in what
    they refuse before the request; the app's checks are the same for all. `--full`: one tool per command (`.` → `_`), with `title` and annotations from
    `effect` for the protocol versions that define them.
  - Not offered: `user_only` commands; a `When::Always`-gated command (`processes.stop`) while
    its switch is off (`CommandSpec::offered_to_agents`; the app checks again per call);
    Homebrew upgrades (no command; buttons only).
  - `initialize` returns `instructions` built from the config (the first 512 characters stand
    alone). Each command description's first sentence starts with the action and is ≤ 80
    characters (tested).
  - Results: JSON text, plus `structuredContent` since 2025-06-18 (not when an image is
    embedded). A failed call is `isError: true` with the next step (`agent_error`). JSON-RPC
    errors are only for malformed messages and unknown tools.

**Volume rule.** Every volume or mute change Toolcrab makes goes through
`toolcrab_audio::service::mute_at_zero`: 0 % mutes, above 0 unmutes, unmuting at 0 restores
the volume before Toolcrab took it to 0 (memory only). Outside changes never trigger it.

## 6. UI surfaces

```mermaid
flowchart LR
    tray["Tray icon (tray.rs)"] -->|left click or a feature's hotkey| popover
    tray -->|the launcher's hotkey| launcherWin["Launcher window (launcher_window.rs)"]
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
    build --> launcherWin
    pf --> mainWin
    islandWin -->|open settings or open in window| mainWin
```

| Surface | File | Key facts |
| --- | --- | --- |
| Popover | `popover.rs`, `popover/layout.rs` (pure placement) | Under the tray icon, on that display. Height fixed when it opens (tallest section, ≤ half the visible area) |
| Island | `crates/toolcrab_island`, glue `island.rs` | One transparent, non-activating panel for the whole run; clicks pass through except over the shape. Knows no feature: the app hands it builders. Where the top centre belongs to other programs (X11, Windows) it is a thin strip (`TopOfScreen::over_foreign_content`) |
| Launcher window | `launcher_window.rs` (pure placement in `place`) | The launcher's section alone, in the centre of a display: the one under the pointer on macOS and in an X11 session, the primary one on Windows and in a Wayland session. Top edge at one place, height fixed when it opens |
| Main window | `main_window.rs`, `home.rs`, `settings_window.rs` | Sidebar with Tools mode (Home first, then running features' sections) and Settings mode (General, Modules, Agents, then the declared pages by rank, Island and Selection among them, About last). Closing it keeps the app running |

Invariants:

- Only one of popover, island and launcher window shows at a time. Showing the main window
  closes them. The island does not open on hover while another of them is open.
- The popover and the launcher window are the same kind of window: `panel_window.rs`
  (`OpenPanel`) opens it, `panel_closing.rs` (`ClosingWatch`) closes it when it loses focus or a
  press lands outside it. Neither closes it while macOS may be asking about a folder
  (`contract::may_be_asking`): the question takes the keyboard, and its buttons are outside the
  panel. After the answer the panel takes the keyboard back once, unless another app came to the
  front, and the next loss or press outside closes it. A panel that is still without the keyboard
  about a second after the answer closes by itself, and so does one whose question got no answer in
  time (`contract::question_ended_by_age`), without taking the keyboard, as the user may be typing
  elsewhere. When the watch closes a panel during the first reading of a folder that macOS may ask
  about, the launcher keeps the typed text for the next opening.
- The popover, island and launcher window are non-activating, so they never bring the main
  window forward.
- Home's user name is drawn, never stored.
- On Windows the island is never activated by a click (`WM_MOUSEACTIVATE`), takes the
  foreground only when opened by click or hotkey, and hides while a full-screen window or a
  presentation is on the primary monitor.

**Sections.** `popover::build_sections` builds each feature's `Section` for a `Presentation`
(`Popover`, `Island`, `Window`, `Centre`: the launcher window). An id with no section is left
out, never replaced by another.
`[general] tab_order` orders tabs everywhere; the island shows only `[island] sections`.

**Quick strip** (`quick.rs`). `quick::decide` shows the user's chosen items
(`[popover] quick` / `[island] quick`, else the declared defaults) of running features, then
the automatic items (`FeatureUi::automatic_quick`: a timer exists, media played in the last ten
minutes). In the island an automatic item is skipped while its widget shows. `ShowSection` lets
a quick item open a tab of its own panel.

**Actions** (`toolcrab_ui::feature`). An `Action` is one click's work with a name: a stable id,
a title in the user's language, an icon, a `Toggle` (on or off, and the state in a word) for what
is one, and a `Run`: a command, never a destructive one, or `ShowTool`, which opens a section in
the main window. `FeatureUi::actions` gives those that work now. `UiRegistry::actions` lists them
for the running features, then one per section (`section.<feature>`), without the section of the
feature that shows the list. `UiRegistry::run` hands a command to `FeatureUi::run_action` of the
feature its id starts with, and `Done` hears once whether it succeeded, at once or later.

- An action runs as the feature's own button does. By default it is dispatched as a command. A
  feature whose button does more overrides `run_action` with the button's own way: the colour
  picker and the dictation wait until the panels are gone, and the mutes, which the launcher
  leaves out, do not wait for the audio server on the UI thread (`host::run_from` keeps the rule
  which commands close the panels).
- Actions run only from the user's click or Enter. They are compiled-in declarations, never built
  from config text or an agent's input. No command lists or runs one: `launcher.list` gives apps
  only, and `launcher.open`, the user's alone, refuses an action's key like any key that is not in
  the list of apps. An agent may open the launcher window, which starts nothing; a command an
  action runs stays open to agents under its own rules (section 5).

**Phrases** (`toolcrab_ui::phrase`). A field of any feature can be filled by one spoken phrase.
The dictation installs the `PhraseSource`; a view keeps a `Phrase` beside its field and draws its
microphone button from `Mic` (no button while the dictation is off). Each start gets an owner of
its own, and the text goes only to the view that started it; no other view shows or gets it. One
phrase is heard at a time in the whole app; a start while another phrase or a dictation runs is
refused with the reason.

- **Without the speech model** a click on the microphone (`Phrase::click`) neither listens nor
  downloads. From then on `Phrase::line` gives the view a `Line` to draw, made from the model's
  `Setup`: the size of the download, how far it is, or why it failed. The work is done by the one
  button of that line (`SetupButton`): `Download`, `Cancel` or `Retry`. The button does what its
  label says, whatever the state is by then, and the second click of a double click does nothing.
- **The model comes** while a view has its line: `Phrase::follow` turns the line to "ready", without
  a button, and ends it after `READY_FOR` (6 s). Nothing listens by itself; that takes a new click.
- **The line goes** with `Phrase::go_on` (the user types), unless a download runs, and always with
  `Phrase::put_away` (the view closes). Neither stops the download.
- **Its size** is measured with `Line::widest`, the text at 100 %, while the percent counts, so a
  step of the percent does not change it.
- **For a screen reader** the view sets `Line::label` as the accessible name, not `Line::text`: the
  same words with the percent in whole tens, so while the percent counts the name changes only at
  whole tens. The app announces nothing, as this gpui has no live region; whether a change of the
  name is spoken is up to the screen reader.

**The launcher** (`toolcrab_launcher::ui`, pure rules in `ui/logic.rs`). One section in every
surface: a grid of tiles in the popover, the island and the main window (`Layout::Grid`), a row
per tile in the launcher window (`Layout::List`). The hotkey toggles that window, and
`launcher_window.open` / `.close` do it as commands. Three buttons open it and never close it:
the quick item `launcher.window` (through `Host::open_launcher`), by default the first of both
quick strips, the tray menu's Launcher entry while the launcher runs, and the search button on the
main window's Launcher page. Each names the hotkey while it works (`hotkeys::working_key`).

- **What it lists.** The chips All / Apps / Actions / Files filter the list; each opening starts
  with All, but for one that goes on with a kept search (below). Play / pause, next track and both
  mutes are left out (`LEFT_OUT`): their own sections have a button for each. An empty field shows
  the most used (apps, and actions under All) and then every app, or every action under Actions. A
  typed text shows the matches, the best first, then the most used, then by title. Titles sort with
  their numbers by value ("5" before "10"). Under All files need two typed letters or digits, and
  then all of the answer shows, by time and under the heading Files, between the good and the weak
  matches of the rest; when no file matches well, all of them stand behind the weak ones
  (`Group::WeakFiles`), but not those of a phrase that leaves no name to match. A kind or a time in
  words is enough under both. Under Files one letter is enough too, and the same files show alone;
  an empty field shows the files to go on with.
- **Order.** Tiles keep their places until the text or the filter changes or the section opens
  again; what the user runs meanwhile, a new state or a new title moves none. Only the first list
  of apps, when it comes, is ordered anew.
- **Running a tile.** An app, an action or a file closes the panel; the main window stays. A toggle
  leaves the section open and shows its new state. For 600 ms (`Guard`) the same toggle ignores a
  second press; after an app or another action every tile does. So does every tile when, by itself,
  another tile became the selected one: the selected tile went, or one came before the selected
  first tile. Files that come by themselves (the answer for a text, the files of a mass, those to go
  on with) are held the same way, each that was not seen at its place, so a click or Enter opens
  none the user has not seen. A new text or filter ends that hold at once, but never the one after a
  run. The list the user asks for by a heading of time or the row of a mass, and the way back from
  it, is held whole for as long, as other rows come under the pointer. A file's row stays held until
  its opening ended, as a slow disk may answer late. A failure becomes an attention item.
- **Microphone** (`ui/phrase_line.rs`). A heard phrase becomes the search text and opens nothing by
  itself. Typing ends the phrase, and so does closing the section. The line under the field says
  what the microphone does, why a phrase gave no text, or where the speech model is, with the
  button for its download (Phrases, above). Typing leaves the progress of a running download there;
  closing the section removes the line, but the download goes on. When the line changes its size
  without the user's doing, every tile is held for 600 ms (`OPEN_GUARD`), as others come under the
  pointer. A press on the microphone or on the line's button acts only when it is released on the
  same one and that still means the same. A press on the line's button within 600 ms after it took
  the place of another does nothing: it was meant for the one before.
- **Opening a file** (`Launcher::open_file`, `reveal`). Only the user's click or Enter opens a
  file, never a command. One that could run something, or of which the system does not tell, is
  shown in its folder instead of opened. The row's folder button and Enter with the secondary key
  (Cmd on macOS, Ctrl elsewhere) show any file in its folder, which counts as no use. Each opening
  has a thread of its own, never joined, so a dead network share holds neither the apps nor a stop.
  An opened file is counted in the usage under `file:` and its path. No log line, error text or
  command gives its name, its path or the system's text about it; only the attention item drawn for
  the user names it. A file that is not found is forgotten, by the answers and the usage, only when
  it is known to be deleted: each chosen folder that holds it is there, on the disk it was last
  read from. The files of a disk that is not connected keep their rows and their uses.
- **Files by time** (`ui/times.rs`, `find.rs`). The service knows no calendar. The UI computes the
  cut points from the user's local day (`Times`) and hands them to `ask` as `Spans`; the service
  counts by them. The time of a file is the later of its created and modified dates. The best match
  for a name stands first, under a heading of its own; the others stand under Today, Yesterday, Past
  7 days, this month and the 11 before it, then years. A date up to the end of tomorrow is still
  Today; a later one, one before 1970 or none is No date. The number in a heading counts all matches
  of that time, also those without a row: an answer has at most 300 rows (`MAX_HITS`), and beside
  them every match that was opened before. So a click on a heading asks again, with `Only::Span`,
  for the best of that time alone. The cut points of all requests of one day are equal; on a new day
  the section asks again.
- **A phrase about files** (`ui/understand.rs`, `ui/understood.tsv`). Under All and Files,
  `Asked::new` takes the text apart into a kind (`FileKind`), a time (`Named`) and the name that is
  left for the file search. Apps and actions are matched and ranked by the whole text
  (`Asked::text`), never by that name: "power point" leaves none, and every app would match. Under
  Apps and Actions nothing is understood. `understand` is pure and compares whole words with the
  phrases of all ten languages at once; the table is built once from the `.tsv`. The first kind and
  the first time count, but a document gives way to a PDF, a spreadsheet or a presentation. Words of
  another kind or time stay in the name. Glue ("from", "the") is dropped only beside a kind, a time
  or words in quotes. An elision (`d'`, `l'`) is a word of its own, but not before a consonant
  (`l'viv`), unless what follows has no small letter (`l'SMS`). Only ever a name are a text of one
  word, words in quotes (`closing_marks`), a word with a slash at its edge and the words next to a
  lone slash. A weekday or the weekend is a time only with a word that makes it one ("last friday",
  "since friday"), and so is a year: `from 2023` is the year, and the 2023 of `invoice 2023` stays a
  part of the name, as a season always does. A counted phrase ("3 days ago", "last 2 weeks", "from
  2023") is a row with the place `{n}`, which takes digits or a word for 2 to 10; a row without the
  place wins over it. A row `name` keeps in the name what only looks like such a time (`antes de
  {n}`, before that year). A week begins on Monday in every language. Japanese is understood only
  between blanks. The kind goes to `ask_phrase` as a filter, so
  the counts leave out files of any other. It comes from the extension, never from the content; only
  a folder is known as one from the disk. Without a name every file of the kind and the time
  matches, the newest first, and none is the best.
- **A phrase that finds no file** is searched as a name (`Asked::is_whole`,
  `FileResults::is_whole`): "film script" lists `Film script.docx` when no video is named so. The
  search itself falls back: the request carries the whole text too (`ask_phrase`), and only when no
  file has the kind, the time and the rest of the name does the one answer hold the files with the
  whole text in the name, of every kind and time. So nothing is said between the two searches, and
  the folders are looked at again once for both. The time is the phrase's own: files of other times
  do not count as found. The section then takes the text for a name as that answer does
  (`follow_meaning`): no time is chosen, and a bar, a mass and Escape work as for a plain name. When
  the name finds nothing either, the answer is that of the phrase. Each later request asks for the
  phrase first again, unless the user chose a time or a mass. A file named with such a word is still
  missed while the phrase finds others.
- **Row of what was understood** (`understood_chips`, `render_understood`). Above the list under
  Files, and under All a row of the list (`Row::Understood`) between the name Files and the strip,
  also when no file is found, so that the user sees why. Without a file this head stands last, after
  every app and action, with the line that no file matches under it, so no app looks like its
  content. Only while the files of another time or mass are awaited does it keep the place they had
  (`bare_head_place`), so a click on a bar does not move the strip. That holds only while the held
  answer has rows: when no file was listed before the click, the head stands last, and the good files
  of the answer move it up past the weak apps. One chip for the kind, with the
  user's words, and one for the time, with the name of its heading, or with its dates when it is no
  period of the headings (`Name::Days`). A filled chip is in force; that of the time is outlined
  when the user left the time it chose for another or for all of them, and always filled when the
  time is a range (next point). Both are outlined while the whole text is taken for a name. A press
  puts the words in double quotes in the field (`literal`), so they are a name from then on.
- **The time a phrase names** (`Named`, `Between`). It is all of the calendar time, while the
  headings do not overlap: Past 7 days lacks today and yesterday, and a month lacks the days that
  newer headings took. When the span of one heading holds all of it (today, yesterday, most past
  months), `between` is `None` and the phrase chooses that time, as a click on its bar does, but
  under All the selection stays on the first tile, which may be an app. Else (the past 7 days, the
  month that still runs, last month in the first 7 days of a month, and always for a year and for
  days called by their dates, `Times::year` and `Times::days`) `between` goes to `ask_phrase` as a
  filter and no bar is chosen: the files stand under their own headings, and a bar or a heading
  narrows the list inside the range. The arrow, then named Back, the chosen bar or Escape leads back
  to the whole range. On a new day the text is understood anew, so the range moves, and the files
  are asked for again.
- **A mass of files** (`Only::Mass`, `MassKey`). More than 20 matches that lie directly in one
  folder and have their time in the same minute come from a program, such as an unpacked archive,
  and would bury the rest. They are one hit, the best of them, with their number. The service folds
  them, not the UI: after the cut to 300 rows neither the number nor the files pushed out could be
  known. A file opened before is no member and keeps its own row. The row is drawn as the
  folder, and a click or Enter asks for its files, at most 300. The way back from them, or from one
  time, stands where the files do, under All beside the apps and actions.
- **Files to go on with** (`recent.rs`). Under Files with an empty field: at most five that were
  opened from the launcher, changed or added in the last 30 days, the newest first, each with the
  latest of these as its reason. They come from the index and the launcher's own usage only, never
  from a list of the system, and the pick looks at no disk. A date after now does not count, but the
  other date of the file does. Of more than 20 files of one chosen folder, at any depth, with a date
  in the same minute only the opened ones are offered, and a folder only when it was opened. They
  are asked for only while they are listed: `[launcher] recent` on and the search on with a folder.
  The button in the heading stores `recent = false`.
- **Asking for files** (`ui/files.rs`). `FileSearch::ask` gives each request a generation, replaces
  the request before it and stops its search; each answer is published once, as a whole, and a late
  one is dropped. For a typed text the section takes only the answer to its newest request. An
  answer names its text, its `Spans`, its `Only`, its kind and its `Between`, so that one made for
  another view is never taken for the wanted one. `ask_recent` counts its requests apart: no pick
  may stop a search, while a typed text goes first and stops a pick, which starts anew after it. The
  files to go on with are the same for every section, so there the section takes an answer whose
  generation is at least the newest it knows, and takes that number over (`follow_answer`). Until
  the answer to a text comes, the section shows the files of the last answer that match the new text
  too, and does not say that nothing matches. A file that is gone (`forget`) stays out until its
  folder has been read again. A section that is drawn asks again with each new index, for a text as
  for the files to go on with. It also asks again when a reading the user waits for ended, when a
  folder's first reading did while others are still read, and when the state of the search changed
  while no file shows. It asks once more when the request of another drawn section overtook its own,
  which then gets no answer. It learns of that from the answer as the model told it to all sections
  at once (`LauncherModel::file_results`), so the other section holds its answer by then. A section
  that is not drawn never asks: its request would replace that of the one the user sees.
- **Strip of times** (`ui/strip.rs`). With a text that asks for files, in every surface: above the
  list under Files, and under All a row of the list (`Row::Strip`) below the name Files, while files
  are listed or a time or a mass is chosen. One bar for each time with matches, from the counts of
  the answer, so also for a time without a row. The chosen time keeps its bar without a match. The
  height goes by the logarithm of the count. A bar does what the heading of its time does
  (`show_only`); the chosen one leads back to all times, or to the whole range that a phrase names.
  The strip scrolls by itself only to a bar that got the keyboard or was chosen, and to its start
  with a new text or filter or a new opening. It stays when the keyboard leaves a bar: a press takes
  the keyboard to the field, and a bar that moved before the release would lose the click. As a row
  it leaves a vertical turn of the wheel to the list. The list keeps one row built for the keyboard,
  that of a heading, of the strip, of what was understood or of the card that offers folders; when
  a heading or that card leaves the list with the keyboard, the field gets it (`follow_row_focus`).
- **The selection after narrowing.** Under All a bar, a heading of a time or a mass selects the first
  of its files (`sort_narrowed`), also when the files come only with the answer, unless the user
  moved the selection before. The list does not move while the rows from the strip to that file are
  in view (`Rows::show`, by the heights of the rows, as gpui has measured none right after a
  change); else the name Files goes to the top. Without a file the list keeps its place until the
  answer. That then scrolls once, unless the user turned the wheel since, and holds every tile, as
  other apps come under the pointer. A way back goes to the top.
- **Room of the strip and the pane** (`has_strip`, `has_pane`). The filter, the text (for the
  strip), the surface (for the pane) and whether the search is on decide it, never what an answer
  holds or which file is selected. The row of what was understood has its room by the filter, the
  text and the search alone (`has_understood`), and by the same rule it is a row of the list under
  All (`shows_understood`), but there it moves with the files. So no answer moves the list under
  Files. The strip under All has no such room: it comes and goes with the files, below the good
  matches of the rest.
- **Pane of the selected file** (`render_pane`, `ui/picture.rs`). Only in the launcher window, under
  Files: the picture or else the icon of the kind, the name, and the date and size. The picture is
  asked for once the selection stayed on the file for 150 ms (`PICTURE_REST`). Under a text that
  asks for no files none shows by itself: the user must have pressed an arrow key, also one that led
  nowhere. A new text or filter, a new opening and a list that selects another tile by itself take
  that back.
- **What has no picture.** A mass of files, a package and a cloud-only file. The files inside a
  package may still be in the cloud, and the look at the package sees only its outer folder. The
  mark in the index may be old, so the picture thread looks at the file again just before it asks
  the system, and asks for nothing when that look fails. A file it finds in the cloud gets the mark
  in the pane and on its selected row. The thread forbids downloads for itself first, as the walk
  does; that does not cover Quick Look, which works in another process.
- **Asking for a picture** (`service/files/preview.rs`). The thread `toolcrab-launcher-picture`
  makes one call to the system at a time, and the newest request wins: it replaces the one that
  waits, and a late answer is dropped. Quick Look is told to stop when it takes longer than 5 s. The
  picture is asked for again when the date of change or the size in the file's row changed; the
  refresh button asks again for one that did not come.
- **Releasing a picture.** The section holds one picture. gpui would keep each for good, so
  `PanePicture::release` takes a replaced one out of gpui's decode cache and out of the atlas of the
  window. The same happens when the section is no longer drawn.
- **Dragging a file out** (`logic::drag_offer`, `drag_out`; macOS only). A row of a file, in every
  surface, gives the one path of its file and whether that is a directory, as a package is. A mass,
  a cloud-only file and a row that is held give nothing, and neither does the selected row once the
  picture thread found its file in the cloud.
- **End of a drag.** gpui keeps a drag for the whole app, so one whose window closed would go on in
  the next window. A section that is no longer drawn or is released ends its own drag
  (`leave_drag`). When no window is left to end it in, `LauncherModel::left_drag` keeps it for the
  next section that opens (`end_old_drags`). The drag of another view and one that the system owns
  go on.
- **Choosing folders.** Each opening of the launcher by the user, in any window, calls `take_offered`
  (`ui/card.rs`): while `[launcher] folders` is not in the config, and `files` is not there as off,
  it stores the user's Desktop, Documents and Downloads folders and then `files = true`. A start of
  the app does not, nor does an opening while the config file could not be read. An opening that an
  agent caused chooses nothing: `settings_commands::dispatch_as` runs an agent's command in
  `toolcrab_ui::opener::run_for_agent`, and each window with sections notes with `note_shown` who
  asked for what it shows. The note is the window's and the next one replaces it, so the user's next
  opening, tab click or hotkey chooses the folders. A window that shows sections must call
  `note_shown` wherever it opens or changes its section (the island opened by hover:
  `note_hovered`, which chooses the folders all the same). The switch in
  Settings does the same when it is turned on. So a search the user switched off stays off, and a
  list the user emptied stays empty. Only folders that exist are offered: a start asks the disk for
  the facts of each (`offer_existing`). That lists nothing, so macOS asks the user nothing, and it
  runs off the UI thread, as a dead network disk may never answer. When none exists, or the disk
  has not told yet, nothing is stored and a later opening tries again. While the list is absent, or
  empty with the search on, Files
  shows a card with the same folders, and so does All, as its last row, for a text that asks for
  files (`logic::shows_card`); under All only with at least one folder to offer and while no file is
  listed. Until its button is pressed it stores nothing and no folder
  is read; then it stores the checked folders first and `files` after them. The Settings
  page (`ui/folders.rs`) has the switch, each folder with its state, a Stop for a first reading, Add
  folder, remove and Refresh. While an opening would still choose the folders, the page names them.
  A folder added then is stored after them, as the written list takes that choice from the opening.
  Adding a folder also stores `files = true`, unless `files` is in the config.
- **Fresh files.** The folders are not watched. Each time the section shows, `Files::refresh` reads
  again the folders whose last reading is older than 5 minutes, took less than 300 ms or failed,
  but none whose reading the user stopped. A folder that was read well shows nothing of it. When a
  reading brings another index, the open section asks for its files again, so a new file shows
  without another key. When a text finds no file, or a phrase only files by its whole text as a name
  (with no time or mass chosen by the user), the section asks once per opening for a second look
  (`Files::look_again`): it also reads the well-read folders whose last reading is older than 10
  seconds, and until it ends the line that nothing matches is held back. The files found by the name
  stay listed meanwhile, and a new index asks for the phrase first. A section that stays open
  may ask again 5 minutes later, at the next text. A folder whose reading the user stops is not read
  by a second look or a Refresh that was asked before the stop.
  Under that line a smaller text names the folders that were searched, with a mark on one whose
  files are not all in the index, and the chosen ones that were not (`ui/searched.rs`): under Files,
  and under All when nothing at all is listed for a text that asks for files, or when the head of
  the files has none under it (`logic::state_line`). The state of a folder decides (`Ready` or not),
  not whether it still has entries. One that was read before keeps its part of the text while it is
  read again (`searched::settled`), so Refresh does not change the text. The text is a row of its own (`Row::Searched`) and comes and
  goes with the line (`logic::shows_searched`), so it claims nothing before the answer or during the
  second look. Its lines are measured before it shows.
  Refresh, after the chips under Files and on the Settings page, reads all (`refresh_now`); the one
  after the chips spins and does nothing meanwhile. While a folder is in its first reading and the
  text asks for files, a line says that the folders are being read: under All until a file is
  listed, under Files also below the files that are. It is the last row of the list, so nothing
  above it moves when it comes or goes, and it does not wait for the answer to the text. A folder
  that was read keeps out of this while it is read again, also an empty one
  (`FolderStatus::is_in_index`), and so does a refused one that the system still refuses
  (`FolderStatus::is_still_refused`, `LauncherModel::has_first_reading`).
- **The question of macOS** (`files/asking.rs`). macOS asks at the first listing of a guarded
  folder and holds that call until the user answered. So a walk lists such a folder once by itself
  (`Files::list_first`) before the crate does, and only that call counts as a question that may
  stand (`Files::may_be_asking`), for at most 2 minutes: from before it, because the keyboard is
  gone the moment it blocks, and not over the reading of what is in the folder. An end by these 2
  minutes is told from one by an answer (`Files::question_ended_by_age`).
- **Refused folders** (`ui/refused.rs`). Under All and Files, whatever the text, a notice above the
  list names the folders macOS does not let Toolcrab read and opens System Settings. A folder
  inside a guarded one (Desktop, Documents, Downloads) goes by the name of that one, as macOS lists
  it (`logic::named_as_guarded`). A second button takes the chosen folders that are refused
  themselves out of `launcher.folders`; the key stays, also as an empty list, so no opening chooses
  them again. The button is not there when only a folder below a chosen one is refused: that notice
  ends with the access or with the chosen folder. The height a section asks for before it is drawn
  counts the notice with its buttons (`LauncherModel::refused_content`). When the
  section's window becomes active again while a folder is refused or in its first reading, which
  tells its refusals only at its end, `Files::refresh` runs as at an opening. The notice stays while a refused folder is read
  again, so nothing moves under a click that activates the window. When it comes, goes or
  changes its height by itself, the rows are held as after a change of the list. The main window
  asks for the same reading while it has no section of the launcher, for the Settings page, whose
  row of a refused folder keeps its text and button meanwhile and has no Stop. A walk
  keeps the guarded folders below its root (Desktop, Documents, Downloads) that answer as refused,
  and the status of the chosen folder carries them, so the notice and its row name them too. The
  General page's Permissions group has a row with the names of the notice and the button to the
  pane (`contract::refused_folder_names`, `open_folder_access`) while the model holds a refused
  folder, whatever a section shows. It is no `permissions::Need`: a `Need` reads the platform
  without the launcher's model and also feeds the island's warnings and `toolcrab doctor`, and
  whether a folder is allowed is not known without reading it, so there is no "Allowed" either. At a
  look the service asks those folders again and reads the chosen folder when one is allowed now.
  It asks a chosen folder that was refused itself too, before its reading shows (`Disk::is_closed`):
  one that is allowed now is in its first reading, and one still refused shows nothing of it.
  Other unreadable places below a chosen folder, those that only Full Disk Access opens, are
  counted, not named.
- **The kept search** (`ui/kept.rs`). A panel closes when System Settings comes to the front, and its
  next opening builds a new section. So the notice's button first keeps the section's text and
  filter in the model (`LauncherModel::keep_search`, which knows no reason), and the next opening by
  the user whose field is empty takes them (`restore_search`), once and within 10 minutes
  (`KEPT_FOR`, by the system's clock, which counts sleep too). A panel closed by its watch keeps
  them too (`contract::keep_search_of`), but only while a guarded folder, or one around or inside
  it, is in its first reading: never on Linux and Windows, which guard none. Only the kind of
  surface that kept a search takes it (`takes_from`): the popover and the launcher window are one
  kind, the island is another. An opening of the island by hover (`opener::opened_by_hover`) neither
  takes nor forgets a kept search, also when the user then clicks in it: that waits for one by a
  click or the hotkey, as the island drops its sections when the pointer leaves. The main window's
  page neither keeps nor takes: it does not close, so its text stays by itself. A blank
  text keeps nothing and leaves what was kept before. An opening by an agent leaves
  the search for the user, as with the choice of folders, and one of another kind leaves it for the
  kind that kept it. A section that still has a text neither takes nor changes anything, and a new
  text in any section forgets what was kept. Nothing is stored on disk.
- **What is not read** (`skip.rs`, `walk.rs`). The walk reads listings and metadata, never the
  content of a file, and downloads nothing: a cloud-only file is listed with a mark, a cloud-only
  folder is not entered. Hidden items, `node_modules`, `target` next to a `Cargo.toml`, `Library`
  or `snap` in the home folder and `/System/Volumes` are left out; links, media libraries and other
  macOS packages are listed but not entered. A network, FUSE or autofs mount inside a chosen folder
  is not even looked at, as it may never answer; it must be chosen itself. The Settings page names
  these rules.
- **Folders and the usage.** The settings reach `Files::set_folders` at the start of the app and at
  every change; `Files` keeps them while the module is off. A folder that is gone from the list
  takes its files out of the usage at once, also while the search is off or another folder cannot
  be looked at; when the module is off, at its next start. Files that a folder still in the list
  covers stay. A linked folder counts as its target too, once a look has found it since the app
  started. A list that cannot be read removes nothing. After each plan the usage also loses the
  files that are under no chosen folder, but nothing while one of the folders cannot be looked at,
  as on an unplugged disk, or while the search is off with folders chosen. Only this finds a folder
  removed while the app was closed, or while the module was off when the app closed before the next
  start of the module.
- **Escape** ends the drag of a file first, then the listening, then leads back from the files of a
  mass, then from those of one time to all times, then clears the text, then closes.

**Widget panels** (`widgets.rs`). One widget set and one view serve two places: the island
(at most two rows; `[island] widgets`, `wide_widgets`) and Home (`[window] home_widgets`,
`home_wide_widgets`; absent means `cpu`, `gpu`, `memory`).

**Notices** (`toolcrab_core::notice`). Features post a timed `Notice` or a lasting `Activity`
to a `Notifier`; the island shows them and drops them while it is off. Texts are `Label`s (a
UI key looked up when drawn), so `toolcrab_core` needs no UI crate. A mutable notice names its
`[island]` switch (`Notice::island_switch`), so the island knows no feature's notice kinds. A
notice without a switch (the agent notice, the password notices) always shows.

**Ducking** (`toolcrab_core::duck`). Like the `Notifier`, one `Ducking` is made in `features.rs`
and handed to the dictation and to read aloud (each holds a level through its own `DuckHold`
while it records or sounds) and to the audio feature (which lowers other apps to the lowest
level any holder holds), so neither crate depends on the other. A feature that lowers other apps
takes its own holder (`Ducking::holder`), so one feature's release never lifts another's duck.

**Selections** (`toolcrab_core::selection`). One `SelectionHub` and one `PressEngine` are made
in `features.rs` and handed to the clipboard (`with_selection`), whose copy on select listens to
the hub, and to the binary's pill (`pill.rs`), which listens to it as a fetcher while
`[selection] buttons` is on or the quick action is Read aloud and Read aloud can run now (module
on, voice model ready; `pill::follow` applies again when that changes). The hub makes the
`SelectionSource` at the first `listen` and keeps one watch while any listener watches; each
gesture goes to every watching listener (an end to its `Inbox`, a click to its callback). A
plain click (`SelectionGesture::Click`, its end of `GestureKind::Click`) is also the newest end
of a listener that asks for clicks (`Listener::set_clicks`, off by default): the pill asks while
its buttons are on, copy on select never. A
read of a finished selection (`Inbox::read`, with the retries while an app builds its tree) is
shared with every listener asking for the same end while it is in flight and no gesture came
since; once it ends the hub keeps nothing, and a later ask reads again. What a feature judged or
pressed before stays in the feature, but for what an app's pressed Copy gave a fetcher (below).
Where an app gives no text (or, after a drag, only a too-short text of a focused element whose
frame holds neither end of the drag: a page that draws its own text) but offers its own Copy, the
`PressEngine` (`selection/press.rs`) does the mechanics once for every feature: it snapshots the
clipboard, marks the press as awaited in the app's one `OwnWrites` (which the clipboard's
watcher reads, so it leaves the change alone), presses Copy, waits, tells whose change it is
(`change_by`), then keeps the copy or puts the old clipboard back exactly, one press at a time
for the app. Only the press that set the mark clears it, however it ends (judged, timed out, or
its `Press` dropped), and a mark past its time stops no other press; a press judged after a
later one took the mark touches nothing (`Overtaken`). Whether to press, and whether to keep the
copied text (the caller's verdict), stay with the feature; a copy kept as the user's
(`KeepAsUsers`) gets no mark, so the watcher records it as an ordinary copy. While a listener
fetches (`set_fetching`), the hub keeps what the gesture's press gave (awaited, its text, or no
text) until the next gesture, until the fetchers forget that gesture (`forget_copied`) or until
the last fetcher stops fetching; a press whose Copy was not pressed leaves nothing there.
`PressEngine::fetch_text` gives that text, as often as it is asked, waits for that press, or
presses itself when nobody did, so a fetcher presses no second time after another press of the
same gesture. Copy on select does not read what the hub keeps: it skips a gesture whose Copy a
fetcher's press still awaits, and may press itself after a fetcher's press ended. Read aloud
does not listen to the hub: its Read selection reads and holds a selection through a source of
its own. The pill shows its buttons in a `PopupWindow` at `selection_frame`, with its tooltips
in `popup_tip` windows. Its row: Copy and Paste as icon-only squares, then the ready selection
actions of any feature in rank order (Read aloud, Translate, Summarize; Translate and Summarize
run the text model in the Text module's window by the selection, which shows the answer as it
grows), each with its icon and title, then ⚡ while a quick action can run, then Close; a
divider stands wherever the service changes (`pill::settings::service`: an action's id before
the first `.`) and before ⚡ and Close. Of a service with more than one ready action the row
shows only the pinned ones (`[selection] pinned`, a list of action ids; with none of the
service's listed, its first by rank) and a "…" button; `pill::settings::pinned` and
`pill::settings::pin` are the one rule for the row, the menu's pins and the Settings ticks. The
"…" menu lists every ready action of its service: a click on a name runs it as its button does,
a pin shows or hides its button and the menu stays open. ⚡ is a square while the quick action
is off and shows ⚡ with the action's icon while one is on; it opens the quick menu of the quick
actions that can run, where a click on the checked one turns the quick action off and on
another switches to it. The quick action runs Read aloud's, behind the quick action Copy's
gates (`select_copy::decide`, `may_press`), never for a click.

The pill prefers the side above the selection, the side below in an app that shows a panel of
its own above a selection (`toolcrab_core::selection::shows_a_panel_above_selection`); the centre of its first
button (Copy, `PillShape::lead`) follows the pointer's x, kept between the selection's edges
(`toolcrab_platform::near_selection`), then the pill is pushed into the visible area. A side
of the selection counts only when the edge the pill would stand by is within
`SELECTION_REACH` (160 points) of the pointer's y: an app's rect for a selection across
several blocks (Slack's messages) can start far above the selected text. Without the
selection's rect, or with no side in reach and with room, it stands by the pointer, and its
tooltips turn away from the pointer (`pill::away`); with the app's Copy (`PillSource::CanCopy`) the
rect is never asked (`Trigger::consider`), as such an app tells none to trust. The
result window's centre follows the pointer's x, kept between the selection's edges (centred on
a selection narrower than it), then the window is pushed into the visible area
(`below_selection`). The pill draws its menus itself
in its own window, whose frame is the union of the row and the open menu (`pill/menu.rs`:
`MenuKind` `Quick` or `More` of a service, `Placed`): the view sends `Msg::Menu`,
`Pill::relayout` lays the pill out again through `PillSink::reshape` and `PillSink::place`, and
`Closer::reframe` gives the closer the new frame, keeping its time and applying the stop or run
rule at the last pointer seen. The side all its menus open on is decided once at show
(`menus_side`, on `toolcrab_platform::preferred_side`, which `popup_tip` shares), and the view
anchors the row to the left corner of the opposite window edge, to which the window also holds
its last picture until the new size is drawn (`toolcrab_platform::Held`, set by
`PopupWindow::hold`), so the row holds its place while the window's frame and its view change
a turn apart, its width too; a row that gets wider is pushed into its display
sideways (`pushed_in`), and a menu that stays open keeps its place (`Placed::kept`). A click
that changes a setting from a menu stores it and asks for the re-layout in one deferred call
(`Clicks::store_then_menu`), so the re-layout reads the stored value. No tooltip shows while a
menu is open.

A plain click gets the pill only where it left a field's whole text selected (a browser's
address bar): after a settle wait the pill's worker asks `SelectionSource::read_click`
(`ClickRead::Selected`, `Soon` or `Nothing`) and asks once more `AGAIN` later on `Soon`
(`Trigger::read_click`). A gesture pressed on a window's title bar (`PressWindow::TitleBar`)
gets no pill, but for a click and for another gesture that read a text whose press landed in
the focused text field (`SelectionSource::pressed_in_field`, asked by the pill's `judge` only
then), as an address bar sits in the window's top strip; a moved window, a password field and
an offered Copy there stay refused. A window the OS layer tells full screen at the press or the
release (`WindowFrame::full_screen`) has no title bar, and a shift of its edges within
`select_gesture::FULL_SCREEN_SLACK` is no move: activating a full-screen window may redraw its
frame by a point. Windows tells a window that covers a whole display and has no title bar (both
bits of `WS_CAPTION`): a maximised window keeps its title bar and covers a display whose taskbar
hides itself too, and `IsZoomed` stays true for one that went full screen; macOS tells none.

Paste is always in the row, enabled where the selection's place takes text
(`Editability::takes_text`, the rule copy on select has for a text field) and the paste keys
can be sent (`toolcrab_ui::paste::pastes`), decided once when the pill is laid out
(`PillButton::Paste`); elsewhere it is drawn disabled with its own tooltip ("Paste works only
in text you can edit") and a click on it does nothing, so the pill's width does not depend on
the place. The editability goes with the gesture to `PillSink::shape` and `Shown`, so the
measured and the drawn pill have the same buttons. A click on an enabled Paste presses no Copy
and reads nothing: after the pill closed, `toolcrab_ui::paste::paste_into_app` pastes the clipboard as it
is into the app the pill was shown for, only while that app is still in front; it shares the
wait for the focus and the paste keys with `paste_after_close`. A read
that failed for want of Accessibility counts in `permissions::needs_accessibility` beside the
features' needs.

**One voice at a time** (`toolcrab_speech::arbiter`). One `Arbiter` is made in `features.rs`
and handed to the dictation service and the Read aloud service. A voice takes the floor (`Arbiter::take`, `speech_player::read_aloud`): the voice that has it is
stopped first, then the new one starts. A dictation recording (`Arbiter::record`, new or a
continuation) stops any voice and refuses voices until it ends; the microphone probe stops any
voice (`Arbiter::hush`) but does not refuse them. A voice asked for some time before it sounds
notes the arbiter's `Era` (recordings begun, grants per voice) when asked; `Arbiter::take_since`
and `overtaken` drop it when a recording began or the other voice took the floor since then,
and `take_since` also when its `still_wanted` (asked inside the turn) says a newer request of the
same voice replaced it, so a reading asked before a dictation never sounds after it and an older
reading never silences a newer one.

**Attention** (`attention.rs`, model in `toolcrab_ui::attention`). Items the user should act on,
which stay until their cause is gone and lead somewhere (open a tool, ask for Accessibility,
show a file). Each source replaces its own items. Sources: features' `FeatureUi::attention`
(Homebrew updates or a failed check; clipboard likely-password count, never text; an agent's
held deletes; a clipboard history that did not load whole; an app the launcher
could not open, `launcher.open_failed`, a file it could not, `launcher.file_failed`, whose
name only the drawn text gives, or an action that failed, `launcher.action_failed`), then
the app's (missing Accessibility, a broken `config.toml`, a failed write of it, one question per
agent not answered yet; the update: a new version or a downloaded one not put off, a failure
whose notice the user has not seen, never a failed timed check; an error report whose newest the
About page has not shown in this run). `attention.list` stays English. Severity is shown by icon and count as
well as colour.

**Error reports** (`crash.rs`; `crash/view.rs`: About group and attention item as pure functions
of the reports). The panic hook is the first line of `main` and writes `<state>/crashes/`. Every
text goes through `scrub` (home as `~`, the user name as `<user>`, quoted data cut, 300
characters). The app sends nothing: the About page, `report.open` and `toolcrab report` open an
empty GitHub issue form (no data in the link) and copy the details with the log's last lines to
the clipboard (`toolcrab report` prints them), which the user pastes, reads and submits
(`Filing`). The copy goes through the clipboard like any copy and shows in the history.

**Log** (`app_log.rs`). The `log` crate's sink, installed in `main`: with the file for the app
and `toolcrab mcp`, stderr only for other CLI commands. Each record goes to stderr as
`toolcrab: …` and, each message line through `crash::scrub`, to `<state>/log/toolcrab.log`
(opened, appended and closed per record; past 1 MB renamed to `toolcrab.log.1`). Toolcrab's
targets log from `Info` (`TOOLCRAB_LOG`, a `TOOLCRAB_DEBUG_*=1` switch lower it), others from
`Warn`. Diagnostics use `log::…!`; `eprintln!` stays for what a CLI command answers the person
who typed it. A message never interpolates clipboard or dictation text, typed text, config
values, window titles or secrets.

**Row controls.** In a row, card or toolbar, controls every item has sit nearest the anchored
edge; optional controls come after them. A fixed control one item lacks keeps its space, so
columns stay straight. An absent optional control leaves no element and no gap. The order is
the same on every OS and surface. Reference: `render_row` in
`crates/toolcrab_clipboard/src/ui/mod.rs`.

**The mixer's groups and keys** (`crates/toolcrab_audio/src/ui`). Rules to keep:

- **Groups.** An app row, a strip, a master row, an open balance row and the strips' panel are
  `Role::Group`, named by the app or device they belong to (`owner_group`), so their buttons keep
  short names. A group that takes clicks (an app row, a strip) uses `pressable_owner_group`, which
  answers an accessibility press itself: gpui would click the element's centre, where the volume
  slider is.
- **Keys.** A mixer key is bound with `mixer_key`, which also turns it off inside an equalizer
  (`EQUALIZER_CONTEXT`): there a missed key must not change the volume or select another app.
- **A held point** of the equalizer's graph counts from the plot at its press (`Held.plot` in
  `graph_view.rs`), so a graph that moves under the mouse does not take the point along. A held
  width slider is released instead when the graph's place or width changes.

## 7. Platform layer

`toolcrab_platform` has a portable public API with no OS types and three backends
(`src/macos/`, `src/linux/`, `src/windows/`). Rules that need no OS call (screen arithmetic,
clipboard formats, session rules, the sound models) are plain Rust, built and tested on every
OS.

**`unsafe` and FFI** live in `toolcrab_platform`. Exceptions in non-test code: `toolcrab_ipc`
(`src/transport.rs`: peer credentials via `libc`; `src/transport/pipe.rs`: the named pipe),
`toolcrab_speech` (`src/whisper.rs`: a whisper.cpp callback), `toolcrab_tts_helper`
(`src/engine.rs`: the omnivoice.cpp calls), `toolcrab_homebrew` (`src/service/brew.rs`:
`libc::kill` to end a read's process group), and the binding crates
`whisper-rs` and `llama-cpp-2`. Only the platform crate depends on `objc2`. Other OS
interaction outside it: `brew` children in `toolcrab_homebrew` (no shell, stdin closed,
`HOMEBREW_NO_AUTO_UPDATE=1`, `HOMEBREW_NO_ANALYTICS=1`, package names checked; a check runs
`brew update` itself, only when the index is older than the check interval), and the agent
registration in the binary (below). OS paths, tool names and settings URLs also live in the
platform crate (`keep_awake`, `open_terminal`, `open_system_settings`, `os_words`).
`spawn_detached` (`src/launch.rs`) starts a program that outlives Toolcrab (stdio null; its own
session on Unix, `DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP` on Windows); the update starts
the Windows installer and the replaced AppImage through it.

### Capabilities

`capabilities() -> Capabilities` gives each function `Support::Available`, `Limited(key)` or
`Absent`, probed once at the first call (`src/capabilities.rs`). Linux probes per session
because the same OS offers different functions per desktop. Contracts:

- `Feature::available` reads its capability; `Registry::sync` never starts an unavailable
  feature, so it has no commands and no MCP tools. The Modules page shows it disabled.
- A missing option is hidden, never a dead switch. The UI reads `capabilities()` when it draws.
- A function found broken while running is withdrawn for the run (`withdraw`); the UI and
  services then behave as if it never existed.
- A function the backend lacks returns the typed `Unsupported` error, never a silent `Ok` or a
  made-up value.
- Without the source app, clipboard app rules fail closed: the strictest rule applies to every
  copy.
- Without a tray the app runs with its main window and hotkeys; a login start (`--background`)
  opens that window when no icon came 10 s after the start (a late watcher's icon counts).
  Without `global_pointer` (X11)
  the island closes when the pointer leaves it.
- Feature tests run on any OS (`cfg!(test) || capability`).

### Capability × OS

Modules are under `crates/toolcrab_platform/src/`.

| Function | macOS (`macos/`) | Linux (`linux/`) | Windows (`windows/`) |
| --- | --- | --- | --- |
| Tray | `NSStatusItem` (`macos.rs`) | StatusNotifierItem via `ksni` (`tray.rs`); no click position → the popover opens at the top right of the screen | `Shell_NotifyIconW` on its own thread (`windows.rs`, `shell.rs`) |
| Global hotkeys | Carbon `RegisterEventHotKey`, no permission (`hotkey.rs`, `keyboard_layout.rs`) | GlobalShortcuts portal (`portal.rs`, `shortcuts.rs`) | own thread (`hotkeys.rs`) |
| Clipboard watch, source app | `NSPasteboard`; source only from `org.nspasteboard.source` (`pasteboard.rs`) | X11 CLIPBOARD + XFIXES, owner's `_NET_WM_PID`; needs an X server (`clipboard.rs`, `selection.rs`, `source.rs`) | native formats (`clipboard.rs`, `formats.rs`) |
| Paste into front app | Accessibility + synthetic ⌘ + the key typing `v` in the current layout (`paste.rs`) | RemoteDesktop portal, Ctrl+V (`paste.rs`, `remote_desktop.rs`) | synthetic Ctrl+V (`paste.rs`) |
| Media keys / per-app play | HID system event, needs Accessibility (`media.rs`); no per-app | MPRIS (`media.rs`) | media sessions, else `SendInput` (`media.rs`, `media_names.rs`) |
| Devices, volume, mute | Core Audio HAL (`devices.rs`, `volume.rs`, `mute.rs`, `balance.rs`) | `pulse-native` (`audio.rs`, `audio/`) | COM worker thread (`audio.rs`) |
| Per-app volume / meter taps | process taps, macOS 14.4+ (`tap.rs`) | `pulse-native`; changes given back at the end (`audio/restore.rs`) | session volume ≤ 100 %, boost above via process loopback (`audio_boost.rs`) |
| Per-app equalizer (`app_equalizer`) | the volume tap plays through the portable `../equalizer.rs` (`tap.rs`) | absent | the copy of the boost plays through `../equalizer.rs` from 10 % volume up (`audio_boost.rs`, `ReplayFilter` in `session_model.rs`), build 20348+; limits in "Windows audio" below |
| App list and launch (`app_list`) | a scan of the application folders, `NSWorkspace` opens (`app_list.rs`, rules in `../app_list.rs`) | the desktop entries this desktop shows, `gio launch` (its exit status is awaited for up to 5 s), else the entry's `Exec` (`app_list.rs`, `apps.rs`) | the shell's `shell:AppsFolder` without its web links, documents, folders and uninstallers, ids are AUMIDs; `IApplicationActivationManager`, else the shell's open (`app_list.rs`, rules in `app_list_model.rs`) |
| Colour pick | `NSColorSampler` (`color.rs`) | portal `PickColor` (`color.rs`) | own loupe with hooks (`color.rs`, rules in `loupe.rs`) |
| Keep awake | `caffeinate -di -w <pid>` child (`awake.rs`) | portal Inhibit, else ScreenSaver (`awake.rs`) | power request (`awake.rs`) |
| Machine load | mach, sysctl, IOKit (`monitor.rs`) | `/proc`, sysfs, `nvidia-smi` (`monitor.rs`, `gpu.rs`) | `GetSystemTimes`, PDH GPU counter (`load.rs`, `sampler.rs`) |
| Processes | libproc + `../unix.rs` (`processes.rs`) | procfs (`processes.rs`, `procfs.rs`) | `processes.rs`, `process_table.rs` |
| Island overlay | `overlay.rs` | X11 only (`x11.rs`) | layered, never-activated (`overlay.rs`, `overlay_model.rs`) |
| Capture hiding | `NSWindow.sharingType` | absent | `WDA_EXCLUDEFROMCAPTURE`, Windows 10 2004+ |
| Launch at login | LaunchAgent plist, never `launchctl` (`login_item.rs`) | XDG autostart entry (`login_item.rs`) | `HKCU\…\Run`, reads `StartupApproved` (`autostart.rs`, `run_key.rs`) |
| Backup exclusion | `NSURLIsExcludedFromBackupKey` (`backup.rs`) | absent | absent |
| Selection read (`selection_copy`) | a global mouse monitor feeds `select_gesture::pump_gestures`; Accessibility reads the text, else the app's Copy is pressed (`selection.rs`, `ax.rs`) | absent | a `WH_MOUSE_LL` hook thread feeds `pump_gestures_except`; UI Automation's text pattern reads the text; no permission, never the app's Copy, no password field, no app with higher rights (`selection.rs`, rules in `selection_model.rs`) |
| Key, Escape and app watches | key-down monitors, need Accessibility (`modifier_taps.rs`); the workspace's activation notice (`overlay.rs`) | absent | one `WH_KEYBOARD_LL` hook on the `toolcrab-keys` thread; a WinEvent foreground hook (`watches.rs`, rules in `watch_model.rs`) |
| Dragging a file out of a window (`drag_out`) | gpui hands the drag to the system (`capabilities.rs`) | absent; gpui could on native Wayland, untried | absent |
| GPU for the local models (`model_gpu`) | Metal on Apple silicon, absent on Intel (`capabilities.rs`) | absent | absent |
| Translucent windows (`translucency`) | glass panes under the content, macOS 26+ (`glass.rs`); the mask that cuts GPUI's blur to a shape (`blur.rs`); Reduce Transparency and Increase Contrast, read and watched (`overlay.rs`) | absent | absent |

macOS offers every function except per-app playback, the output level and `delayed_boost`
(and `model_gpu` on an Intel Mac).
Linux has no capture hiding, caret position, `delayed_boost`, `app_equalizer`, `drag_out` or
`translucency`.
Windows has no Homebrew, no terminal opening, no `drag_out` and no `translucency`, and
`app_equalizer` only from build 20348 (with `app_boost`). Reading selections in other apps
(`selection_copy`: the quick actions and
the buttons at a selection, the Selection page, Read selection) is offered on macOS and on
Windows where UI Automation starts (`windows::selection::support`); `starts_the_pill` also
needs `global_pointer`. Linux answers it absent until the selection features work well on
macOS and Windows. Read selection
needs read aloud, so it stays on macOS.

### Portable types

| Type | Contract |
| --- | --- |
| `app_dirs()` | Folders per OS (section 10). Pure functions of the environment, tested on every OS |
| `owner_only` | The one place that makes files 0600 and folders 0700 (`Unsupported` on Windows, where the profile ACL protects them) |
| `toolcrab_ipc::Endpoint` | `UnixPath` (socket in the runtime folder) or `Pipe` (`\\.\pipe\toolcrab-<user SID>`). Lines end in `\n`; `\r\n` is accepted |
| `LocalRect` / `ScreenRect` | A window is placed in one display's own coordinates; only the backend converts to global ones (Wayland has none, Windows scales per monitor). Without a tray anchor the popover opens at the top-right corner of the visible area |
| `AppId { kind, value }` | `Bundle`, `Desktop`, `Aumid`, `Exe`. Text form: a bare bundle id, else `desktop:` / `aumid:` / `exe:` prefixes, so macOS configs and JSON files stay version 1 byte for byte |
| `Pid(u32)`, `StopMode` | `AskToClose` (SIGTERM, `WM_CLOSE`) or `Force` (SIGKILL, `TerminateProcess`). On Windows a process without a visible window cannot be asked to close |
| `os_words()` | OS names in UI text: a placeholder (`%{os}`, `%{cmd}`, …) or a per-OS key (`<key>.macos` / `<key>.others`). `TOOLCRAB_OS_WORDS=macos` renders macOS words elsewhere; tests that check English texts and golden files need it (CI sets it) |
| Key names | `toolcrab_ui::primary!("q")` is `cmd-q` on macOS, `ctrl-q` elsewhere. In config hotkeys `cmd` is the platform key and `primary` is `cmd` / `ctrl`. A taken combination is `HotkeyTaken` |

### Gotchas worth knowing

- **Linux sessions.** `session::detect` is a pure function of the environment. On GNOME on
  Wayland the app's windows go through XWayland (`session::backend`), because GNOME lets no
  client place its windows or keep them on top. The clipboard watch and the island need an X
  server; there is no native Wayland backend.
- **Pointer position.** `pointer_position` answers on macOS and in an X11 session. XWayland knows
  the pointer only over X windows, and on Windows GPUI opens a window meant for another monitor on
  the primary one, so both give `None` and the launcher window opens on the primary display.
- **Windows audio.** One COM thread (`toolcrab-audio-com`) owns every COM object; callers wait
  at most 5 s. The default-device pickers (`IPolicyConfig`) and one-app-on-another-output
  (`IAudioPolicyConfig`) are undocumented interfaces: offered only when a probe finds the
  method table (`toolcrab doctor` shows `default_device` and `app_device`), and withdrawn for
  the run on interface-level failure. `ClearAllPersisted…` is never called, as it would wipe
  the user's own Sound settings. Every session volume Toolcrab changes is listed in
  `<state>/audio/changed-sessions.json` and given back when the tap ends or the app next plays.
  The boost above 100 % plays a copy 20–40 ms late, so it sits behind the setting
  `audio.boost_above_100` (`delayed_boost`). An equalizer that is not flat plays through the
  same copy, without that setting, from a gain of 0.01 up (`REPLAY_FLOOR`, -40 dB, 10 % on the
  slider): the app's own sound, lowered to 0.001 (`QUIET`), then stays at least 20 dB below the
  copy. Under the floor the app plays directly, without the equalizer. Limits of the copy: 20–40 ms
  late; the Windows mixer shows about 0 % for the app; 48 kHz stereo; not for an app on two
  devices; not when a child process of the app plays on its own; not on Windows 10. Where it
  cannot run, the app plays at its volume (at most 100 %) without the equalizer. Pure rules:
  `windows/audio_model.rs`, `windows/session_model.rs`.
- **An app at 100 % keeps its own mixer volume.** At 100 %, not muted, centred and not sent to
  another device (`Setting::keeps_own_volume`, `Shared::sync_gain`), a tap only lowers the app for
  a dictation or plays an equalizer, so it is relative (`TapGain::relative`): its gain scales the
  volume the app has in the system mixer (`relative_level`) instead of replacing it. On Windows the
  copy then plays at that volume, and the floor above counts it too (`heard_gain`). At any other
  setting the tap's gain replaces the mixer's volume. A macOS tap always scales the app's own sound.
- **A Windows copy runs only while its app plays**, and `IDLE_HOLD` (10 s) longer, as Windows does
  not go to sleep while an audio stream runs. An idle session waits at the volume it has without a
  copy (`held_volume`). So the first moment after a longer silence is heard directly, without the
  equalizer: until the capture runs and for 50 ms after the copy's first block (`LEAD`), at most
  250 ms after the start of the copy (`MOST_LEAD`; longer while the copy is hushed). Only then is
  the app lowered (`session_model::lowers`).
- **The Windows ledger** (`changed-sessions.json`, `Ledger`) lists what each changed session had
  before Toolcrab and, in the optional field `wrote`, the volumes Toolcrab left it at.
  - `note` writes `wrote` once the taps' volumes have not changed for one second (`NOTE_SETTLE`);
    `unnote` removes it before the next change. Without it the listed volume is given back whatever
    is found. So after a crash within that second a volume the user set since is overwritten, but no
    app stays lowered.
  - For a listed session no tap holds (at the next start, or when the app plays again) `give_back`
    puts back only what is still as Toolcrab left it (`same_volume`, half a percent). The master volume and the channels are judged separately, so a master the user
    moved stays while the channels are given back.
  - When a tap ends, each session gets its own volume back. `State::end` first reads it once more
    (`rebase`): a change from outside becomes its own volume where `kept_write` keeps the tap's
    write, that is under a relative tap or while the app is idle at its own volume. A change over a
    volume the tap set in place of the app's own is not kept.
  - `reapply` handles first the taps whose copy must stop (`apply_order`): the copy of a parent app
    would otherwise also play a child app that is about to get its own.
  - `toolcrab uninstall` gives back what is still listed once the app has quit, on Linux from the
    list of `linux/audio/restore.rs` (`give_back_app_volumes`).
- **Windows console.** `toolcrab.exe` is a GUI-subsystem program (no console flash). A CLI run
  joins its parent's console (`windows/console.rs`); terminals use `toolcrab-cli.exe`; MCP
  clients start `toolcrab.exe mcp` over pipes.
- **Launch at login** (`crates/toolcrab/src/login_item.rs`). Kept in step with the OS entry at
  each GUI start and change, never from the CLI or a test build. The entry runs
  `lasting_program` (on Linux the AppImage, not its mount) with `--background`. All builds share
  one entry (`org.toolcrab.Toolcrab`). An entry the system switched off is left off. The
  reconcile is skipped when the config failed to load, so defaults never re-register an entry.
- **Media sessions on Windows** give no pid: the mixer matches a session to an app by name
  (`toolcrab_audio` `players.rs`).
- **macOS keyboard layouts.** Hotkeys and paste use the key that types the letter under ⌘ in the
  current layout, so Dvorak works and Russian keeps QWERTY.

### Agent registration

`crates/toolcrab/src/agents.rs` and `agents/` register Toolcrab's MCP server
(`<CLI> mcp --agent <id>`) in Claude Code, Claude Desktop, Codex, OpenCode and Hermes Agent.
It lives in the binary because it is knowledge of other vendors' apps, with no OS API.

| Part | File | Contract |
| --- | --- | --- |
| Table | `agents.rs` (`AGENTS`) | Id, CLI, route (CLI, config merge, or CLI add + file remove), config env var |
| Detection | `agents/detect.rs` | `PATH`, known folders, then one login-shell `command -v` (3 s). Runs no agent program and writes nothing. Blocks, so never on the UI thread |
| Children | `toolcrab_platform::output_within` | Limit on exit, pipes drained, no shell, home as working folder. stdin is the null device; only Hermes' `mcp add` gets one line end, which takes the default answer of its questions. Errors keep ≤ 300 characters of stderr, never stdout (it may print the config), but for the one line in which Hermes' add says why it saved nothing |
| Connect | `agents/connect.rs` | Idempotent. Status: not connected, connected, stale (another program path, or other arguments: all are compared, `connect::starts_server`), turned off (`Status::Disabled`: our entry, switched off in the agent), kept off by a rule of the agent (`Status::Blocked`, with the agent's reason: Codex answers `enabled: false` with a `disabled_reason`; only for our current command, with another one the entry is stale), unknown. Connect leaves a blocked entry as it is and gives the reason. It removes a stale entry of a CLI agent and adds it again, and so a turned-off one of Codex and Hermes; a turned-off OpenCode entry only gets its switch set back in the file. All but Claude Desktop's is confirmed by a status read. Disconnecting Claude Code also takes its usage bridge out (`agents/status_bridge.rs`); a bridge that stays is told on the row |
| Config edit | `agents/config_file.rs`, `agents/jsonc.rs` | Edits JSON as text, never parse and serialise: splices one member and keeps every other byte. Refuses non-UTF-8, unparsable, duplicated keys. Backs up to `<file>.toolcrab-backup`, then `owner_only::replace_if_unchanged` refuses if the file changed since the plan |
| Page | `settings_window/agents_page.rs`, `agent_rows.rs` | One shared `AgentsModel`; work on the background executor; nothing polls. `agent_rows::offered` gives a row's buttons by status: Disconnect stands beside Update (stale) and Connect (turned off), and is the only one of a blocked entry. Connect stores the agent allowed; a failure restores the record |

All OS access goes through the `System` trait (`FakeSystem` in tests) and the OS family is a
parameter, so every rule is tested for all three OSes on any machine. The Codex and OpenCode
formats are verified by hand on macOS, the Hermes ones on Linux (1.1.2); the Claude Code format
and the other Windows and Linux locations come from documentation.

- **Hermes** is read by `hermes mcp get toolcrab --json`. Connected means our command, exactly our
  arguments and `enabled: true`. Its exit codes tell nothing about an add or a removal, so a status
  read confirms both. A Hermes older than 1.0 has no `mcp get` and is not supported
  (`Problem::TooOld`).
- **The switch of an entry.** Codex and Hermes report `enabled`; OpenCode keeps `"disabled": true`
  under `mcp.servers` (2.x) and `"enabled": false` under `mcp` (1.x), and a value that is no boolean
  counts as off there. Claude Desktop has no switch; Claude Code's list of servers turned off per
  project is not read.
  With both OpenCode places filled, the version decides which entry counts (`config_file::Reads`).
- **OpenCode's version** (`opencode --version`) is asked at most once for each check and each
  Connect, and only when it matters: when the versions would read a different status from the file
  (`connect::opencode_reads`), and for an entry to add or update, as the form of `mcp add` depends
  on it (`connect::opencode_add`).
- An answer that is not understood is "unknown", and Connect and Disconnect then change nothing.

### Uninstall and the removal watcher

`toolcrab uninstall` takes this copy of Toolcrab out of the system; another copy's entries stay
([ADR 0137](docs/adr/0137-uninstall-one-plan-one-executor.md)). On macOS and Linux a removal
watcher offers the same for the agents, the login entry and the downloaded files after the app was
removed by hand ([ADR 0139](docs/adr/0139-removal-watcher-asks-never-acts-alone.md)). The Windows
uninstaller (`packaging/windows/toolcrab.iss`) runs `toolcrab uninstall --yes` before it removes the
program. Files are under `crates/toolcrab/src/`.

| Part | File | Contract |
| --- | --- | --- |
| Facts | `uninstall/facts.rs`, `quit.rs`, `copies.rs`, `leftovers.rs`, `data.rs`, `program.rs` | Only read; `uninstall::planned` puts them together |
| Plan | `uninstall/plan.rs` | Pure: facts → steps. `--dry-run` prints it and changes nothing |
| Run | `uninstall/run.rs` | Runs the steps over the `Actions` trait, also after one that failed. After an app that did not quit, the other steps change nothing; after a failure that needs another run the program stays |
| Words | `uninstall/report.rs` | All words of the command. `run` hands `Report` the outcomes of each step, which prints them before the next step starts |
| Watcher's decision | `toolcrab_platform::removal_watch` | Pure: facts and time in, steps out. It asks, and never cleans up without a click; `reader` and `trigger` beside it do the reading and the system's job |
| Watcher | `removal_watcher.rs`, `removal_watcher/this_system.rs` | `toolcrab watch-removal`, which the system's job starts from a kept copy of the program; it carries out the steps of the decision |
| Watcher's window | `removal_watcher/window.rs` | The watcher runs on a thread of its own and GPUI on the main thread, started with the first question. The clean-up's lines and its result show in the question's window |
| Clean-up | `removal_watcher/clean_up.rs`, `result_text.rs` | Runs `uninstall::after_removal`: the agents, the login entry, then the downloaded files by the same rule as the uninstall; the person's content stays. `result_text.rs` puts each `Line` into the user's language. The log gets the cause of each failure, never what an agent's own program said |
| Upkeep | `removal_watcher/upkeep.rs` | `renew` installs or renews the watcher, or removes this copy's own when nothing is left to clean |

- **Order of an uninstall** (`plan::plan`): the agents (`connect::disconnect_each`), the backups of
  their config files (`agents/backups.rs`), the quit (`app.quit`), the volumes of other apps (Linux
  and Windows), the watcher (macOS and Linux), the login entry, the menu entry (Linux), the
  permissions (macOS), what updates left beside the app (macOS app, AppImage), the downloaded files
  (`models` in the data folder, `updates` in the cache folder, never through a link), the names of
  Toolcrab's own folders that stay, and last the program. Why the downloads go and the person's
  content stays: [ADR 0142](docs/adr/0142-uninstall-deletes-downloads-keeps-content.md). Why the quit comes before
  the system's entries: [ADR 0138](docs/adr/0138-uninstall-quits-the-app-first.md).
  `--integrations-only` ends after the backups.
- **Who gets a watcher.** The app calls `renew` at each start, on a thread of its own (`main.rs`,
  `keep_removal_watcher`), and only a copy that may be watched gets one (`update::may_be_watched`: a
  macOS app with our signature, an AppImage or the `.deb`), only while there is something to clean
  (`uninstall::anything_to_clean`): in the agents, the login entry or the downloaded files.
- **The watcher's end.** After the clean-up it deletes its job files and the kept copy, then shows
  the result, and last unloads its job, which may end the process.


### Adding an OS backend

Implement in `src/<os>/` behind `cfg` the functions whose capability it turns on, return
`Unsupported` from the rest, probe `capabilities()`, give `OsWords` (with `session_critical`),
`app_dirs` and the IPC endpoint, convert between global and display coordinates, and add the
target dependencies in `toolcrab_platform/Cargo.toml`.

**CI** (`.github/workflows/ci.yml`): Linux (fmt, clippy, tests), Windows and macOS (clippy,
tests) on every push to main and every pull request; Linux and Windows run with
`TOOLCRAB_OS_WORDS=macos`.

## 8. Dictation, speech and text models

`toolcrab_speech`, `toolcrab_llm` and `toolcrab_tts` are engines with no UI, no settings and no
per-OS logic (only a Windows process flag).
`toolcrab_dictation_service` holds the dictation's work; `toolcrab_dictation` is the feature over
it, which starts and stops the service the binary built. The feature needs no
capability, so it runs on every OS; options that need `synthetic_paste`, `app_activation`, `caret_position` or `overlay_windows` are hidden
where absent.

**Speech** (`toolcrab_speech`). Capture (cpal) → lock-free ring → writer thread
(`toolcrab-dictation-writer`: 16 kHz mono `audio.wav`, data chunk last so a crash leaves a
readable file) → `pipeline::transcribe_window`: Silero VAD, cut at pauses, Whisper decode,
`filter` drops hallucinations on silence, `language` picks per chunk. Both engines are
whisper.cpp; `engine.rs` traits allow fakes. `models` pins each model's size, SHA-256 and a URL
at a repository commit. `speech_player` plays synthesized speech as it arrives (plain PCM, sentence
starts and a paragraph flag per unit, so it does not depend on `toolcrab_tts`): per unit a silence
trim, an 8 ms fade, one loudness, a `wsola` time-stretch to the speed (copied as is at 1x) and an
exact pause divided by the speed, on the same `Output` and `Resampler` as the dictation player.
Known limits: it keeps every unit (16-bit, about 173 MB per hour at 24 kHz) so
`previous_sentence` can go back to the start; a speed change is heard after about 300 ms; pause
and jump cut the old sound with no fade-out; the place in stretched audio is accurate to about
17 ms; at a device rate other than the speech's rate each pause / resume can shift the place by one source
sample; the pause after the last unit is played before `End`; Read aloud is its caller.
`arbiter` lets one voice sound at a time: the floor (`Floor<S>`) keeps the voice's sound and drops
it (stopping it) when another voice takes the floor or a recording starts; each grant has a token,
so the late end of an older voice frees nothing. The stop of the old voice and the start of the
new one run in one turn on the caller's thread, outside the state lock: they may ask the arbiter
and drop floors, but must not call `take`, `record` or `hush`; a stop that panics is caught. Known
limit: the turn is one lock, so a slow `start` (opening a device) holds up a recording start
behind it.
`cue`: five embedded 24 kHz cues (accepted, nothing to read, error, download finished, text cut), decoded once by `wav::decode` and played by `play_cue` on their
own `Output`; a cue never takes the floor and is refused or stopped by a recording; Read aloud
plays them.

**Read aloud** (`toolcrab_read_aloud` over `toolcrab_read_aloud_service`, which holds the voice
model and the reading). `read_aloud.read_selection` and
`read_aloud.read_clipboard` (user only: the quick strip, the CLI) start a reading on a thread of
its own: the text (the selection through `SelectionSource::read`, never through a Copy; or the
clipboard's text), cut to `MAX_READ_CHARS`, is cut into pieces by `toolcrab_tts::prepare`,
spoken on the voice model's holder and played by `speech_player::read_aloud` on the app's
`Arbiter`; a new reading or `read_aloud.stop` ends the one before. A cue says that there was
text, and each end not otherwise heard (nothing to read, an error, a cut text: `Cue::Cut`). Read
aloud's selection action reads a text handed over in the app (`Model::read_given`, with the
selection's blocks) as a selection is read, with no command and no answer. An
error (every one with the error cue) is also posted as a system notification with
`read_error_text` in the app's language, once per reading, so a screen reader says why; a
recording, a stop and a replaced reading post none. No answer, log line, notification or status
carries the text, and an agent's `read_aloud.status` and `read_aloud.stop` never say whether a
reading runs, nor that one found no room. A read command answers at once with the reading's
number; `read_aloud.read_result` is its own ask-again command, where a dictation's calls are
asked again through `dictation.status`. The quick strip's Read selection first closes the panels
and waits until the focus left Toolcrab, so the selection asked for is the one of the app the
user was in; when Toolcrab keeps the focus past `FOCUS_WAIT`, it is refused as a paste is
skipped, and stops the reading that runs as a refused read command does. `read_aloud.pause`,
`resume`, `previous`, `repeat` and `seek` (a unit, from 0) act on the reading that runs and are
user only, as their answer tells whether one runs; a reading paused for `PAUSE_LIMIT` (5
minutes) ends by itself. While a reading sounds it holds a `toolcrab_core::duck` lowering of
other apps (`duck_others`, `duck_percent`), given back on a pause and at the end. Each language
reads in its `voice_<language>` voice (`auto`: `toolcrab_tts::voices::recommended_voice`), read
at the start of a reading; `read_aloud.play_sample` (user only) plays the sample sentence in
one. `read_aloud.portuguese_numbers` (`auto`, `brazil`, `portugal`) picks whose number words a
Portuguese text takes. `auto` follows the first Portuguese in the system's languages (`portuguese_of`): Portugal's for
`pt-PT` and the regions that CLDR's `parentLocales` puts under `pt_PT` (`EUROPEAN_REGIONS`),
Brazil's for everything else. The player bar (`ui/player`, only where overlay windows are usable)
claims the one panel place (`toolcrab_ui::panel`) over a dictation review and under a dictation at
work; the dictation hotkey on a hidden review asks the place back (`panel::ask_back`), which the
player answers as its Close does. A reading that ends while the pointer is over the bar leaves it
up, ended (`Stay`, the player's own state; the service does not change), until 2 seconds after the
pointer left it; Repeat then reads its units again through `ReadAloudService::read_text`.
While the bar shows it holds the platform's `watch_escape`, and Escape does what Close does. Its text stays
in the UI.

**Text models** (`toolcrab_llm`). Loads a GGUF model, streams, cancels, unloads on drop.
`model` writes the Gemma turn format itself, as llama.cpp's template engine does not know it.

**Models in memory** (`toolcrab_engine_kit`). One `Holder` per model kind: the chosen model loads
at the first use, uses run one at a time, and a thread of its own unloads it once it has been idle
for its `Keep` (at once, 5 minutes, while running) on an injected `Clock`; a use that comes during
the unload waits and loads again. A model the engine reports gone (`Load::alive`: a helper that
died or was cancelled) is dropped and the next use loads again. The text model's holder
(`toolcrab_text_service::holder`) and the speech model's (`toolcrab_tts::hold`, unload =
the helper process ends) are this one, and so is the dictation worker's
(`toolcrab_dictation_service::worker`): Whisper and its VAD, kept 5 minutes, started with `Holder::start`, outside the `Budget`. Counted in the limit,
the recognition and text models would unload each other in every dictation with clean-up on
machines where the two do not fit. `cpu_threads` is the one CPU thread rule of whisper.cpp and llama.cpp;
the `toolcrab-tts` helper's own default differs (half of the logical cores rounded down, no cap).
Holders started with `Holder::start_sharing` share one `Budget` (a byte limit from the caller):
before a load, idle models of the other holders unload, least recently used first, never a busy
one; a lone model over the limit still loads, and a load that cannot fit fails with `NoRoom`.
The app gives one `Budget` of half the installed memory (none known: no limit) to its holders;
the text model counts as its file size, and a refusal shows `dictation.action.no_room`. Read
aloud's voice model shares that `Budget`, counted as its model file plus its codec file.
`Holder::hold()` gives a `Hold` guard for work of several uses (a reading's units): while one is
on, `Keep::AtOnce` does not unload between uses and no idle time counts (it counts from its
drop), and the holder counts as in use for the budget; it holds no turn, so stop, deletion and
quit unload as before.

**Speech quality tier** (`toolcrab_tts::tier`). `tier(gpu, memory)`: with a GPU 16 steps, Q8 from
8 GiB and Q4 below it or with the memory unknown; without a GPU nothing is offered while
`CPU_OFFERED` is off (the CPU tier, 8 steps, stays in the table).

**Text to speech** (`toolcrab_tts`). `prepare` is pure: input text (plain or markdown) → paragraphs
and sentences (ru / uk / en abbreviations, decimals and initials do not split; `。！？` end one unless
a closing quote after them runs straight on into the sentence) → language per sentence → expansion →
pieces. `text_language` answers, from the same letters and detector, which language a whole text
is in, unsure as `None`; so is a text with a Cyrillic letter that no language of the detector has
(Kazakh, Kyrgyz), unless only capitalised names in a Russian or Ukrainian text have it, fewer than
the common words of that language in it (`language::quotes_names`). The splitter does not know the sentence's language; a language may give a join
table (`split::Joins`: German, Spanish, French, Italian and Portuguese; the ru / uk / en
abbreviation list stays in the splitter) of where its sentence goes on after a lone dot: its short
forms ("z. B.", "Mio.", "Goethestr.", "Sr.", "EE. UU.", "pág."), German weekdays, and,
when the table's `ordinal_dot` switch is on (German), 1–3 digits before a letter ("am 8.
Dezember"), unless the next word is one that is never a noun
("Der", "Im", "Dann", "Viele"), so "5 Mio. Im Vorjahr" still ends one; short forms that close a
clause ("usw.", "etc.", "km/h.") always end one. Spanish nouns have no capital, so its `starts`
are the capitalised sentence openers ("El", "Luego", "Mi"); a capital after its short form is a
name ("Sr. García"). Each sentence the splitter gives (a part) first takes the language it has
alone. Invariant J1: each table's joins are judged on their own. The tables go in turn (German,
Spanish, French, Italian, Portuguese) over the parts no earlier table kept; a table's chain is the parts it goes on
between, in one paragraph. A chain is not joined when one of its parts alone is in a language
other than the table's language and "other" (a Russian, English or French sentence after "am 8."
keeps its own piece and language; one such part keeps the whole chain apart). It is kept as one
sentence in the table's language L when the joined text is in L and every part that carries a
number (an ASCII digit or `€ $ £ % ° ² ³`) is L-evident (E1 below); a part with no number needs no
evidence. A chain neither apart nor kept is one sentence as "other" (as written) unless a later
table keeps one of its parts; the first table's such chain wins. So a German join cannot be
broken by a Spanish one ("Unter Tel. 030 1234567 … 5 Mill. Euro") nor the other way ("12 h. Luego
… el Sr. García"), and text in one table's language reads with the same words as with that table
alone (tested against a single table; where its pieces are cut may differ). A kept join only removes a cut; a number word of L in a foreign part is
the one harm. Invariant E1 (evidence): a part is L-evident when it is Latin text that passes the check for
L: the detector guesses it as L, and L beats each of its rivals alone (`expand::rivals`, data of
the language: German against English; Spanish, French, Italian and Portuguese each against English,
German and the other three) by `PART_OVER_RIVAL`
(0.2).
Names are not evidence: for an L whose nouns are lower-case (`capital_nouns` false: Spanish, French, Italian, Portuguese) the
part passes the check whole, passes it again without its capitalised words (a capital then a
lower-case letter; ALL-CAPS words stay; the first word with a letter stays, whatever "¿", quote or
list mark comes before it), and keeps at least `WORDS_LEFT` (2) words with a letter without them.
One quoted word or name of another script is left out of the check; a part is evident in no L when a
number is next to such a word, when such words are in more than one place, or when over 2 letters of
5 are foreign (`language::without_quoted_word`). A German part must also show a sign of German, one
of at most 2 words by its whole sentence (`language::shows_german`), and not have more words that
only English writes than German ones (`language::more_english_than_german`).
So "Die Plaza de España ist 5 km vom Hotel Reina Victoria entfernt.", "El Niño brought 30 % more
rain …", Title Case ("Del Mar Racetrack Draws 40.000 Fans.") and a part of nothing but names and
numbers ("Plaza Mayor 5, Madrid.") are not Spanish-evident and go as written, as do short parts
("Precio: 25 €"; "300 personas." after "Vinieron aprox.", since each part of a chain is judged
alone). German keeps the detector's check on the whole part only (its nouns are capitalised).
The rule is judged by the tests in `prepare/mod.rs`, not by a count:
`only_evident_sentences_with_a_number_get_german_words` and its Spanish, French, Italian and
Portuguese counterparts, `evidence_beats_each_rival`, `names_are_not_evidence_for_spanish` and
`a_number_near_another_script_stays_as_written`. 3 words left would cost Spanish sentences
such as "José Luis García, 45 años.". Of its rivals German needs to beat English only, so its labels
and words are those it has without the Romance tables. Known ceilings: German text whose leftover words still look
Spanish ("Die Casa de los Tiros liegt 200 m …"), Catalan next to a Spanish sentence, a Spanish name
or accented loanword as the first word of English or German text with a Spanish default ("Begoña has
3 kids." says "tres kids"; the first word always stays), and Esperanto with a Spanish default. The
same evidence holds for a sentence that is not joined: L with a number but not L-evident is "other"
too, so words of a joining language go only into text that carries a number and is evident in it (L
is German or a Romance language with tables; known ceilings: English that the detector rates German
gets German words when it quotes a word that only German writes, or two that English writes too, and
no listed English word outweighs them, and short Spanish sentences such as
"Ayer compré 7 libros nuevos." are not Spanish-evident and stay as written). A line "N. " is a list
item when N is 1 or the nearest numbered line ("N. " or "N) ") before or after it at the same level
(digits that start or end at the same byte offset, so right-aligned " 9." / "10." count) has N − 1
or N + 1; fence lines and the lines in a fence neither count nor end the search, blank lines and
lines whose text starts at a deeper column than the item's digits (a tab moves to the next multiple
of 4) do not matter, any other line of text between them ends the search ("1. Begrüßung", prose, "2.
Dezember, 10 Uhr" keeps the day). Any other "N. " line
keeps its number as text, so a lone "8. Dezember 2026: …" and "8. марта" after a list keep their
days; a lone "1. Mai: …" and neighbouring "10. Mai …" / "11. Mai …" lose them (known ceiling).
Known ceilings too, where the next number stays as written: a line at column 0 between items, be it
an item's wrapped text ("1. Install the app", "and open it.", "2. Click Start."), a bullet, a heading
or `---`. "N) " is always a list item. The language comes from the script first, a wide letter (kana, Han, Hangul) weighing 3
letters of an alphabet: when kana and Han weigh most, the sentence is Japanese if it has kana, or if
another sentence is Japanese; else "other". Mostly other scripts are "other". Cyrillic is Russian or
Ukrainian by marker letters, then the neighbours, then marker letters over the whole text, then the
default when it is ru / uk, else Russian. The `whatlang` detector serves Latin only: Latin asks it
per sentence, then on all Latin sentences joined, and takes an answer only above a confidence
measured on a corpus in the tests; a language outside en / de / es / fr / it / pt / tr is "other".
The joined answer, when it is not English, must also beat English on the sentence alone (`whatlang`
with English and it alone), else the sentence is "other". A German sentence that carries a number
also needs the evidence above, so "I have 25 cats." among German sentences stays as written, not
"fünfundzwanzig". A sentence that is "other" is read in the voice of the nearest sentence with a
language of its own, an earlier one first (`Piece::voice_language`); only a text without one is left
to the language of the reading.
An unsure sentence takes the assumed language (the default when it is Latin, else English) when it
is under 8 words without a digit, or when `whatlang` without the six other Latin languages ranks the
assumed one first and, when it is not English, `whatlang` with English and it alone gives it at least
0.1; else "other" (looser rules also took Dutch, Spanish or German sentences for English, and
English for German). Ru, uk, en, de, es, fr, it and pt are expanded: expansion writes numbers in the sentence's
language as words:
cardinals with digit groups, decimals, percent, units and scale words, money with its noun in the
right form, ranges, dates, years, time and ordinal suffixes, with the genitive after a closed list
of ru / uk words and after "с" / "з" in time and ranges; on a day and a uk clock hour (an ordinal)
the case a closed list of prepositions asks for ("на десятое мая", "на сьому годину"); "одну"
before a feminine table noun in the accusative; a bare day range as "с … по …"; the hour noun once
in a time range; plus a table of short forms per language. Numbers of an unknown shape (versions,
IPs, phones, `1/2`, glued to letters except ordinal suffixes) stay as written. Ru and uk share one
grammar over tables (`slavic`); en, de, es, fr, it and pt each have their own code behind `Latin` in
`expand/mod.rs` (the words, the decimal mark, capitalised nouns, the rival languages of the evidence
rule, the scale words said and those only known, and hooks for shapes only that language writes). German writes as words only what needs no case or gender: cardinals, decimals, money,
percent, units, scales, short forms, dash ranges ("bis"), a minus, "100,– €", phone numbers digit by
digit (an area code of 3–6 digits with a leading zero, 6 digits or more, no "Uhr" after; so
"08-18 Uhr", "06-10 Jahre", "Zimmer 01-05" stay as written), and the one sure case, the dative days of "vom 5. bis 10. Mai"; ordinals with a dot, dates, times,
years and a 1 before a word stay as written, which the model reads right itself (measured by
Whisper). Spanish (`expand/es.rs`, its tables over the shared rules of `expand/romance.rs`) holds
three invariants: (I1) its words go only into Spanish-evident text (its join table puts it under
the evidence rule E1 above): a sentence without a number needs no evidence, so its short forms are
said; a sentence with a number that is not Spanish-evident goes as written whole; (I2) a number whose
words depend on the gender of the noun after it (a units or thousands group ending in 1 but not
11, "un / una"; a hundreds digit 2–9 below the millions, "doscientos / -as": 1, 21, 101, 1001,
21 000, 250, 4500, 3.400.000) stays as written before an ordinary word and alone, and is said only
where the token fixes the gender: a currency, a unit or scale of the table (each with its gender;
"h" feminine), "%", a written unit noun ("21 euros"), a year, a day before its month, a time
(feminine), an ordinal mark; a gender-free number is said everywhere ("siete libros", "mil cien");
"%" (gender N in the table) and the first end of a masculine range take the bare number, since no
noun follows them directly ("veintiuno por ciento", "uno a dos euros", but "una a dos horas");
(I3) every number word comes from CLDR, except the ordinals 1–10 of the table (`rbnf::spell`:
`spellout-numbering` for a bare number, a day, a minute, a digit, the decimals and "por
ciento"; `spellout-numbering-year` for a year, the same words in Spanish;
`spellout-cardinal-masculine` / `-feminine` before a noun), and `None` leaves the token as
written. CLDR's Spanish feminine words agree only below a thousand ("doscientos mil" in both
sets), so a feminine noun takes them only when the thousands need no gender (`feminine_thousands`
in the table; Portuguese data inflects them). Spanish says: thousands with dots or spaces, decimals
("tres coma cinco"; 1–2 decimals with no leading zero as a number, else digit by digit), a glued
minus ("menos"), money ("doce euros con cincuenta", "un millón de euros", "€15", "$20"), percent,
units ("°C", also "ºC" / "º C" typed with the ordinal mark), dash ranges when the first is smaller
("tres a cinco días"), years of 4 digits 1000–2099 after "en", "de", "del", "desde", "hasta", "año", "entre"
with no possible noun after, nor after "a / al / hasta / o / y" and a second number ("de 1200 a 1500
personas" stays), and 4 digits after such a link that follows a year are a year too, unless a
possible noun follows ("de 2010 a 2021", "del 2000 al 2021", "entre 2001 y 2005"), dates "08/12/2026" (valid only; 29/02 is not
checked against leap years, as in every language), a day before "de <month>" or before "al <day>
de <month>" ("uno de mayo"), times only with a cue ("la" or "las" before, "de … a …", "h", "horas",
"a. m.", "p. m.") or a two-digit hour and never with a ratio or score word among the three words
before ("escala 1:50", "el resultado fue 12:10", "venció por 21:15" stay; "por la tarde 16:30 h" is
a time; "a las dieciocho treinta horas", "de nueve a
catorce"), a bare hour with "h" after "la(s)" (no hour noun after one o'clock: "a la 1 h" and "a
la 1:00 h" say "a la una"; the hour mark, a space and two digits stay as written up to the end of
that number and its unit, with a cue or none, as "18h30" does: "a las 18 h 30", "a las 9 h 10,5
km", "de 18 h 30-19 h", except a duration with no cue, "5 h 20 min": "cinco horas veinte minutos";
so does the hour noun after the mark, "a las 21 h horas"), ordinals 1–10 with "º" after a dot and "ª / er" after a dot or glued
("1.º" / "3.º" before a word that may be a noun stay as written, since "primer premio" and "primero
también" cannot be told apart; "1.er" says "primer"; "º" glued or after a space may be a degree
sign, so "5º", "-3º" and "25 º" stay as written; "º" glued before a unit's short form, "C" or
"F" stays as written with it, "5º C", "5º km", while "2ª C" and "1er C" say "segunda C", "primer C"), a Roman century 1–30 after
"siglo(s)", phones of 9 digits in groups of 2–3 starting 6–9 digit by digit (grouped like
thousands, "912 345 678", in one run, "912345678", or with a word that may be a noun after them,
only after "+34" or a cue word, such as "tel.", "móvil", "llame": "llame al 600 000 000 hoy"; the
cue stands among the three words before, or, for a cue that always means a phone (`Phone::cues`:
"teléfono", "llámanos", "llama gratis"), anywhere earlier in the clause when no noun follows and
the number does not end in "000": "Llama gratis ya al 900 100 100."; a cue with another meaning too
(`Phone::doubtful_cues`: "móvil", "llama", "llame") counts only among the three words, so "La
empresa se llama Acme y este año factura 612 345 678" stays),
an amount when a unit, a currency or a scale word follows a phone's shape ("712 500 000 €"), else
the phone's shape stays as written whole ("912 345 678", "912345678", "600 100 100 personas"; one
run that ends in "000" is a number), and short forms
(n.º, Sr., Sra., Dr., EE. UU., p. ej., Ud., pág., aprox., tel., etc.). The shared part (`romance`)
holds no word of one language: it says a number in a gender (`romance::cardinal`) and applies each
rule through the language's data (`Romance`: gender test, linking words, cue lists, the time wording
as a function of the language; a date is the day, the linking word, the month and the year in
every language); where the languages differ is data (listed in the header of `romance.rs`), and a
shape only one language writes is a hook in its file; `minus` and the money cents are shared
with German (`expand::minus`, `expand::with_cents`). Known ceilings: Galician text may pass as
Spanish when the default is Spanish (the detector has no Galician); with the German table present,
Spanish-only text may be joined after "min." / "h." into one sentence where the Spanish table
alone cuts it ("Son 2 h. Vale 5 euros.": one sentence as written, not two; the same words);
"1,01 €" says "un euro con uno"; "1 millón de €" keeps the sign; a unit sign after a slash stays a
sign ("60 l/m²" says "sesenta litros/m²"; German alike: "sechzig Liter/m²"), as does the second
end of a Roman range ("siglo IX-X" says "siglo nueve-X"). In every language a currency sign's (in
German also a code's) amount (the sign glued; in German also after a space) before a scale word written out, in any case and also before a hyphen, stays as
written whole: sign, number and scale word ("€21 millones", "$5 MILLONES", "$21 million",
"€ 21 Millionen", "$5 миллионов", "$5 million-dollar deal"); a number right before the sign takes
it as its unit instead ("5 € 2 Millionen": "fünf Euro zwei Millionen"). An amount with a unit
sign written before it ("$", "€", "%") right after a letter stays as written ("US$5 millones",
"Rabatt%20"). A short scale after it is said ("€21 mill.": "veintiún millones
de euros"). Known limits: such an amount with a written scale word is not written as words; "5 M€"
is half read in Spanish, Italian and Portuguese ("cinco M€"). A
currency named again is said once in every language, with its sign before the number or after it
and with or without the linking word (`expand::named_again`: "$5 mill. de dólares", "1.000.000 € de
euros", "€21 Mio. Euro"; the fuller name wins, "$5 Mio. US-Dollar": "fünf Millionen US-Dollar"),
but not in a compound ("5 € Euro-Anleihen") nor over a line break. "-$5 million" keeps the "-";
outside German a sign followed by a space is not glued, so its amount is said ("$ 5": "$ cinco", "$
5 millones": "$ cinco millones", "EUR 21 millones": "EUR veintiún millones"; en "$ five million", ru
"$ пять миллионов"); in German an amount after a sign glued to a letter stays as written also with a
space ("US$ 5 kostet es."). Round millions take "de" before a counted unit ("1.000.000 euros": "un
millón de euros"), none before "%" ("un millón por ciento"), and stay as written before another word
that may be a noun (not one of `not_nouns`), also a capitalised one ("1.000.000 personas",
"1.000.000 PERSONAS", "3.000.000 EUROS"; "1.000.000 y más" says "un millón y más"). A score written
with a colon after a verb that is no ratio or score word reads as a time ("España se impuso a
Francia por 21:18": "por veintiuna dieciocho", "terminó 21:19": "terminó veintiuna diecinueve";
Spanish usually writes "21-18"). A part with a number that holds a letter of a non-Latin script
stays as written in every joining language ("El símbolo π vale 3,14.", "Das Wort «мир» hat 3
Buchstaben."; also a Russian sentence joined to a Spanish or German one after "г.", "т. д." or
"млн."), but the Greek "μ" and "Ω" typed for micro and ohm are no such letter ("50 μg": "cincuenta
μg"); styled Latin letters ("𝐦", "Ⓜ") count as one.

French (`expand/fr.rs`, tables and thin hooks over `romance`) holds I1–I3 as Spanish does. Its
gendered numbers end in 1 but not 11, 71 or 91 ("un / une", "vingt-et-un / -une", "deux cent un
/ une"); hundreds and thousands carry no gender ("350 places", "21 000 personnes" are said); a decimal with such a whole part stays before a
feminine noun ("1,5 h"), money with cents takes the currency's gender ("1,50 £": "une livre
cinquante"). CLDR: `spellout-numbering` for a bare number, a day, a year (`year_set`: "mille neuf
cent quatre-vingt-dix-neuf", not "dix-neuf-cent"), a digit, a phone's pair and "pour cent";
`spellout-cardinal-masculine` / `-feminine` before a noun and for a time's hour and minutes; not
from CLDR: the ordinals 1–10 and a century's ordinal, the cardinal with "ième" ("vingt-et-unième").
French says: groups with spaces (also no-break and narrow no-break), decimals "trois virgule
cinq", money "douze euros cinquante", a scale before a unit with the elided "d'" ("un million
d'euros"), "trois à cinq jours", years after "en", "de", "depuis", "dès", "année", "entre",
"jusqu'en", "l'an" or a month, dates with no linking word ("huit décembre deux mille vingt-six",
day 1 "premier"), times with a cue as in Spanish and with the hour mark between hour and minutes or
glued after a bare hour ("18h30", "18 h 30", "21h": "dix-huit heures trente", "vingt-et-une
heures"; `Time::mark_minutes`), ordinals 1–10 with "er", "re", "e" or "ème" glued ("e" / "ème"
give words only where both genders agree, so "1e" stays), a Roman century with its mark glued
before "siècle(s)" ("XXIe siècle"), phones of 10 digits from 0 in groups of 2–3 with two-digit
groups as numbers ("zéro six, douze, …"; in one run or with a noun after them only with a cue; as
every phone starts with 0 and no amount does, a doubtful cue also counts anywhere earlier in the
clause, "Appelez notre service client au 0612345678", unless the number starts with "00" or a word
for a thing with a number of its own stands between, "facture", "dossier": `Phone::other_numbers`),
"M", "Md", "Mds", "k" and "K" with a currency after them, by its sign or its name ("5 M€": "cinq
millions d'euros", "2,5 Md d'euros", "1,5 k€": "mille cinq cents euros"; `fr::multiple`), and short
forms (n°, M., Mme, p. ex., c.-à-d., env., av., etc.; "M." is "monsieur" before a capitalised word
that does not open a sentence, not after an initial or a word that may be a first name: "Pierre M.
Dupont" stays, "Selon M. Martin" and "Bonjour M. Martin" are "monsieur Martin"; the words that are
no first name are the sentence openers and the list `BEFORE_MONSIEUR`). As written: those multiples
with no currency ("5 M") or with the sign first ("€5 M"), ordinals over 10 ("21e"),
"1ère", "+33 6 12 34 56 78", "1 000 000 d'euros", "9h-18h", "18h30min", "à 18 h 30 min", spaced
minutes the time rule does not take, up to the end of that number and its unit ("de 18 h 30-19
h", "à 9 h 10,5 km", as "18h30-19h"; "2 h 30 min" with no cue is a duration), a clock time or the
hour mark before the hour noun ("à 9:00 heures", "à 21h heures"), a number said with "un" / "une"
first right after "de" or "que", also after a sign ("de 1 %", "plus de 1 000 000 €", "de €1";
French elides them, `Romance::elided`), "M." before a sentence opener ("la taille M. Merci"), a
Roman numeral not right before "siècle"; only "º" / "°" glued before "C", "F" or a unit's short
form is a degree sign ("2e C" is "deuxième C", "dès le 1er €" "dès le premier €"). Known limits: "0 h" says
"zéro heures", "24h/24" "24h/vingt-quatre", "XVe et XVIe siècles" "XVe et seizième siècles", "18 h
30 personnes" "dix-huit heures trente personnes", a capitalised opener that is not on the list keeps
"M." after it, "10 £ de livres" says both words (they may be books), "M." before a name-like
capitalised word is "monsieur" even when a sentence ends there ("la station M. Dupont"), the
splitter keeps "M. Merci" in one piece (the dot stays in the text),
"2er" "deuxième", "1,01 €" "un euro un", a dash range of years is said as numbers; the detector
rates "Our sales grew by 12 percent in 2025." French, also against English alone (0.5, over the
rival bar), so it says "douze percent in deux mille vingt-cinq" under every default; Catalan after a
French sentence gets French words.

Italian (`expand/it.rs`) holds I1–I3 too. Only a lone 1 is gendered ("un / uno / una": "1 sorella"
stays); 21, 31, 1.001 … take CLDR's "ventuno", "milleuno" for both genders, hundreds and "mila"
none; a decimal whose whole part is 1 stays alone and before a feminine noun ("1,5 h"). Italian
elides "una" before a vowel, so a lone 1 before the hour noun ("1 h", "1 ora") and a time at hour 1
("alle 1:00", "alle 1 h", "alle 1.00") stay as written; "21 h" says "ventuno ore". Years 1900–2099
where a year stands stay as written, also in a date ("otto dicembre 2026"; `written_years`: the
model reads them itself, and it garbled "duemilaventisei"); older years take
`spellout-numbering-year`, and each end of a range of years follows the same rule ("1990-1995":
"1990 a 1995"; `romance::year_range`). "il", "al", "dal", "del", "nel", "sul" and "quel" elide
before a number whose words start with a vowel ("l'otto dicembre", "dall'otto all'undici maggio";
`it::elided`), "la" and "le" do not. Italian says: groups with dots, decimals "tre virgola cinque",
money "dodici euro e cinquanta", "€15", "tre a cinque giorni", "mila" after 2–999 as one word ("21
mila": "ventunmila", "100mila euro"), dates with no linking word and day 1 "primo" ("1 maggio", "1º
maggio"; "dal 5 al 10 maggio"), times "diciotto e trenta", "dalle 9 alle 14", "ore 18", `H.MM` only
right after "alle", "dalle", "ore", "le" or "delle" ("alle 21.00": `Time::dot`), ordinals 1–10 with
"º" glued before a word that may be a noun ("3º piano"), before a month or after a masculine
singular article ("al 3º", "l'8º"; `Marks::singular`), but not after "0º" ("dallo 0º al 5º") nor,
without the article, before a word that may show degrees ("5º stasera", "5º all'ombra";
`Marks::degree_words`, `Marks::degree_ends`); else "3º" stays (`Marks::glued`); "ª"; "°" is a
degree sign, never an ordinal mark: a number with "°" stays as written (`Marks::dotted`: "3°
piano", "1° maggio", "3.°", "5° C"; "5°C" and "5 °C" are "gradi"), phones of 10 digits from 3 or 0
in groups of 2–4 (`Phone::longest`; in one run, grouped like thousands or with a noun after them
only after "+39" or a cue), and short forms (sig., sig.ra, dott., prof., ecc., n., pag., p. es.,
ca.). As written: Roman numerals ("XXI secolo"; CLDR has no Italian ordinal words), ordinals from
11, the hour mark and spaced minutes up to the end of that number and its unit, with a cue or none
("alle 18 h 30", "alle 9 h 10,5 km", "18 h 30-19 h": no minutes after the mark in Italian, nor in
Spanish), except a duration with no cue, "2 h 30 min": "due ore trenta minuti"; the hour noun after
the mark ("alle 21 h ore"), "º" glued before "C" or a unit ("5º C"), a number after an elided
article when its words start with a consonant ("dell'1 maggio"). Known limits: "alle 14:30 ore" says
"quattordici e trenta ore", "la 8ª" "la ottava", "5º freddo" "quinto freddo" (a word the rule does
not know counts as a noun), "41 maggio" "quarantuno maggio"; with an Italian default a Latin
sentence the detector rates Italian ("Roma condita est anno 753 …") and a Portuguese one rated
Italian over Portuguese ("O museu abre às 10 h …": "dieci ore") get Italian words.

Portuguese (`expand/pt.rs`) holds I1–I3 too. Its gendered numbers have a units or thousands group
that ends in 1 or 2 but not 11 or 12 ("um / uma", "dois / duas", "duas mil") or a hundreds digit
2–9 ("duzentos / duzentas"); the millions agree with "milhão"; CLDR inflects the thousands
(`feminine_thousands` on); a decimal with a gendered whole part stays before a feminine noun ("2,5
h"). `PrepareOptions::portuguese` picks the number words, as nothing in the text tells the country:
`Portuguese::Brazil` takes CLDR's `pt` ("dezesseis", "um bilhão"), `Portuguese::Portugal` `pt_PT`
("dezasseis", "mil milhões"). They are two tables over the same units, short forms and rules; only
Portugal's says a number before a two-word scale written out ("2 mil milhões": "dois mil milhões";
`pt::long_scale`). Portuguese says: groups with dots or spaces, decimals "três vírgula cinco", money
in euros, dollars and reais ("doze euros e cinquenta", "R$ 20", "R$ 12,50", "R$ 1.500,00": a hook
for "R$"), "três a cinco dias", years after "em", "de", "desde", "até", "ano", "entre", dates with
"de" ("oito de dezembro de dois mil e vinte e seis", "08/12/2026"; "1º de maio" "primeiro de maio",
"1 de maio" "um de maio"), times "dezoito e trinta" with a cue and the hour noun with the hour mark
("18h30" "dezoito horas e trinta", also spaced "às 18 h 30", "21h" "vinte e uma horas", "das 9h às
14h"; the shared `Time::mark_minutes`), ordinals 1–10 by "ª" or a dotted "º", and by a bare "º"
where the shared rule of Italian proves an ordinal ("3º andar", "1º de maio", "no 5º"), "século
XXI" (cardinal; I–X the masculine ordinal, "século V" "século quinto":
`Romance::ordinal_centuries`), phones of 9 digits from 2 or 9 in groups of 2–3 (in one run, grouped
like thousands or with a noun after them only after "+351" or a cue) and Brazilian ones "(11)
98765-4321" (a hook: the area code as a number, the rest digit by digit), and short forms (Sr.,
Sra., n.º, nº, pág., p. ex., aprox., Av., etc.; "Dr." / "Dra." join a sentence but stay as written:
the model reads them better). As written: an hour glued to "h" above 23 ("48h"), a time with the
hour mark before a unit or a range mark ("2h30 min", "às 18 h 30 min", "9h-18h", "18 h 30-19 h" as
"18h30-19h"), a clock time or the hour mark before the hour noun ("às 14:30 horas", "às 21h horas"),
a sign-first amount before a scale word written out ("R$ 2 milhões"), "º" glued before "C", "F" or a
unit ("5º C"; the shared ordinal rule; "5ª C" is "quinta C"), any other bare "º", which may be a
degree sign ("Estão 5º lá fora.", "Chegou 2º.", "25 º", "5º abaixo de zero", "do 0º ao 5º"), years
outside a year context. Known limits: "5º frio" says "quinto frio" (an unknown word counts as a
noun), "1,50 £" stays and "12,50 £" is a decimal ("doze vírgula cinquenta libras"), "BR$ 20" says
"BR$ vinte", a bracketed number of no phone's shape is a number ("(11) 987-4321": "(onze)
987-4321"); with a Portuguese default Galician ("Temos 21 alumnos e 3 profesores."), Catalan next to
a Portuguese sentence and Spanish short forms ("El Sr. García": "El senhor García") get Portuguese
words.

Every other language goes to the model as written. Expansion is on by default; `PrepareOptions::expand` off sends the
text to the model as written, the rest of `prepare` unchanged. Markdown marks, fenced code and file
paths are removed, runs of end marks are shortened, a URL becomes the word for "link". The first
sentence is a piece alone, so speech starts fast; then two sentences per piece (three when one would
be left alone at a paragraph end), never across a paragraph or a change of language, each piece
within the helper's limits (500 characters, 30 s); a longer sentence is cut after `。！？` (with
closing brackets) inside it, else at a clause mark (also `、`), else between words, else between
characters. A piece of a budgeted language (ru, uk, en) carries its time budget, by syllables and
pause marks; any other piece has none (the engine estimates it; German too, as nobody has calibrated
it by ear) and is kept to 300 length units (a digit or East Asian character counts 3) of the
expanded text, so that estimate stays well under 30 s. Each piece carries the input bytes it covers.

**Numbers from CLDR rules** (`expand/rbnf.rs`, used by Spanish, French, Italian and Portuguese). A small interpreter
of Unicode CLDR spellout rules (RBNF) writes whole numbers as words for es, fr, it, pt, pt-PT, tr
and ja by a rule set named as in CLDR (`spellout-numbering`, `spellout-numbering-year`,
`spellout-cardinal[-masculine|-feminine]`). Contract: for the shipped rule text the words equal
ICU's (compared on about two million numbers, every base value × k ± 1 among them; pinned by the
per-language tables in the tests), but for one rule: 10^9 in pt-PT is "mil milhões", where CLDR
says "um mil milhões" (`FIXES` in `convert.py`). The loader accepts only a small closed grammar, the
constructs the shipped data uses, and rejects a language whole on anything else, so new syntax in a
data update fails the test `every_shipped_rule_parses_with_no_unsupported_construct` instead of
reaching a user; rule text outside the
shipped data is not claimed to match ICU. For any input, `spell(language, set, n)` gives the words
for the whole number or `None`, never part of them and never a panic, with the work bounded by a
fixed number of steps; `None` for an unknown language or set, a number below the set's first base
value or one the rules hand to digits (10^18 and up), or rules that loop or take more steps.
Plural words ("million" / "millions") take the category from `icu_plurals`. The rules are vendored
as plain text in `crates/toolcrab_tts/data/rbnf/` from CLDR tag `release-49` (Unicode-3.0, notice
beside them and, by `packaging/licenses.sh` and the Windows installer script, at the end of
`THIRD-PARTY-LICENSES.txt`); `convert.py` there regenerates them from a newer tag (see its README), and the tests
then pin the words of sample numbers. Ru, uk, en and de keep their own code.

**Downloads** (`toolcrab_fetch`). `download` resumes a `<name>.part` and installs it only when
size and SHA-256 match. `set` treats a model as a set of files (a text model is one; a speech
model with its detector, or a voice model with its codec, two): `present` when every file has its size; `download_set` fetches them in order with
progress over the whole set and stops at the first error, keeping the files already installed
and the `.part` a resume needs; `remove` deletes every file and its `.part`. `Downloads` runs one
set at a time on a thread, with cancel, the next model queued behind a stopping one, the last
failure and a `ModelState`; the owner feeds its thread's `Report`s back. Dictation keeps only
what is its own for the speech model: the catalog lookup and the refusals (chosen, downloading);
the text model's files and download are `toolcrab_text_service::service`'s, whose status dictation's
controller takes on its own thread after each change it is told of.
`Http::get_text` is a capped (1 MiB) request with an ETag. Requests
carry no header beyond `User-Agent: Toolcrab/<version>`, `Accept` and `Range` / `If-None-Match`.

**Build.** whisper.cpp and llama.cpp build from source (CMake, libclang). `vendor/whisper-rs-sys`
(patched via `[patch.crates-io]`, diff in `vendor/whisper-rs-sys.patch`) builds whisper.cpp
against `llama-cpp-sys-2`'s ggml, so the program has one ggml. Metal on macOS; CPU without
OpenMP elsewhere.

**Threads of the dictation** (`crates/toolcrab_dictation_service/src/`, where no other place is
named):

| Thread | Role |
| --- | --- |
| `toolcrab-dictation` | Controller: owns the dictations, every store write, the pasteboard outlet and playback; publishes a `Snapshot` after each change. Holds the arbiter's recording while a dictation records; its replay takes the arbiter's floor, and a replay another voice stopped comes back as `Msg::Silenced` |
| `toolcrab-dictation-worker` | Decodes one job at a time on the engines of its holder; unloads them at quit |
| `toolcrab-speech-model` (`worker.rs`) | Unloads Whisper and its VAD once idle for 5 minutes (`toolcrab_engine_kit::Holder`) |
| `toolcrab-dictation-rewrite` (`toolcrab_text_service::job`) | One text action at a time; each result is a new version, so Undo steps back one action |
| `toolcrab-dictation-calls` (`crates/toolcrab_dictation/src/calls.rs`) | Runs changing commands off the main thread; answers at once with a call number, for `dictation.status --call` or a form that waits (`Calls::wait`) |
| `toolcrab-text-model` (`toolcrab_text_service::holder`) | Unloads the text model once it has been idle for its `[text] keep` (`toolcrab_engine_kit::Holder`) |
| `toolcrab-model-download` (`toolcrab_fetch::set`) | Downloads one model's set of files at a time, with resume, and reports progress and the end |

Decisions are pure modules tested alone (`dictation.rs`, `deliver.rs`, `review.rs`,
`replacements.rs`, `voice.rs`, `retention.rs`, `recovery.rs`, `filter.rs`, …; the text actions in
`toolcrab_text_service::actions`).
The store is one folder per dictation, `sessions/<id>/dictation.json` (atomic) beside its
`audio.wav`, plus a few JSON files; there is no index. An interrupted dictation returns to
Pending at the next start. A changing command answers before its work is done, so a form of the
UI (`ui/sending.rs`) sends it with `host::ask`, waits off the main thread for the call's typed
answer (`Calls::wait`) and closes only on success; its fields are read-only until then. On a
refusal it keeps what was typed and shows the reason in the app's language
(`commands::refusal_text`). The CLI and agents get the English
`commands::reason`, which may name an id and the command to use next. While recording, the machine
is kept awake and the island shows an activity. Agents never record and never run text actions
(section 5, step 3).

## 9. Polling, threads and state

- **Main thread.** GPUI, every `Feature` method and every `Registry::dispatch` run there. Tray
  and hotkey callbacks from other threads (Linux, Windows) are forwarded through a channel to a
  GPUI task.
- **Service threads.** A feature that does slow work owns a thread. Services signal changes
  through a channel; a GPUI task refreshes the `ui` model, which redraws.
  - Clipboard watcher: polls the pasteboard every 800 ms and asks for the front app each time.
    A copy without a source gets the strictest rule of the front app at this poll and the one
    before.
  - Audio: a controller thread for taps; the platform's HAL listeners only send a message, and
    one watcher thread merges bursts and does all HAL reads.
  - Launcher: `toolcrab-launcher` lists the installed apps and opens them, one job at a time.
    It scans at the feature's start, then when the section shows or `launcher.list` runs and the
    list is older than 30 s; meanwhile the list at hand stays.
  - Files of the launcher (`service/files`): `toolcrab-launcher-match` searches the index and picks
    the files to go on with, one request at a time, a search first; `toolcrab-launcher-file` opens
    one file and ends. `toolcrab-launcher-picture` starts at the first request and gets the picture
    of one file at a time, the newest asked for; it never asks for that of a cloud-only file, as
    this could download it. `toolcrab-files` lives only while there is work. It looks at the chosen
    folders (`file-look`, one thread each, 10 s at most), plans which to walk (`file-plan`), then
    reads them one after another (`file-walk`) and publishes a new `Arc<FileIndex>` after each.
    Nothing is read before folders are set. A thread a dead disk holds is never joined, and its
    folder gets no second one until it ends, not even after a stop and a start. `file-gone` looks
    whether a file that was not found is deleted.
  - Timer: a waiter thread sleeps until the nearest end; no ticking.
  - Homebrew: one operation at a time; stop kills a read at once, gives an operation SIGTERM,
    then SIGKILL after 3 s. Timed checks run on wall-clock time, sleep included.
  - Windows island: the pointer watch polls on `toolcrab-pointer` (16 ms while moving, 100 ms
    at rest; no system-wide hook), the screen watch every 500 ms.
  - Read aloud: a reading runs on `toolcrab-read-aloud`. Pause, resume and the jumps run on
    `toolcrab-read-aloud-control`; a stop drops the player on `toolcrab-read-aloud-stop`. The
    voice model's holder unloads on `toolcrab-voice-model`. Its first use starts the
    `toolcrab-tts` helper process; `tts-helper-stdout` reads its frames and `tts-helper-stderr`
    drains its errors. Stop kills the helper; an unload ends it.
- **Update worker** (`toolcrab_update::service`, thread `toolcrab-update`). Every decision is
  `machine::step`; the world comes in only through `toolcrab_fetch::Http` and the service's
  `System` (clock, files, detached start), both faked in tests. Rules:
  - An `Install::Unmanaged` copy (debug build, `target/`, a hand-placed file) sends no request.
  - Checks: first 30 s after start, then `machine::due` from the saved last check; a failure
    retries after 1 h, a rate limit at its reset (≤ 24 h). Each wait is ≤ 60 s, because the
    clock stands still while the computer sleeps.
  - The release list is one GitHub request with the saved ETag; a 304 keeps the cached release.
  - A download first fetches `SHA256SUMS` (`sha256_of`), then `toolcrab_fetch::download` with the
    listed hash. The list carries no signature and is trusted as the server sends it; only the
    macOS app is also checked for our signature.
  - Windows: the installer waits in `<cache>/updates/`; Restart records `pending` in
    `update.json`, then starts the installer detached and the app quits (the state becomes
    `Installing` only after the start returned); the installer relaunches the new version.
    AppImage: the new file downloads beside the old one (same file system) as
    `.toolcrab-update-<file>` and waits there; Restart checks its size and SHA-256 again,
    records `pending`, renames it over the AppImage (unless the AppImage's
    content, compared by SHA-256, changed since the start) and starts it with
    `--after-update`. Until then the running AppImage stays as it is (CLI callers must match its
    content).
  - macOS: the zip downloads to `<cache>/updates/` and is unpacked beside the installed app in
    `.toolcrab-update-<file without .zip>`. `bundle::check` (bundle id, version, our Developer ID
    signature, Gatekeeper) runs then and again at Restart, which swaps the bundles
    (`bundle::put_in_place`): the installed app is renamed to `.toolcrab-old-<bundle name without
    .app>` (`bundle::hidden`), the new one takes its place and is opened with `--after-update`.
    When the new app cannot go in, the old one goes back (`Failure::NotReplaced`). When that fails
    too, nothing is at the app's place (`Failure::Stranded`): the hidden app is kept, as it may be
    the only installed one, and the next try puts the new app in the empty place. The move to
    Applications (`move_app::carry_out`) replaces an app with the same functions.
    `update::stranded` reads the state from the disk at each call (`bundle::stranded_at`), for the
    running app's place and for `Toolcrab.app` in `/Applications` and `~/Applications`, so the
    About page and the `stranded` field of `update.status` tell it until an app is back, whatever
    a later check says. For an app in an Applications folder that is not the running one, the About
    page has the button Move to Applications when the move fills the empty place
    (`move_app::repairs`); `[update] move_declined` does not count there.
  - Everything else (`.deb`, a macOS app that Toolcrab cannot replace where it runs or that lacks
    our signature, an AppImage in an unwritable folder, a release without this system's file or
    without `SHA256SUMS`) only offers the release page.
  - At the next start the version decides Updated or InstallFailed; stale files in
    `<cache>/updates/` and `.toolcrab-update-*` beside the AppImage or the macOS app are removed
    (only the cached release's own download stays, its `.part` for a resume). The hidden bundle of
    a swap goes only while an app is at its place (`bundle::clear_leftover`). One under
    `.toolcrab-update-old` (`bundle::SHARED_HIDDEN_NAME`), the name that releases up to 0.5.0 gave
    every app, goes only after an update that such a release made: it may be another app's.
  - The `Status` snapshot carries no text from the network (`Failure` is an enum).
- **Read only while visible (leases).** The monitor and processes samplers run only while a
  6 s lease is held (`toolcrab_core::lease`); every draw and command renews it. Audio meters use
  a 600 ms lease, so meter taps go away within a second after the mixer is hidden. Redraw
  timers end when their view has not been drawn for 250 ms.
- **The main window polls only while in use**: open and presented (`Window::is_visible`; not
  minimised, hidden, covered or on another Space). Otherwise Tools mode draws "Paused", so every
  lease runs out; a visibility change redraws at once.
- **Real-time audio.** A tap's IO block runs on the audio server's real-time thread. It reads
  gain and balance and writes levels through atomics only, and never allocates or waits for a
  lock. A macOS volume tap (and a Windows boost's thread, which owns its filter without a lock)
  also plays through its 10-band equalizer (`crates/toolcrab_platform/src/equalizer.rs`, `biquad` filters): the IO
  block owns the filter state and its scratch buffer (a lock it only tries), and the wanted band
  gains come through `TapMeter`'s atomics with a generation; every change glides over
  `TAP_FADE`. The preamp lowers the sound by the curve's highest gain, so a boost never passes full
  scale. It is worked out for a shelf that only cuts too: at 192 kHz and above, rounded
  single-precision coefficients lift a low cut shelf slightly over 0 dB. A band at or above 45 % of
  the sample rate (`MAX_CENTRE_SHARE`) is left out. A volume tap notes input buffers that end in
  exact zeros after sound (`TapMeter::note_input`); after a second of them the audio controller rebuilds the tap (at
  most once a minute per app). The curve a tap plays is the app's own equalizer, or the master
  equalizer while the app follows it (`Setting::resolved` in `Shared::as_played`, the one place
  that also makes it flat without `app_equalizer`). The master plays only while
  `audio.master_equalizer_on` is on (off by default; `Shared::master_played`, else flat). A
  non-flat one then taps every controlled app that follows it, except those it leaves out
  (`AudioApp::master_left_out`: only the master would need the tap, and the app plays to a device
  of its own or there is no output device). A master change reaches running taps through
  `sync_gain` and makes or removes taps through the next plan. The channel mapping (`Mixdown`)
  and the equalizer are pure and tested without hardware. The mixer's spectrum FFT runs on
  the UI thread; the dictation meter's runs on the recorder's writer thread.

## 10. Configuration and data

`toolcrab_platform::app_dirs()`:

| Kind | macOS | Linux | Windows | Holds |
| --- | --- | --- | --- | --- |
| config | `~/Library/Application Support/toolcrab` | `$XDG_CONFIG_HOME/toolcrab` | `%APPDATA%\toolcrab` | `config.toml`, a broken config's copy (`config.toml.broken`) and the copies kept by a migration (`config.toml.v<n>`) |
| data | same | `$XDG_DATA_HOME/toolcrab` | `%LOCALAPPDATA%\toolcrab` | `clipboard/`, `color/`, `dictation/`, `models/` (`models/text/`, `models/voice/`) |
| state | same | `$XDG_STATE_HOME/toolcrab` | `…\toolcrab\state` | `audio/volumes.json`, `launcher/usage.json`, `timer/timers.json`, `agents-log.jsonl` |
| cache | same | `$XDG_CACHE_HOME/toolcrab` | `…\toolcrab\cache` | `updates/`: the downloaded Windows installer (see Update worker) |
| runtime | same | `$XDG_RUNTIME_DIR/toolcrab` (else data) | none (named pipe) | `toolcrab.sock` |

History and logs are data or state, never config.

| Path | What |
| --- | --- |
| `config.toml` | All settings; loaded once at start, saved on each change |
| `clipboard/history.json`, `images/`, `rich/` | History, images as PNG, RTF / HTML formatting |
| `audio/volumes.json` | Remembered app volumes, balances and equalizers (`equalizer`: the app's own preset id, `custom`, `points` or `saved:<id>` for a preset of the user, absent while it follows the master; `equalizer_custom`: the own curve, 10 whole dB values, absent when all 0; `equalizer_points`: up to 10 own points `{hz, db, q, kind}`, `null` for an unused slot before a used one, absent when none) by `AppId` (defaults left out); at the top `master_equalizer` (absent when flat), `master_equalizer_custom` (absent when all 0) and `master_equalizer_points` (absent when none), and `equalizer_presets`, the user's own presets (`{id, name}` with either `bands` or `points`, absent when none; commands use the name, only this file has the id) |
| `launcher/usage.json` (state) | How often and when last each app was opened from Toolcrab and each action was run from the launcher, by `AppId` or `action:<id>`; an app or action that is gone keeps its entry. Also each file opened from it, by `file:` and its path (at most 500), until the file is found to be deleted or its folder is removed from `[launcher] folders`; after a removal while the app was closed or the module off until the app closed, until the next search in which every listed folder can be read |
| `color/history.json` | Picked colours |
| `timer/timers.json` | Timers, written after every change |
| `dictation/` | One folder per dictation, plus language, tags, replacements, voice phrases, text actions |
| `models/`, `models/text/` | Downloaded speech and text models |
| `models/voice/` | The read-aloud voice model and its codec; `voices/` in it holds the reference voices' `.rvq` files written for the helper |
| `update.json` (state) | Last check, ETag, cached release, skipped and snoozed versions, pending install (`toolcrab_update::service::Saved`) |
| `updates/` (cache) | The downloaded Windows installer and its `install.log` |
| `crashes/` (state) | Error reports `<unix>-<pid>.txt`, the newest 10 kept |
| `log/` (state) | `toolcrab.log` and, after it passed 1 MB, `toolcrab.log.1` |

Invariants:

- **Owner-only.** Files are 0600 and folders 0700 (`owner_only`); at start `settings::init`
  strips group and other bits from every folder and entry (links never followed). On Windows
  the profile ACL makes them private. Files are not encrypted.
- **Out of backups.** `clipboard/` and `models/` get `NSURLIsExcludedFromBackupKey` at every
  start, because a remade folder loses the flag. A failure is one stderr line; the service runs.
- **Versioned files.** The clipboard history, `audio/volumes.json`, `launcher/usage.json`,
  the colour history, `timer/timers.json`, the dictation's JSON files and `update.json` use `toolcrab_core::VersionedFile`: missing means
  empty; a broken file or another version is moved to `<name>.broken` (`.broken.1`, …, never
  replaced) and the feature starts empty. `VersionedFile` has no migration yet: a store's
  version is not bumped without a migration path, and the fixture tests fail when it is.
  The clipboard history reads its entries one by one: the bad ones are left out and
  written alone to `history.json.unread` (if that fails, nothing is saved), and an
  attention item names the kept file, as it does when the whole history was reset.
- **Broken config.** A file that is not TOML or cannot be read is copied to `config.toml.broken`
  (numbered, never replaced) and the defaults are used, and nothing is saved over it until the
  user picks Start fresh on its attention item (or fixes the file and restarts); Start fresh
  first copies a file that could not be copied at start, and without that copy still saves
  nothing: the item then says no copy could be made, and in which folder, and stays. A file
  whose values do not all fit and that cannot be copied is held the same way (Copy and save).
  A valid file is never dropped as a whole: a section read through `host::section` /
  `read_section` falls back key by key (`[processes] agent_stop` reads its section whole, so a
  bad value means off; `[dictation] send_preview` reads a non-bool as on), and a dropped
  top-level value keeps a `.broken` copy of the file. A broken section is logged once, not at
  every draw.
- **Failed config write.** A change whose write fails still applies, for this session only: the
  `settings.set` note says so instead of "Saved", and an attention item with Try again stays
  until a write succeeds.
- **Config migrations.** `config_version` is the number of steps applied to the file; a missing
  key is 0. The steps live in `config_migrations::STEPS` and run at start, in memory, before the
  settings are read. When a step altered the content, the old file is copied to
  `config.toml.v<n>` (numbered, never replaced) and then the migrated one is saved, with the
  notice. If no copy can be made, nothing is saved and the start counts as a failed write: the
  attention item of a failed config write shows (changes apply for this session only), and its
  Try again (`settings::save_again`) makes the copy first, then saves. A file no step alters is
  not rewritten at start: its new version stays in memory and is written with the next save, so
  a start keeps its comments and key order. A file of a newer app is left as it is. An invalid
  `config_version` is dropped and read as 0, and the file is saved once without it. Nothing is
  written at start (migration, copies) until this process is the single instance
  (`settings::finish_start`, after the IPC socket is taken), so a second instance that exits at
  once leaves `config.toml` alone.
- **Changing a released setting.** A key is never reused with another meaning. A rename, a
  removal, or a narrower type, range or choice list of a released key needs one step. Steps are
  append-only: never deleted or reordered, so an old key is read forever. A step must be
  idempotent: run on a file it already converted, it changes nothing. Adding a key or widening
  one needs no step.
- **Held entries.** An entry held for undo is already gone from `history.json`; its files stay
  until the undo ends, the service stops or, after a crash, the next start removes orphans. An
  entry put back goes below every copy made after it and above every older one, by a serial kept in
  memory (`History::put_back`).
- **Clipboard files and the index that names them.** While `history.json` may still name a file
  (the last save failed, or saving is off after a damaged load), a file that a new copy replaced or
  the limit dropped waits for the next successful save (`save`). The files of an entry that the user
  or an agent removed do not wait for a save: they go at once, or when its undo ends
  (`Shared::discard`), and a load leaves out an image entry whose image is gone. While saving is
  off, each save first tries again to put the damaged part aside.
- **What a damaged history left.** The user's clear also deletes the files set aside
  (`history.json.broken*`, `history.json.unread*`) once the history is saved; an agent's clear
  leaves them (`ClipboardService::clear`).

## 11. Testing

- **Pure logic in small functions**, tested directly (`quick::decide`, the island machine,
  the password classifier, the CLI parser, MCP handling, …). Tests cover edges and boundaries,
  not only the usual case.
- **Fakes for the OS.** Services reach the OS through traits: `FakeSource`, `FakePasteboard`,
  `FakeClock`, `FakeRunner` (every Homebrew upgrade is tested only against it), `FakeBackend`
  (MCP), `FakeHal`, `FakeSystem` (agents, launcher), fake speech engines, `toolcrab_llm::fake` and
  `toolcrab_tts::fake`; `toolcrab_tts`'s process tests run a scripted `toolcrab-tts`.
  `toolcrab_core::testing` (feature `test-support`) gives a temporary directory guard and a
  logger that keeps the log lines of a test binary (`capture_logs`, `logged`).
- **Golden outputs** in `crates/toolcrab/src/snapshots/`: `settings.list`,
  `toolcrab.capabilities`, the MCP tool list and the UI declarations, byte for byte.
  `TOOLCRAB_BLESS=1 cargo test` rewrites them after an intended change.
- **Released formats.** `snapshots/released/settings_<version>.jsonl` is the frozen registry of
  each release: `TOOLCRAB_BLESS=1 cargo test -p toolcrab` once after the version bump creates
  the file of the new version and never rewrites an existing one. A test reads every file
  and fails for a setting of any release that the registry no longer reads, after the steps.
  `config_<version>.toml` is a whole config of each release up to 0.1.5 and must still load; a
  later release adds one when it adds or changes a table-kind setting (no test demands it); the
  frozen registry file is the one every release needs. The per-store
  `fixtures/*_v1.json` are files of the stores and must still load without a `.broken` copy.
- **Ignored tests for the real system** (devices, pasteboard, Homebrew lists, real models):
  `cargo test --workspace -- --ignored`.

## 12. Localisation

- **One backend.** `toolcrab_ui::i18n` compiles `crates/toolcrab_ui/locales/<code>.yml`. One
  directory, because `rust-i18n`'s own `t!` looks up in the calling crate. The app's `t!`,
  `tn!` (plurals via `icu_plurals`) and `key!` (a key kept as data, looked up when drawn) work
  from any crate. `en.yml` is the source and fallback.
- **English stays English** where machines read it: commands and descriptions, setting specs,
  `Feature::name`, JSON keys and answers, CLI tables, config keys, logs, errors to the CLI or
  MCP. Where the UI shows the same fact, the code keeps a structured value (an error enum) and
  the UI maps it to a key. A test keeps each UI label of a setting equal to the registry's
  English.
- **Languages.** Twelve: `en`, `uk`, `ru`, `de`, `es-419`, `es-ES`, `fr-CA`, `fr-FR`, `it`,
  `ja`, `pt-BR`, `tr` (`i18n::LANGUAGES`). `[general] language` is `system` or a code;
  `i18n::resolve` maps the OS languages to one. A change re-sets the locale, menus and tray
  titles and redraws every window.
- **Toolkit texts.** gpui-component looks its texts up in our backend first
  (`gpui_component.<key>`, `i18n::TOOLKIT_KEYS`); `i18n::init` runs once, as the toolkit panics
  on a second extension.
- **macOS bundle.** `bundle/lproj/<lproj>.lproj/InfoPlist.strings` holds the usage descriptions
  per language; `scripts/bundle.sh` copies and lints them. Items macOS adds itself follow the
  macOS language list, not the setting.
- **Formats** have one function each in `toolcrab_ui::i18n` (`bytes`, `percent`, `clock`,
  `ago`, …). **Tooltips** go through `toolcrab_ui::tooltip::text`, which wraps at 300 pt,
  because the toolkit's tooltip has no width limit.
- **Checks.** Every locale passes `check` against English (keys, placeholders, CLDR plural
  forms); every literal key in non-test code is in `en.yml` and every key there is used. Tests
  never change the global locale.

## 13. How to add a feature

Say the feature is "snippets".

1. Make `crates/toolcrab_snippets`, add it to the root `[workspace.dependencies]` and to
   `crates/toolcrab/Cargo.toml`. It may depend on `toolcrab_core`, `toolcrab_ui`,
   `toolcrab_platform`, the shared engine crates (`toolcrab_engine_kit`, `toolcrab_fetch`,
   `toolcrab_tts`, `toolcrab_speech`, `toolcrab_llm`) and the service crates
   (`toolcrab_text_service`, `toolcrab_dictation_service`, `toolcrab_read_aloud_service`; it gets
   the app's one instance in `features.rs`), never on another feature crate or the binary.
2. In `src/lib.rs`: `pub const ID`, the `Feature` (`commands` with their `effect` and `Rules`,
   `handle`), the settings struct and `pub fn settings() -> Vec<SettingSpec>`, and a service
   thread if it does slow work.
3. In `src/ui/contract.rs`: a `FeatureUi` with what it shows and `impl HasUi`. Per-item
   controls follow **Row controls** (section 6).
4. In `crates/toolcrab/src/features.rs`, `all_features`: one `app.add(…)` line. Its place is its
   place in the Modules page, the tab order and the command list.
5. UI texts (`features.snippets.*`, titles, `settings.pages.snippets`,
   `settings.specs.snippets.*`) in all 12 files of `crates/toolcrab_ui/locales/`.
6. Read the diff, then bless the golden files: `TOOLCRAB_BLESS=1 cargo test`.

The tests check the rest: a feature without a `FeatureUi` (unless in `features::HEADLESS`), a
setting without a row (unless in `NO_SETTINGS_CONTROL`), a quick item without commands, a
logged command without `LogArgs`, or a setting without a live apply all fail. Nothing else in
the binary's code names the feature; the binary's tests list it in their tables (command lists,
MCP tools, the agent log, settings pages).

## 14. Conventions

- Commit messages follow Conventional Commits (`feat(scope): …`, `fix(scope): …`).
- No clippy warnings (`cargo clippy --workspace --all-targets -- -D warnings`); an
  `#[allow(clippy::…)]` is local to one item.
- Every Rust file starts with a `//!` header. Public items document their contract (units,
  defaults, thread). No new plain `//` comments in Rust code: only `///` and `//!` docs and
  `// SAFETY:` are allowed, and a decision goes to [docs/adr/](docs/adr/README.md), to which the
  code points with a `Decision record:` doc line. CI runs `scripts/comments/comment_ratchet.py`,
  which holds a per-file baseline that only goes down.
- Plain, short English in comments, docs and UI text.
- Performance rules for new code, how to measure, and the techniques used or rejected are in
  [docs/practices/](docs/practices/README.md).
