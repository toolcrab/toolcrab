# 0130. A dictation form waits for the typed refusal, and people and callers get different texts

- Status: Accepted
- Date: 2026-12-29

## Context

A dictation command that changes something runs on the call thread. It answers at once with the
number of its call, and the service's refusal comes later. So a command that was sent is not a change
that was saved, and a form that closes on the first answer loses what the user typed.

A refusal has two kinds of readers. A person reads it under a form, in the app's language, and cannot
use an id such as `a7f3a`. The CLI and agents need that id and the command to call next.

## Decision

**The form waits**

- A form sends its command with `ui::sending::send_and_wait`. It takes the answer of `host::ask`,
  waits off the main thread for the call's outcome (`Calls::wait`), and tells the form `Ok` or the
  sentence to show.
- The form closes, or clears its fields, only on success. A refused one stays open with the reason
  and with what was typed.
- While its change is under way (`Change::under_way`) the form's fields are read-only and its
  buttons are disabled, Cancel too: the change is sent and cannot be taken back. So success clears
  only what was sent, and no second click is dropped unseen. The fields are read-only and not
  disabled: they keep the focus and their look, so a quick change does not flicker.
- Meanwhile no other form opens in that section and the waiting one does not close, so the refusal
  shows where the change was made. The buttons that open a form are disabled, and the function
  that opens and closes forms does nothing. A popover of tags stays open on Escape, a click outside
  and its own button, and the search and chips do not narrow the list away from it.
- A question before a delete (a tag, all finished prompts) is such a form: it stays, with its
  buttons disabled, until the answer. It closes on success. A refusal shows under it, and the user
  can press Delete again or cancel.
- When what a form is about goes meanwhile (another window or an agent deleted it), the form closes
  after its answer and the refusal shows at the end of the list.
- A phrase that the microphone still hears is dropped when its form is sent. It would replace the
  text that was sent.
- A change that belongs to no form goes through `ui::sending::send_detached`: only a refusal is
  told, and the `Change` it returns says whether it is under way.
- Such a refusal has a place of its own, beside what it is about: the line of the voice command, or
  under the list of replacements, of downloaded speech models, or under the row of a dictation. It
  never shows under an open form and does not clear that form's refusal, because the reader would
  take it for the form's.
- A Delete that asks no question (a dictation, a speech model) is such a change. What it deletes
  stays in the list until the answer, and until then no other one of that list can be deleted. The
  row of a dictation shows the refusal also while it is closed, because its menu is there too. The
  reason goes with the dictation.
- Copy and Retry of a dictation show their refusal in the same place, under its row.
- A discard ends the recording first and deletes after, so the next recording can start at once and
  the panel does not wait. When the folder cannot be deleted, no form is left to say it: a notice
  says what to do, and the dictation is in the list at once, in the state the next start would give
  it (`recovery::decide`). The user deletes it there. The same holds for a delete of the dictation
  that records. One that was being decoded gets that state too, without the notice, because its row
  shows the refusal. A cancelled continuation whose audio cannot be cut back gives the notice too.
- A folder that stays but is empty counts as deleted: nothing of the recording is left.
- A refused "Always" on the offer to write a word so brings the offer back, so it can be pressed
  again.
- When a view is told an outcome, the model already holds what the change made (`catch_up`). The
  model by itself follows the service up to 100 ms later, and in that time a second click would act
  on the old state: a text action clicked twice was refused as "already running" while it ran well.
- The call keeps the typed error beside the English reason (`Refused`), because the form's sentence
  is made from the type and not from a text.
- "Not running" is said only when the service does not run.

**One click, one change**

- In the voice commands' row one change is under way at a time (`Form::under_way`), in the open form
  or outside it. The change of an own command's phrases carries all of them, so a second one made from the list before would bring back
  a removed phrase or drop a new one. The list is taken from the model at the click.
- A button that removes an entry takes only the first click of a double click
  (`toolcrab_ui::clicks::first_click`). The list moves up in between, and the second click would
  remove the next entry, with no question and no undo. So does a Delete that a question puts in place
  of the button, and a button that opens a form: a form that closes on success moves it under the
  pointer.
- The same holds for a button that comes under the pointer when another one goes: Add of the
  replacements, which moves up when the last pair is removed, and in the row of text actions (for the
  Text window too) an action and its Cancel, which take each other's place.
- Undo takes every click of a row that began on it: each one is a step back. It takes none of a row
  that began on Cancel or an action, whose place it can take (`toolcrab_ui::clicks::each_click`).
- Such a button has the entry in its element id, not the line's number: a press on one entry and a
  release over the one that moved there is no click.

**Every call is answered**

- A call that panics or cannot be queued is answered with a refusal (`Reply` gives it when it is
  dropped). Without it the form would stay read-only for good, with one blocked thread per change.
- The call thread goes on after a panic. If it ended, every later change would be refused until
  the dictation is turned off and on.

**Two texts**

- `refusal_text` and the `*_refusal(locale, …)` functions are for people: translated, and without the
  id of an action or a voice command.
- `reason` is for the CLI and agents: English, with the id and the command or setting to use next
  where there is one. A refusal that needs neither may use the person's sentence in English.
