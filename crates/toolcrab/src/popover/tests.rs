use super::layout::{origin, press_closes};
use super::*;
use toolcrab_clipboard::ui::section_height;
use toolcrab_ui::QuickShape;

fn icon_at(x: f64) -> ScreenRect {
    ScreenRect {
        x,
        y: 0.0,
        width: 30.0,
        height: 24.0,
    }
}

#[test]
fn centred_under_an_icon_in_the_middle() {
    assert_eq!(
        origin(icon_at(1000.0), 0.0, 1728.0),
        (1015.0 - WIDTH / 2.0, 24.0)
    );
}

#[test]
fn icon_at_far_left_pins_to_left_edge() {
    assert_eq!(origin(icon_at(0.0), 0.0, 1728.0), (0.0, 24.0));
}

#[test]
fn icon_at_far_right_pins_to_right_edge() {
    assert_eq!(origin(icon_at(1698.0), 0.0, 1728.0), (1728.0 - WIDTH, 24.0));
}

#[test]
fn exactly_fitting_on_either_side_is_not_moved() {
    // Centre at WIDTH / 2: the popover touches the left edge exactly.
    let left = icon_at(f64::from(WIDTH / 2.0) - 15.0);
    assert_eq!(origin(left, 0.0, 1728.0).0, 0.0);
    // Centre at screen - WIDTH / 2: touches the right edge exactly.
    let right = icon_at(1728.0 - f64::from(WIDTH / 2.0) - 15.0);
    assert_eq!(origin(right, 0.0, 1728.0).0, 1728.0 - WIDTH);
}

#[test]
fn screen_narrower_than_popover_pins_to_left_edge() {
    assert_eq!(origin(icon_at(100.0), 0.0, WIDTH - 1.0).0, 0.0);
    assert_eq!(origin(icon_at(100.0), 0.0, WIDTH).0, 0.0);
}

#[test]
fn popover_starts_right_below_the_icon() {
    let icon = ScreenRect {
        x: 500.0,
        y: 5.0,
        width: 30.0,
        height: 22.0,
    };
    assert_eq!(origin(icon, 0.0, 1728.0).1, 27.0);
}

#[test]
fn unknown_screen_width_only_clamps_left() {
    assert_eq!(
        origin(icon_at(1e6), 0.0, f32::MAX).0,
        1e6 + 15.0 - WIDTH / 2.0
    );
}

fn display(x: f64, y: f64, width: f64, height: f64) -> toolcrab_platform::Display {
    let frame = ScreenRect {
        x,
        y,
        width,
        height,
    };
    toolcrab_platform::Display {
        id: toolcrab_platform::DisplayId(x.to_bits() ^ y.to_bits()),
        frame,
        visible: ScreenRect {
            y: y + 24.0,
            height: height - 24.0,
            ..frame
        },
        scale: 2.0,
    }
}

/// A 1728 × 1117 primary display, a 2560 × 1440 one to its right, one to its left and one
/// above it.
fn desk() -> Vec<toolcrab_platform::Display> {
    vec![
        display(0.0, 0.0, 1728.0, 1117.0),
        display(1728.0, 0.0, 2560.0, 1440.0),
        display(-1920.0, 0.0, 1920.0, 1080.0),
        display(0.0, -1080.0, 1920.0, 1080.0),
    ]
}

fn icon_on(x: f64, y: f64) -> ScreenRect {
    ScreenRect {
        x,
        y,
        width: 30.0,
        height: 24.0,
    }
}

#[test]
fn a_stopped_feature_drops_its_tab_and_a_started_one_adds_it() {
    let built = ["clipboard", "audio", "timer"];
    assert_eq!(
        section_changes(&built, &["clipboard", "timer"]),
        (vec!["audio"], vec![]),
        "the middle tab stops"
    );
    assert_eq!(
        section_changes(&built, &["audio", "timer"]),
        (vec!["clipboard"], vec![]),
        "the first tab stops"
    );
    assert_eq!(
        section_changes(&built, &[]),
        (built.to_vec(), vec![]),
        "every feature stops"
    );
    assert_eq!(
        section_changes(&built, &["clipboard", "audio", "color", "timer"]),
        (vec![], vec!["color"]),
        "one starts"
    );
    assert_eq!(
        section_changes(&built, &["color", "audio"]),
        (vec!["clipboard", "timer"], vec!["color"]),
        "stops and starts at once"
    );
    assert_eq!(
        section_changes(&[], &["timer"]),
        (vec![], vec!["timer"]),
        "the first tab of an empty popover"
    );
}

#[test]
fn reordered_or_unchanged_tabs_are_no_change() {
    let built = ["clipboard", "audio", "timer"];
    let none = (vec![], vec![]);
    assert_eq!(section_changes(&built, &built), none);
    assert_eq!(
        section_changes(&built, &["timer", "clipboard", "audio"]),
        none
    );
    assert_eq!(section_changes(&[], &[]), none);
}

#[test]
fn the_display_is_the_one_under_the_icon() {
    let desk = desk();
    let pick = |icon| toolcrab_platform::display_under(icon, &desk).copied();
    assert_eq!(pick(icon_on(1000.0, 0.0)), Some(desk[0]), "primary");
    assert_eq!(pick(icon_on(3000.0, 0.0)), Some(desk[1]), "right");
    assert_eq!(pick(icon_on(-200.0, 0.0)), Some(desk[2]), "left");
    assert_eq!(pick(icon_on(500.0, -1080.0)), Some(desk[3]), "above");
    assert_eq!(
        pick(icon_on(4000.0, 1200.0)),
        Some(desk[1]),
        "below the primary's bottom, still on the taller right display"
    );
}

#[test]
fn an_icon_centred_on_a_shared_edge_belongs_to_the_display_after_it() {
    let desk = desk();
    // Centre exactly at x 1728: the right display's left edge.
    let icon = icon_on(1713.0, 0.0);
    assert_eq!(
        toolcrab_platform::display_under(icon, &desk).copied(),
        Some(desk[1])
    );
    // One point to the left: still the primary.
    let icon = icon_on(1712.0, 0.0);
    assert_eq!(
        toolcrab_platform::display_under(icon, &desk).copied(),
        Some(desk[0])
    );
    // Centre at y 0 between the display above and the primary: the primary.
    let icon = icon_on(500.0, -12.0);
    assert_eq!(
        toolcrab_platform::display_under(icon, &desk).copied(),
        Some(desk[0])
    );
}

