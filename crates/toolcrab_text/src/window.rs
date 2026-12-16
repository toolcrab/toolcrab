//! The window Translate and Summarize open by a selection: a header with the action's title and
//! a close button over the text, read-only and scrolling. A click runs the action on the
//! selected text through the text model on a `job`: the window shows the selected text muted
//! with a spinner, then the answer as it grows, then the result; a failure shows the selected
//! text again with a line saying why. There is one window at most: the next click moves it,
//! replaces what it shows and cancels the run in flight. It never takes the focus. It closes on
//! its close button, on Escape and when an app other than the selection's comes in front, which
//! cancels the run; Escape and app switches are watched only while it shows.

mod run;

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use gpui::prelude::*;
use gpui::{App, Context, Entity, Global, Point, ScrollHandle, SharedString, Window, div, px};
use gpui_component::spinner::Spinner;
use gpui_component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use toolcrab_platform::{ActivationWatch, AppId, Display, HotkeyRegistration, ScreenRect};
use toolcrab_text_service::job::{self, Job};
use toolcrab_text_service::prompt::RewriteError;
use toolcrab_text_service::service::TextService;
use toolcrab_ui::action_row::{self, FieldShows, Line};
use toolcrab_ui::escape::EscapeHold;
use toolcrab_ui::feature::{Given, Origin};
use toolcrab_ui::panel::{self, PopupWindow};
use toolcrab_ui::scroll::ChainScroll as _;
use toolcrab_ui::{follow, host, t, tokens};

use self::run::{Plan, Work, plan};
use crate::ui_contract::text_settings;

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
    /// The OS's preferred languages, most preferred first
    /// (`toolcrab_platform::preferred_languages`).
    languages: fn() -> Vec<String>,
    /// Whether the text model is there (`ui_contract::model_ready`).
    model: fn(&App) -> bool,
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
    /// What runs the actions.
    service: TextService,
    window: PopupWindow,
    /// What the window shows while it is to show (also where it could not be opened).
    shown: Option<Shown>,
    /// Escape, held while it shows.
    escape: EscapeHold,
    /// App activations, held while it shows.
    activations: EscapeHold,
}

impl Global for TextWindow {}

/// What the window shows, and the one owner of its run.
struct Shown {
    /// The action that showed it.
    id: &'static str,
    /// The app the text was selected in; `None`: unknown, or no selection.
    app: Option<AppId>,
    view: Entity<TextView>,
    /// The run on the shown text; `None` when none started. Ended only by `cancel` and `quit`.
    job: Option<Job>,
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

/// Makes the window global, closed, running the actions on `service`. Call once, only where
/// overlay windows are usable.
pub(crate) fn install(service: TextService, cx: &mut App) {
    install_with(
        System {
            displays: toolcrab_platform::displays,
            front: toolcrab_platform::frontmost_app,
            escape: watch_escape,
            activations: watch_activations,
            languages: toolcrab_platform::preferred_languages,
            model: crate::ui_contract::model_ready,
        },
        service,
        cx,
    );
}

fn install_with(system: System, service: TextService, cx: &mut App) {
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
        service,
        window: PopupWindow::default(),
        shown: None,
        escape,
        activations,
    });
    cx.on_app_quit(|cx| {
        quit(cx);
        async {}
    })
    .detach();
}

/// Whether the window is installed.
pub(crate) fn installed(cx: &App) -> bool {
    cx.has_global::<TextWindow>()
}

/// A language code for the log; `none` without one.
fn code(code: Option<&str>) -> &str {
    code.unwrap_or("none")
}

