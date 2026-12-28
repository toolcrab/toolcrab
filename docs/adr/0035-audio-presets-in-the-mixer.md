# 0035. The mixer expects presets and curves to change under it

- Status: Accepted
- Date: 2026-12-28

## Context

Agents can delete and change the user's equalizer presets while the mixer is open. The state the
mixer gets from the service can also be older than what the user just did.

## Decision

- At each sync the mixer closes the open line of the edit list when its preset is gone.
- The question whether to replace a preset holds only for the preset it named, by id. At the
  confirmation the list is read again, and nothing is replaced unless the typed name still belongs
  to that id.
- Only a click of its own, on the question as the user saw it, answers the question. The second
  half of a double click does not, nor does a press made before the question was drawn.
- The chip of the chosen preset is found by its id, not by its curve. A preset replaced just now
  may play its earlier curve for a moment.
- While the graph is open, a reset goes through the graph (`GraphView::clear`). The graph reports
  it as any other change, so an older state cannot undo it.

## Consequences

- A preset is never replaced by a question about another one.
- Code that keeps a preset over a frame must keep its id and look it up again.
- A new action that changes the curve must go through the open graph too.

## Code

- `toolcrab_audio/src/ui/eq_presets.rs`: `sync_eq_presets`, `press_confirm`, `confirm_name`.
- `toolcrab_audio/src/ui/logic.rs`: `EqShown::chips`.
- `toolcrab_audio/src/ui/eq_row.rs`: `MixerSection::reset_equalizer`.