#[test]
fn an_icon_off_every_display_falls_back_to_the_primary() {
    let desk = desk();
    assert_eq!(
        toolcrab_platform::display_under(icon_on(9000.0, 0.0), &desk).copied(),
        Some(desk[0])
    );
    assert_eq!(
        toolcrab_platform::display_under(icon_on(100.0, 5000.0), &desk).copied(),
        Some(desk[0])
    );
    assert_eq!(
        toolcrab_platform::display_under(icon_on(100.0, 0.0), &[]),
        None
    );
}

#[test]
fn on_a_second_display_the_popover_stays_on_it_under_the_icon() {
    let right = desk()[1];
    let (left, width) = (right.frame.x as f32, right.frame.width as f32);
    assert_eq!(
        origin(icon_on(3000.0, 0.0), left, width).0,
        3015.0 - WIDTH / 2.0,
        "middle"
    );
    assert_eq!(
        origin(icon_on(1730.0, 0.0), left, width).0,
        1728.0,
        "pinned to its left edge, not onto the primary"
    );
    assert_eq!(
        origin(icon_on(4280.0, 0.0), left, width).0,
        4288.0 - WIDTH,
        "pinned to its right edge"
    );
    let other = desk()[2];
    assert_eq!(
        origin(
            icon_on(-30.0, 0.0),
            other.frame.x as f32,
            other.frame.width as f32
        )
        .0,
        -WIDTH,
        "a display left of the primary has negative x"
    );
}

#[test]
fn the_height_cap_is_half_of_the_display_under_the_icon() {
    let desk = desk();
    let tall = section_height(200);
    let on = |icon| {
        popover_height(
            tall,
            toolcrab_platform::display_under(icon, &desk)
                .unwrap()
                .visible
                .height as f32,
        )
    };
    assert_eq!(on(icon_on(1000.0, 0.0)), (1117.0 - 24.0) / 2.0, "primary");
    assert_eq!(
        on(icon_on(3000.0, 0.0)),
        (1440.0 - 24.0) / 2.0,
        "the taller one"
    );
}

/// An icon at x 1000 and the 400-point-tall popover opened under it.
fn press_frames() -> (ScreenRect, ScreenRect) {
    let icon = icon_at(1000.0);
    let (x, y) = origin(icon, 0.0, 1728.0);
    let popover = ScreenRect {
        x: f64::from(x),
        y: f64::from(y),
        width: f64::from(WIDTH),
        height: 400.0,
    };
    (popover, icon)
}

#[test]
fn a_press_in_the_menu_bar_beside_the_icon_closes_and_one_on_the_icon_does_not() {
    let (popover, icon) = press_frames();
    let closes = |x: f64, y: f64| press_closes(x, y, popover, Some(icon));
    assert!(
        !closes(1015.0, 12.0),
        "the icon's middle: its own click toggles"
    );
    assert!(!closes(1000.0, 0.0), "the icon's top left corner");
    assert!(!closes(1030.0, 24.0), "the icon's bottom right corner");
    assert!(
        closes(999.5, 12.0),
        "just left of the icon: another status item"
    );
    assert!(closes(1030.5, 12.0), "just right of the icon");
    assert!(closes(400.0, 5.0), "the empty menu bar or an app menu");
    assert!(closes(0.0, 0.0), "the Apple menu");
    assert!(
        closes(popover.x - 1.0, 12.0),
        "the menu bar above the popover's left edge"
    );
}

#[test]
fn a_press_inside_the_popover_up_to_its_edges_keeps_it_and_one_past_them_closes() {
    let (popover, icon) = press_frames();
    let closes = |x: f64, y: f64| press_closes(x, y, popover, Some(icon));
    let (left, top) = (popover.x, popover.y);
    let (right, bottom) = (left + popover.width, top + popover.height);
    let middle = left + popover.width / 2.0;
    assert!(
        !closes(middle, top + 200.0),
        "a row, a dropdown or a tooltip"
    );
    for (x, y) in [(left, top), (right, top), (left, bottom), (right, bottom)] {
        assert!(!closes(x, y), "corner {x}, {y}");
    }
    assert!(closes(left - 0.5, top + 10.0), "the desktop to the left");
    assert!(closes(right + 0.5, top + 10.0), "the desktop to the right");
    assert!(closes(middle, bottom + 0.5), "below");
    assert!(
        !closes(middle, top - 0.5),
        "the icon, right above the popover's middle"
    );
    assert!(
        closes(left + 1.0, top - 0.5),
        "the menu bar right above the popover"
    );
}

#[test]
fn a_press_closes_only_when_both_where_it_happened_and_where_the_pointer_was_are_outside() {
    use toolcrab_platform::PointerEvent;
    let (popover, icon) = press_frames();
    let closes = |event| event_closes(event, popover, Some(icon));
    let down = |at, from| PointerEvent::Down { at, from };
    let inside = (popover.x + 10.0, popover.y + 10.0);
    let edge = (popover.x, popover.y + popover.height);
    let on_icon = (icon.x + 5.0, icon.y + 5.0);
    let beside = (popover.x - 50.0, popover.y + 10.0);
    let below = (popover.x + 10.0, popover.y + popover.height + 0.5);
    assert!(
        !closes(down(inside, beside)),
        "a quick move in, then a click within one poll"
    );
    assert!(
        !closes(down(below, inside)),
        "a slider knob dragged out past the edge before the next poll"
    );
    assert!(
        !closes(down(beside, edge)),
        "dragged out from the very edge"
    );
    assert!(!closes(down(beside, on_icon)), "from the icon");
    assert!(!closes(down(inside, inside)), "both inside");
    assert!(
        closes(down(beside, below)),
        "both outside: a real outside click"
    );
    assert!(
        !closes(PointerEvent::down(inside.0, inside.1)),
        "macOS: inside"
    );
    assert!(
        !closes(PointerEvent::down(edge.0, edge.1)),
        "macOS: on the edge"
    );
    assert!(
        closes(PointerEvent::down(beside.0, beside.1)),
        "macOS: outside"
    );
    for other in [
        PointerEvent::Moved(beside.0, beside.1),
        PointerEvent::Up(beside.0, beside.1),
    ] {
        assert!(!closes(other), "{other:?}");
    }
}