/// Shows `given`'s text under the title `title_key` for the selection action `id`, by its
/// selection, in place of what the window showed, and runs the text model's `action` on it
/// (`run::plan`). Without a display it shows nothing. Does not block.
pub(crate) fn show(
    id: &'static str,
    action: &'static str,
    title_key: &'static str,
    given: Given,
    cx: &mut App,
) {
    let Some((system, service)) = cx
        .try_global::<TextWindow>()
        .map(|text| (text.system, text.service.clone()))
    else {
        return;
    };
    let Some((frame, by)) = place(given.origin.as_ref(), &(system.displays)()) else {
        log::debug!("text window: no display, {id} shows nothing");
        return;
    };
    let replaced = cx.update_global::<TextWindow, _>(|text, _| text.shown.take());
    if let Some(replaced) = replaced {
        cancel(replaced, "a new run", cx);
    }
    let chars = given.text.chars().count();
    log::debug!(
        "text window: shown for {id}, {chars} chars, at {frame:?} {}",
        by.describe()
    );
    let planned = plan(
        action,
        &given.text,
        text_settings(cx).translate_to(),
        &(system.languages)(),
    );
    let call = match planned {
        Plan::Run {
            system,
            user,
            detected,
            candidates,
            target,
        } => {
            log::debug!(
                "text window: {id} runs: {chars} chars, detected {}, candidates [{}], target {}",
                code(detected),
                candidates.join(", "),
                code(target)
            );
            Some((system, user))
        }
        Plan::NoTarget {
            detected,
            candidates,
        } => {
            log::debug!(
                "text window: {id} no language to translate into: detected {}, candidates [{}]",
                code(detected),
                candidates.join(", ")
            );
            None
        }
    };
    let work = Work::new(given.text, call.is_some().then_some(action));
    let model = (system.model)(cx);
    let view = cx.new(|_| TextView::new(title_key, work, model));
    let job = call.and_then(|(system, user)| start(id, system, user, service, &view, cx));
    let app = given.origin.and_then(|origin| origin.app);
    cx.update_global::<TextWindow, _>(|text, cx| {
        text.window
            .show(frame, view.clone().into(), "text window", cx);
        text.shown = Some(Shown { id, app, view, job });
        text.escape.set(true);
        text.activations.set(true);
    });
}

