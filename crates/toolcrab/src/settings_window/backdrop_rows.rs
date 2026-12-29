//! The General page's rows for what windows have behind their content ([`crate::backdrop`]): the
//! kind, and its opacity with the value beside the slider. While a control can change nothing it
//! is disabled and its row says why.

use gpui::prelude::*;
use gpui::{
    AccessibleAction, Anchor, AnyElement, App, Axis, Div, Entity, FocusHandle, KeyDownEvent,
    Orientation, Role, Stateful, Subscription, Window, div, px,
};
use gpui_component::button::Button;
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use gpui_component::slider::{Slider, SliderEvent, SliderState};
use gpui_component::{ActiveTheme, Disableable, Sizable, Size, ThemeStyled, h_flex};
use serde_json::json;
use toolcrab_platform::Capability;
use toolcrab_ui::clicks::{MenuOnFirstClick, OnFirstClick};
use toolcrab_ui::glass::{Backdrop, MAX_OPACITY, MIN_OPACITY, OPACITY_STEP, System, held_opacity};
use toolcrab_ui::settings_page::{
    Control, FIELD_MAX_W, Row, Text, capped, setting_description, setting_label,
};
use toolcrab_ui::{host, t};

use crate::backdrop::{kind_locked, opacity_locked};
use crate::settings;

const KIND: &str = "general.window_background";
const OPACITY: &str = "general.window_opacity";

pub(super) fn rows() -> [Row; 2] {
    [
        row(
            KIND,
            Control::custom("window_background", |options, _, cx| {
                kind_field(options.layout(), options.size(), cx)
            })
            .live_description(|cx| described(KIND, kind_locked(System::now(cx)))),
        ),
        row(
            OPACITY,
            Control::custom("window_opacity", |options, window, cx| {
                opacity_field(options.layout(), window, cx)
            })
            .live_description(|cx| {
                let (kind, _) = chosen(cx);
                described(OPACITY, opacity_locked(kind, System::now(cx)))
            }),
        ),
    ]
}

fn row(setting: &'static str, control: Control) -> Row {
    Row::new(Text::SettingLabel(setting), control)
        .description(Text::SettingDescription(setting))
        .needs(Some(Capability::Translucency))
}

/// The kind the list shows as chosen (the nearest this system has) and the opacity.
fn chosen(cx: &App) -> (Backdrop, u8) {
    let (kind, opacity) = crate::backdrop::chosen(settings::get(cx));
    (System::now(cx).nearest(kind), opacity)
}

fn described(setting: &str, locked: Option<&'static str>) -> String {
    let description = setting_description(setting);
    match locked {
        Some(why) => format!("{description}\n{}", t!(why)),
        None => description,
    }
}

fn kind_label(kind: Backdrop) -> String {
    match kind {
        Backdrop::Solid => t!("settings.general.window_background.solid"),
        Backdrop::Transparent => t!("settings.general.window_background.transparent"),
        Backdrop::Blur => t!("settings.general.window_background.blur"),
        Backdrop::Glass => t!("settings.general.window_background.glass"),
    }
}

/// The kinds to choose from on `system`, plainest first, each with whether it is `current`.
fn kinds(system: System, current: Backdrop) -> impl Iterator<Item = (Backdrop, bool)> {
    Backdrop::ALL
        .into_iter()
        .filter(move |kind| system.offers(*kind))
        .map(move |kind| (kind, kind == current))
}

fn kind_field(layout: Axis, size: Size, cx: &App) -> AnyElement {
    let system = System::now(cx);
    let (current, _) = chosen(cx);
    let label = kind_label(current);
    capped(Button::new("window-background"), layout)
        .debug_selector(|| "window-background".into())
        .accessibility_label(format!("{}: {label}", setting_label(KIND)))
        .label(label)
        .dropdown_caret(true)
        .outline()
        .with_size(size)
        .disabled(kind_locked(system).is_some())
        .menu_on_first_click(Anchor::TopRight, move |menu, _, _| {
            kind_menu(menu, system, current)
        })
        .into_any_element()
}