#[test]
fn with_the_icon_hidden_only_the_popover_keeps_it_open_also_in_the_corner() {
    let desk = desk();
    let fallback = ScreenRect {
        x: 1727.0,
        y: 0.0,
        width: 0.0,
        height: 24.0,
    };
    let (x, y) = place(None, desk.first(), 200.0);
    let popover = ScreenRect {
        x: f64::from(x),
        y: f64::from(y),
        width: f64::from(WIDTH),
        height: 400.0,
    };
    let closes = |x: f64, y: f64| press_closes(x, y, popover, None);
    assert!(closes(fallback.x, 12.0), "the menu bar's right-most column");
    assert!(closes(fallback.x, 0.0), "its top");
    assert!(
        closes(fallback.x, fallback.y + fallback.height - 0.5),
        "just above the popover"
    );
    assert!(closes(1015.0, 12.0), "where an icon could be");
    assert!(!closes(popover.x + 1.0, popover.y + 1.0), "inside");
    assert!(
        !closes(popover.x + popover.width, popover.y + popover.height),
        "its far corner"
    );
}

const SCREEN: f32 = 1080.0;

fn chrome() -> f32 {
    2.0 * tokens::PANEL_PADDING + tokens::GAP + FOOTER_HEIGHT
}

#[test]
fn zero_or_one_row_gives_the_minimum_height() {
    assert_eq!(
        popover_height(section_height(0), SCREEN),
        tokens::MIN_PANEL_HEIGHT
    );
    assert_eq!(
        popover_height(section_height(1), SCREEN),
        tokens::MIN_PANEL_HEIGHT
    );
}

#[test]
fn height_grows_with_rows_above_the_minimum() {
    let ten = popover_height(section_height(10), SCREEN);
    assert_eq!(ten, chrome() + section_height(10));
    assert_eq!(
        popover_height(section_height(11), SCREEN) - ten,
        tokens::ROW_HEIGHT + tokens::ROW_GAP
    );
}

#[test]
fn height_stops_at_half_the_visible_screen_exactly_there() {
    let half = SCREEN * tokens::POPOVER_MAX_SCREEN_FRACTION;
    let exact = half - chrome();
    assert_eq!(popover_height(exact, SCREEN), half, "exactly at half");
    assert_eq!(
        popover_height(exact + 1.0, SCREEN),
        half,
        "one point over: the list scrolls"
    );
    assert_eq!(
        popover_height(exact - 1.0, SCREEN),
        half - 1.0,
        "one point under"
    );
    assert_eq!(
        popover_height(section_height(50), SCREEN),
        half,
        "many rows"
    );
}

#[test]
fn a_small_screen_keeps_the_minimum_and_a_tiny_one_wins_over_it() {
    // Half of 400 is below the minimum: the minimum is used.
    assert_eq!(
        popover_height(section_height(30), 400.0),
        tokens::MIN_PANEL_HEIGHT
    );
    // A screen smaller than the minimum plus the margin: the screen wins.
    assert_eq!(
        popover_height(section_height(0), 200.0),
        200.0 - tokens::SCREEN_MARGIN
    );
    assert_eq!(
        popover_height(section_height(0), 0.0),
        0.0,
        "no screen, no window"
    );
}

#[test]
fn no_section_uses_the_short_body_and_one_section_its_own_height() {
    assert_eq!(body_height(&[]), tokens::EMPTY_STATE_HEIGHT);
    assert_eq!(body_height(&[100.0]), 100.0, "no tab strip");
    assert_eq!(body_height(&[0.0]), 0.0);
}

#[test]
fn two_sections_share_the_tallest_height_plus_the_strip() {
    let strip = tokens::TAB_BUTTON + tokens::GAP;
    assert_eq!(body_height(&[100.0, 300.0]), 300.0 + strip);
    assert_eq!(
        body_height(&[300.0, 100.0]),
        300.0 + strip,
        "order does not matter"
    );
    assert_eq!(body_height(&[120.0, 120.0]), 120.0 + strip);
}

/// The mixer's height in the popover for `rows` rows, without the notice.
fn popover_mixer_height(rows: usize) -> f32 {
    use toolcrab_audio::ui::logic::{mixer_height, row_layout};
    mixer_height(rows, false, row_layout(CONTENT_WIDTH))
}

#[test]
fn the_popover_mixer_uses_two_line_rows() {
    use toolcrab_audio::ui::logic::{RowLayout, mixer_height, row_layout};
    assert_eq!(row_layout(CONTENT_WIDTH), RowLayout::Narrow);
    for rows in [0, 1, 8] {
        assert_eq!(
            popover_mixer_height(rows),
            mixer_height(rows, false, RowLayout::Narrow)
        );
    }
    assert!(popover_mixer_height(1) > mixer_height(1, false, RowLayout::Wide));
}

#[test]
fn switching_tabs_needs_no_resize() {
    // The height depends on all sections, not on which one is shown.
    let clipboard = section_height(2);
    let mixer = popover_mixer_height(12);
    // Tall enough that eight two-line rows stay under half of it.
    let screen = 1440.0;
    let both = [clipboard, mixer];
    let height = popover_height(body_height(&both), screen);
    assert_eq!(
        height,
        popover_height(body_height(&[clipboard, mixer]), screen)
    );
    assert_eq!(
        height,
        chrome() + tokens::TAB_BUTTON + tokens::GAP + mixer,
        "the mixer (capped at 8 rows) is the taller one"
    );
}

