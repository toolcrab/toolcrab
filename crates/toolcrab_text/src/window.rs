//! The window Translate and Summarize open by a selection: a header with the action's title and
//! a close button over the selected text, read-only and scrolling. There is one at most: the next
//! run moves it and replaces what it shows. It never takes the focus. It closes on its close
//! button, on Escape and when an app other than the selection's comes in front; Escape and app
//! switches are watched only while it shows.

use gpui::prelude::*;
use gpui::{App, Context, Global, ScrollHandle, SharedString, Window, div, px};
use gpui_component::v_flex;
use toolcrab_platform::{ActivationWatch, AppId, Display, HotkeyRegistration, ScreenRect};
use toolcrab_ui::escape::EscapeHold;
use toolcrab_ui::feature::{Given, Origin};
use toolcrab_ui::panel::{self, PopupWindow};
use toolcrab_ui::scroll::ChainScroll as _;
use toolcrab_ui::{t, tokens};

/// The window's size in points.
const SIZE: (f64, f64) = (420.0, 260.0);
/// The least height, in points, it shrinks to where the display has less room by the selection.
const FLOOR: f64 = 120.0;

/// Opens a watch that calls its callback at each event until the result is dropped.
type Open = fn(Box<dyn Fn() + Send>) -> anyhow::Result<Box<dyn HotkeyRegistration>>;

/// What the window asks of the system; fakes in tests.
#[derive(Clone, Copy)]
struct System {
    displays: fn() -> Vec<Display>,
    /// The app in front.
    front: fn() -> Option<AppId>,
    /// Watches Escape (`toolcrab_platform::watch_escape`).
    escape: Open,
    /// Watches activations of apps other than Toolcrab (`toolcrab_platform::watch_activations`).
    activations: Open,
}

/// An activation watch, held as a hold of `EscapeHold`.
struct Activations {
    _watch: Box<dyn ActivationWatch>,
}

impl HotkeyRegistration for Activations {}

fn watch_escape(press: Box<dyn Fn() + Send>) -> anyhow::Result<Box<dyn HotkeyRegistration>> {
    toolcrab_platform::watch_escape(press)
}

fn watch_activations(press: Box<dyn Fn() + Send>) -> anyhow::Result<Box<dyn HotkeyRegistration>> {
    Ok(Box::new(Activations {
        _watch: toolcrab_platform::watch_activations(press)?,
    }))
}

/// The window, a global set where overlay windows are usable. Main thread only.
struct TextWindow {
    system: System,
    window: PopupWindow,
    /// What the window shows while it is to show (also where it could not be opened).
    shown: Option<Shown>,
    /// Escape, held while it shows.
    escape: EscapeHold,
    /// App activations, held while it shows.
    activations: EscapeHold,
}

impl Global for TextWindow {}

/// What the window shows.
struct Shown {
    /// The action that showed it.
    id: &'static str,
    /// The app the text was selected in; `None`: unknown, or no selection.
    app: Option<AppId>,
}

/// How a frame was placed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum By {
    Rect,
    Pointer,
    BottomCentre,
}

impl By {
    fn describe(self) -> &'static str {
        match self {
            By::Rect => "by the selection's rect",
            By::Pointer => "by the pointer",
            By::BottomCentre => "bottom centre",
        }
    }
}

/// The window's frame for a text selected at `origin` (`result_frame`); without an origin, at the
/// bottom centre of the primary display. `None` without a display.
fn place(origin: Option<&Origin>, displays: &[Display]) -> Option<(ScreenRect, By)> {
    let Some(origin) = origin else {
        let anchor = panel::bottom_centre(displays)?;
        return Some((panel::frame(anchor, SIZE), By::BottomCentre));
    };
    let frame = panel::result_frame(origin.rect, origin.pointer, displays, SIZE, FLOOR)?;
    let by = if origin.rect.is_some() {
        By::Rect
    } else {
        By::Pointer
    };
    Some((frame, by))
}

/// A line of the shown text. No `Debug`: it holds the selected text.
struct Paragraph {
    text: SharedString,
    /// An empty line came before it (never for the first one): a gap, drawn as space above it.
    after_gap: bool,
}

/// The paragraphs of `text`: its lines, the empty ones (blank or only spaces) left as gaps.
fn paragraphs(text: &str) -> Vec<Paragraph> {
    let mut split = Vec::new();
    let mut gap = false;
    for line in text.lines() {
        if line.trim().is_empty() {
            gap = !split.is_empty();
            continue;
        }
        split.push(Paragraph {
            text: line.to_owned().into(),
            after_gap: gap,
        });
        gap = false;
    }
    split
}

