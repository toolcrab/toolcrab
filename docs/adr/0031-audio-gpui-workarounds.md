# 0031. Workarounds for gpui and gpui-component in the mixer

- Status: Accepted
- Date: 2026-12-28

## Context

Some elements of gpui and gpui-component behave in ways that a reader of the mixer's code does not
expect, and the code around them looks odd without the reason.

## Decision

- "Save preset" is a plain disabled button while there is nothing to save, with no popover around
  it. A popover opens for a disabled trigger too.
- The buttons for the kind of a point and the equalizer chips all set `border_1`. Only outline
  buttons draw a border, so without it the label moves when a button is selected.
- The device picker fills a block parent, and the device's name is a truncated child and not the
  button's `label`. The container of the menu's trigger sizes to the whole name and cannot be told
  to shrink; a child also keeps the name left-aligned.
- Both scroll areas of the strips layout set `restrict_scroll_to_axis`. Without it gpui's scroller
  for one axis takes the wheel of the other: a sideways turn would scroll the page, and a vertical
  turn would move the strips sideways instead of scrolling the page.

## Consequences

- Each of these lines looks removable and is not.
- A new scroll area for one axis, a new popover on a button that can be disabled, and a new row of
  buttons that switch their style need the same care.
- An update of gpui or gpui-component may make some of them unnecessary.

## Code

- `toolcrab_audio/src/ui/eq_presets.rs`: `MixerSection::render_save_cell`.
- `toolcrab_audio/src/ui/graph_view.rs`: `GraphView::kind_buttons`.
- `toolcrab_audio/src/ui/master.rs`: `device_picker`.
- `toolcrab_audio/src/ui/mod.rs`: `eq_chip`, `MixerSection::render`.
- `toolcrab_audio/src/ui/strips.rs`: `MixerSection::render_strips`.