#[test]
fn the_common_height_still_stops_at_the_screen() {
    let tall_clipboard = section_height(60);
    let mixer = popover_mixer_height(3);
    assert_eq!(
        popover_height(body_height(&[tall_clipboard, mixer]), 900.0),
        450.0,
        "half of the visible screen"
    );
}

#[test]
fn each_section_is_capped_at_its_own_share_of_the_screen() {
    use super::layout::sections_popover_height;
    use toolcrab_audio::ui::logic::POPOVER_SCREEN_FRACTION as MIXER;
    let half = tokens::POPOVER_MAX_SCREEN_FRACTION;
    let strip = tokens::TAB_BUTTON + tokens::GAP;
    let tall = 2000.0;
    assert_eq!(
        sections_popover_height(&[(tall, half), (100.0, MIXER)], 0.0, 900.0),
        450.0,
        "the tall section with the common share stops at half; the mixer is short"
    );
    assert_eq!(
        sections_popover_height(&[(100.0, half), (tall, MIXER)], 0.0, 900.0),
        600.0,
        "a tall mixer takes two thirds"
    );
    assert_eq!(
        sections_popover_height(&[(tall, MIXER)], 0.0, 900.0),
        600.0,
        "alone, without a tab strip"
    );
    let middle = 400.0;
    assert_eq!(
        sections_popover_height(&[(100.0, half), (middle, MIXER)], 20.0, 900.0),
        chrome() + strip + middle + 20.0,
        "under its share the mixer gets what it wants, with the strip and the extra"
    );
    for (sections, extra) in [
        (vec![120.0, 300.0], 0.0),
        (vec![80.0], 30.0),
        (vec![], 10.0),
    ] {
        let shared: Vec<(f32, f32)> = sections.iter().map(|&height| (height, half)).collect();
        assert_eq!(
            sections_popover_height(&shared, extra, SCREEN),
            popover_height(body_height(&sections) + extra, SCREEN),
            "equal shares: as before for {sections:?}"
        );
    }
    assert_eq!(
        sections_popover_height(&[(tall, MIXER)], 0.0, 200.0),
        popover_height(tall, 200.0),
        "a tiny screen: the minimum and the margin win over the share"
    );
}

#[test]
fn the_quick_strip_adds_its_rows_to_the_height_and_nothing_without_items() {
    // Tall enough to be above the minimum, short enough to stay under half the screen.
    let body = section_height(8);
    let plain = popover_height(body, SCREEN);
    assert!(plain > tokens::MIN_PANEL_HEIGHT);
    assert_eq!(
        popover_height(body + quick_strip_height(&[], CONTENT_WIDTH), SCREEN),
        plain
    );
    let below = tokens::QUICK_DIVIDER_SPACE + tokens::DIVIDER + tokens::GAP;
    let one_row = quick_strip_height(&[QuickShape::TOGGLE; 3], CONTENT_WIDTH);
    assert_eq!(
        popover_height(body + one_row, SCREEN),
        plain + tokens::QUICK_ROW_HEIGHT + below
    );
    // A full row of toggles stays one row; one more splits their container onto a second row.
    let toggles = |count: usize| {
        count as f32 * tokens::QUICK_TOGGLE_WIDTH
            + (count - 1) as f32 * tokens::QUICK_GROUP_GAP
            + 2.0 * tokens::QUICK_GROUP_PADDING
    };
    for (panel, full) in [
        (toolcrab_platform::sizes::MACOS_PANEL_WIDTH, 10),
        (toolcrab_platform::sizes::LINUX_PANEL_WIDTH, 12),
    ] {
        let width = content_width(panel);
        assert!(toggles(full) <= width, "{panel}");
        assert!(toggles(full + 1) > width, "{panel}");
        assert_eq!(
            quick_strip_height(&vec![QuickShape::TOGGLE; full], width),
            one_row,
            "{panel}"
        );
        assert_eq!(
            quick_strip_height(&vec![QuickShape::TOGGLE; full + 1], width),
            2.0 * tokens::QUICK_ROW_HEIGHT + tokens::QUICK_GAP + below,
            "{panel}"
        );
    }
    let wrapped = quick_strip_height(&[QuickShape::TOGGLE; 13], CONTENT_WIDTH);
    assert_eq!(
        popover_height(body + wrapped, SCREEN),
        plain + 2.0 * tokens::QUICK_ROW_HEIGHT + tokens::QUICK_GAP + below
    );
    let half = SCREEN * tokens::POPOVER_MAX_SCREEN_FRACTION;
    assert_eq!(
        popover_height(section_height(40) + wrapped, SCREEN),
        half,
        "still capped"
    );
}

#[test]
fn the_attention_row_adds_its_height_only_while_there_are_items() {
    use crate::attention::{ROW_HEIGHT, header_height};
    let body = section_height(8);
    let plain = popover_height(body, SCREEN);
    assert!(plain > tokens::MIN_PANEL_HEIGHT);
    assert_eq!(popover_height(body + header_height(0), SCREEN), plain);
    assert_eq!(
        popover_height(body + header_height(1), SCREEN),
        plain + ROW_HEIGHT + tokens::GAP
    );
    let half = SCREEN * tokens::POPOVER_MAX_SCREEN_FRACTION;
    assert_eq!(
        popover_height(section_height(40) + header_height(3), SCREEN),
        half,
        "still capped"
    );
}

#[test]
fn settings_button_opens_the_page_of_the_shown_section() {
    assert_eq!(
        settings_page_for(Some("clipboard")),
        SettingsPage("clipboard")
    );
    assert_eq!(settings_page_for(Some("audio")), SettingsPage("audio"));
    assert_eq!(settings_page_for(Some("color")), SettingsPage("color"));
    assert_eq!(settings_page_for(Some("monitor")), SettingsPage("monitor"));
    assert_eq!(settings_page_for(Some("timer")), SettingsPage("timer"));
    assert_eq!(
        settings_page_for(Some("processes")),
        SettingsPage("processes")
    );
    assert_eq!(
        settings_page_for(Some("homebrew")),
        SettingsPage("homebrew")
    );
    assert_eq!(settings_page_for(None), SettingsPage::GENERAL);
    assert_eq!(settings_page_for(Some("unknown")), SettingsPage::GENERAL);
}