/// What reaches the window.
enum Event {
    /// Its close button was clicked.
    Button,
    Escape,
    /// An app other than Toolcrab became active; the app in front now, when known.
    Activated(Option<AppId>),
}

/// Why the window closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Why {
    Button,
    Escape,
    OtherApp,
}

impl Why {
    fn describe(self) -> &'static str {
        match self {
            Why::Button => "its close button",
            Why::Escape => "Escape",
            Why::OtherApp => "another app in front",
        }
    }
}

/// Whether `event` closes the window shown for a text selected in `app` (`None`: unknown, or no
/// selection), and why. An activation closes it unless the app in front is known to be `app`.
fn closes(event: &Event, app: Option<&AppId>) -> Option<Why> {
    match event {
        Event::Button => Some(Why::Button),
        Event::Escape => Some(Why::Escape),
        Event::Activated(front) => {
            (app.is_none() || front.as_ref() != app).then_some(Why::OtherApp)
        }
    }
}

/// Makes the window global, closed. Call once, only where overlay windows are usable.
pub(crate) fn install(cx: &mut App) {
    install_with(
        System {
            displays: toolcrab_platform::displays,
            front: toolcrab_platform::frontmost_app,
            escape: watch_escape,
            activations: watch_activations,
        },
        cx,
    );
}

fn install_with(system: System, cx: &mut App) {
    let escape = EscapeHold::new(
        system.escape,
        "Escape cannot close the text window",
        |cx| on(Event::Escape, cx),
        cx,
    );
    let activations = EscapeHold::new(
        system.activations,
        "the text window cannot watch app switches",
        |cx| {
            let front = cx
                .try_global::<TextWindow>()
                .filter(|text| text.shown.is_some())
                .map(|text| (text.system.front)());
            if let Some(front) = front {
                on(Event::Activated(front), cx);
            }
        },
        cx,
    );
    cx.set_global(TextWindow {
        system,
        window: PopupWindow::default(),
        shown: None,
        escape,
        activations,
    });
}

/// Whether the window is installed.
pub(crate) fn installed(cx: &App) -> bool {
    cx.has_global::<TextWindow>()
}

/// Shows `given`'s text under the title `title_key` for the action `id`, by its selection,
/// in place of what the window showed. Without a display it shows nothing. Does not block.
pub(crate) fn show(id: &'static str, title_key: &'static str, given: Given, cx: &mut App) {
    let Some(system) = cx.try_global::<TextWindow>().map(|text| text.system) else {
        return;
    };
    let Some((frame, by)) = place(given.origin.as_ref(), &(system.displays)()) else {
        log::debug!("text window: no display, {id} shows nothing");
        return;
    };
    let chars = given.text.chars().count();
    let view = cx.new(|_| TextView::new(title_key, &given.text));
    log::debug!(
        "text window: shown for {id}, {chars} chars, at {frame:?} {}",
        by.describe()
    );
    let app = given.origin.and_then(|origin| origin.app);
    cx.update_global::<TextWindow, _>(|text, cx| {
        text.window.show(frame, view.into(), "text window", cx);
        text.shown = Some(Shown { id, app });
        text.escape.set(true);
        text.activations.set(true);
    });
}

/// Closes the window when `event` closes it (`closes`); an event while it does not show, such as
/// a press queued before it hid, does nothing.
fn on(event: Event, cx: &mut App) {
    let Some(text) = cx.try_global::<TextWindow>() else {
        return;
    };
    let Some(shown) = &text.shown else {
        return;
    };
    let Some(why) = closes(&event, shown.app.as_ref()) else {
        return;
    };
    let id = shown.id;
    cx.update_global::<TextWindow, _>(|text, cx| {
        text.window.close(cx);
        text.shown = None;
        text.escape.set(false);
        text.activations.set(false);
    });
    log::debug!("text window: closed for {id} by {}", why.describe());
}

/// The window's content. No `Debug`: it holds the selected text.
struct TextView {
    title: SharedString,
    /// Split once, when the text is given.
    paragraphs: Vec<Paragraph>,
    scroll: ScrollHandle,
}

