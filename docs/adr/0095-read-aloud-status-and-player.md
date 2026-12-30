# 0095. The read-aloud player follows status and place separately

- Status: Accepted
- Date: 2026-12-28

## Context

The read-aloud service tells its user interface about a reading through hooks. The status (does a
reading run) and the place (which text, which unit) arrive as separate updates, in no fixed order.
Several holders can stop the service. The player bar is a window that GPUI hides and shows, and the
global Escape key reaches it through a queue. [ARCHITECTURE.md, section
8](../../ARCHITECTURE.md#8-dictation-speech-and-text-models) describes what the player does.

## Decision

Status:

- When the start of the service fails, the feature clears the published status itself: the service
  may have published its start before the error.
- The feature's stop does not clear the status. The status goes with `Hooks::stopped`, whichever
  holder stops the service.
- A reading's end plays its cue or notice while `VoiceModel::end_job` holds the `inner` lock, so
  whoever sees the end also finds the user told.

Order of updates:

- The place can be gone while the status still says that a reading runs. A bar that stays up under
  the pointer must survive that order.
- The status can tell of a new reading before the place of the old one is gone. The player must not
  show the earlier text for the new reading.

Window:

- The Escape handler closes the player only while the key is still held for it. A press queued
  before the window hid is dropped.
- A hidden window sends no pointer-leave event, and its speed menu goes with it unclosed. `settle`
  therefore resets `hovered` and `menu_open` when the player is not visible.
- The scroll to the spoken unit is computed in a canvas placed after the paragraphs, because a
  line's position is known only once they are laid out. The new offset shows on the next frame.

## Consequences

- Code that reads both status and place must accept every order of the two.
- A new flag that follows pointer or menu events needs the same reset in `settle`.
- The cue and the notice must stay quick, as they run under the service's state lock.
- The scroll to a unit is one frame late.

## Code

- `crates/toolcrab_read_aloud/src/lib.rs`: `ReadAloudFeature::start`, `ReadAloudFeature::stop`.
- `crates/toolcrab_read_aloud/src/ui/player.rs`: `install_escape`, `settle`,
  `PlayerView::text_area`.
- `crates/toolcrab_read_aloud/src/ui/player/tests.rs`: `end_under_the_pointer`,
  `a_reading_that_replaces_another_and_stops_before_its_text_shows_no_earlier_text`.
- `crates/toolcrab_read_aloud_service/src/read.rs`: `VoiceModel::end_job`.