const BOTH: [&str; 2] = ["clipboard", "audio"];

#[test]
fn pick_section_takes_the_wanted_one_else_the_first() {
    assert_eq!(pick_section(&BOTH, Some("audio")), 1);
    assert_eq!(pick_section(&BOTH, Some("clipboard")), 0);
    assert_eq!(pick_section(&BOTH, None), 0);
    assert_eq!(pick_section(&BOTH, Some("gone")), 0, "unknown id");
    assert_eq!(
        pick_section(&["audio"], Some("clipboard")),
        0,
        "disabled feature"
    );
    assert_eq!(pick_section(&[], Some("audio")), 0);
}

#[test]
fn only_the_shown_clipboard_tab_shows_clipboard_content() {
    let shown = |ids: &[&'static str], wanted| ids.get(pick_section(ids, wanted)).copied();
    assert!(clipboard_visible(shown(&BOTH, Some("clipboard"))));
    assert!(clipboard_visible(shown(&BOTH, None)), "the first tab");
    assert!(
        !clipboard_visible(shown(&BOTH, Some("audio"))),
        "another tab; the clipboard one is not drawn"
    );
    assert!(
        !clipboard_visible(shown(&["audio"], Some("clipboard"))),
        "the clipboard feature off"
    );
    assert!(!clipboard_visible(shown(&[], None)), "no sections at all");
    assert!(
        clipboard_visible(shown(&["clipboard"], None)),
        "the only one"
    );
}

#[test]
fn cycle_wraps_at_both_ends() {
    assert_eq!(cycle(0, 2, 1), 1);
    assert_eq!(cycle(1, 2, 1), 0);
    assert_eq!(cycle(0, 2, -1), 1);
    assert_eq!(cycle(0, 1, 1), 0, "one section stays");
    assert_eq!(cycle(0, 0, 1), 0, "no sections");
    assert_eq!(cycle(2, 3, -1), 1);
}

#[test]
fn a_closed_popover_opens() {
    assert_eq!(request(None, None), Request::Open);
    assert_eq!(request(None, Some("clipboard")), Request::Open);
}

#[test]
fn the_hotkey_switches_an_open_popover_to_the_clipboard_else_closes_it() {
    assert_eq!(
        request(Some((&BOTH, 1)), Some("clipboard")),
        Request::Switch(0)
    );
    assert_eq!(
        request(Some((&BOTH, 0)), Some("clipboard")),
        Request::Close,
        "already shown"
    );
    assert_eq!(
        request(Some((&["audio"], 0)), Some("clipboard")),
        Request::Close,
        "not running"
    );
}

#[test]
fn a_tray_click_on_an_open_popover_closes_it() {
    assert_eq!(request(Some((&BOTH, 0)), None), Request::Close);
    assert_eq!(request(Some((&BOTH, 1)), None), Request::Close);
    assert_eq!(request(Some((&[], 0)), None), Request::Close);
}

#[test]
fn section_keys_reach_the_popover_from_inside_any_section() {
    use gpui::{Action, KeyContext, Keymap, Keystroke};
    let keymap = Keymap::new(key_bindings());
    let winner = |keys: &'static str, stack: &[&str]| {
        let stack: Vec<KeyContext> = stack
            .iter()
            .map(|c| KeyContext::parse(c).unwrap())
            .collect();
        let (found, _) = keymap.bindings_for_input(&[Keystroke::parse(keys).unwrap()], &stack);
        found
            .first()
            .map(|binding| binding.action().name())
            .unwrap_or_default()
    };
    let in_search = [CONTEXT, "ClipboardSection", "Input"];
    assert_eq!(winner("ctrl-tab", &in_search), NextSection.name());
    assert_eq!(
        winner("ctrl-shift-tab", &[CONTEXT, "MixerSection"]),
        PreviousSection.name()
    );
    assert_eq!(winner("tab", &in_search), "", "plain Tab is not taken");
    assert_eq!(winner("cmd-tab", &in_search), "", "the system app switcher");
    assert_eq!(
        winner("ctrl-tab", &["Settings"]),
        "",
        "only inside the popover"
    );
    assert_eq!(
        winner("escape", &[CONTEXT, "TimerSection", "Input"]),
        ClosePopover.name(),
        "an input passes on an Escape it has no use for"
    );
    let monitor = [CONTEXT];
    assert_eq!(winner("escape", &monitor), ClosePopover.name());
    assert_eq!(winner("ctrl-tab", &monitor), NextSection.name());
    assert_eq!(
        winner("tab", &monitor),
        "",
        "plain Tab does not switch sections"
    );
    assert_eq!(
        winner("escape", &[]),
        "",
        "nothing focused inside: hence the root focus"
    );
    assert_eq!(
        winner("escape", &["Popover"]),
        "",
        "gpui-component's popover element is not ours"
    );
}

#[test]
fn popover_settings_round_trip_through_the_config() {
    let mut settings = toolcrab_core::Settings::default();
    assert_eq!(
        settings.section::<PopoverSettings>("popover").unwrap(),
        PopoverSettings::default()
    );
    let value = PopoverSettings {
        section: Some("audio".into()),
    };
    settings.set_section("popover", &value).unwrap();
    assert_eq!(
        settings.section::<PopoverSettings>("popover").unwrap(),
        value
    );
}

#[test]
fn every_section_has_a_title_in_tab_order() {
    let ids: Vec<&str> = sections().iter().map(|(id, _)| *id).collect();
    assert_eq!(ids, section_ids());
    let title = |id: &str| {
        sections()
            .into_iter()
            .find(|(section, _)| *section == id)
            .map(|(_, key)| toolcrab_ui::t!(key))
    };
    assert_eq!(title("clipboard").as_deref(), Some("Clipboard history"));
    assert_eq!(title("timer").as_deref(), Some("Timer"));
    for id in section_ids() {
        let title = title(id).unwrap();
        assert!(!title.is_empty() && !title.contains('.'), "{id}: {title}");
    }
    assert_eq!(title(""), None);
    assert_eq!(title("home"), None, "Home is no popover section");
}

