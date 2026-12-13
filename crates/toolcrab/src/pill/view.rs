//! The pill's window: one row of buttons (`act::buttons`) in a `PopupWindow` that never takes
//! the focus, in the theme's popover colours. Its size is laid out from the titles' widths in
//! the current language before the frame is placed (`WindowSink::size`).

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{App, Context, SharedString, Window, div, px};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{ActiveTheme, Icon, Sizable, h_flex};
use toolcrab_core::selection::{Inbox, PressEngine};
use toolcrab_ui::i18n;
use toolcrab_ui::panel::PopupWindow;

use super::act::{self, Clicks, OpenBoard, PillButton};
use super::{Closed, Events, PillSink, PillSource, Shown, log_closed, log_shown};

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

/// The pill's border, each side.
const BORDER: f64 = 1.0;

/// A button as laid out: its title in the language shown and its width.
#[derive(Clone)]
pub struct Laid {
    pub button: PillButton,
    pub title: SharedString,
    pub width: f64,
}

/// The pill's buttons as laid out, and the pill's size for them.
pub struct Layout {
    pub buttons: Vec<Laid>,
    pub size: (f64, f64),
}

/// Lays `buttons` out with their titles in `locale`, each as wide as its icon and its title
/// measured in the theme's font, so no title is cut.
pub fn layout(buttons: Vec<PillButton>, locale: &str, metrics: &Metrics, cx: &App) -> Layout {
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
    pub fn new(layout: Layout, metrics: &'static Metrics, clicks: Clicks) -> Self {
        Self {
            buttons: layout.buttons,
            metrics,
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

    /// The layout of the pill's buttons now, in the current language.
    fn layout_now(cx: &App) -> Layout {
        let buttons = act::buttons(act::registered_actions(cx), cx);
        layout(buttons, &i18n::locale(), &COMPACT, cx)
    }

    /// The view `shown` gets; `None` for a source the pill does not serve yet.
    pub fn view(
        &mut self,
        shown: &Shown,
        inbox: &Inbox,
        events: &Events,
        cx: &App,
    ) -> Option<PillView> {
        let layout = self.laid.take().unwrap_or_else(|| Self::layout_now(cx));
        if let PillSource::CanCopy(_) = shown.source {
            log::debug!(
                "pill: gesture {}, the app's Copy is not served yet",
                shown.gestures
            );
            return None;
        }
        let clicks = Clicks {
            gestures: shown.gestures,
            pid: shown.pid,
            source: shown.source.clone(),
            inbox: inbox.clone(),
            events: events.clone(),
            board: self.board.clone(),
        };
        Some(PillView::new(layout, &COMPACT, clicks))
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
        _: &PressEngine,
        inbox: &Inbox,
        events: &Events,
        cx: &mut App,
    ) {
        log_shown(&shown);
        match self.view(&shown, inbox, events, cx) {
            Some(view) => {
                let view = cx.new(|_| view);
                self.popup.show(shown.frame, view.into(), "pill", cx);
            }
            None => self.popup.close(cx),
        }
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
    fn every_title_fits_its_button_in_every_language(cx: &mut TestAppContext) {
        let (ready, runs) = (Rc::new(Cell::new(true)), Runs::default());
        cx.update(gpui_component::init);
        let locales = i18n::available();
        assert_eq!(locales.len(), 12);
        for locale in locales {
            let laid = cx.update(|cx| layout(two_buttons(&ready, &runs), locale, &COMPACT, cx));
            let size = laid.size;
            let widths: Vec<f64> = laid.buttons.iter().map(|laid| laid.width).collect();
            for button in &laid.buttons {
                assert_ne!(button.title.as_ref(), button.button.title_key(), "{locale}");
            }
            let (clicks, _receiver, _listener) =
                clicks(text_source("one two"), Writes::default().open());
            let (_, window) = cx.add_window_view(|_, cx| Frame {
                size,
                pill: cx.new(|_| PillView::new(laid, &COMPACT, clicks)),
            });
            window.run_until_parked();
            let right = size.0 - COMPACT.gap - BORDER;
            for (selector, width) in ["pill-a.read", "pill-pill.copy"].into_iter().zip(widths) {
                let bounds = window.debug_bounds(selector).expect("drawn");
                assert_eq!(f64::from(f32::from(bounds.size.width)), width, "{locale}");
                assert_eq!(f32::from(bounds.size.height), 28.0, "{locale}");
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
            pill: cx.new(|_| PillView::new(laid, &COMPACT, clicks)),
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
    fn the_apps_copy_gets_no_window_yet(cx: &mut TestAppContext) {
        capture_logs();
        let (clicks, _receiver, _listener) = clicks(text_source("x"), Writes::default().open());
        let (inbox, events) = (clicks.inbox, clicks.events);
        let can_copy = PillSource::CanCopy(offer(None));
        cx.update(|cx| {
            gpui_component::init(cx);
            let mut sink = WindowSink::new(Writes::default().open());
            sink.size(&can_copy, cx);
            assert!(
                sink.view(&shown(can_copy.clone()), &inbox, &events, cx)
                    .is_none()
            );
            assert!(
                sink.view(&shown(text_source("x")), &inbox, &events, cx)
                    .is_some()
            );
            let before = failed_shows();
            sink.show(
                shown(can_copy),
                &PressEngine::default(),
                &inbox,
                &events,
                cx,
            );
            assert_eq!(failed_shows(), before, "no window tried");
            let mut sink = WindowSink::new(Writes::default().open());
            sink.show(
                shown(text_source("x")),
                &PressEngine::default(),
                &inbox,
                &events,
                cx,
            );
            assert_eq!(failed_shows(), before + 1, "one tried for a text");
        });
        assert!(
            logged()
                .iter()
                .any(|line| line == "pill: gesture 3, the app's Copy is not served yet")
        );
    }
}
