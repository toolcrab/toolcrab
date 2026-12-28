# 0060. How the island reads presses, releases and drags

- Status: Accepted
- Date: 2026-12-28

## Context

The island opens on hover and lets clicks through outside its shape. Its state machine needs to know
where the pointer is, but the systems report it differently: some send no move before a press, some
have no global pointer watch, some are polled, and a release can be missed.

## Decision

- **A press brings its place.** `Down` becomes a pointer event and then a press, because the press
  may come without a move before it, such as a click right after an opening by the keyboard.
- **A polled press counts where the pointer rested**, which is where the overlay took the click or
  let it through. The move to where the pointer is now follows.
- **A release outside also tells that the pointer is outside.** The drag counted as inside, and
  without a global watch no move may follow the release.
- **A drag dropped on the island does not open it.** The pointer must leave first.
- **The hotkey ends the hold** of a button pressed elsewhere. The hold may be stale, from a release
  no watch saw, and an island the user asked for takes clicks either way.
- **Without a global watch, each `render` updates the click-through zone after the resize.** The
  zone follows the size targets that the resize may have moved.

## Consequences

- One platform event can be several events of the machine, and their order matters.
- A new platform watch has to say where the pointer was at the press, not only where it is now.

## Code

- `toolcrab_island/src/ui/mod.rs`: `machine_events`, `IslandView::pointer`,
  `IslandView::render`.
- `toolcrab_island/src/service/machine.rs`: `Machine::step`.