#[test]
fn every_section_id_names_one_feature_ui_with_a_section() {
    let uis = crate::features::uis();
    let ids = section_ids();
    for (index, id) in ids.iter().enumerate() {
        assert!(!ids[..index].contains(id), "{id} twice");
        assert!(uis.get(id).and_then(|ui| ui.section()).is_some(), "{id}");
    }
}

#[test]
fn an_unknown_id_has_no_section_and_only_the_clipboard_shows_clipboard_content() {
    let uis = crate::features::uis();
    for id in [
        "",
        "home",
        "snippets",
        "media",
        "island",
        "Clipboard",
        " clipboard",
    ] {
        assert!(uis.get(id).and_then(|ui| ui.section()).is_none(), "{id:?}");
    }
    let clipboard: Vec<&str> = section_ids()
        .into_iter()
        .filter(|id| crate::capture::shows_clipboard(Some(id)))
        .collect();
    assert_eq!(clipboard, ["clipboard"]);
}

/// The placement before displays had their own coordinates: global maths with the display's
/// left edge and width.
fn old_place(anchor: ScreenRect, display: Option<&toolcrab_platform::Display>) -> (f32, f32) {
    let (left, width) = display.map_or((0.0, f32::MAX), |display| {
        (display.frame.x as f32, display.frame.width as f32)
    });
    origin(anchor, left, width)
}

#[test]
fn placing_on_the_display_lands_on_the_same_pixel_as_before() {
    let mut desk = desk();
    for (index, scale) in [2.0, 1.0, 1.5, 1.0].into_iter().enumerate() {
        desk[index].scale = scale;
    }
    let anchors = [
        icon_on(1000.0, 0.0),
        icon_on(0.0, 0.0),
        icon_on(1698.0, 0.0),
        icon_on(1712.5, 0.0),
        icon_on(1713.0, 0.0),
        icon_on(3000.0, 0.0),
        icon_on(4270.0, 0.0),
        icon_on(1728.0, 0.0),
        icon_on(-200.0, 0.0),
        icon_on(-1920.0, 0.0),
        icon_on(-15.0, 0.0),
        icon_on(500.0, -1080.0),
        icon_on(1800.5, -1080.0),
        icon_on(4000.0, 1200.0),
        icon_on(9000.0, 0.0),
        icon_on(1000.25, 3.0),
    ];
    for anchor in anchors {
        for displays in [&desk[..], &desk[..1], &[][..]] {
            let display = toolcrab_platform::display_under(anchor, displays);
            let placed = place(Some(anchor), display, 200.0);
            let off = display.filter(|display| {
                let (x, y) = (
                    anchor.x + anchor.width / 2.0,
                    anchor.y + anchor.height / 2.0,
                );
                let frame = display.frame;
                !(x >= frame.x
                    && x < frame.x + frame.width
                    && y >= frame.y
                    && y < frame.y + frame.height)
            });
            if let Some(display) = off {
                // An icon off the display no longer drags the popover off its visible area.
                let (top, bottom) = (
                    display.visible.y,
                    display.visible.y + display.visible.height,
                );
                assert_eq!(placed.0, old_place(anchor, Some(display)).0, "{anchor:?}");
                let y = f64::from(placed.1);
                assert!(y >= top && y + 200.0 <= bottom, "{anchor:?}: {y}");
                continue;
            }
            assert_eq!(
                placed,
                old_place(anchor, display),
                "{anchor:?} on {display:?}"
            );
        }
    }
}

#[test]
fn without_an_icon_it_sits_in_the_top_right_corner_of_the_visible_area() {
    let desk = desk();
    assert_eq!(
        place(None, desk.first(), 200.0),
        (1728.0 - WIDTH, 24.0),
        "flush with the right edge, right under the menu bar"
    );
    let mut panel = display(0.0, 0.0, 1280.0, 800.0);
    panel.visible = ScreenRect {
        x: 0.0,
        y: 32.0,
        width: 1280.0,
        height: 768.0,
    };
    assert_eq!(
        place(None, Some(&panel), 200.0),
        (1280.0 - WIDTH, 32.0),
        "a taller top panel"
    );
    panel.visible.width = 1200.0;
    assert_eq!(
        place(None, Some(&panel), 200.0),
        (1200.0 - WIDTH, 32.0),
        "a panel on the right: left of it"
    );
}

#[test]
fn without_an_icon_on_a_second_display_it_stays_on_that_display() {
    let desk = desk();
    assert_eq!(
        place(None, Some(&desk[1]), 200.0),
        (1728.0 + 2560.0 - WIDTH, 24.0)
    );
    assert_eq!(
        place(None, Some(&desk[2]), 200.0),
        (-WIDTH, 24.0),
        "left of the primary"
    );
    assert_eq!(
        place(None, Some(&desk[3]), 200.0),
        (1920.0 - WIDTH, -1080.0 + 24.0),
        "above the primary"
    );
}

#[test]
fn without_an_icon_a_display_narrower_than_the_popover_pins_it_to_the_left_edge() {
    for width in [f64::from(WIDTH) - 1.0, 10.0, 0.0] {
        let narrow = display(-500.0, 100.0, width, 800.0);
        assert_eq!(
            place(None, Some(&narrow), 200.0),
            (-500.0, 124.0),
            "{width}"
        );
    }
    let exact = display(-500.0, 100.0, f64::from(WIDTH), 800.0);
    assert_eq!(
        place(None, Some(&exact), 200.0),
        (-500.0, 124.0),
        "exactly as wide"
    );
}

#[test]
fn without_an_icon_a_short_visible_area_still_starts_at_its_top() {
    let mut short = display(0.0, 0.0, 1280.0, 300.0);
    short.visible.height = 200.0;
    let (_, y) = place(None, Some(&short), 200.0);
    assert_eq!(y, 24.0);
    let height = popover_height(2000.0, short.visible.height as f32);
    assert!(
        f64::from(y + height) <= short.visible.y + short.visible.height,
        "a popover taller than the area is cut to fit under its top: {height}"
    );
}