impl TextView {
    fn new(title_key: &'static str, text: &str) -> Self {
        Self {
            title: t!(title_key).into(),
            paragraphs: paragraphs(text),
            scroll: ScrollHandle::new(),
        }
    }
}

impl Render for TextView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let close = t!("menus.window.close");
        let header = toolcrab_ui::panel_top_row()
            .pl_3()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .debug_selector(|| "text-window-title".into())
                    .child(self.title.clone()),
            )
            .child(
                toolcrab_ui::panel_close_button("text-window-close", close.clone())
                    .tooltip(toolcrab_ui::tooltip::text(close))
                    .on_click(|_, _, cx| on(Event::Button, cx)),
            );
        let body = div()
            .id("text-window-text")
            .flex_1()
            .min_h_0()
            .child(
                v_flex()
                    .px_3()
                    .pb_3()
                    .text_size(px(tokens::TEXT_BODY))
                    .children(self.paragraphs.iter().enumerate().map(|(at, paragraph)| {
                        div()
                            .debug_selector(move || format!("text-window-paragraph-{at}"))
                            .when(paragraph.after_gap, |line| line.mt_2())
                            .child(paragraph.text.clone())
                    })),
            )
            .overflow_y_chained()
            .track_scroll(&self.scroll)
            .scrollbar();
        toolcrab_ui::popup_surface(v_flex().size_full(), px(tokens::RADIUS_PANEL), cx)
            .child(header)
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::thread::LocalKey;

    use gpui::TestAppContext;
    use toolcrab_platform::{DisplayId, Editability};

    use super::*;
    use crate::ui_contract::{summarize, translate};

    type Press = Box<dyn Fn() + Send>;

    thread_local! {
        static ESCAPES: RefCell<Vec<Press>> = RefCell::default();
        static ACTIVATIONS: RefCell<Vec<Press>> = RefCell::default();
        static ESCAPE_LIVE: Cell<usize> = const { Cell::new(0) };
        static ACTIVATION_LIVE: Cell<usize> = const { Cell::new(0) };
        static FRONT: RefCell<Option<AppId>> = const { RefCell::new(None) };
    }

    /// A fake watch; dropping it counts it gone.
    struct Held(&'static LocalKey<Cell<usize>>);

    impl HotkeyRegistration for Held {}

    impl Drop for Held {
        fn drop(&mut self) {
            self.0.with(|live| live.set(live.get() - 1));
        }
    }

    fn hold(
        live: &'static LocalKey<Cell<usize>>,
        presses: &'static LocalKey<RefCell<Vec<Press>>>,
        press: Press,
    ) -> anyhow::Result<Box<dyn HotkeyRegistration>> {
        live.with(|live| live.set(live.get() + 1));
        presses.with(|presses| presses.borrow_mut().push(press));
        Ok(Box::new(Held(live)))
    }

    fn fake_escape(press: Press) -> anyhow::Result<Box<dyn HotkeyRegistration>> {
        hold(&ESCAPE_LIVE, &ESCAPES, press)
    }

    fn fake_activations(press: Press) -> anyhow::Result<Box<dyn HotkeyRegistration>> {
        hold(&ACTIVATION_LIVE, &ACTIVATIONS, press)
    }

    fn fake_front() -> Option<AppId> {
        FRONT.with(|front| front.borrow().clone())
    }

    /// The watches held now: Escape's, the activations'.
    fn live() -> (usize, usize) {
        (ESCAPE_LIVE.with(Cell::get), ACTIVATION_LIVE.with(Cell::get))
    }

    /// The last watch of `presses` reports an event, with `front` in front.
    fn report(
        presses: &'static LocalKey<RefCell<Vec<Press>>>,
        front: Option<&str>,
        cx: &mut TestAppContext,
    ) {
        FRONT.with(|app| *app.borrow_mut() = front.map(AppId::bundle));
        presses.with(|presses| presses.borrow().last().expect("watched")());
        cx.run_until_parked();
    }

    fn rect(x: f64, y: f64, width: f64, height: f64) -> ScreenRect {
        ScreenRect {
            x,
            y,
            width,
            height,
        }
    }

    /// One display with a 25-point menu bar.
    fn desk() -> Vec<Display> {
        vec![Display {
            id: DisplayId(1),
            frame: rect(0.0, 0.0, 1280.0, 800.0),
            visible: rect(0.0, 25.0, 1280.0, 775.0),
            scale: 2.0,
        }]
    }

    fn no_display() -> Vec<Display> {
        Vec::new()
    }

    fn origin(app: Option<&str>, selection: Option<ScreenRect>) -> Origin {
        Origin {
            pid: None,
            app: app.map(AppId::bundle),
            editability: Editability::Unknown,
            rect: selection,
            pointer: (400.0, 300.0),
        }
    }

    fn given(text: &str, origin: Option<Origin>) -> Given {
        Given {
            text: text.to_owned(),
            blocks: Vec::new(),
            origin,
        }
    }

    fn installed_on(displays: fn() -> Vec<Display>, cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            install_with(
                System {
                    displays,
                    front: fake_front,
                    escape: fake_escape,
                    activations: fake_activations,
                },
                cx,
            );
        });
    }

    fn run(id: &'static str, app: Option<&str>, cx: &mut TestAppContext) {
        let given = given(
            "One\nTwo",
            Some(origin(app, Some(rect(300.0, 200.0, 200.0, 20.0)))),
        );
        cx.update(|cx| show(id, translate::TITLE_KEY, given, cx));
        cx.run_until_parked();
    }

    /// The action shown for and the app it was selected in.
    fn shown(cx: &mut TestAppContext) -> Option<(&'static str, Option<AppId>)> {
        cx.update(|cx| {
            let shown = cx.global::<TextWindow>().shown.as_ref()?;
            Some((shown.id, shown.app.clone()))
        })
    }

    #[test]
    fn the_frame_is_by_the_selections_rect_else_by_the_pointer_else_at_the_bottom_centre() {
        let selection = rect(300.0, 200.0, 200.0, 20.0);
        let (frame, by) = place(Some(&origin(None, Some(selection))), &desk()).unwrap();
        assert_eq!(by, By::Rect);
        assert_eq!((frame.width, frame.height), SIZE);
        assert!(
            frame.y >= selection.y + selection.height,
            "below the selection"
        );

        let (frame, by) = place(Some(&origin(None, None)), &desk()).unwrap();
        assert_eq!(by, By::Pointer);
        assert!(frame.y > 300.0, "below the pointer");

        let low = rect(300.0, 700.0, 200.0, 20.0);
        let (frame, _) = place(Some(&origin(None, Some(low))), &desk()).unwrap();
        assert!(
            frame.y + frame.height <= low.y,
            "above a selection low on the display"
        );
        assert!(frame.height >= FLOOR);

        let (frame, by) = place(None, &desk()).unwrap();
        assert_eq!(by, By::BottomCentre);
        assert_eq!(frame.x + frame.width / 2.0, 640.0, "centred");
        assert!(
            frame.y + frame.height < 800.0 && frame.y > 400.0,
            "at the bottom"
        );

        assert!(place(Some(&origin(None, Some(selection))), &[]).is_none());
        assert!(place(None, &[]).is_none());
    }

    #[test]
    fn the_paragraphs_are_the_lines_without_the_empty_ones() {
        let split: Vec<_> = paragraphs("\nOne\nTwo\r\n\n  \nThree\n")
            .into_iter()
            .map(|paragraph| (paragraph.text, paragraph.after_gap))
            .collect();
        assert_eq!(
            split,
            [
                ("One".into(), false),
                ("Two".into(), false),
                ("Three".into(), true)
            ]
        );
        assert!(paragraphs("").is_empty());
        assert!(paragraphs("\n\n").is_empty());

        let line = "x".repeat(99);
        let long = format!("{line}\n").repeat(2000);
        assert_eq!(long.chars().count(), 200_000);
        assert_eq!(paragraphs(&long).len(), 2000);
    }

    #[test]
    fn the_close_button_and_escape_close_it_and_an_activation_unless_the_selections_app_is_in_front()
     {
        let a = AppId::bundle("com.example.a");
        let b = AppId::bundle("com.example.b");
        assert_eq!(closes(&Event::Button, Some(&a)), Some(Why::Button));
        assert_eq!(closes(&Event::Escape, None), Some(Why::Escape));
        assert_eq!(closes(&Event::Activated(Some(a.clone())), Some(&a)), None);
        assert_eq!(
            closes(&Event::Activated(Some(b.clone())), Some(&a)),
            Some(Why::OtherApp)
        );
        assert_eq!(
            closes(&Event::Activated(None), Some(&a)),
            Some(Why::OtherApp),
            "an unknown app in front"
        );
        assert_eq!(
            closes(&Event::Activated(Some(a.clone())), None),
            Some(Why::OtherApp),
            "the selection's app unknown"
        );
    }

    #[gpui::test]
    fn a_run_shows_the_window_and_holds_escape_and_app_switches_until_it_closes(
        cx: &mut TestAppContext,
    ) {
        installed_on(desk, cx);
        assert_eq!(live(), (0, 0), "nothing watched while closed");
        run(translate::ID, Some("com.example.a"), cx);
        assert_eq!(
            shown(cx),
            Some((translate::ID, Some(AppId::bundle("com.example.a"))))
        );
        assert_eq!(live(), (1, 1));

        report(&ACTIVATIONS, Some("com.example.a"), cx);
        assert!(shown(cx).is_some(), "the selection's app back in front");
        report(&ACTIVATIONS, Some("com.example.b"), cx);
        assert_eq!(shown(cx), None, "another app in front");
        assert_eq!(live(), (0, 0));

        run(translate::ID, Some("com.example.a"), cx);
        report(&ESCAPES, None, cx);
        assert_eq!(shown(cx), None, "Escape");
        assert_eq!(live(), (0, 0));

        run(translate::ID, None, cx);
        report(&ACTIVATIONS, Some("com.example.a"), cx);
        assert_eq!(
            shown(cx),
            None,
            "any app in front: the selection's is unknown"
        );

        run(translate::ID, Some("com.example.a"), cx);
        cx.update(|cx| on(Event::Button, cx));
        assert_eq!(shown(cx), None, "its close button");
        report(&ESCAPES, None, cx);
        report(&ACTIVATIONS, Some("com.example.b"), cx);
        assert_eq!(shown(cx), None, "a press after it hid does nothing");
        assert_eq!(live(), (0, 0));
    }

    #[gpui::test]
    fn a_second_run_replaces_what_the_window_shows_and_keeps_each_watch_once(
        cx: &mut TestAppContext,
    ) {
        installed_on(desk, cx);
        run(translate::ID, Some("com.example.a"), cx);
        run(summarize::ID, Some("com.example.b"), cx);
        assert_eq!(
            shown(cx),
            Some((summarize::ID, Some(AppId::bundle("com.example.b"))))
        );
        assert_eq!(live(), (1, 1));
        assert!(
            cx.update(|cx| cx.windows().len()) <= 1,
            "one window at most"
        );
        report(&ACTIVATIONS, Some("com.example.b"), cx);
        assert!(shown(cx).is_some(), "the second selection's app");
        report(&ACTIVATIONS, Some("com.example.a"), cx);
        assert_eq!(shown(cx), None, "the first selection's app is another");
    }

    #[gpui::test]
    fn without_a_display_nothing_shows_and_nothing_is_watched(cx: &mut TestAppContext) {
        installed_on(no_display, cx);
        run(translate::ID, Some("com.example.a"), cx);
        cx.update(|cx| show(translate::ID, translate::TITLE_KEY, given("One", None), cx));
        assert_eq!(shown(cx), None);
        assert_eq!(live(), (0, 0));
    }

    #[gpui::test]
    fn the_view_draws_the_title_and_one_element_per_paragraph_split_once(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let (_, window) = cx
            .add_window_view(|_, _| TextView::new(translate::TITLE_KEY, "First\n\nSecond\nThird"));
        window.run_until_parked();
        assert!(window.debug_bounds("text-window-title").is_some());
        for selector in [
            "text-window-paragraph-0",
            "text-window-paragraph-1",
            "text-window-paragraph-2",
        ] {
            assert!(window.debug_bounds(selector).is_some(), "{selector}");
        }
        assert!(window.debug_bounds("text-window-paragraph-3").is_none());

        let line = "x".repeat(99);
        let long = format!("{line}\n").repeat(2000);
        let (view_of_long, window) =
            cx.add_window_view(|_, _| TextView::new(translate::TITLE_KEY, &long));
        window.run_until_parked();
        let first = |cx: &mut gpui::VisualTestContext| {
            view_of_long.read_with(cx, |view, _| {
                (view.paragraphs.len(), view.paragraphs[0].text.as_ptr())
            })
        };
        let before = first(window);
        view_of_long.update(window, |_, cx| cx.notify());
        window.run_until_parked();
        assert_eq!(first(window), before, "drawn again without a new split");
        assert_eq!(before.0, 2000);
    }
}
