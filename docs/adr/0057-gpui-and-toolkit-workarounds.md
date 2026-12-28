# 0057. Workarounds for GPUI and gpui-component

- Status: Accepted
- Date: 2026-12-28

## Context

Some of our UI code has an odd shape because of how GPUI or gpui-component behaves. Written the
obvious way it compiles and then fails in use. This ADR lists those behaviours, so an update of
either library can be checked against them.

## Decision

**Hover and tooltips**

- GPUI sends no hover end for an element that went away. `ClipboardSection::refresh` clears the
  hovered row itself, or the row would come back shown as hovered.
- GPUI may not tell the pill's window that the pointer left it. The pill hides its tooltip when its
  countdown starts to run, which means that the pointer has left.
- The tooltip of a gpui-component `Button` takes the button's only hover slot. The Clear button
  listens for hover on the grid around it, which has the same bounds.
- A tooltip over a clipboard card took the card's hover. The card draws what a click does as a line
  of its own instead.
- A row's tooltip sits on its info and its hint, not on the row. GPUI's row tooltip would show
  beside a button's own, which gpui-component draws in a separate overlay.

**Mouse and wheel**

- A child's wheel listener runs before that of its scrolling parent. The cards' strip handles the
  wheel on a child for this reason.
- The slider's thumb keeps a press from the handlers that run after its own. The box of the opacity
  slider therefore takes the focus in the capture phase.

**Layout**

- The settings sidebar drops any padding it is given. The room for the back row laid over it is a
  bottom border.
- A `Button` centres its content. A row of the pill's quick menu fills the button's width, so that
  it starts at the left.
- The pill is laid out a point wider than its text was measured. A fraction short would cut the
  title.
- The scroll bar is drawn in a frame around the scrolling div. Inside it, the bar would scroll with
  the rows and count as content, and a short padded list would scroll by its padding.

**Texts and icons**

- `set_value` of the input emits no change event. Clearing the clipboard search from code also
  resets the section's query.
- `i18n::init` calls `gpui_component::_rust_i18n_extend`, which is what
  `rust_i18n::extend!(gpui_component)` expands to. The macro needs the backend at the crate root,
  and ours is in the `i18n` module.
- `LucideExtras` embeds only the Lucide icons we use that are outside gpui-component's default
  bundle.

## Consequences

- After an update of GPUI or gpui-component, go through this list: a rule may no longer be needed.
- `_rust_i18n_extend` is not a public interface, so an update of `rust-i18n` may break the build.
- A new Lucide icon outside the default bundle must be added to `LucideExtras`.

## Code

- `toolcrab_clipboard/src/ui/mod.rs`: `ClipboardSection::refresh`, `dismiss`, `render_row`,
  `ClearButton::render`.
- `toolcrab_clipboard/src/ui/cards.rs`: `ClipboardCards::render`, `render_card`.
- `toolcrab/src/pill/view.rs`: `layout`, `PillView::quick_menu`, `WindowSink::countdown`.
- `toolcrab/src/main_window.rs`: `MainWindow::render_settings`.
- `toolcrab/src/settings_window/backdrop_rows.rs`: `opacity_track`.
- `toolcrab_ui/src/scroll.rs`: `ChainedScroll::request_layout`.
- `toolcrab_ui/src/i18n.rs`: `init`; `toolcrab_ui/src/lib.rs`: `LucideExtras`.
