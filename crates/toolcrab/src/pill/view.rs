//! The pill's window: one row in a `PopupWindow` that never takes the focus, in the theme's
//! popover colours: the buttons (`act::buttons`); after a divider a mark and an icon-only toggle
//! per quick action that can run (`act::toggles`); after another divider an icon-only Close.
//! Its size is laid out from the titles' widths in the current language before the frame is
//! placed (`WindowSink::size`).

use std::cell::Cell;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{App, Context, SharedString, Window, div, px};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{ActiveTheme, Icon, Selectable, Sizable, h_flex};
use toolcrab_clipboard::QuickAction;
use toolcrab_core::selection::{Inbox, PressEngine};
use toolcrab_ui::panel::PopupWindow;
use toolcrab_ui::{Lucide, i18n, key, tooltip};

use super::act::{self, Clicks, OpenBoard, PillButton};
use super::{Closed, Events, PillSink, PillSource, Shown, log_closed, log_shown, settings};

/// The measures of one pill size, in points.
pub struct Metrics {
    /// A button's height.
    pub button: f64,
    /// A button's padding left and right of its content.
    pub pad: f64,
    pub icon: f64,
    /// Between a button's icon and its title.
    pub icon_gap: f64,
    /// The titles' font size.
    pub text: f64,
    /// Between the buttons, and between them and the border.
    pub gap: f64,
    /// The pill's corner radius.
    pub radius: f64,
}

/// The compact pill.
pub const COMPACT: Metrics = Metrics {
    button: 28.0,
    pad: 8.0,
    icon: 14.0,
    icon_gap: 4.0,
    text: 13.0,
    gap: 3.0,
    radius: 10.0,
};

/// The large pill: about one and a half times `COMPACT`, its titles a little smaller than that.
pub const LARGE: Metrics = Metrics {
    button: 44.0,
    pad: 12.0,
    icon: 20.0,
    icon_gap: 6.0,
    text: 17.0,
    gap: 4.0,
    radius: 14.0,
};

/// The pill's border, each side.
const BORDER: f64 = 1.0;
/// The width of the lines between the buttons, the toggles and Close.
const DIVIDER: f64 = 1.0;
/// The id of the Close button.
const CLOSE: &str = "pill.close";

/// A button as laid out: its title in the language shown and its width.
#[derive(Clone)]
pub struct Laid {
    pub button: PillButton,
    pub title: SharedString,
    pub width: f64,
}

/// A quick action's toggle: a square of the button height.
#[derive(Clone)]
pub struct Toggle {
    pub action: QuickAction,
    /// What a click does, for its tooltip and its accessibility label.
    pub label: SharedString,
}

/// The pill's buttons, toggles and Close as laid out in `metrics`, and the pill's size for
/// them.
pub struct Layout {
    pub buttons: Vec<Laid>,
    pub toggles: Vec<Toggle>,
    /// Close's accessibility label and tooltip.
    pub close: SharedString,
    pub metrics: &'static Metrics,
    pub size: (f64, f64),
}

/// Lays `buttons` out with their titles in `locale`, each as wide as its icon and its title
/// measured in the theme's font, so no title is cut; then, with any `toggles`, a divider, the
/// mark and a square per toggle; then a divider and a square Close.
pub fn layout(
    buttons: Vec<PillButton>,
    toggles: Vec<QuickAction>,
    locale: &str,
    metrics: &'static Metrics,
    cx: &App,
) -> Layout {
    let laid: Vec<Laid> = buttons
        .into_iter()
        .map(|button| {
            let title = i18n::text_in(locale, button.title_key(), &[]);
            // A point more than measured: a fraction short would cut the title.
            let width = 2.0 * metrics.pad
                + metrics.icon
                + metrics.icon_gap
                + title_width(&title, metrics, cx)
                + 1.0;
            Laid {
                button,
                title: title.into(),
                width,
            }
        })
        .collect();
    let toggles: Vec<Toggle> = toggles
        .into_iter()
        .map(|action| {
            let name = i18n::text_in(locale, action.label_key(), &[]);
            let label = i18n::text_in(locale, key!("pill.quick_action"), &[("action", &name)]);
            Toggle {
                action,
                label: label.into(),
            }
        })
        .collect();
    let quick = if toggles.is_empty() {
        Vec::new()
    } else {
        [DIVIDER, metrics.icon]
            .into_iter()
            .chain(toggles.iter().map(|_| metrics.button))
            .collect()
    };
    let widths: Vec<f64> = laid
        .iter()
        .map(|laid| laid.width)
        .chain(quick)
        .chain([DIVIDER, metrics.button])
        .collect();
    let gaps = (widths.len() + 1) as f64 * metrics.gap;
    let width = widths.iter().sum::<f64>() + gaps + 2.0 * BORDER;
    let height = metrics.button + 2.0 * metrics.gap + 2.0 * BORDER;
    Layout {
        buttons: laid,
        toggles,
        close: i18n::text_in(locale, key!("menus.window.close"), &[]).into(),
        metrics,
        size: (width.ceil(), height),
    }
}