- No text for a person holds a `reason` or the system's own words: a refusal, a notice, the row of a
  failed dictation, the phrase recorder, the lines about the microphone and the output. They are
  English, and the reader cannot act on them. They go to the log.
- `refusal_text` matches every kind of error without a catch-all arm, so a new kind does not compile
  without its sentence. A kind that no view can cause, such as two arguments that exclude each
  other, gives the sentence "That did not work", and its `reason` is logged.
- A refused file is a `Fault`: its `Cause` is what a person can act on (no permission, disk full,
  file gone), each with its own sentence. The other causes share one that names the log.
- A failed dictation keeps what it failed on (`Dictation::failure`) beside its English `error`. One
  saved before that was kept says only "Dictation failed".
- The widgets that the dictation shares with other modules follow the same rule, once for all of
  them. `action_row::failure_text` has a sentence for every kind of `RewriteError`; a kind with
  its own sentence keeps the English text it had, so the CLI's `reason` does not change.
- A failed model download says its cause and what to do (`failure_reason`). The error of the system
  or the server is not in the tooltip either; `toolcrab_fetch` logs it. A failed deletion of a text
  model follows the same rule (`delete_failed`); the Text module logs it.

## Options considered

- **Change `dispatch` to return the refusal.** It has many callers, and it still could not carry an
  answer that comes later.
- **Call the service's handle from the forms.** That is a second copy of the handling of a command's
  arguments.
- **Put the refusal in the snapshot**, as the phrase recorder does
  ([0077](0077-dictation-errors-and-phrase-probe.md)). With two open forms neither could tell whose
  refusal it is.
- **The English `reason` inside a translated frame.** It needs no sentence per kind, but the part that
  says what went wrong is then the part the person cannot read.
- **One text for both readers.** Either the person reads ids and command names, or the agent has
  nothing to go on with.

- **Leave the fields open and clear them only if they still hold what was sent.** Each form needs its
  own comparison, the user does not see that a change is under way, and a second click is still
  dropped.
- **Disable the remove buttons until the list has followed.** The list follows within the time of a
  double click, so the second click still finds the next entry.
- **One place for every refusal of a view.** A refused remove then shows under the Save of a form
  that has nothing to do with it, and the next remove hides why the form was refused.

- **Let another form open, and show the refusal of the closed one elsewhere.** The reason is seen,
  but what was typed is lost. Opening the first form again would push away the one in use.

- **Keep the panel open until a discarded recording is deleted.** It would stand in the way of the
  next recording.

## Consequences

- A new form uses `send_and_wait`, closes in the `Ok` case only, and draws its fields and buttons by
  `Change::under_way`, and so the buttons that open another form in its place.
- A new kind of error needs a sentence in every language and, when it is about an id, an English
  `reason` that names it.
- An answer taken by `wait` is not there for `dictation.status --call`.
- A button that uses `dispatch` learns only of a refusal before the service. Several buttons outside
  the forms do so today.
- The audio of the phrase recorder (`probe.wav`) that cannot be deleted is only logged. The owner
  accepted this limit on 2026-12-29.
- Two fast clicks on remove buttons that are meant for two entries remove one. The owner accepted this
  limit on 2026-12-29.

## Code

- `crates/toolcrab_dictation/src/ui/sending.rs`: `send_and_wait`, `send_detached`, `catch_up`,
  `send`, `Change`.
- `crates/toolcrab_dictation/src/ui/voice_phrases.rs`: `Form::show`, `Form::send_aside`,
  `Form::under_way`.
- `crates/toolcrab_dictation/src/ui/text_actions.rs`: `Form::show`.
- `crates/toolcrab_dictation/src/ui/replacements.rs`: `Form::remove`.
- `crates/toolcrab_dictation/src/ui/section.rs`: `DictationSection::take_offer`,
  `DictationSection::set_tagging`, `DictationSection::send_managed`,
  `DictationSection::delete_row`, `DictationSection::send_for_row`.
- `crates/toolcrab_dictation/src/ui/contract.rs`: `ModelDelete::send`.
- `crates/toolcrab_dictation/src/calls.rs`: `Calls::submit`, `Calls::wait`, `Reply`, `Refused`.
- `crates/toolcrab_dictation/src/commands.rs`: `refusal_text`, `reason`, `action_refusal`,
  `voice_command_refusal`, `mic_text`, `speaker_text`.
- `crates/toolcrab_dictation_service/src/fault.rs`: `Fault`, `Cause`.
- `crates/toolcrab_dictation_service/src/lib.rs`: `Controller::discard`, `Controller::remove`.
- `crates/toolcrab_ui/src/host.rs`: `Host::ask`, `ask`.
- `crates/toolcrab_ui/src/clicks.rs`: `first_click`, `each_click`.
- `crates/toolcrab_ui/src/action_row.rs`: `failure_text`.
- `crates/toolcrab_ui/src/model_block.rs`: `model_view`, `failure_reason`, `delete_failed`.
- `crates/toolcrab_engine_kit/src/rewrite.rs`: `RewriteError`.