#[test]
fn without_an_icon_or_a_display_it_goes_to_the_origin() {
    assert_eq!(place(None, None, 200.0), (0.0, 0.0));
    let icon = icon_on(1000.0, 0.0);
    assert_eq!(place(Some(icon), None, 200.0), origin(icon, 0.0, f32::MAX));
    let left_of_zero = icon_on(-500.0, 0.0);
    assert_eq!(
        place(Some(left_of_zero), None, 200.0).0,
        0.0,
        "kept right of 0"
    );
}

#[test]
fn each_panel_window_is_created_as_its_gpui_kind() {
    assert_eq!(window_kind(PanelWindow::PopUp), WindowKind::PopUp);
    assert_eq!(window_kind(PanelWindow::Managed), WindowKind::Normal);
}

#[test]
fn one_long_focus_loss_closes() {
    let mut focus = FocusLoss::default();
    let token = focus.lost();
    assert!(focus.still_lost(token));
}

#[test]
fn a_short_loss_then_another_does_not_close_on_the_first_timer() {
    let mut focus = FocusLoss::default();
    let first = focus.lost();
    focus.regained();
    let second = focus.lost();
    assert!(
        !focus.still_lost(first),
        "focus came back since the first loss"
    );
    focus.regained();
    assert!(!focus.still_lost(first));
    assert!(
        !focus.still_lost(second),
        "regained before the second timer"
    );
}

#[test]
fn the_second_timer_closes_when_the_second_loss_lasts() {
    let mut focus = FocusLoss::default();
    let first = focus.lost();
    focus.regained();
    let second = focus.lost();
    assert!(!focus.still_lost(first));
    assert!(focus.still_lost(second));
}

#[test]
fn a_regain_alone_never_closes() {
    let mut focus = FocusLoss::default();
    focus.regained();
    let token = focus.lost();
    focus.regained();
    focus.regained();
    assert!(!focus.still_lost(token));
}