/// `menu` with [`kinds`]; a chosen one is stored.
fn kind_menu(menu: PopupMenu, system: System, current: Backdrop) -> PopupMenu {
    kinds(system, current).fold(menu, |menu, (kind, checked)| {
        menu.item(
            PopupMenuItem::new(kind_label(kind))
                .checked(checked)
                .on_first_click(move |_, _, cx| {
                    host::store(KIND, json!(kind.as_config()), cx);
                }),
        )
    })
}

/// What the slider keeps between draws.
struct OpacitySlider {
    slider: Entity<SliderState>,
    focus: FocusHandle,
    _changes: Subscription,
}

impl OpacitySlider {
    fn new(cx: &mut Context<Self>) -> Self {
        let (_, opacity) = chosen(cx);
        let slider = cx.new(|_| {
            SliderState::new()
                .min(MIN_OPACITY.into())
                .max(MAX_OPACITY.into())
                .step(OPACITY_STEP.into())
                .default_value(f32::from(opacity))
        });
        let changes = cx.subscribe(&slider, |_, _, event: &SliderEvent, cx| {
            if let SliderEvent::Change(value) = event {
                store_opacity(held_opacity(value.end().round() as i64), cx);
            }
        });
        Self {
            slider,
            focus: cx.focus_handle().tab_stop(true),
            _changes: changes,
        }
    }
}

/// Stores a new opacity; the same one again writes no file.
fn store_opacity(opacity: u8, cx: &mut App) {
    if chosen(cx).1 != opacity {
        host::store(OPACITY, json!(opacity), cx);
    }
}

/// The opacity the key `key` gives from `opacity`; `None` for a key that is not the slider's.
fn moved(opacity: u8, key: &str) -> Option<u8> {
    let (now, step) = (i64::from(opacity), i64::from(OPACITY_STEP));
    let wanted = match key {
        "left" | "down" => now - step,
        "right" | "up" => now + step,
        "home" => MIN_OPACITY.into(),
        "end" => MAX_OPACITY.into(),
        _ => return None,
    };
    Some(held_opacity(wanted))
}

/// Does what `key` does to the stored opacity; whether it is one of the slider's keys.
fn press_key(key: &str, cx: &mut App) -> bool {
    let wanted = moved(chosen(cx).1, key);
    if let Some(opacity) = wanted {
        store_opacity(opacity, cx);
    }
    wanted.is_some()
}

/// Moves the thumb to `opacity`, changed elsewhere: by a key, a command or another window.
fn show_opacity(opacity: u8, slider: &Entity<SliderState>, window: &mut Window, cx: &mut App) {
    let opacity = f32::from(opacity);
    if slider.read(cx).value().end() != opacity {
        slider.update(cx, |slider, cx| slider.set_value(opacity, window, cx));
    }
}

fn percent(opacity: u8) -> String {
    t!("format.percent", value = opacity)
}

/// The library's slider in a box that takes the focus and the keys, which the slider itself does
/// not; so the box is what a screen reader names.
///
/// Decision record: `docs/adr/0057-gpui-and-toolkit-workarounds.md`.
fn opacity_track(
    slider: &Entity<SliderState>,
    focus: &FocusHandle,
    window: &Window,
    cx: &App,
) -> Stateful<Div> {
    let (kind, opacity) = chosen(cx);
    let why = opacity_locked(kind, System::now(cx));
    let track = div()
        .id("window-opacity")
        .debug_selector(|| "window-opacity".into())
        .flex_1()
        .min_w_0()
        .px_2()
        .rounded(cx.theme().radius)
        .role(Role::Slider)
        .aria_label(setting_label(OPACITY))
        .aria_value(percent(opacity))
        .aria_numeric_value(opacity.into())
        .aria_min_numeric_value(MIN_OPACITY.into())
        .aria_max_numeric_value(MAX_OPACITY.into())
        .aria_numeric_value_step(OPACITY_STEP.into())
        .aria_orientation(Orientation::Horizontal)
        .child(
            div()
                .id("window-opacity-pointer")
                .role(Role::Group)
                .a11y_synthetic_children(|tree| tree.parent_node().set_hidden())
                .child(Slider::new(slider).disabled(why.is_some())),
        );
    if let Some(why) = why {
        return track
            .aria_description(t!(why))
            .a11y_synthetic_children(|tree| tree.parent_node().set_disabled());
    }
    let ring = focus.is_focused(window) && window.last_input_was_keyboard();
    let pressed = focus.clone();
    track
        .track_focus(focus)
        .capture_any_mouse_down(move |_, window, cx| window.focus(&pressed, cx))
        .on_key_down(|event: &KeyDownEvent, _, cx| {
            if !event.keystroke.modifiers.modified() && press_key(&event.keystroke.key, cx) {
                cx.stop_propagation();
            }
        })
        .on_a11y_action(AccessibleAction::Increment, |_, _, cx| {
            press_key("right", cx);
        })
        .on_a11y_action(AccessibleAction::Decrement, |_, _, cx| {
            press_key("left", cx);
        })
        .when(ring, |this| this.focus_ring_style(window, cx))
}