/// The width of `title` in the theme's font at the titles' size, rounded up: the sum of each
/// char shaped alone, which kerning only narrows.
fn title_width(title: &str, metrics: &Metrics, cx: &App) -> f64 {
    let text_system = cx.text_system();
    let font = text_system.resolve_font(&gpui::font(cx.theme().font_family.clone()));
    let size = px(metrics.text as f32);
    let width: f32 = title
        .chars()
        .map(|ch| f32::from(text_system.layout_width(font, size, ch)))
        .sum();
    f64::from(width.ceil())
}

/// The pill's view: its row as laid out. No `Debug`: its clicks hold the selected text.
pub struct PillView {
    buttons: Vec<Laid>,
    toggles: Vec<Toggle>,
    close: SharedString,
    metrics: &'static Metrics,
    clicks: Rc<Clicks>,
}

impl PillView {
    pub fn new(layout: Layout, clicks: Clicks) -> Self {
        Self {
            buttons: layout.buttons,
            toggles: layout.toggles,
            close: layout.close,
            metrics: layout.metrics,
            clicks: Rc::new(clicks),
        }
    }
}

/// An icon-only square button of `metrics`, labelled and with a tooltip.
fn square(id: String, icon: Lucide, label: &SharedString, metrics: &Metrics) -> Button {
    Button::new(SharedString::from(id))
        .ghost()
        .small()
        .w(px(metrics.button as f32))
        .h(px(metrics.button as f32))
        .p_0()
        .accessibility_label(label.clone())
        .tooltip(tooltip::text(label))
        .child(Icon::from(icon).size(px(metrics.icon as f32)).flex_none())
}

/// The thin line between the groups of the row.
fn divider(metrics: &Metrics, cx: &App) -> gpui::Div {
    div()
        .flex_none()
        .w(px(DIVIDER as f32))
        .h(px(metrics.icon as f32))
        .bg(cx.theme().border)
}

