//! The pill's window: one row of buttons (`act::buttons`) in a `PopupWindow` that never takes
//! the focus, in the theme's popover colours. Its size is laid out from the titles' widths in
//! the current language before the frame is placed (`WindowSink::size`).

use std::cell::Cell;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{App, Context, SharedString, Window, div, px};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{ActiveTheme, Icon, Sizable, h_flex};
use toolcrab_core::selection::{Inbox, PressEngine};
use toolcrab_ui::i18n;
use toolcrab_ui::panel::PopupWindow;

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

/// A button as laid out: its title in the language shown and its width.
#[derive(Clone)]
pub struct Laid {
    pub button: PillButton,
    pub title: SharedString,
    pub width: f64,
}

/// The pill's buttons as laid out in `metrics`, and the pill's size for them.
pub struct Layout {
    pub buttons: Vec<Laid>,
    pub metrics: &'static Metrics,
    pub size: (f64, f64),
}

/// Lays `buttons` out with their titles in `locale`, each as wide as its icon and its title
/// measured in the theme's font, so no title is cut.
pub fn layout(
    buttons: Vec<PillButton>,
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
    let gaps = (laid.len() + 1) as f64 * metrics.gap;
    let width = laid.iter().map(|laid| laid.width).sum::<f64>() + gaps + 2.0 * BORDER;
    let height = metrics.button + 2.0 * metrics.gap + 2.0 * BORDER;
    Layout {
        buttons: laid,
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

/// The pill's view: its buttons in one row. No `Debug`: its clicks hold the selected text.
pub struct PillView {
    buttons: Vec<Laid>,
    metrics: &'static Metrics,
    clicks: Rc<Clicks>,
}

impl PillView {
    pub fn new(layout: Layout, clicks: Clicks) -> Self {
        Self {
            buttons: layout.buttons,
            metrics: layout.metrics,
            clicks: Rc::new(clicks),
        }
    }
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

    /// The layout of the pill's buttons now, in the current language and the size set.
    fn layout_now(cx: &App) -> Layout {
        let buttons = act::buttons(act::registered_actions(cx), cx);
        let metrics = settings::read(cx).button_size.metrics();
        layout(buttons, &i18n::locale(), metrics, cx)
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

    use super::super::test_support::{Runs, Writes, action, clicked, clicks, offer, text_source};
    use super::*;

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
            let one = layout(vec![PillButton::Copy], "en", &COMPACT, cx);
            let two = layout(two_buttons(&ready, &runs), "en", &COMPACT, cx);
            assert_eq!(one.size.1, 36.0, "28 pt buttons inside");
            assert_eq!(two.size.1, one.size.1);
            assert!(two.size.0 > one.size.0 + two.buttons[0].width);
        });
    }

    #[gpui::test]
    fn every_title_fits_its_button_in_every_language_and_size(cx: &mut TestAppContext) {
        let (ready, runs) = (Rc::new(Cell::new(true)), Runs::default());
        cx.update(gpui_component::init);
        let locales = i18n::available();
        assert_eq!(locales.len(), 12);
        for (locale, metrics) in locales
            .iter()
            .flat_map(|locale| [(locale, &COMPACT), (locale, &LARGE)])
        {
            let laid = cx.update(|cx| layout(two_buttons(&ready, &runs), locale, metrics, cx));
            let size = laid.size;
            let widths: Vec<f64> = laid.buttons.iter().map(|laid| laid.width).collect();
            for button in &laid.buttons {
                assert_ne!(button.title.as_ref(), button.button.title_key(), "{locale}");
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
        }
    }

    #[gpui::test]
    fn a_first_click_on_copy_closes_the_pill_and_copies(cx: &mut TestAppContext) {
        let board = Writes::default();
        let (clicks, mut receiver, _listener) = clicks(text_source("one two"), board.open());
        let laid = cx.update(|cx| {
            gpui_component::init(cx);
            layout(vec![PillButton::Copy], "en", &COMPACT, cx)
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