/// Starts the model call of `id` on a job whose events reach `view` through a cell and a
/// follower of their own, so no event of this run reaches another view. `None`, with the
/// failure in `view`, when the job's thread cannot start.
fn start(
    id: &'static str,
    system: String,
    user: String,
    service: TextService,
    view: &Entity<TextView>,
    cx: &mut App,
) -> Option<Job> {
    let events: Arc<Mutex<Vec<job::Event>>> = Arc::default();
    let (on_change, changes) = follow::changes();
    let started = Instant::now();
    let on_event = {
        let events = events.clone();
        move |event: job::Event| {
            if let job::Event::End(result) = &event {
                match result {
                    Ok(answer) => log::debug!(
                        "text window: {id} ended: {} chars in {} ms",
                        answer.chars().count(),
                        started.elapsed().as_millis()
                    ),
                    Err(RewriteError::Cancelled) => {}
                    Err(error) => log::debug!("text window: {id} failed: {error}"),
                }
            }
            lock(&events).push(event);
            on_change();
        }
    };
    let started_job = Job::start(
        "toolcrab-text-window",
        move |on_piece, cancel| service.run(&system, &user, on_piece, cancel),
        on_event,
    );
    match started_job {
        Ok(job) => {
            changes.follow(
                view,
                move |view| view.take(std::mem::take(&mut *lock(&events))),
                cx,
            );
            Some(job)
        }
        Err(error) => {
            let failure = RewriteError::Failed(error.to_string());
            log::debug!("text window: {id} failed: {failure}");
            view.update(cx, |view, cx| {
                view.take(vec![job::Event::End(Err(failure))]);
                cx.notify();
            });
            None
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Cancels the run of `shown`, which the window no longer shows, without waiting for it: it ends
/// by itself soon. `by` names why, for the log.
fn cancel(shown: Shown, by: &str, cx: &App) {
    let Some(job) = shown.job else {
        return;
    };
    job.cancel();
    if shown.view.read(cx).work.at_work.is_some() {
        log::debug!("text window: {} cancelled by {by}", shown.id);
    }
}

/// Ends the run in flight and waits for it, so none is mid-answer when the app exits.
fn quit(cx: &mut App) {
    if !installed(cx) {
        return;
    }
    let Some((id, view, job)) = cx.update_global::<TextWindow, _>(|text, _| {
        let shown = text.shown.as_mut()?;
        Some((shown.id, shown.view.clone(), shown.job.take()?))
    }) else {
        return;
    };
    if view.read(cx).work.at_work.is_some() {
        log::debug!("text window: {id} cancelled by quit");
    }
    job.end();
}

/// Closes the window when `event` closes it (`closes`), cancelling its run; an event while it
/// does not show, such as a press queued before it hid, does nothing.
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
    let shown = cx.update_global::<TextWindow, _>(|text, cx| {
        text.window.close(cx);
        text.escape.set(false);
        text.activations.set(false);
        text.shown.take()
    });
    let Some(shown) = shown else {
        return;
    };
    log::debug!("text window: closed for {} by {}", shown.id, why.describe());
    cancel(shown, "close", cx);
}

/// The window's content. No `Debug`: it holds the selected text.
struct TextView {
    title: SharedString,
    work: Work,
    /// The text model is there.
    model: bool,
    /// What the body shows, split when the view is made and at each update, never in `render`.
    paragraphs: Vec<Paragraph>,
    /// The body shows the text muted, waiting for the answer; set with `paragraphs`.
    muted: bool,
    scroll: ScrollHandle,
}

impl TextView {
    fn new(title_key: &'static str, work: Work, model: bool) -> Self {
        let mut view = Self {
            title: t!(title_key).into(),
            work,
            model,
            paragraphs: Vec::new(),
            muted: false,
            scroll: ScrollHandle::new(),
        };
        view.split();
        view
    }

    fn split(&mut self) {
        let shows = action_row::field_shows(&self.work.row(self.model));
        self.muted = shows == FieldShows::Waiting;
        self.paragraphs = match shows {
            FieldShows::Answer(answer) => paragraphs(&answer),
            FieldShows::Field | FieldShows::Waiting => paragraphs(&self.work.text),
        };
    }

    /// Takes the run's `events` (`Work::apply`); whether there were any. The body goes back to
    /// the top when the answer replaces the waiting text, and does not follow the answer's end.
    fn take(&mut self, events: Vec<job::Event>) -> bool {
        if events.is_empty() {
            return false;
        }
        let waiting = self.muted;
        for event in events {
            self.work.apply(event);
        }
        self.split();
        if waiting && !self.muted {
            self.scroll.set_offset(Point::default());
        }
        true
    }
}

impl Render for TextView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let row = self.work.row(self.model);
        let line = action_row::line(&row, self.work.failure.as_ref());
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
            .when(row.at_work.is_some(), |header| {
                header.child(
                    div()
                        .debug_selector(|| "text-window-spinner".into())
                        .child(Spinner::new().small()),
                )
            })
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
                    .when(self.muted, |text| {
                        text.text_color(cx.theme().muted_foreground)
                    })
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
        let line = line.map(|line| {
            let shell = match line {
                Line::GetModel => h_flex().gap_1().items_center(),
                Line::Failed(_) => div(),
            };
            shell
                .px_3()
                .pb_3()
                .text_size(px(tokens::TEXT_SMALL))
                .text_color(cx.theme().muted_foreground)
                .debug_selector(|| "text-window-line".into())
                .children(action_row::line_content(
                    &line,
                    "text-window-get-model",
                    |cx| host::show_settings(toolcrab_text_service::MODULE_ID, cx),
                    false,
                ))
        });
        toolcrab_ui::popup_surface(v_flex().size_full(), px(tokens::RADIUS_PANEL), cx)
            .child(header)
            .child(body)
            .children(line)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::sync::mpsc::{Receiver, Sender};
    use std::thread::LocalKey;
    use std::time::Duration;

    use gpui::TestAppContext;
    use toolcrab_core::{Feature as _, Settings};
    use toolcrab_llm::fake::{FakeEngine, Reply};
    use toolcrab_platform::{DisplayId, Editability};
    use toolcrab_text_service::actions;
    use toolcrab_text_service::testing::Gate;
    use toolcrab_ui::testing::{TestSettings, quiet_host};

    use super::*;
    use crate::testing::{Rig, rig, rig_with};
    use crate::ui_contract::{summarize, translate};

    /// The longest wait for the job's thread.
    const WAIT: Duration = Duration::from_secs(5);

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

    fn english_then_russian() -> Vec<String> {
        vec!["en-US".into(), "ru-RU".into()]
    }

    fn only_english() -> Vec<String> {
        vec!["en-US".into()]
    }

    /// A service that never starts: every run fails at once with `RewriteError::NoModel`.
    fn unstarted() -> TextService {
        TextService::new(Box::new(|| Err(std::io::Error::other("never started"))))
    }

    fn installed_on(displays: fn() -> Vec<Display>, cx: &mut TestAppContext) {
        installed_over(displays, english_then_russian, unstarted(), cx);
    }

    fn installed_over(
        displays: fn() -> Vec<Display>,
        languages: fn() -> Vec<String>,
        service: TextService,
        cx: &mut TestAppContext,
    ) {
        // A run's events wake its follower from the job's thread, outside the test scheduler.
        cx.executor().allow_parking();
        cx.update(|cx| {
            gpui_component::init(cx);
            cx.set_global(quiet_host());
            cx.set_global(TestSettings(Settings::default()));
            install_with(
                System {
                    displays,
                    front: fake_front,
                    escape: fake_escape,
                    activations: fake_activations,
                    languages,
                    model: |_| true,
                },
                service,
                cx,
            );
        });
    }

    /// Shows `text` for the selection action `id`, selected in `app`.
    fn show_text(id: &'static str, text: &str, app: Option<&str>, cx: &mut TestAppContext) {
        let given = given(
            text,
            Some(origin(app, Some(rect(300.0, 200.0, 200.0, 20.0)))),
        );
        let (action, title_key) = if id == translate::ID {
            (translate::ACTION, translate::TITLE_KEY)
        } else {
            (summarize::ACTION, summarize::TITLE_KEY)
        };
        cx.update(|cx| show(id, action, title_key, given, cx));
        cx.run_until_parked();
    }

    fn run(id: &'static str, app: Option<&str>, cx: &mut TestAppContext) {
        show_text(id, "One\nTwo", app, cx);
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
        cx.update(|cx| {
            show(
                translate::ID,
                translate::ACTION,
                translate::TITLE_KEY,
                given("One", None),
                cx,
            );
        });
        assert_eq!(shown(cx), None);
        assert_eq!(live(), (0, 0));
    }

    #[gpui::test]
    fn the_view_draws_the_title_and_one_element_per_paragraph_split_once_per_update_never_in_render(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_component::init);
        let (_, window) = cx.add_window_view(|_, _| {
            TextView::new(translate::TITLE_KEY, idle("First\n\nSecond\nThird"), true)
        });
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
            cx.add_window_view(|_, _| TextView::new(translate::TITLE_KEY, idle(&long), true));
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

        view_of_long.update(window, |view, cx| {
            view.take(vec![job::Event::End(Ok("One\nTwo".into()))]);
            cx.notify();
        });
        window.run_until_parked();
        assert_eq!(first(window).0, 2, "split again by the update");
        assert!(window.debug_bounds("text-window-paragraph-1").is_some());
    }

    fn idle(text: &str) -> Work {
        Work::new(text.into(), None)
    }

    /// A started rig whose engine waits before each piece until the test lets it pass, the
    /// starts of those waits, and the sender that lets one pass.
    fn gated(name: &str) -> (Rig, Receiver<()>, Sender<()>) {
        let (gate, starts, pass) = Gate::new();
        let mut rig = rig_with(
            name,
            FakeEngine::new(Arc::new(gate)).with_token_delay(Duration::from_millis(1)),
        );
        rig.feature.start().unwrap();
        (rig, starts, pass)
    }

    /// The view the window shows.
    fn view(cx: &mut TestAppContext) -> Entity<TextView> {
        cx.update(|cx| {
            let shown = cx.global::<TextWindow>().shown.as_ref();
            shown.expect("shown").view.clone()
        })
    }

    /// What `view` shows: its paragraphs, whether muted, whether at work (the spinner), the line.
    fn seen(
        view: &Entity<TextView>,
        cx: &mut TestAppContext,
    ) -> (String, bool, bool, Option<Line>) {
        view.read_with(cx, |view, _| {
            let row = view.work.row(view.model);
            let text: Vec<_> = view.paragraphs.iter().map(|p| p.text.to_string()).collect();
            (
                text.join("\n"),
                view.muted,
                row.at_work.is_some(),
                action_row::line(&row, view.work.failure.as_ref()),
            )
        })
    }

    /// Takes the followed changes until `done` holds for `view`; fails after `WAIT`.
    fn until(
        view: &Entity<TextView>,
        what: &str,
        done: impl Fn(&TextView) -> bool,
        cx: &mut TestAppContext,
    ) {
        let deadline = Instant::now() + WAIT;
        loop {
            cx.executor().advance_clock(follow::UPDATE_GAP);
            cx.run_until_parked();
            if view.read_with(cx, |view, _| done(view)) {
                return;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::yield_now();
        }
    }

    fn ended(view: &TextView) -> bool {
        view.work.at_work.is_none()
    }

    fn shown_text(view: &TextView) -> String {
        let text: Vec<_> = view.paragraphs.iter().map(|p| p.text.to_string()).collect();
        text.join("\n")
    }

    #[gpui::test]
    fn a_click_runs_the_planned_call_and_shows_the_muted_text_then_the_answer_then_the_result(
        cx: &mut TestAppContext,
    ) {
        let (rig, starts, pass) = gated("window-run");
        let engine = rig.holder.engine();
        engine.reply(Reply::text("Hola amigo mio"));
        installed_over(
            desk,
            english_then_russian,
            rig.feature.service().clone(),
            cx,
        );
        show_text(translate::ID, "Hello there", Some("com.example.a"), cx);
        let view = view(cx);
        assert_eq!(seen(&view, cx), ("Hello there".into(), true, true, None));

        starts.recv_timeout(WAIT).unwrap();
        let Plan::Run { system, user, .. } = plan(
            actions::TRANSLATE,
            "Hello there",
            None,
            &english_then_russian(),
        ) else {
            panic!("a run");
        };
        let calls = engine.calls();
        assert_eq!(calls.len(), 1, "one run");
        assert_eq!((&calls[0].system, &calls[0].user), (&system, &user));

        pass.send(()).unwrap();
        starts.recv_timeout(WAIT).unwrap();
        until(
            &view,
            "the first piece",
            |view| shown_text(view) == "Hola",
            cx,
        );
        assert_eq!(seen(&view, cx), ("Hola".into(), false, true, None));

        pass.send(()).unwrap();
        starts.recv_timeout(WAIT).unwrap();
        until(
            &view,
            "the second piece",
            |view| shown_text(view) == "Hola amigo",
            cx,
        );
        assert_eq!(
            seen(&view, cx),
            ("Hola amigo".into(), false, true, None),
            "grown"
        );

        pass.send(()).unwrap();
        until(&view, "the end", ended, cx);
        assert_eq!(
            seen(&view, cx),
            ("Hola amigo mio".into(), false, false, None)
        );
        assert_eq!(
            view.read_with(cx, |view, _| view.work.text.clone()),
            "Hola amigo mio"
        );
    }

    #[gpui::test]
    fn a_failure_shows_the_selected_text_again_with_the_line(cx: &mut TestAppContext) {
        let mut rig = rig("window-failure");
        rig.feature.start().unwrap();
        rig.holder
            .engine()
            .reply(Reply::Fail(toolcrab_llm::Error::Engine("broken".into())));
        installed_over(
            desk,
            english_then_russian,
            rig.feature.service().clone(),
            cx,
        );
        show_text(summarize::ID, "Selected", None, cx);
        let view = view(cx);
        until(&view, "the failure", ended, cx);
        let (text, muted, at_work, line) = seen(&view, cx);
        assert_eq!((text.as_str(), muted, at_work), ("Selected", false, false));
        let Some(Line::Failed(error)) = line else {
            panic!("the failure's line");
        };
        assert!(matches!(error, RewriteError::Failed(_)));
        assert!(action_row::failure_text("en", &error).is_some_and(|text| !text.is_empty()));
    }

    #[gpui::test]
    fn a_second_click_cancels_the_first_run_whose_late_end_reaches_only_its_own_view(
        cx: &mut TestAppContext,
    ) {
        let (rig, starts, pass) = gated("window-replace");
        let engine = rig.holder.engine();
        engine.reply(Reply::text("Uno dos"));
        engine.reply(Reply::text("Tres"));
        installed_over(
            desk,
            english_then_russian,
            rig.feature.service().clone(),
            cx,
        );
        show_text(translate::ID, "First text", None, cx);
        let first = view(cx);
        starts.recv_timeout(WAIT).unwrap();

        show_text(summarize::ID, "Second text", None, cx);
        let second = view(cx);
        pass.send(()).unwrap();
        starts.recv_timeout(WAIT).unwrap();
        assert_eq!(
            engine.calls().len(),
            2,
            "the first run stopped at its cancel flag before its first piece, so the second runs"
        );
        until(&first, "the first run's end", ended, cx);
        assert_eq!(seen(&first, cx), ("First text".into(), false, false, None));
        assert_eq!(
            seen(&second, cx),
            ("Second text".into(), true, true, None),
            "the late end of the first run"
        );

        pass.send(()).unwrap();
        until(&second, "the second run's end", ended, cx);
        assert_eq!(seen(&second, cx), ("Tres".into(), false, false, None));
        assert_eq!(seen(&first, cx).0, "First text");
    }

    /// A way to close the window, by its name.
    type Close = (&'static str, fn(&mut TestAppContext));

    #[gpui::test]
    fn closing_the_window_cancels_its_run(cx: &mut TestAppContext) {
        let (rig, starts, pass) = gated("window-close");
        let engine = rig.holder.engine();
        installed_over(
            desk,
            english_then_russian,
            rig.feature.service().clone(),
            cx,
        );
        let closes: [Close; 3] = [
            ("its close button", |cx| {
                cx.update(|cx| on(Event::Button, cx))
            }),
            ("Escape", |cx| report(&ESCAPES, None, cx)),
            ("another app", |cx| {
                report(&ACTIVATIONS, Some("com.example.b"), cx);
            }),
        ];
        for (way, close) in closes {
            engine.reply(Reply::text("Hola"));
            show_text(translate::ID, "Hello there", Some("com.example.a"), cx);
            let view = view(cx);
            starts.recv_timeout(WAIT).unwrap();
            close(cx);
            assert!(shown(cx).is_none(), "{way}");
            pass.send(()).unwrap();
            until(&view, way, ended, cx);
            assert_eq!(
                seen(&view, cx),
                ("Hello there".into(), false, false, None),
                "{way}: cancelled, its answer dropped"
            );
        }
    }

    #[gpui::test]
    fn translate_without_a_language_to_translate_into_runs_nothing(cx: &mut TestAppContext) {
        installed_over(desk, only_english, unstarted(), cx);
        let text = "Yesterday evening we walked for a long time in the old park and talked \
            about our plans for the summer.";
        show_text(translate::ID, text, None, cx);
        let view = view(cx);
        assert!(cx.update(|cx| {
            cx.global::<TextWindow>()
                .shown
                .as_ref()
                .unwrap()
                .job
                .is_none()
        }));
        assert_eq!(seen(&view, cx), (text.into(), false, false, None));
    }

    #[gpui::test]
    fn the_view_draws_the_spinner_while_at_work_and_the_line_after_a_failure(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_component::init);
        let work = Work::new("Selected".into(), Some(actions::SUMMARIZE));
        let (view, window) =
            cx.add_window_view(|_, _| TextView::new(summarize::TITLE_KEY, work, true));
        window.run_until_parked();
        assert!(window.debug_bounds("text-window-spinner").is_some());
        assert!(window.debug_bounds("text-window-line").is_none());

        view.update(window, |view, cx| {
            view.take(vec![job::Event::End(Err(RewriteError::TooLong))]);
            cx.notify();
        });
        window.run_until_parked();
        assert!(window.debug_bounds("text-window-spinner").is_none());
        assert!(window.debug_bounds("text-window-line").is_some());
        assert!(window.debug_bounds("text-window-paragraph-0").is_some());
    }
}