impl Render for PillView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let metrics = self.metrics;
        let theme = cx.theme();
        let buttons = self.buttons.iter().map(|laid| {
            let (clicks, button) = (self.clicks.clone(), laid.button.clone());
            let id = laid.button.id();
            let content = h_flex()
                .gap(px(metrics.icon_gap as f32))
                .child(
                    Icon::from(laid.button.icon())
                        .size(px(metrics.icon as f32))
                        .flex_none(),
                )
                .child(
                    div()
                        .flex_none()
                        .whitespace_nowrap()
                        .text_size(px(metrics.text as f32))
                        .child(laid.title.clone()),
                );
            div()
                .flex_none()
                .debug_selector(|| format!("pill-{id}"))
                .child(
                    Button::new(id)
                        .ghost()
                        .small()
                        .h(px(metrics.button as f32))
                        .w(px(laid.width as f32))
                        .px(px(metrics.pad as f32))
                        .accessibility_label(laid.title.clone())
                        .child(content)
                        .on_click(move |_, _, cx| clicks.click(&button, cx)),
                )
        });
        let active = (!self.toggles.is_empty()).then(|| act::quick_action(cx));
        let quick = active.map(|active| {
            let toggles = self.toggles.iter().map(|toggle| {
                let (clicks, action) = (self.clicks.clone(), toggle.action);
                let id = format!("pill.quick.{}", action.as_config());
                div()
                    .flex_none()
                    .debug_selector(|| format!("pill-{id}"))
                    .child(
                        square(id.clone(), action.icon(), &toggle.label, metrics)
                            .selected(active == action)
                            .on_click(move |_, _, cx| clicks.toggle(action, cx)),
                    )
            });
            let mark = div()
                .flex_none()
                .debug_selector(|| "pill-mark".into())
                .text_color(theme.muted_foreground)
                .child(Icon::from(Lucide::Zap).size(px(metrics.icon as f32)));
            [
                divider(metrics, cx).into_any_element(),
                mark.into_any_element(),
            ]
            .into_iter()
            .chain(toggles.map(IntoElement::into_any_element))
            .collect::<Vec<_>>()
        });
        let clicks = self.clicks.clone();
        let close = div()
            .flex_none()
            .debug_selector(|| format!("pill-{CLOSE}"))
            .child(
                square(CLOSE.into(), Lucide::X, &self.close, metrics)
                    .on_click(move |_, _, _| clicks.dismiss()),
            );
        h_flex()
            .size_full()
            .p(px(metrics.gap as f32))
            .gap(px(metrics.gap as f32))
            .rounded(px(metrics.radius as f32))
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .children(buttons)
            .children(quick.into_iter().flatten())
            .child(divider(metrics, cx))
            .child(close)
    }
}

/// The pill in its window.
pub struct WindowSink {
    popup: PopupWindow,
    board: OpenBoard,
    /// What the last `size` laid out, for the `show` that follows it.
    laid: Option<Layout>,
}

impl WindowSink {
    pub fn new(board: OpenBoard) -> Self {
        Self {
            popup: PopupWindow::default(),
            board,
            laid: None,
        }
    }

    /// The layout of the pill now: its buttons and toggles, in the current language and the
    /// size set.
    fn layout_now(cx: &App) -> Layout {
        let buttons = act::buttons(act::registered_actions(cx), cx);
        let metrics = settings::read(cx).button_size.metrics();
        layout(buttons, act::toggles(cx), &i18n::locale(), metrics, cx)
    }

    /// The view `shown` gets; `engine` and `inbox` fetch the text of an offered Copy.
    pub fn view(
        &mut self,
        shown: &Shown,
        engine: &PressEngine,
        inbox: &Inbox,
        events: &Events,
        cx: &App,
    ) -> PillView {
        let layout = self.laid.take().unwrap_or_else(|| Self::layout_now(cx));
        let clicks = Clicks {
            gestures: shown.gestures,
            pid: shown.pid,
            source: shown.source.clone(),
            inbox: inbox.clone(),
            events: events.clone(),
            board: self.board.clone(),
            engine: engine.clone(),
            acted: Cell::new(false),
        };
        PillView::new(layout, clicks)
    }
}

impl PillSink for WindowSink {
    fn size(&mut self, _: &PillSource, cx: &App) -> (f64, f64) {
        let layout = Self::layout_now(cx);
        let size = layout.size;
        self.laid = Some(layout);
        size
    }

    fn show(
        &mut self,
        shown: Shown,
        engine: &PressEngine,
        inbox: &Inbox,
        events: &Events,
        cx: &mut App,
    ) {
        log_shown(&shown);
        let view = self.view(&shown, engine, inbox, events, cx);
        let view = cx.new(|_| view);
        self.popup.show(shown.frame, view.into(), "pill", cx);
    }

    fn close(&mut self, closed: Closed, cx: &mut App) {
        log_closed(&closed);
        self.popup.close(cx);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
    use toolcrab_core::Settings;
    use toolcrab_core::selection::CopiedState;
    use toolcrab_core::testing::{capture_logs, logged};
    use toolcrab_platform::ScreenRect;

    use super::super::test_support::{
        Runs, Writes, action, clicked, clicks, install_host, offer, register, stored, text_source,
    };
    use super::*;
    use toolcrab_ui::feature::read_given;

    /// A window of the pill's size holding it.
    struct Frame {
        size: (f64, f64),
        pill: Entity<PillView>,
    }

    impl Render for Frame {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .w(px(self.size.0 as f32))
                .h(px(self.size.1 as f32))
                .child(self.pill.clone())
        }
    }

