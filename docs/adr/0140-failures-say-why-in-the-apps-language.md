# 0140. A failure says why in the app's language, and the log keeps the raw detail

- Status: Accepted
- Date: 2026-12-29

## Context

When something fails, many places show the person the system's own error: English, technical, and with no
word about what to do. Others say only that it failed. Two modules already do better, each with a type of its
own: the model downloads (`toolcrab_fetch::FailureCause`) and the dictation
([0130](0130-dictation-refusal-reaches-its-reader.md)).

The kind of an OS error is not always easy to find. It lies under the context that each layer adds. On
Windows many calls return the `windows` crate's error, not an `io::Error`. And Rust's standard library
(read in 1.100) has no kind for a file that another program holds open or locked there (codes 32 and 33).

## Decision

Decided by the owner on 2026-12-29.

- **On the screen:** a failure is a translated sentence that says why it failed and what to do. A raw system
  error is never shown.
- **Whole:** a failure sentence on screen is never cut: it wraps; the shared block draws it.
- **In the log:** the raw detail, once. A place that shows a failure also logs it. A feature that has logged why
  its command failed marks the error (`Logged`), and the app's own buttons log only an error without the mark.
  A save of a dictation that keeps failing for the same reason is logged once until a save works.
- **One shared type:** `Fault` in `toolcrab_core` holds a `Cause` for the person and a `reason` for the log.
  The causes are those that a person can act on in different ways: no permission, disk full, file gone,
  busy, timed out, and other.

Decided with the type:

- `Fault` has no `Display`, so it cannot be formatted into a text by accident. To use the reason, the code must
  name the field. A test does not compile if a `Display` is added.
- `Fault::of` takes the first cause in the chain that a person can act on. An OS error with no such cause does
  not hide one below it.
- A read-only disk is "no permission": the person must choose another place or allow writing, and freeing
  space or trying again does not help.
- "Would block" is "other". It can mean a held lock or a read that ran out of time, so neither sentence would
  be sure to be true.
- `toolcrab_platform::error_kind` finds the kind of one error on every OS. It gives the two Windows codes the
  kind "busy". For the other codes and for every errno in use, the kind of the standard library is right.

**Another program's own words** (decided by the owner on 2026-12-29): what Homebrew, an agent's CLI or another
program printed may be shown, as a marked quote. It is that program's message, not our raw error, and often the
only part that helps (no network, a lock). The rules:

- The translated sentence comes first and is whole without the quote: "“brew outdated” failed with exit code 1."
- Then the quote, as a sentence that names the program: "Homebrew said: “…”", in the quote marks of the language.
- The words are not translated or reworded. A module may keep only the first lines.
- A program that printed nothing gets no quote.

This allows the words on the screen, not in the log. Text that may hold secrets must not go to the log because of
this record.

**The keep awake of a recording** that ends by itself goes only to the log, because the recording is not harmed.
It is taken again. If that fails, or the new one ends before the next check, that recording does not ask again: a
system that refuses each time would otherwise be asked, and logged, at every check.

**Brought into view** (decided on 2026-12-29): a failure sentence can appear in a scroll area where the person
does not see it. Then the click seems to do nothing. So the shared line asks the app's shared scroll area around it
to be shown.

- It asks once: when it was not drawn in the frame before, or when its text changes. After that the person can
  scroll away.
- The area obeys only if it was itself drawn in the frame before. A sentence can stand until the person removes its
  cause. When a page opens, or a list draws a row again that was out of view, such a sentence is drawn for the first
  time together with its area. It is not news, and the page must not move.
- An area that shows several pages in turn has an id for each page. So a page just opened counts as new and starts at
  its top.
- A line directly in a row of a gpui `List` has no such area, so each row is wrapped and follows the same rule: the
  list scrolls only if that row was drawn in the frame before. A new row keeps the request to itself. A row of
  `Rows` is known by its key and not by its place, because a row removed above would else make a standing sentence
  look new. When a row reveals itself in work that the same draw deferred, `Rows::reveal` starts from where the list
  stood before the sentence moved it: two scrolls in a row would end at another place than the row asked for.
- The area moves as little as possible. A sentence that is higher than the area shows its top. Of several new
  sentences in one area, the first one is shown.
- gpui's `Div` honours no request to scroll, so the shared area does it. It then asks the areas around it, a `List`
  too, to show the same place. It learns the place of the line only after it has placed its content, so it moves in
  the next frame.

## Options considered

- **Give each failure sentence the handle of its scroll area.** It lost because every place that shows one would
  have to pass it, and a new place can forget it.
- **Show the sentence outside the scroll area.** It lost because the reason would then stand away from the row
  that it belongs to.
