# 0074. Theme and translucent windows

- Status: Accepted
- Date: 2026-12-28

## Context

The user picks a light, dark or `System` theme and what is behind the windows (`window_background`).
gpui-component has one theme for the whole app, and its `Root` fills a window with the theme's
background. A translucent colour painted twice over the same place looks denser than once. GPUI
tells of a change of the system's appearance only through a window that observes it.

## Decision

**Theme**

- `theme::apply` also sets the app-wide window appearance. It colours the native title bar, so the
  bar matches the theme.
- Each window follows the system by itself. The island does too: it lives while its feature runs,
  often without any other window, and so keeps a `System` theme in step.
- `follow_system` applies the present appearance when a window opens, as the system may have
  switched while no window was open to observe it.
- The native glass follows the app's theme, not the system's appearance.

**One coat per place**

- In the main window `page_coats` paints the sidebar and its divider. The sidebar's own background
  stays transparent, as a second coat would be denser.
- `Root` of a panel window and of the island is transparent. The theme's background would fill the
  clear corners of a panel, and all of the island's window outside its shape.

**Glass and blur**

- With Glass, every place but the island gets a transparent window with glass panes. The island's
  outline moves and is no rectangle, so it gets a blur with a mask that follows it.
- The material of the main window has square corners: it is square under the title bar, and the
  window itself cuts its lower corners.

**The island and the quick strip**

- The island cannot force a dark look, because of the one app-wide theme. Its content sits on a card
  in the app's colours to stay readable.
- With a translucent look that card has no border. The border starts at the card's corner, so beside
  the band above, which shows what is behind it, the line would break off.
- Where the closed island is a thin strip (`Screen::strip`), the shape of a notice is painted only
  once it has grown by more than `SETTLE_DISTANCE`. A shape barely out has the size of the strip and
  would paint black over it.
- The groups of the quick strip are filled with `muted` at half strength, because the ghost buttons
  in them hover in the same colour. The widgets of a widget panel have the same fill, so both read
  as one family.

## Consequences

- A new kind of window must call `follow_system` and make its `Root` transparent when its corners or
  edges are clear.
- A background added inside a translucent window shows as a darker patch.
- If the theme's hover colour or `muted` changes, check the hover in the quick strip.

## Code

- `toolcrab/src/theme.rs`: `apply`, `follow_system`.
- `toolcrab/src/island.rs`: `sync`.
- `toolcrab/src/main_window.rs`: `header_room`, `page_coats`.
- `toolcrab_ui/src/glass.rs`: `decide`, `material`; `toolcrab_ui/src/glass/mask.rs`: `follower`.
- `toolcrab_ui/src/panel.rs`: `open_window`.
- `toolcrab_ui/src/lib.rs`: `group_fill`, `quick_strip`.
- `toolcrab/src/widgets.rs`: `PanelView::item`.
- `toolcrab_island/src/ui/mod.rs`: `Island::open`, `IslandView::render`.
- `toolcrab_island/src/service/geometry.rs`: `paint`.
