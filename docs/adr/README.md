# Architecture decision records

An ADR records one important decision that the code alone does not explain: what was decided,
why, and what it costs.

- One decision per file, named `NNNN-kebab-title.md`, with the next free number.
  A list of related workarounds may share one ADR.
- A number never changes and is never used again.
- A superseded ADR stays. Its status becomes `Superseded by` with a link to its successor.
  Remove the `.rs` names from its Code section, or keep a reference to it in the code: the link
  check does not read the status.
- The item a decision belongs to names its ADR in its doc comment, on a line of its own (`//!` in a
  file header):

  ```rust
  /// Decision record: `docs/adr/0042-kebab-title.md`.
  ```

- CI checks both directions with `scripts/adr/adr_links.py`: the ADR a line names exists, and every
  ADR whose Code section names a Rust file is named by at least one such line.

## When to write one

Write an ADR for a decision that a reader cannot recover from the code:

- a choice between alternatives;
- a workaround for how an OS, a library or hardware behaves;
- an invariant that spans more than one function;
- a rule that a future change must keep;
- a real limit that makes the code weaker than it should be, once the owner has accepted it: a
  "known limit" ADR ([0108](0108-no-silent-shortcuts.md)). Only the owner accepts a limit. An agent
  stops that part and gives the owner the limit, the options and its pick. The ADR is written after
  the owner accepts the limit.

It goes in the same change as the code and gives the reason: why this way. The code gets the
`Decision record:` line.

