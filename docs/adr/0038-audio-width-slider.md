# 0038. The graph decides what an event of its width slider means

- Status: Accepted
- Date: 2026-12-28

## Context

The width of an equalizer point is set with the slider of gpui-component. The graph must know when
the slider is held, but the library's events do not tell it alone:

- A finger sends no press of its own.
- The library's own drag goes on after the graph ended one early.
- The library reads the value from the slider's box, which is as wide as the graph.
- The slider has an accessibility node of its own.

## Decision

- The mouse's press and release are heard by the graph itself. The slider's `Release` event is
  there for the lift of a finger.
- The first `Change` that comes from touch starts the hold.
- A `Change` with nothing held while a drag is still active is ignored: it belongs to a drag that
  `release` ended.
- A `Change` with nothing held and no drag is a step of assistive technology. It moves the width by
  one step, as an arrow key does, and does not take the value it carries.
- When the graph moves sideways or changes its width, a held width is released. The same mouse
  position would mean another width there.
- Our own box around the slider is the node with the role, name, value and actions. The library's
  node is hidden.

## Consequences

- The order of the checks in `on_width` matters: touch, held, active drag, assistive technology.
- An update of gpui-component needs a test with mouse, touch and a screen reader.

## Code

- `toolcrab_audio/src/ui/graph_view.rs`: `GraphView::on_width`, `hold_width`, `drag_to`,
  `release`, `width_slider`.