/// A display at `frame` whose taskbar leaves `visible`, at scale 1.25.
fn taskbar_display(frame: ScreenRect, visible: ScreenRect) -> toolcrab_platform::Display {
    toolcrab_platform::Display {
        id: toolcrab_platform::DisplayId(frame.x.to_bits()),
        frame,
        visible,
        scale: 1.25,
    }
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> ScreenRect {
    ScreenRect {
        x,
        y,
        width,
        height,
    }
}

const FULL_HD: ScreenRect = ScreenRect {
    x: 0.0,
    y: 0.0,
    width: 1920.0,
    height: 1080.0,
};

#[test]
fn over_a_bottom_taskbar_the_popover_sits_right_above_it_centred_on_the_icon() {
    let display = taskbar_display(FULL_HD, rect(0.0, 0.0, 1920.0, 1032.0));
    let icon = rect(1500.0, 1044.0, 24.0, 24.0);
    let (x, y) = place(Some(icon), Some(&display), 400.0);
    assert_eq!(x, 1512.0 - WIDTH / 2.0);
    assert_eq!(y, 632.0, "its bottom on the taskbar's top edge");
    let far_right = rect(1900.0, 1044.0, 20.0, 24.0);
    assert_eq!(
        place(Some(far_right), Some(&display), 400.0),
        (1920.0 - WIDTH, 632.0)
    );
    let far_left = rect(0.0, 1044.0, 20.0, 24.0);
    assert_eq!(place(Some(far_left), Some(&display), 400.0).0, 0.0);
}

#[test]
fn the_bottom_edge_of_the_visible_area_belongs_to_the_taskbar() {
    let display = taskbar_display(FULL_HD, rect(0.0, 0.0, 1920.0, 1032.0));
    let on_edge = rect(1500.0, 1020.0, 24.0, 24.0);
    assert_eq!(
        place(Some(on_edge), Some(&display), 400.0).1,
        1020.0 - 400.0
    );
    // Its centre a hair above the edge: an icon in the visible area (an overflow flyout) gets
    // the popover at the taskbar's edge.
    let above = rect(1500.0, 1019.5, 24.0, 24.0);
    assert_eq!(place(Some(above), Some(&display), 400.0).1, 1032.0 - 400.0);
}

#[test]
fn an_overflow_icon_over_a_bottom_taskbar_puts_the_popover_at_that_edge_not_under_the_icon() {
    let display = taskbar_display(FULL_HD, rect(0.0, 0.0, 1920.0, 1032.0));
    for y in [600.0, 980.0, 1007.0] {
        let icon = rect(1500.0, y, 24.0, 24.0);
        assert_eq!(
            place(Some(icon), Some(&display), 400.0),
            (1512.0 - WIDTH / 2.0, 632.0),
            "{y}"
        );
    }
    let far_right = rect(1890.0, 990.0, 24.0, 24.0);
    assert_eq!(
        place(Some(far_right), Some(&display), 400.0),
        (1920.0 - WIDTH, 632.0)
    );
    let far_left = rect(2.0, 990.0, 24.0, 24.0);
    assert_eq!(place(Some(far_left), Some(&display), 400.0), (0.0, 632.0));
    assert_eq!(
        place(Some(far_left), Some(&display), 2000.0).1,
        0.0,
        "taller than the visible area: the top wins"
    );
}

#[test]
fn an_overflow_icon_under_a_top_taskbar_gets_the_popover_under_it_clear_of_the_icon() {
    let display = taskbar_display(FULL_HD, rect(0.0, 48.0, 1920.0, 1032.0));
    for y in [48.0, 52.0, 80.0] {
        let icon = rect(1500.0, y, 24.0, 24.0);
        let (x, top) = place(Some(icon), Some(&display), 400.0);
        assert_eq!((x, top), (1512.0 - WIDTH / 2.0, y as f32 + 24.0), "{y}");
    }
    let low = rect(1500.0, 900.0, 24.0, 24.0);
    assert_eq!(
        place(Some(low), Some(&display), 400.0).1,
        680.0,
        "kept inside the visible area"
    );
}

#[test]
fn an_overflow_icon_beside_a_side_taskbar_puts_the_popover_at_that_edge_level_with_it() {
    let left = taskbar_display(FULL_HD, rect(62.0, 0.0, 1858.0, 1080.0));
    let icon = rect(70.0, 600.0, 24.0, 24.0);
    assert_eq!(place(Some(icon), Some(&left), 400.0), (62.0, 412.0));
    let low = rect(300.0, 1040.0, 24.0, 24.0);
    assert_eq!(place(Some(low), Some(&left), 400.0), (62.0, 680.0));

    let right = taskbar_display(FULL_HD, rect(0.0, 0.0, 1858.0, 1080.0));
    let icon = rect(1820.0, 600.0, 24.0, 24.0);
    assert_eq!(
        place(Some(icon), Some(&right), 400.0),
        (1858.0 - WIDTH, 412.0)
    );
    let high = rect(1000.0, 2.0, 24.0, 24.0);
    assert_eq!(
        place(Some(high), Some(&right), 400.0),
        (1858.0 - WIDTH, 0.0)
    );
}

#[test]
fn an_icon_inside_a_display_with_no_taskbar_strip_keeps_the_popover_under_it() {
    let display = taskbar_display(FULL_HD, FULL_HD);
    let icon = rect(1500.0, 300.0, 24.0, 24.0);
    assert_eq!(
        place(Some(icon), Some(&display), 400.0),
        (1512.0 - WIDTH / 2.0, 324.0)
    );
}

#[test]
fn a_taller_popover_than_the_room_above_the_icon_stays_inside_the_visible_area() {
    let display = taskbar_display(FULL_HD, rect(0.0, 0.0, 1920.0, 1032.0));
    let icon = rect(1500.0, 1044.0, 24.0, 24.0);
    assert_eq!(place(Some(icon), Some(&display), 1032.0).1, 0.0);
    assert_eq!(
        place(Some(icon), Some(&display), 2000.0).1,
        0.0,
        "the top wins"
    );
}

#[test]
fn under_a_top_taskbar_the_popover_starts_at_the_visible_area_not_inside_the_bar() {
    let display = taskbar_display(FULL_HD, rect(0.0, 48.0, 1920.0, 1032.0));
    let icon = rect(1500.0, 12.0, 24.0, 24.0);
    assert_eq!(
        place(Some(icon), Some(&display), 400.0),
        (1512.0 - WIDTH / 2.0, 48.0)
    );
    let as_tall = rect(1500.0, 0.0, 24.0, 48.0);
    assert_eq!(place(Some(as_tall), Some(&display), 400.0).1, 48.0);
}

#[test]
fn beside_a_left_taskbar_the_popover_is_level_with_the_icon() {
    let display = taskbar_display(FULL_HD, rect(62.0, 0.0, 1858.0, 1080.0));
    let icon = rect(19.0, 600.0, 24.0, 24.0);
    assert_eq!(place(Some(icon), Some(&display), 400.0), (62.0, 412.0));
    let low = rect(19.0, 1050.0, 24.0, 24.0);
    assert_eq!(
        place(Some(low), Some(&display), 400.0),
        (62.0, 680.0),
        "kept on screen"
    );
    let high = rect(19.0, 2.0, 24.0, 24.0);
    assert_eq!(place(Some(high), Some(&display), 400.0), (62.0, 0.0));
}

#[test]
fn beside_a_right_taskbar_the_popover_ends_at_the_visible_area() {
    let display = taskbar_display(FULL_HD, rect(0.0, 0.0, 1858.0, 1080.0));
    let icon = rect(1877.0, 600.0, 24.0, 24.0);
    assert_eq!(
        place(Some(icon), Some(&display), 400.0),
        (1858.0 - WIDTH, 412.0)
    );
    // The visible area's right edge is the taskbar's: a centre on it is beside the taskbar.
    let on_edge = rect(1846.0, 600.0, 24.0, 24.0);
    assert_eq!(
        place(Some(on_edge), Some(&display), 400.0).0,
        1846.0 - WIDTH
    );
}

#[test]
fn on_a_monitor_left_of_the_primary_the_popover_stays_on_that_monitor() {
    let primary = taskbar_display(FULL_HD, rect(0.0, 0.0, 1920.0, 1032.0));
    let left = taskbar_display(
        rect(-1536.0, 0.0, 1536.0, 864.0),
        rect(-1536.0, 0.0, 1536.0, 826.0),
    );
    let desk = [primary, left];
    let icon = rect(-30.0, 834.0, 24.0, 24.0);
    let display = toolcrab_platform::display_under(icon, &desk);
    assert_eq!(display, Some(&desk[1]));
    assert_eq!(place(Some(icon), display, 300.0), (-WIDTH, 526.0));
}

#[test]
fn a_bottom_taskbar_icon_from_device_pixels_lands_above_the_taskbar_at_every_scale() {
    use toolcrab_platform::windows::screens::{
        Monitor, PixelRect, displays_from, scale, to_global,
    };
    let pixels = |left, top, right, bottom| PixelRect {
        left,
        top,
        right,
        bottom,
    };
    for dpi in [96, 120, 144, 168, 192] {
        let s = scale(dpi);
        let size = |points: f64| (points * s).round() as i32;
        let (width, height, bar) = (size(1920.0), size(1080.0), size(48.0));
        let monitors = [Monitor {
            id: 1,
            frame: pixels(0, 0, width, height),
            work: pixels(0, 0, width, height - bar),
            dpi,
            primary: true,
        }];
        let displays = displays_from(&monitors);
        let icon = to_global(
            pixels(
                width - size(200.0),
                height - size(36.0),
                width - size(176.0),
                height - size(12.0),
            ),
            s,
        );
        let display = toolcrab_platform::display_under(icon, &displays);
        let (x, y) = place(Some(icon), display, 400.0);
        let bottom = displays[0].visible.y + displays[0].visible.height;
        assert!(
            ((f64::from(y) + 400.0) - bottom).abs() < 1e-3,
            "{dpi}: ends at the bar"
        );
        assert!(
            f64::from(x) + f64::from(WIDTH) <= displays[0].frame.width + 1e-3,
            "{dpi}"
        );
    }
}