- **Let every new line ask gpui's `List` directly.** It lost because a page with a standing sentence opened scrolled
  down to it, and the list jumped when the person scrolled its row back into view.
- **Ask only in the error tone.** It lost because an error can stand too.
- **Move `toolcrab_fetch::FailureCause` to the core and use it everywhere.** It lost because `toolcrab_fetch`
  depends on no other crate of the workspace. The move would make the crates that only download pull in the
  core and the platform. Its causes network, server and damaged file also mean nothing for a file or a process.
- **Wrap `FailureCause` in the shared cause.** It lost because nothing needs it: the two types meet only in
  `toolcrab_ui`, where equal causes can use the same sentence.
- **Put the shared type in `toolcrab_ui`.** It lost because the services that make the failures do not depend
  on it. Only the sentences belong there.

## Consequences

- A failure must keep its error until a `Fault` is made of it. A layer that turns it into a text loses the cause.
- Two enums know "disk full".
- A cause is general. A module that can say something more exact keeps its own sentence for it.
- A place that rechecks its state must not wipe a failed change before the person can read why. The "Start at login"
  row keeps it until the entry is as the setting asks, the setting changes, or a newer change fails. A failed read
  is a passing state: the next good read ends it. It does not replace a failed change on the row, because the person
  asked for the change; the log still gets it. A change of the setting, or an app start, whose read failed is carried
  out once at the next good read, because the later rechecks never remove an unwanted entry; only once, because two
  copies of Toolcrab would else rewrite each other's entry at every recheck.

## Code

- `crates/toolcrab_core/src/fault.rs`: `Cause`, `Fault`.
- `crates/toolcrab_core/src/commands.rs`: `Logged`, `CommandError::is_logged`.
- `crates/toolcrab_platform/src/error_kind.rs`: `error_kind`.
- `crates/toolcrab_ui/src/fault.rs`: `reason`.
- `crates/toolcrab_ui/src/failure_line.rs`: `failure_line`.
- `crates/toolcrab_ui/src/scroll.rs`: `reveal_asked`, `RevealingRows`.
- `crates/toolcrab_ui/src/rows.rs`: `Rows::reveal`.
- `crates/toolcrab_ui/src/model_block.rs`: `failed`.
- `crates/toolcrab_ui/src/attention.rs`: `row`.
- `crates/toolcrab_homebrew/src/ui/logic.rs`: `check_error_text`, `explains_failure`.
- `crates/toolcrab_processes/src/service/stop.rs`: `Reason`.
- `crates/toolcrab_processes/src/ui/logic.rs`: `reason_label`.
- `crates/toolcrab_read_aloud_service/src/lib.rs`: `DeleteFailure`.
- `crates/toolcrab_read_aloud_service/src/read.rs`: `Failure`.
- `crates/toolcrab_read_aloud/src/lib.rs`: `read_error_text`.
- `crates/toolcrab_read_aloud/src/ui.rs`: `voice_model_view`, `helper_view`.
- `crates/toolcrab_platform/src/login_item.rs`: `ProgramProblem`.
- `crates/toolcrab/src/login_item.rs`: `failed_in`, `outlasts`.
- `crates/toolcrab/src/features.rs`: `ask`, `set_feature_enabled`, `stays_off_in`.
- `crates/toolcrab/src/agents/config_file.rs`: `FileError`.
- `crates/toolcrab/src/settings_window/agent_rows.rs`: `unreadable_in`, `unwritable_in`, `entry_left_in`,
  `may_be_left_in`, `run_text`, `with_excerpt`, `quote_in`.
- `crates/toolcrab/src/agents/connect.rs`: `Problem`.
- `crates/toolcrab/src/removal_watcher/result_text.rs`: `line_text`.
- `crates/toolcrab_audio/src/ui/mod.rs`: `render_equalizer`.
- `crates/toolcrab_audio/src/ui/logic.rs`: `tap_error_key`.
- `crates/toolcrab_audio/src/service/mod.rs`: `Refused`.
- `crates/toolcrab_dictation/src/ui/sending.rs`: `send`.
- `crates/toolcrab_platform/src/lib.rs`: `ColorPickProblem`, `KeepAwakeRefused`.
- `crates/toolcrab_color/src/service/mod.rs`: `failure_reason_in`.
- `crates/toolcrab_platform/src/linux/awake.rs`: `inhibit_failure`.
- `crates/toolcrab_awake/src/service.rs`: `Problem`.
- `crates/toolcrab_awake/src/ui_contract.rs`: `failure_sentence_in`.
- `crates/toolcrab_dictation_service/src/system.rs`: `SystemAwake`.
- `crates/toolcrab_dictation_service/src/lib.rs`: `Error::logged`, `Controller::save`.