A decision made in a working session must not stay only in the chat
([0107](0107-session-decisions-become-adrs.md)). It counts however it was reached: in a discussion
with the owner, by an agent alone (but never the acceptance of a limit, which is the owner's), by
research, a spike or a measurement, or by comparing options.
Write its ADR before the work is called done, in the same change or, when there is no code change,
in a change of its own. This includes process, tooling, release and scope: such an ADR names docs
or scripts under Code, or says "No code", and needs no `Decision record:` line.

## Template

```markdown
# NNNN. Title

- Status: Proposed | Accepted | Superseded by [NNNN](NNNN-kebab-title.md)
- Date: YYYY-MM-DD

## Context

The problem, and the facts that limit the choice.

## Decision

What we do.

## Options considered

Only when there was a choice or research: each option weighed, what was found (numbers, sources),
and why it lost.

## Consequences

What gets better, and what it costs.

## Code

The files and symbols that carry the decision. Never line numbers: they go stale.
The main item names this ADR in its doc comment with a `Decision record:` line.
```

A known-limit ADR uses the same template. Its title starts with "Known limit:", so that the index
shows it. It holds four parts:

- what is wrong or missing (Context);
- why it is not fixed now (Decision);
- what the proper fix is (Decision);
- what makes us look again: an event or a measure, not a date we hope for (Consequences).

The ADRs of 2026-12-28 made from code comments have no "Options considered": the comments held none.

## Index

| Number | Title | Status |
| --- | --- | --- |
| [0001](0001-code-comments.md) | No new plain comments in Rust code | Accepted |
| [0002](0002-app-identity.md) | An app is identified past misleading system data | Accepted |
| [0003](0003-atomic-owner-only-files.md) | Data files are written to a new temporary file and renamed | Accepted |
| [0004](0004-background-thread-setup.md) | Platform calls bring their own autorelease pool or COM apartment | Accepted |
| [0005](0005-clipboard-formats.md) | Clipboard formats: what is offered, what is read, what stays secret | Accepted |
| [0006](0006-equalizer-changes.md) | The equalizer changes curves without a jump and without clipping | Accepted |
| [0007](0007-file-run-safety.md) | What counts as an item that runs when opened | Accepted |
| [0008](0008-linux-audio-streams.md) | Linux audio: follow the server's events and give volumes back once | Accepted |
| [0009](0009-linux-clipboard.md) | The X11 clipboard is a conversation, not a store | Accepted |
| [0010](0010-linux-dbus-and-portals.md) | D-Bus and desktop portals: order of calls and lifetime of sessions | Accepted |
| [0011](0011-macos-absent-audio-functions.md) | macOS offers no per-app playback and no output level | Accepted |
| [0012](0012-macos-asking-other-apps.md) | macOS: questions to other apps are few, short and checked | Accepted |
| [0013](0013-macos-core-audio.md) | Core Audio: virtual properties, taps and conversions | Accepted |
| [0014](0014-overlay-windows.md) | Overlay windows: glass, resizing and all-or-nothing styles | Accepted |
| [0015](0015-running-program-path.md) | The path of the running program may be temporary or a link | Accepted |
| [0016](0016-synthetic-keys.md) | Pasting by key press and hotkeys made of modifier taps | Accepted |
| [0017](0017-test-builds-touch-no-system.md) | A Windows test build does not touch the developer's system | Accepted |
| [0018](0018-tray-menus.md) | The tray reports clicks and shows its menu only on demand | Accepted |
| [0019](0019-unix-only-path-tests.md) | Tests with literal XDG paths run on Unix only | Accepted |
| [0020](0020-web-selection-text.md) | A web selection is rebuilt from the page, and only with proof | Accepted |
| [0021](0021-windows-api-answers.md) | Windows answers that look like errors but are not | Accepted |
| [0022](0022-windows-audio-boost-order.md) | A boosted Windows app is never heard louder than its gain | Accepted |
| [0023](0023-windows-audio-hush.md) | A changed session volume silences the boosted copy at once | Accepted |
| [0024](0024-windows-audio-read-before-write.md) | Windows audio sessions are read again before a decision about them | Accepted |
| [0025](0025-windows-colour-pick.md) | The Windows colour pick owns its hooks and its loupe | Accepted |
| [0026](0026-windows-shell-calls.md) | Windows shell calls run on their own short-lived thread | Accepted |
| [0027](0027-windows-undocumented-audio-policy.md) | Two undocumented Windows interfaces choose audio devices | Accepted |
| [0028](0028-x11-windows.md) | X11 panels and windows that vanish | Accepted |
| [0029](0029-audio-command-answers.md) | What an audio command answers when something fails or goes away | Accepted |
| [0030](0030-audio-ducking-fades.md) | A duck fades each app from its own volume, once its tap runs | Accepted |
| [0031](0031-audio-gpui-workarounds.md) | Workarounds for gpui and gpui-component in the mixer | Accepted |
| [0032](0032-audio-held-keys.md) | A held key does one thing in the mixer | Accepted |
| [0033](0033-audio-level-meters.md) | Level meters start after the volume taps and fail silently | Accepted |
| [0034](0034-audio-mixer-layout.md) | Columns, sizes and words of the mixer | Accepted |
| [0035](0035-audio-presets-in-the-mixer.md) | The mixer expects presets and curves to change under it | Accepted |
| [0036](0036-audio-shown-state.md) | The shown device state follows what Toolcrab asked for | Accepted |
| [0037](0037-audio-taps-and-settings.md) | Taps are made from the current setting, and a failed tap restores the last one | Accepted |
| [0038](0038-audio-width-slider.md) | The graph decides what an event of its width slider means | Accepted |
| [0039](0039-launcher-disk-looks.md) | A look at a chosen folder neither downloads nor blocks | Accepted |
| [0040](0040-launcher-double-click.md) | Only the first click of a series counts in the launcher | Accepted |
| [0041](0041-launcher-file-matching.md) | File names are matched by bytes, and doubtful cases take the common meaning | Accepted |
| [0042](0042-launcher-file-threads-survive.md) | The threads of the file search survive a panic and a failed start | Accepted |
| [0043](0043-launcher-host-calls.md) | The launcher calls the host outside of a view update | Accepted |
| [0044](0044-launcher-index-parts.md) | The file index has one part per walk, not per chosen folder | Accepted |
| [0045](0045-launcher-keyboard-stays-in-field.md) | The launcher's keys work while its text field has the keyboard | Accepted |
| [0046](0046-launcher-list-for-agents.md) | An agent gets the app list without the order of use | Accepted |
| [0047](0047-launcher-macos-folder-question.md) | A first reading waits for the macOS privacy question without a limit | Accepted |
| [0048](0048-launcher-no-paths-in-log.md) | File paths reach the log neither from us nor from a library | Accepted |
| [0049](0049-launcher-render-follows-state.md) | The launcher section measures itself and follows state in render | Accepted |
| [0050](0050-launcher-walk-failures.md) | A broken walk must not look like an empty folder | Accepted |
| [0051](0051-agent-facing-commands.md) | What agents are told about commands, and what their calls may do | Accepted |
| [0052](0052-clipboard-history-on-disk.md) | The clipboard history never loses or keeps entries by accident | Accepted |
| [0053](0053-clipboard-log-privacy.md) | What the logs leave out about the clipboard | Accepted |
| [0054](0054-clipboard-rows-and-cards.md) | Controls in clipboard rows and cards hold their place | Accepted |
| [0055](0055-clipboard-watching-and-own-writes.md) | Telling the user's copies from our own | Accepted |
| [0056](0056-deferred-window-updates.md) | A change that may touch the current window is deferred | Accepted |
| [0057](0057-gpui-and-toolkit-workarounds.md) | Workarounds for GPUI and gpui-component | Accepted |
| [0058](0058-hotkey-registration.md) | Global hotkeys are unregistered before new ones are set | Accepted |
| [0059](0059-ipc-request-lines.md) | Every IPC client gets a readable answer | Accepted |
| [0060](0060-island-pointer-events.md) | How the island reads presses, releases and drags | Accepted |
| [0061](0061-list-splices-keep-place.md) | A changed list keeps its heights and its place | Accepted |
| [0062](0062-main-thread-boundary.md) | Work crosses the main thread through channels and tasks | Accepted |
| [0063](0063-panel-activation-and-closing.md) | Panels take the keyboard without activating the app | Accepted |
| [0064](0064-panel-and-island-placement.md) | Placing and sizing panels and the island | Accepted |
| [0065](0065-pressing-an-apps-copy.md) | When the app presses another app's Copy | Accepted |
| [0066](0066-reading-agent-programs-and-configs.md) | Reading the shell, CLIs and config files of coding agents | Accepted |
| [0067](0067-secret-detection-accepted-mistakes.md) | Accepted mistakes of the secret detector | Accepted |
| [0068](0068-secret-detection-rules.md) | Rules of the secret detector | Accepted |
| [0069](0069-secret-scanner-safe-fixtures.md) | Token-shaped test values are built at run time | Accepted |
| [0070](0070-sections-in-their-windows.md) | How a window shows, focuses and refreshes its sections | Accepted |
| [0071](0071-settings-and-log-writes.md) | When settings and log files are written, and when a setting applies | Accepted |
| [0072](0072-start-and-quit-order.md) | The order of steps at start and quit | Accepted |
| [0073](0073-tests-on-every-system.md) | Tests give the same result on every system | Accepted |
| [0074](0074-theme-and-translucent-windows.md) | Theme and translucent windows | Accepted |
| [0075](0075-windows-program-identity.md) | Program version and identity on Windows and Linux | Accepted |
| [0076](0076-dictation-delivery.md) | Delivering a dictation by paste, by send and without a panel | Accepted |
| [0077](0077-dictation-errors-and-phrase-probe.md) | Where dictation errors show, and when a phrase probe may record | Accepted |
| [0078](0078-dictation-id-argument.md) | The dictation id is not an argument named entry | Accepted |
| [0079](0079-dictation-live-decoding.md) | Decoding a dictation while it still records | Accepted |
| [0080](0080-dictation-panel-layout.md) | The dictation panel keeps its controls in place | Accepted |
| [0081](0081-dictation-review-and-continuation.md) | Continuing and closing a dictation review | Accepted |
| [0082](0082-dictation-user-lists.md) | Replacements, voice phrases and tags load through the rules of the UI | Accepted |
| [0083](0083-gpui-component-workarounds.md) | Working around limits of gpui-component | Accepted |
| [0084](0084-gpui-window-updates.md) | Changing a window from its own events, and stale tooltips | Accepted |
| [0085](0085-homebrew-processes.md) | Running and stopping Homebrew | Accepted |
| [0086](0086-lowercase-search-offsets.md) | Search in lower case maps back to the original text | Accepted |
| [0087](0087-media-buttons-drawn-state.md) | Media buttons read their state when they are drawn | Accepted |
| [0088](0088-model-choice-and-deletion.md) | Choosing, downloading and deleting models under concurrency | Accepted |
| [0089](0089-model-holder-turns.md) | A model holder never loses a wake-up or an unload | Accepted |
| [0090](0090-process-lists-and-stop.md) | Stopping a process never trusts an old list | Accepted |
| [0091](0091-pulse-connection-broken-after-write-error.md) | A PulseAudio connection is broken after any write error | Accepted |
| [0092](0092-rbnf-refuses-where-icu-differs.md) | The number-rule reader refuses rules it could read unlike ICU | Accepted |
| [0093](0093-read-aloud-playback.md) | How a reading starts, seeks and shares the voice model | Accepted |
| [0094](0094-read-aloud-privacy.md) | Read aloud hides the length and place of the user's text | Accepted |
| [0095](0095-read-aloud-status-and-player.md) | The read-aloud player follows status and place separately | Accepted |
| [0096](0096-section-and-row-layout.md) | Sections and rows keep their size and columns in every state | Accepted |
| [0097](0097-settings-contract-of-features.md) | What a feature's settings contract says | Accepted |
| [0098](0098-speech-player-sound.md) | Fades, trims and stops of played speech | Accepted |
| [0099](0099-speech-t-shift.md) | Speech is sampled with a t_shift of 0.03 | Accepted |
| [0100](0100-tests-make-writes-fail.md) | Tests make a write fail with a folder in the way | Accepted |
| [0101](0101-timer-notice-at-launch.md) | A timer that ends at launch still tries the island first | Accepted |
| [0102](0102-tts-helper-process.md) | Working with the text-to-speech helper process | Accepted |
| [0103](0103-tts-numbers-only-when-sure.md) | Numbers become words only when their reading is sure | Accepted |
| [0104](0104-update-install-steps.md) | Update states, cancels and leftover files | Accepted |
| [0105](0105-voice-model-files.md) | Voice model files change only in a known order | Accepted |
| [0106](0106-whisper-encoder-and-previews.md) | Whisper reuses an encoder pass and bounds its previews | Accepted |
| [0107](0107-session-decisions-become-adrs.md) | A decision made in a working session becomes an ADR | Accepted |
| [0108](0108-no-silent-shortcuts.md) | A shortcut is done properly, not done, or recorded as a known limit | Accepted |
| [0109](0109-doc-comments-state-the-contract.md) | A doc comment states the contract, and its references are checked links | Accepted |
| [0110](0110-launcher-typo-check.md) | The typo check tries an edit only at the first letter that differs | Accepted |
| [0111](0111-dictation-final-chunks.md) | A chunk of a growing dictation is final when no later audio can change it | Accepted |
| [0112](0112-known-limit-update-list-unsigned.md) | Known limit: the update does not verify a signature of SHA256SUMS | Accepted |
| [0113](0113-known-limit-linux-selection-and-drag-out.md) | Known limit: Linux offers no selection reading and no dragging out of files | Accepted |
| [0114](0114-known-limit-no-native-wayland-backend.md) | Known limit: there is no native Wayland backend | Accepted |
| [0115](0115-known-limit-german-dots-join-spanish.md) | Known limit: a German short form can join two Spanish sentences | Accepted |
| [0116](0116-known-limit-hermes-before-1-0.md) | Known limit: Hermes Agent older than 1.0 is not supported | Accepted |
| [0117](0117-known-limit-hermes-broken-config.md) | Known limit: with a broken Hermes config the status may be out of date | Accepted |
| [0118](0118-known-limit-hermes-masked-path.md) | Known limit: a Toolcrab path that Hermes masks is not understood | Accepted |
| [0119](0119-stranded-app-never-deleted.md) | A stranded app is never deleted by a retry | Accepted |
| [0120](0120-appimage-identity-content-hash.md) | An AppImage's identity is a hash of its content | Accepted |
| [0121](0121-clipboard-entry-put-back.md) | A clipboard entry put back goes by the serial of its copy | Accepted |
| [0122](0122-learned-names-rough-latin.md) | A learned name must be close to the heard words in rough Latin | Accepted |
| [0123](0123-known-failures-of-the-model-suite.md) | The real-model suite tells known failures from new ones | Accepted |
| [0124](0124-speech-detector-reports-every-change.md) | The speech detector reports every change | Accepted |
| [0125](0125-hermes-status-and-confirmation.md) | Hermes is read by mcp get --json, and every change is confirmed by a status read | Accepted |
| [0126](0126-portuguese-number-words.md) | Portuguese number words are a setting, and its default follows CLDR's regions | Accepted |
| [0127](0127-currency-named-twice.md) | A currency named twice is said once | Accepted |
| [0128](0128-unknown-cyrillic-letter.md) | A Cyrillic letter that no known language has means no answer | Accepted |
| [0129](0129-status-line-put-back-or-left.md) | The status line bridge is removed only when the user's own line can be put back | Accepted |
| [0130](0130-dictation-refusal-reaches-its-reader.md) | A dictation form waits for the typed refusal, and people and callers get different texts | Accepted |
| [0131](0131-tests-wait-on-state.md) | Tests of a worker thread wait on its state, never for a fixed time | Accepted |
| [0132](0132-tooltip-line-breaks.md) | Tooltips break Korean at spaces and keep a key hint whole | Accepted |
| [0133](0133-known-limit-claude-code-off-for-home-folder.md) | Known limit: Claude Code turned off for the home folder only still reads "Connected" | Accepted |
| [0134](0134-known-limit-unwaited-program-stays-zombie.md) | Known limit: a program that no thread waits for can stay a zombie for a while | Accepted |
| [0135](0135-uninstall-takes-the-whole-bridge.md) | An uninstall takes the whole usage bridge, and every removal takes each hook of Toolcrab's | Accepted |
| [0136](0136-uninstall-leaves-no-entry-or-backup-unsaid.md) | An uninstall looks into the config file when an agent's CLI is missing, and removes its backups | Accepted |
| [0137](0137-uninstall-one-plan-one-executor.md) | One pure plan and one executor for every uninstall surface | Accepted |
| [0138](0138-uninstall-quits-the-app-first.md) | The uninstall quits the app before anything that the app holds | Accepted |
| [0139](0139-removal-watcher-asks-never-acts-alone.md) | The removal watcher asks, and never acts alone | Accepted |
| [0140](0140-failures-say-why-in-the-apps-language.md) | A failure says why in the app's language, and the log keeps the raw detail | Accepted |
| [0141](0141-every-click-handler-says-first-or-each.md) | Every click handler says whether it takes the first click or each one | Accepted |
| [0142](0142-uninstall-deletes-downloads-keeps-content.md) | An uninstall deletes what Toolcrab downloaded and keeps the person's own content | Accepted |
| [0143](0143-one-core-test-run-before-a-pull-request.md) | The tests also run on one core before a pull request, and a timing test is fixed at its first failure | Accepted |
