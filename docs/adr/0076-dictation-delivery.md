# 0076. Delivering a dictation by paste, by send and without a panel

- Status: Accepted
- Date: 2026-12-28

## Context

A finished dictation is pasted into the app that was in front, and can be sent with Enter after the
paste keys. The system reports later, over a channel, whether the keys went out. Not every session
can send keys (`Capability::SyntheticPaste`) or show the panel. A paste replaces the clipboard, and
a timer puts the earlier content back.

## Decision

Target and options:

- Toolcrab is never a paste target. macOS names it as the front app and Windows does not, so the
  controller filters it out itself.
- "Paste and send" is offered only where the paste keys are, because sending is an Enter after
  them.

Answer of the paste keys:

- `delivery_due` reads the answer channel before it decides that the answer is missing. The answer
  may have come before its wake-up was handled.
- The wait for the keys is measured on the monotonic clock. When the wall clock jumped (a suspend,
  a clock step), the wait goes on: the system's own limit has not run out, so the keys may still go
  out.
- A failed Enter after a good paste counts as delivered and gives its own notice. A second paste
  must not be offered.

Reason of a plain copy:

- When a wanted paste became a plain copy, the notice says why (`deliver::not_pasted`). A dictation
  without a start app never blames the missing access: with the access it would not paste either.
- With no start app and Toolcrab in front, the notice gives no reason: there is nothing to paste into.
  `Dictation::app` is `None` both for Toolcrab and for an unknown app, so someone who dictates in an
  unknown app and then opens Toolcrab gets no reason too. No reason is better than a false one.
  The owner accepted this limit on 2026-12-29.

Send countdown:

- During the countdown of a paste-and-send, the hotkey skips the wait, whatever the review hotkey
  setting says.
- A send preview that was hidden even once never sends by itself. Its test keeps the real order:
  the service enters `Sending` first, the panel's "hidden" comes after.
- A text action, an undo or an edit of the previewed dictation from outside the panel (its row in the
  window, the CLI, an agent) holds the send, as the panel's own controls do: a text that nobody saw in
  the review is never sent by itself.

Automatic actions without a panel:

- A chain that ends where no review could show it delivers as a stop without actions does, also
  after a failure. The failure stays in `action_failure`.
- A cancelled chain delivers nothing. Its text stays in the list.

Shutdown:

- The clipboard is put back at once, as no timer runs after it: early rather than never.

## Consequences

- An app that reads the clipboard late can miss the text when Toolcrab quits right after a paste.
- Code that measures the wait for the keys must not use the wall clock.

## Code

- `crates/toolcrab_dictation_service/src/lib.rs`: `Controller::start`, `Controller::shutdown`,
  `DictationHandle::edit`.
- `crates/toolcrab_dictation_service/src/deliver.rs`: `not_pasted`.
- `crates/toolcrab_dictation_service/src/review.rs`: `Controller::delivery_due`,
  `Controller::keys_answered`.
- `crates/toolcrab_dictation_service/src/running.rs`: `Controller::auto_ended`,
  `Controller::rewritten`, `Controller::action_run`, `Controller::undo`.
- `crates/toolcrab_dictation_service/src/testing/tests/auto_actions.rs`:
  `a_send_preview_hidden_even_once_never_sends_by_itself`,
  `an_action_from_outside_the_panel_holds_the_send_preview`.
- `crates/toolcrab_dictation/src/ui/contract.rs`: `page_groups`.
- `crates/toolcrab_dictation/src/ui/panel.rs`: `press`.
