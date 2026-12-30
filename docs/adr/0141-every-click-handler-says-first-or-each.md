# 0141. Every click handler says whether it takes the first click or each one

- Status: Accepted
- Date: 2026-12-29

Decided by the owner on 2026-12-29.

## Context

[0040](0040-launcher-double-click.md) gives the reason for the first-click rule: a click often changes what is
under the pointer, and the second click of a double click then lands on something the user did not aim at. It
named the controls one by one, and a new control had to remember the rule.

Three sweeps by hand did not hold. A fourth one, in the launcher and the dictation alone, found about 30 more
places without a guard. A plain `.on_click(…)` looks right in a review and compiles.

## Decision

- **Every click handler is attached through `toolcrab_ui::clicks`,** with a name that says what it does:
  - `on_first_click`: the first click of a row of clicks only. This is the default. It includes the controls
    that switch between two states: Dictate and Stop, Pause and Resume, Play and Stop, a row that opens and
    closes. A double click on one counts once;
  - `on_each_click`: every click of a row that began on this control, for steppers, "+1" and "next";
  - `on_each_press`: the mouse button going down, for what is no button, such as a track that seeks.
- **A switch and a check box have `on_first_click` only.** Their handler is not told the click number, so the
  later presses are kept from them.
- **A text with clickable ranges is attached with `text_on_first_click`.** Its handler is not told the click
  number either, and its call also takes the ranges, so it is a function of its own.
- **A popover gets its button with `trigger_on_first_click`, a menu its with `menu_on_first_click`,
  a split button its menu with `split_menu_on_first_click`.**
  gpui-component opens and closes both on each press, so a double click opened and closed them at once. The
  later presses on the button are kept from the library.
- **Space and Enter always count.** GPUI reports a key press as a click with the count 1.
- **Clippy refuses the raw methods.** `clippy.toml` lists `on_click` of GPUI and of every gpui-component
  control, `on_change` of the switch, check box and radio, the raw button of a popover and of a menu, and the
  mouse button handlers of GPUI under `disallowed-methods`. Only `clicks.rs` may call them. The Clippy step of CI turns the lint into an error, on
  all three systems, so CI needs no step of its own.
- **A test keeps the list alive.** After an update of gpui-component a path in the list may name nothing any
  more. A test in `clicks.rs` calls each raw method that the app uses under `#[expect]`: when Clippy no longer
  refuses it, Clippy fails there.
- **A control of a new kind** gets its line in `clippy.toml`, its `OnFirstClick` in `clicks.rs` and its line in
  that test.
- **No `#[allow]` or `#[expect]` of this lint at a handler.** What does not fit the three names is added to
  `clicks.rs`.
- **A crate that is not swept yet says so at its root** with
  `#![expect(clippy::disallowed_methods, reason = "click handlers not swept yet, see ADR 0141")]`. When its last
  raw handler is gone, the expectation is unfulfilled and Clippy fails until the lines are removed. From then
  on the crate is checked and cannot slide back.

## Options considered

Both were tried on `toolcrab_ui`.

- **Clippy's `disallowed-methods`** (chosen). It found all 23 raw handlers there, 294 in the workspace, with no
  false hit. It works on types: it tells a gpui-component `on_click` from a field or an own method of the same
  name, and formatting cannot hide a call.
- **A script with a count per file,** like the comment ratchet. Its text search finds the same places today, but
  it cannot see types, so each own builder with an `on_click` would need an exception by hand. It also needs a
  baseline file and tests of its own. Its strong point is that the count of an unswept crate cannot go up;
  that matters only until the sweeps are done.
- **Keep `.on_click(first_click(…))` and lint the argument.** Clippy cannot look at an argument, so the lint
  would refuse the right form too.

## Consequences

- Two fast clicks on a toggle, meant as "start, no, stop", count as one.
- Until a crate is swept, a new raw handler in it is not reported. The sweep of the crate finds it.
- The check does not see handlers that hold no click: `capture_any_mouse_down`, `on_mouse_down_out` and
  `Window::on_mouse_event`. No button of the app is built on them.
- A later click of a row on a line of an open menu runs nothing, but gpui-component still closes the menu.

## Code

- `clippy.toml`: the list.
- `crates/toolcrab_ui/src/clicks.rs`: `OnFirstClick`, `OnEachClick`, `OnEachPress`,
  `text_on_first_click`, `FirstPressTrigger`, `TriggerOnFirstClick`, `MenuOnFirstClick` (with
  `told_menu_on_first_click`, for a caller that must know when its menu opens and closes),
  `SplitMenuOnFirstClick`.
- `crates/toolcrab_ui/src/settings_page.rs`: `dropdown_field`.