    fn two_buttons(ready: &Rc<Cell<bool>>, runs: &Runs) -> Vec<PillButton> {
        vec![
            PillButton::Action(action("a.read", ready, runs)),
            PillButton::Copy,
        ]
    }

    #[gpui::test]
    fn the_pill_grows_with_its_buttons(cx: &mut TestAppContext) {
        let (ready, runs) = (Rc::new(Cell::new(true)), Runs::default());
        cx.update(|cx| {
            gpui_component::init(cx);
            let one = layout(vec![PillButton::Copy], Vec::new(), "en", &COMPACT, cx);
            let two = layout(two_buttons(&ready, &runs), Vec::new(), "en", &COMPACT, cx);
            assert_eq!(one.size.1, 36.0, "28 pt buttons inside");
            assert_eq!(two.size.1, one.size.1);
            assert!(two.size.0 > one.size.0 + two.buttons[0].width);
        });
    }

    #[gpui::test]
    fn every_title_fits_its_button_in_every_language_and_size(cx: &mut TestAppContext) {
        let (ready, runs) = (Rc::new(Cell::new(true)), Runs::default());
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::settings::store_for_test(cx, Settings::default());
        });
        let locales = i18n::available();
        assert_eq!(locales.len(), 12);
        for (locale, metrics) in locales
            .iter()
            .flat_map(|locale| [(locale, &COMPACT), (locale, &LARGE)])
        {
            let toggles = vec![QuickAction::Copy, QuickAction::ReadAloud];
            let laid =
                cx.update(|cx| layout(two_buttons(&ready, &runs), toggles, locale, metrics, cx));
            let size = laid.size;
            let widths: Vec<f64> = laid.buttons.iter().map(|laid| laid.width).collect();
            for button in &laid.buttons {
                assert_ne!(button.title.as_ref(), button.button.title_key(), "{locale}");
            }
            let close_key = key!("menus.window.close");
            assert_ne!(laid.close.as_ref(), close_key, "{locale}");
            assert_eq!(laid.toggles.len(), 2);
            for toggle in &laid.toggles {
                let label = toggle.label.as_ref();
                assert!(!label.contains("pill.quick_action") && !label.contains("%{"));
                let name = i18n::text_in(locale, toggle.action.label_key(), &[]);
                assert!(label.contains(&name), "{locale}: {label}");
            }
            let (clicks, _receiver, _listener) =
                clicks(text_source("one two"), Writes::default().open());
            let (_, window) = cx.add_window_view(|_, cx| Frame {
                size,
                pill: cx.new(|_| PillView::new(laid, clicks)),
            });
            window.run_until_parked();
            let right = size.0 - metrics.gap - BORDER;
            for (selector, width) in ["pill-a.read", "pill-pill.copy"].into_iter().zip(widths) {
                let bounds = window.debug_bounds(selector).expect("drawn");
                assert_eq!(f64::from(f32::from(bounds.size.width)), width, "{locale}");
                assert_eq!(
                    f64::from(f32::from(bounds.size.height)),
                    metrics.button,
                    "{locale}"
                );
                assert!(
                    f64::from(f32::from(bounds.right())) <= right + 0.5,
                    "{locale}: {selector} inside the pill"
                );
            }
            for selector in [
                "pill-pill.quick.copy",
                "pill-pill.quick.read_aloud",
                "pill-pill.close",
            ] {
                let bounds = window.debug_bounds(selector).expect("drawn");
                let side = (bounds.size.width, bounds.size.height);
                let side = (f64::from(f32::from(side.0)), f64::from(f32::from(side.1)));
                assert_eq!(
                    side,
                    (metrics.button, metrics.button),
                    "{locale}: {selector}"
                );
            }
            let mark = window.debug_bounds("pill-mark").expect("drawn");
            assert_eq!(f64::from(f32::from(mark.size.width)), metrics.icon);
            let close = window.debug_bounds("pill-pill.close").expect("drawn");
            assert!(
                (f64::from(f32::from(close.right())) - right).abs() <= 0.5,
                "{locale}: Close ends the row, the size counted every element"
            );
        }
    }

    /// Clicks the centre of the element drawn as `selector`.
    fn click_on(window: &mut VisualTestContext, selector: &'static str) {
        let at = window.debug_bounds(selector).expect("drawn").center();
        window.simulate_click(at, Modifiers::none());
        window.run_until_parked();
    }

    fn selected_quick_action(window: &mut VisualTestContext) -> QuickAction {
        window.update(|_, cx| act::quick_action(cx))
    }

    #[gpui::test]
    fn a_toggle_click_switches_the_quick_action_and_leaves_the_pill_to_act(
        cx: &mut TestAppContext,
    ) {
        capture_logs();
        let (ready, runs, board) = (Rc::new(Cell::new(true)), Runs::default(), Writes::default());
        let (clicks, mut receiver, _listener) = clicks(text_source("one two"), board.open());
        let laid = cx.update(|cx| {
            gpui_component::init(cx);
            crate::settings::store_for_test(cx, Settings::default());
            install_host(cx);
            layout(
                two_buttons(&ready, &runs),
                act::toggles(cx),
                "en",
                &COMPACT,
                cx,
            )
        });
        assert_eq!(laid.toggles.len(), 1, "Copy, with the Clipboard module on");
        assert_eq!(laid.toggles[0].label.as_ref(), "Copy every selection");
        let size = laid.size;
        let pill = cx.new(|_| PillView::new(laid, clicks));
        let (_, window) = cx.add_window_view(|_, _| Frame {
            size,
            pill: pill.clone(),
        });
        window.run_until_parked();
        click_on(window, "pill-pill.quick.copy");
        assert_eq!(selected_quick_action(window), QuickAction::Copy);
        click_on(window, "pill-pill.quick.copy");
        assert_eq!(selected_quick_action(window), QuickAction::Nothing);
        let word = |word: &str| ("selection.quick_action".to_owned(), serde_json::json!(word));
        assert_eq!(
            window.update(|_, cx| stored(cx)),
            [word("copy"), word("nothing")]
        );
        assert!(receiver.try_recv().is_err(), "no Clicked, the pill stays");
        assert!(!window.update(|_, cx| pill.read(cx).clicks.acted.get()));
        let lines = logged();
        for line in [
            "pill: gesture 0 quick action nothing -> copy",
            "pill: gesture 0 quick action copy -> nothing",
        ] {
            assert!(lines.iter().any(|logged| logged.contains(line)), "{line}");
        }
        click_on(window, "pill-pill.copy");
        assert!(clicked(&mut receiver), "a button still acts");
        assert_eq!(board.written(), [("one two".into(), false, false)]);
    }

    #[gpui::test]
    fn read_aloud_is_offered_only_while_its_action_is_ready(cx: &mut TestAppContext) {
        let (ready, runs) = (Rc::new(Cell::new(false)), Runs::default());
        let offered = |cx: &mut TestAppContext| cx.update(|cx| act::toggles(cx));
        let with = |module_on: bool| {
            let mut settings = Settings::default();
            settings
                .features
                .insert(toolcrab_read_aloud::ID.into(), module_on);
            settings
        };
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::settings::store_for_test(cx, with(true));
        });
        assert_eq!(offered(cx), [QuickAction::Copy], "no registered action");
        cx.update(|cx| register(vec![action(read_given::ID, &ready, &runs)], cx));
        assert_eq!(
            offered(cx),
            [QuickAction::Copy],
            "its voice model is not ready"
        );
        ready.set(true);
        assert_eq!(offered(cx), [QuickAction::Copy, QuickAction::ReadAloud]);
        cx.update(|cx| crate::settings::store_for_test(cx, with(false)));
        assert_eq!(offered(cx), [QuickAction::Copy], "its module is off");
        cx.update(|cx| {
            crate::settings::store_for_test(cx, with(true));
            register(vec![action("a.read", &ready, &runs)], cx);
        });
        assert_eq!(offered(cx), [QuickAction::Copy], "another ready action");
        assert!(runs.borrow().is_empty());
    }

    #[gpui::test]
    fn the_toggles_take_turns_and_a_click_on_the_active_one_turns_it_off(cx: &mut TestAppContext) {
        let (ready, runs, board) = (Rc::new(Cell::new(true)), Runs::default(), Writes::default());
        let (clicks, mut receiver, _listener) = clicks(text_source("one two"), board.open());
        let laid = cx.update(|cx| {
            gpui_component::init(cx);
            crate::settings::store_for_test(cx, Settings::default());
            install_host(cx);
            register(vec![action(read_given::ID, &ready, &runs)], cx);
            layout(
                two_buttons(&ready, &runs),
                act::toggles(cx),
                "en",
                &COMPACT,
                cx,
            )
        });
        let labels: Vec<&str> = laid
            .toggles
            .iter()
            .map(|toggle| toggle.label.as_ref())
            .collect();
        assert_eq!(
            labels,
            ["Copy every selection", "Read aloud every selection"]
        );
        let size = laid.size;
        let (_, window) = cx.add_window_view(|_, cx| Frame {
            size,
            pill: cx.new(|_| PillView::new(laid, clicks)),
        });
        window.run_until_parked();
        let (copy, read) = ("pill-pill.quick.copy", "pill-pill.quick.read_aloud");
        for (selector, then) in [
            (read, QuickAction::ReadAloud),
            (copy, QuickAction::Copy),
            (copy, QuickAction::Nothing),
            (read, QuickAction::ReadAloud),
            (read, QuickAction::Nothing),
        ] {
            click_on(window, selector);
            assert_eq!(selected_quick_action(window), then, "{selector}");
        }
        let word = |word: &str| ("selection.quick_action".to_owned(), serde_json::json!(word));
        assert_eq!(
            window.update(|_, cx| stored(cx)),
            [
                word("read_aloud"),
                word("copy"),
                word("nothing"),
                word("read_aloud"),
                word("nothing")
            ]
        );
        assert!(receiver.try_recv().is_err(), "no Clicked, the pill stays");
        assert!(runs.borrow().is_empty(), "nothing is read by itself");
        assert!(board.written().is_empty());
    }

    #[gpui::test]
    fn a_close_click_dismisses_the_pill_and_acts_on_nothing(cx: &mut TestAppContext) {
        let (ready, runs, board) = (Rc::new(Cell::new(true)), Runs::default(), Writes::default());
        let (clicks, mut receiver, _listener) = clicks(text_source("one two"), board.open());
        let laid = cx.update(|cx| {
            gpui_component::init(cx);
            layout(two_buttons(&ready, &runs), Vec::new(), "en", &COMPACT, cx)
        });
        let size = laid.size;
        let (_, window) = cx.add_window_view(|_, cx| Frame {
            size,
            pill: cx.new(|_| PillView::new(laid, clicks)),
        });
        window.run_until_parked();
        assert!(window.debug_bounds("pill-mark").is_none(), "no toggle");
        click_on(window, "pill-pill.close");
        let got: Vec<bool> = std::iter::from_fn(|| receiver.try_recv().ok())
            .map(|msg| matches!(msg, super::super::Msg::Dismissed))
            .collect();
        assert_eq!(got, [true], "one Dismissed, no Clicked");
        assert!(runs.borrow().is_empty());
        assert!(board.written().is_empty());
    }

    #[gpui::test]
    fn no_toggle_is_offered_while_the_clipboard_module_is_off(cx: &mut TestAppContext) {
        let (clicks, _receiver, _listener) = clicks(text_source("x"), Writes::default().open());
        let (inbox, events, engine) = (clicks.inbox, clicks.events, PressEngine::default());
        cx.update(|cx| {
            gpui_component::init(cx);
            let mut sizes = Vec::new();
            for on in [true, false] {
                let mut settings = Settings::default();
                settings.features.insert("clipboard".into(), on);
                crate::settings::store_for_test(cx, settings);
                let mut sink = WindowSink::new(Writes::default().open());
                sizes.push(sink.size(&text_source("x"), cx).0);
                let view = sink.view(&shown(text_source("x")), &engine, &inbox, &events, cx);
                assert_eq!(view.toggles.len(), usize::from(on), "{on}");
            }
            let quick = DIVIDER + COMPACT.icon + COMPACT.button + 3.0 * COMPACT.gap;
            assert_eq!(sizes[0] - sizes[1], quick, "no toggle, divider nor mark");
        });
    }

    #[gpui::test]
    fn a_first_click_on_copy_closes_the_pill_and_copies(cx: &mut TestAppContext) {
        let board = Writes::default();
        let (clicks, mut receiver, _listener) = clicks(text_source("one two"), board.open());
        let laid = cx.update(|cx| {
            gpui_component::init(cx);
            layout(vec![PillButton::Copy], Vec::new(), "en", &COMPACT, cx)
        });
        let size = laid.size;
        let (_, window): (_, &mut VisualTestContext) = cx.add_window_view(|_, cx| Frame {
            size,
            pill: cx.new(|_| PillView::new(laid, clicks)),
        });
        window.run_until_parked();
        let at = window
            .debug_bounds("pill-pill.copy")
            .expect("drawn")
            .center();
        window.simulate_click(at, Modifiers::none());
        window.run_until_parked();
        assert!(clicked(&mut receiver));
        assert_eq!(board.written(), [("one two".into(), false, false)]);
    }

    fn shown(source: PillSource) -> Shown {
        Shown {
            gestures: 3,
            pid: None,
            source,
            frame: ScreenRect {
                x: 100.0,
                y: 100.0,
                width: 180.0,
                height: 36.0,
            },
            rect_found: false,
            copied: CopiedState::Empty,
        }
    }

    /// The failures to show a pill window logged so far; the test platform cannot place one.
    fn failed_shows() -> usize {
        logged()
            .iter()
            .filter(|line| line.starts_with("cannot show the pill"))
            .count()
    }

    #[gpui::test]
    fn a_read_text_and_the_apps_copy_both_get_the_pills_window(cx: &mut TestAppContext) {
        capture_logs();
        let (clicks, _receiver, _listener) = clicks(text_source("x"), Writes::default().open());
        let (inbox, events, engine) = (clicks.inbox, clicks.events, PressEngine::default());
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::settings::store_for_test(cx, Settings::default());
            for source in [PillSource::CanCopy(offer(None)), text_source("x")] {
                let mut sink = WindowSink::new(Writes::default().open());
                let size = sink.size(&source, cx);
                let view = sink.view(&shown(source.clone()), &engine, &inbox, &events, cx);
                assert_eq!(view.buttons.len(), 1, "Copy");
                assert_eq!(view.clicks.source, source);
                assert!(sink.laid.is_none(), "the view took the layout `size` made");
                assert_eq!(size.1, 36.0);
                let before = failed_shows();
                sink.show(shown(source), &engine, &inbox, &events, cx);
                assert_eq!(failed_shows(), before + 1, "a window tried");
            }
        });
    }

    #[gpui::test]
    fn a_large_size_set_gives_a_taller_pill_of_44_pt_buttons(cx: &mut TestAppContext) {
        let (clicks, _receiver, _listener) = clicks(text_source("x"), Writes::default().open());
        let (inbox, events, engine) = (clicks.inbox, clicks.events, PressEngine::default());
        cx.update(|cx| {
            gpui_component::init(cx);
            let mut large = Settings::default();
            large.set_key(toolcrab_clipboard::SELECTION, "button_size", "large");
            crate::settings::store_for_test(cx, large);
            let mut sink = WindowSink::new(Writes::default().open());
            let size = sink.size(&text_source("x"), cx);
            assert_eq!(size.1, 54.0, "44 pt buttons inside");
            let view = sink.view(&shown(text_source("x")), &engine, &inbox, &events, cx);
            assert_eq!(view.metrics.button, 44.0, "the view of the frame's size");
        });
    }
}