fn opacity_field(layout: Axis, window: &mut Window, cx: &mut App) -> AnyElement {
    let (kind, opacity) = chosen(cx);
    let locked = opacity_locked(kind, System::now(cx)).is_some();
    let state = window.use_keyed_state("window-opacity-state", cx, |_, cx| OpacitySlider::new(cx));
    let (slider, focus) = {
        let state = state.read(cx);
        (state.slider.clone(), state.focus.clone())
    };
    show_opacity(opacity, &slider, window, cx);
    let track = opacity_track(&slider, &focus, window, cx);
    h_flex()
        .map(|this| match layout {
            Axis::Horizontal => this.w(FIELD_MAX_W),
            Axis::Vertical => this.w_full(),
        })
        .gap_2()
        .items_center()
        .child(track)
        .child(
            div()
                .flex_none()
                .min_w(px(40.0))
                .text_right()
                .text_sm()
                .when(locked, |this| this.text_color(cx.theme().muted_foreground))
                .child(percent(opacity)),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::super::agents_page::tests::click;
    use super::*;
    use crate::backdrop::tests::MAC;
    use gpui::{Element, Modifiers, TestAppContext, VisualTestContext, accesskit, point, size};
    use toolcrab_core::{Registry, Settings};
    use toolcrab_platform::Capabilities;

    #[test]
    fn each_control_says_what_locks_it() {
        let transparency = System {
            reduce_transparency: true,
            ..MAC
        };
        let contrast = System {
            increase_contrast: true,
            ..transparency
        };
        let reason = |key: &str| Some(format!("settings.general.window_{key}"));
        let own = |key: Option<&'static str>| key.map(String::from);
        for (system, why) in [
            (MAC, None),
            (transparency, reason("background.reduce_transparency")),
            (contrast, reason("background.increase_contrast")),
        ] {
            assert_eq!(own(kind_locked(system)), why);
            for kind in [Backdrop::Transparent, Backdrop::Blur, Backdrop::Glass] {
                assert_eq!(own(opacity_locked(kind, system)), why, "{kind:?}");
            }
            let solid = why.or(reason("opacity.solid"));
            assert_eq!(own(opacity_locked(Backdrop::Solid, system)), solid);
        }
        let free = described(KIND, None);
        assert_eq!(free, setting_description(KIND));
        let locked = described(KIND, kind_locked(transparency));
        assert!(locked.starts_with(&free) && locked.contains("Reduce Transparency"));
    }

    #[test]
    fn the_keys_move_one_step_and_stop_at_the_ends() {
        for (opacity, key, to) in [
            (70, "left", 65),
            (70, "down", 65),
            (70, "right", 75),
            (70, "up", 75),
            (65, "left", 60),
            (60, "left", 60),
            (95, "right", 100),
            (100, "up", 100),
            (70, "home", 60),
            (70, "end", 100),
        ] {
            assert_eq!(moved(opacity, key), Some(to), "{opacity} {key}");
        }
        for key in ["tab", "enter", "space", "a"] {
            assert_eq!(moved(70, key), None, "{key}");
        }
    }

    #[test]
    fn the_rows_are_on_the_general_page_only_where_windows_can_be_translucent() {
        let page = super::super::app_pages::general_page(None);
        let shown = |capabilities: &Capabilities| -> Vec<&'static str> {
            page.offered(&Settings::default(), capabilities)
                .iter()
                .flat_map(|group| &group.rows)
                .filter_map(Row::setting)
                .filter(|setting| [KIND, OPACITY].contains(setting))
                .collect()
        };
        assert_eq!(shown(&Capabilities::ALL), [KIND, OPACITY]);
        let without =
            Capabilities::ALL.with(Capability::Translucency, toolcrab_platform::Support::Absent);
        assert!(shown(&without).is_empty());
        for (setting, label) in [(KIND, "Window background"), (OPACITY, "Background opacity")] {
            assert_eq!(setting_label(setting), label);
        }
    }

    #[test]
    fn each_kind_has_its_own_english_name() {
        let labels = Backdrop::ALL.map(kind_label);
        assert_eq!(labels, ["Solid", "Transparent", "Blur", "Glass"]);
    }

    #[test]
    fn the_list_checks_the_one_kind_that_is_current() {
        use Backdrop::{Blur, Glass, Solid, Transparent};
        let list = |system, current| kinds(system, current).collect::<Vec<_>>();
        for current in Backdrop::ALL {
            let all = [Solid, Transparent, Blur, Glass].map(|kind| (kind, kind == current));
            assert_eq!(list(MAC, current), all);
            let locked = System {
                increase_contrast: true,
                reduce_transparency: true,
                ..MAC
            };
            assert_eq!(list(locked, current), all, "the stored kind stays checked");
        }
        let no_glass = System {
            glass: false,
            ..MAC
        };
        assert_eq!(
            list(no_glass, no_glass.nearest(Glass)),
            [(Solid, false), (Transparent, false), (Blur, true)]
        );
        let opaque = System {
            translucent: false,
            ..MAC
        };
        assert_eq!(list(opaque, opaque.nearest(Glass)), [(Solid, true)]);
    }

    #[gpui::test]
    fn the_thumb_goes_to_an_opacity_changed_elsewhere(cx: &mut TestAppContext) {
        let cx = cx.add_empty_window();
        cx.update(|window, cx| {
            let slider = cx.new(|_| SliderState::new().min(60.0).max(100.0).default_value(70.0));
            for opacity in [65, 65, 100] {
                show_opacity(opacity, &slider, window, cx);
                assert_eq!(slider.read(cx).value().end(), f32::from(opacity));
            }
        });
    }

    struct Fields;

    impl Render for Fields {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .child(h_flex().child(kind_field(Axis::Horizontal, Size::Small, cx)))
                .child(opacity_field(Axis::Horizontal, window, cx))
        }
    }

    fn open(system: System, cx: &mut TestAppContext) -> &mut VisualTestContext {
        cx.update(|cx| {
            gpui_component::init(cx);
            settings::store_for_test(cx, Settings::default());
            cx.set_global(crate::Features(Registry::default()));
            crate::features::install_host(cx);
            crate::backdrop::system_changed(system, cx);
        });
        let (_, window) = cx.add_window_view(|_, _| Fields);
        window.simulate_resize(size(px(500.0), px(400.0)));
        window.run_until_parked();
        window
    }

    fn stored(cx: &mut VisualTestContext) -> (Backdrop, u8) {
        cx.run_until_parked();
        cx.update(|_, cx| crate::backdrop::chosen(settings::get(cx)))
    }

    #[gpui::test]
    fn a_double_click_on_the_kind_leaves_its_list_open(cx: &mut TestAppContext) {
        let cx = open(MAC, cx);
        cx.update(|_, cx| host::store(KIND, json!(Backdrop::Blur.as_config()), cx));
        assert_eq!(stored(cx).0, Backdrop::Blur);
        let button = cx.debug_bounds("window-background").unwrap();
        for click_count in [1, 2] {
            click(cx, button.center(), click_count);
        }
        let first_kind = point(button.right() - px(20.0), button.bottom() + px(20.0));
        click(cx, first_kind, 1);
        assert_eq!(stored(cx).0, Backdrop::Solid, "the list was open");
    }

    struct KindList(Entity<PopupMenu>);

    impl Render for KindList {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.0.clone())
        }
    }

    #[gpui::test]
    fn the_second_click_of_a_row_that_opened_the_list_chooses_no_kind(cx: &mut TestAppContext) {
        let cx = open(MAC, cx);
        cx.update(|_, cx| host::store(KIND, json!(Backdrop::Blur.as_config()), cx));
        assert_eq!(stored(cx).0, Backdrop::Blur);
        let (_, cx) = cx.add_window_view(|window, cx| {
            KindList(PopupMenu::build(window, cx, |menu, _, _| {
                kind_menu(menu, MAC, Backdrop::Blur)
            }))
        });
        cx.run_until_parked();
        let first_kind = point(px(20.0), px(16.0));
        for (click_count, kind) in [
            (2, Backdrop::Blur),
            (3, Backdrop::Blur),
            (1, Backdrop::Solid),
        ] {
            click(cx, first_kind, click_count);
            assert_eq!(stored(cx).0, kind, "click {click_count}");
        }
    }

    /// Presses the slider at `share` of its width.
    fn press(share: f32, cx: &mut VisualTestContext) {
        let track = cx.debug_bounds("window-opacity").unwrap();
        let inside = track.size.width - px(16.0);
        let at = point(track.left() + px(8.0) + inside * share, track.center().y);
        cx.simulate_click(at, Modifiers::default());
    }

    #[gpui::test]
    fn the_mouse_and_the_keys_change_the_opacity_and_the_window_at_once(cx: &mut TestAppContext) {
        let cx = open(MAC, cx);
        press(0.0, cx);
        assert_eq!(stored(cx).1, 60);
        press(0.5, cx);
        assert_eq!(stored(cx).1, 80);
        cx.simulate_keystrokes("right right");
        assert_eq!(stored(cx).1, 90);
        cx.simulate_keystrokes("shift-right");
        assert_eq!(stored(cx).1, 90, "another shortcut");
        cx.simulate_keystrokes("end");
        assert_eq!(stored(cx).1, 100);
        cx.simulate_keystrokes("home");
        assert_eq!(stored(cx).1, 60);
        let look = cx.update(|_, cx| toolcrab_ui::glass::look(toolcrab_ui::glass::Place::Main, cx));
        assert_eq!((look.translucent, look.alpha), (true, 0.6));
    }

    #[gpui::test]
    fn a_click_on_the_thumb_or_on_the_track_gives_the_slider_the_keys(cx: &mut TestAppContext) {
        let cx = open(MAC, cx);
        for (share, clicked, after) in [(0.0, 60, 65), (0.75, 90, 85), (0.5, 80, 85)] {
            for place in ["the track", "the thumb"] {
                cx.update(|window, cx| window.blur(cx));
                press(share, cx);
                assert_eq!(stored(cx).1, clicked, "{place}");
                let focused = cx.update(|window, cx| window.focused(cx).is_some());
                assert!(focused, "{place} at {clicked}");
            }
            cx.simulate_keystrokes(if after > clicked { "right" } else { "left" });
            assert_eq!(stored(cx).1, after);
        }
    }

    /// The accessibility node of the box that takes the keyboard focus.
    fn opacity_node(cx: &mut VisualTestContext) -> accesskit::Node {
        cx.run_until_parked();
        cx.update(|window, cx| {
            let state = cx.new(OpacitySlider::new);
            let (slider, focus) = {
                let state = state.read(cx);
                (state.slider.clone(), state.focus.clone())
            };
            let track = opacity_track(&slider, &focus, window, cx);
            let mut node = accesskit::Node::new(track.a11y_role().expect("a role"));
            track.write_a11y_info(&mut node);
            node
        })
    }

    #[gpui::test]
    fn a_screen_reader_hears_the_name_and_the_value_of_the_focused_slider(cx: &mut TestAppContext) {
        let cx = open(MAC, cx);
        for _ in 0..2 {
            cx.update(|window, cx| window.focus_next(cx));
        }
        for (key, value, number) in [
            ("", "70%", 70.0),
            ("right", "75%", 75.0),
            ("home", "60%", 60.0),
        ] {
            if !key.is_empty() {
                cx.simulate_keystrokes(key);
            }
            let node = opacity_node(cx);
            assert_eq!(node.role(), Role::Slider);
            assert_eq!(node.label(), Some("Background opacity"));
            assert_eq!(node.value(), Some(value), "after {key:?}");
            assert_eq!(node.numeric_value(), Some(number));
            assert_eq!(node.min_numeric_value(), Some(60.0));
            assert_eq!(node.max_numeric_value(), Some(100.0));
            assert_eq!(node.numeric_value_step(), Some(5.0));
            assert_eq!(node.description(), None);
            for action in [
                AccessibleAction::Focus,
                AccessibleAction::Increment,
                AccessibleAction::Decrement,
            ] {
                assert!(node.supports_action(action), "{action:?}");
            }
        }
    }

    /// Whether the slider is drawn with the focus ring while it does or does not have the focus.
    fn ringed(has_focus: bool, cx: &mut VisualTestContext) -> bool {
        cx.update(|window, cx| {
            let state = cx.new(OpacitySlider::new);
            let (slider, focus) = {
                let state = state.read(cx);
                (state.slider.clone(), state.focus.clone())
            };
            if has_focus {
                window.focus(&focus, cx);
            } else {
                window.blur(cx);
            }
            let ring = cx.theme().ring;
            let mut track = opacity_track(&slider, &focus, window, cx);
            track.style().border_color == Some(ring)
        })
    }

    #[gpui::test]
    fn only_the_keyboard_focus_draws_the_ring_and_never_on_a_locked_slider(
        cx: &mut TestAppContext,
    ) {
        let cx = open(MAC, cx);
        cx.update(|_, cx| gpui_component::Theme::global_mut(cx).focus_ring = true);
        let keyboard = |cx: &mut VisualTestContext| cx.simulate_keystrokes("a");
        press(0.5, cx);
        assert!(!ringed(true, cx), "focused by the mouse");
        assert!(!ringed(false, cx), "neither");
        keyboard(cx);
        assert!(ringed(true, cx), "focused by the keyboard");
        assert!(!ringed(false, cx), "the keyboard is elsewhere");
        cx.update(|_, cx| host::store(KIND, json!("solid"), cx));
        keyboard(cx);
        assert!(!ringed(true, cx), "locked");
    }

    #[gpui::test]
    fn a_locked_slider_keeps_its_name_and_value_and_says_why(cx: &mut TestAppContext) {
        let system = System {
            reduce_transparency: true,
            ..MAC
        };
        let cx = open(system, cx);
        let locked = |cx: &mut VisualTestContext| {
            let node = opacity_node(cx);
            assert_eq!(node.role(), Role::Slider);
            assert_eq!(node.label(), Some("Background opacity"));
            assert_eq!(node.value(), Some("70%"));
            for action in [
                AccessibleAction::Focus,
                AccessibleAction::Increment,
                AccessibleAction::Decrement,
            ] {
                assert!(!node.supports_action(action), "{action:?}");
            }
            node.description().expect("a reason").to_owned()
        };
        assert!(locked(cx).contains("Reduce Transparency"));
        cx.update(|_, cx| {
            crate::backdrop::system_changed(MAC, cx);
            host::store(KIND, json!("solid"), cx);
        });
        assert!(locked(cx).contains("solid background"));
    }

    #[gpui::test]
    fn the_list_is_opened_and_chosen_from_with_the_keyboard(cx: &mut TestAppContext) {
        let cx = open(
            System {
                glass: false,
                ..MAC
            },
            cx,
        );
        assert_eq!(
            cx.update(|_, cx| chosen(cx).0),
            Backdrop::Blur,
            "no glass here"
        );
        assert_eq!(stored(cx).0, Backdrop::Glass, "the word stays");
        cx.update(|window, cx| window.focus_next(cx));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        cx.simulate_keystrokes("down enter");
        assert_eq!(stored(cx).0, Backdrop::Solid, "the first of the list");
    }

    #[gpui::test]
    fn locked_controls_take_neither_the_mouse_nor_the_keyboard(cx: &mut TestAppContext) {
        let system = System {
            increase_contrast: true,
            ..MAC
        };
        let cx = open(system, cx);
        let before = stored(cx);
        for (share, place) in [(0.4, "the thumb"), (0.0, "the track")] {
            press(share, cx);
            let focused = cx.update(|window, cx| window.focused(cx).is_some());
            assert!(!focused, "{place}");
            cx.simulate_keystrokes("home");
        }
        cx.update(|window, cx| window.focus_next(cx));
        cx.simulate_keystrokes("home enter down enter");
        let button = cx.debug_bounds("window-background").unwrap().center();
        cx.simulate_click(button, Modifiers::default());
        cx.simulate_keystrokes("down enter");
        assert_eq!(stored(cx), before);
    }
}
