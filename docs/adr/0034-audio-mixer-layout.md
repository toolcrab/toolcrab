# 0034. Columns, sizes and words of the mixer

- Status: Accepted
- Date: 2026-12-28

## Context

The mixer has rows for the devices above the rows of the apps, or strips. Not every row has every
button. The general rule for fixed and optional controls is in
[ARCHITECTURE.md, section 6](../../ARCHITECTURE.md#6-ui-surfaces) ("Row controls").

## Decision

- In the wide layout a device row has a dB cell and a button area as wide as those of the app
  rows. So the percents and the sliders end in the same columns. Its equalizer button stands under
  theirs, after two blanks for the reset and balance places.
- In the narrow layout the microphone row keeps a blank for the equalizer button it does not have,
  so both sliders end in one column.
- When this OS offers the equalizer or the playback buttons, every app row keeps the slot for
  them, also a row without the button.
- One value says which slots there are: `RowSlots`, made from the capabilities of the service. It
  decides both the drawn slots and every width that depends on them (`wide_row_min_width`, the
  button area of the device rows). A constant for the widest case is wrong on a system with fewer
  slots: each missing slot would make the rows turn wide 26 points too late.
- The narrow layout has no least width. When its button line gets too short, the buttons keep their
  size and the spectrum meter gives way: it loses its lowest bands (`level_meter`).
- The track of an equalizer slider is at least 96 points high (`EQ_TRACK_HEIGHT`). A shorter one
  is hard to drag with low vision. An assertion at compile time holds this.
- The quick mutes say "Muted" and "Not muted", never "On": under "Mute the microphone" that could
  be read as the state of the microphone.
- The mixer's icon is a set of sliders and not a speaker, as the speaker is the output mute in the
  quick strip above the tabs.
- In the strips the microphone's Listen button is lit like the select button of a selected strip,
  not with the highlight of the rows.

## Consequences

- A new optional button in the app rows is a new field of `RowSlots`; the widths then follow. The
  blanks in the device rows must be changed by hand.
- A lower equalizer needs another way to save space than a shorter track.

## Code

- `toolcrab_audio/src/ui/master.rs`: `MixerSection::master_row`.
- `toolcrab_audio/src/ui/mod.rs`: `section`, `MixerSection::render_row`, `level_meter`.
- `toolcrab_audio/src/ui/logic.rs`: `EQ_TRACK_HEIGHT`, `RowSlots`, `wide_row_min_width`,
  `row_layout`.
- `toolcrab_audio/src/lib.rs`: `AudioHandle::row_slots`.
- `toolcrab_audio/src/ui/contract.rs`: `mute_actions`.
- `toolcrab_audio/src/ui/strips.rs`: `MixerSection::device_strip`.
