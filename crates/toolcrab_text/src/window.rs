//! The window Translate and Summarize open by a selection: a header with the module's name and
//! a close button over the text, read-only and scrolling, and the row of text actions under it.
//! A click runs the action on the selected text through the text model on a [`job`]: the window
//! shows the selected text muted with a spinner, then the answer as it grows, then the result; a
//! failure shows the selected text again with a line saying why. The row runs Summarize on the
//! text shown, translates it (into the rule's target, or a language picked in its menu, which is
//! remembered), takes a result back (Undo, down to the selected text) and cancels a run; one run
//! at a time. At the row's right, Read aloud speaks the text shown (offered only when the read
//! aloud action is ready as the window shows), Paste puts it in place of the selection (offered
//! only when the selection's app is known and a paste can work at its place) and Copy copies it
//! and closes the window; all three wait while a run is at work. Paste needs the selection's app
//! in front: with another app in front the window stays, its text kept. Translate with no
//! language to translate into shows a line asking for one. There is one window at most: the next
//! click moves it, replaces what it shows and cancels the run in flight. It never takes the
//! focus. It closes on its close button, on Copy, once a Paste started, on Escape, on a mouse
//! press outside it and outside the panel shown at the one panel place (such as the read aloud
//! player), and when an app other than the selection's comes in front, which cancels the run;
//! Escape, presses and app switches are watched only while it shows.

mod run;

use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use gpui::prelude::*;
use gpui::{App, Context, Entity, Global, Point, ScrollHandle, SharedString, Window, div, px};
use gpui_component::spinner::Spinner;
use gpui_component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use serde_json::json;
use toolcrab_llm::Options;
use toolcrab_platform::{
    AppId, CaretSide, Display, Editability, HotkeyRegistration, Pasteboard, PointerEvent,
    ScreenRect,
};
use toolcrab_text_service::actions;
use toolcrab_text_service::job::{self, Job};
use toolcrab_text_service::prompt::{self, RewriteError};
use toolcrab_text_service::service::TextService;
use toolcrab_ui::action_row::{
    self, FieldShows, GroupClick, Line, Measured, Translate, action_group,
};
use toolcrab_ui::clicks::OnFirstClick as _;
use toolcrab_ui::escape::EscapeHold;
use toolcrab_ui::feature::{Given, Origin, read_given, ready_action, run_if_ready};
use toolcrab_ui::panel::{self, PopupWindow};
use toolcrab_ui::paste::{self, PasteOs};
use toolcrab_ui::popup_tip::PopupTips;
use toolcrab_ui::scroll::ChainScroll as _;
use toolcrab_ui::{copy, follow, host, labelled_icon_button, t, tokens};

use self::run::{Languages, Plan, Target, Work, plan};
use crate::ID;
use crate::settings::TRANSLATE_TO;
use crate::ui_contract::text_settings;

/// The window's size in points.
const SIZE: (f64, f64) = (420.0, 260.0);
/// The least height, in points, it shrinks to where the display has less room by the selection: the
/// longest failure is whole in every language, over the row and under a line of the text.
const FLOOR: f64 = 150.0;
/// The row's box, in points, from the window's bottom: a small button over the row's bottom
/// padding (`pb_3`) and the surface's border.
const ROW_BOX: f64 = action_row::ICON_BUTTON + 12.0 + 1.0;

/// Opens a watch that calls its callback at each event until the result is dropped.
type Open = fn(Box<dyn Fn() + Send>) -> anyhow::Result<Box<dyn HotkeyRegistration>>;

/// A point in global points, top-left origin.
type At = (f64, f64);

/// Opens a watch that calls its callback with the point of each mouse press, anywhere, until the
/// result is dropped.
type OpenPresses = fn(Box<dyn Fn(At) + Send>) -> anyhow::Result<Box<dyn HotkeyRegistration>>;

/// What the window asks of the system; fakes in tests.
#[derive(Clone, Copy)]
struct System {
    displays: fn() -> Vec<Display>,
    /// The app in front.
    front: fn() -> Option<AppId>,
    /// Watches Escape ([`toolcrab_platform::watch_escape`]).
    escape: Open,
    /// Watches activations of apps other than Toolcrab
    /// ([`toolcrab_platform::watch_activations`]).
    activations: Open,
    /// Watches mouse presses ([`toolcrab_platform::watch_pointer`]).
    presses: OpenPresses,
    /// The frame of the panel shown at the one panel place ([`panel::shown_panel_frame`]).
    panel: fn(&App) -> Option<ScreenRect>,
    /// The OS's preferred languages, most preferred first
    /// ([`toolcrab_platform::preferred_languages`]).
    languages: fn() -> Vec<String>,
    /// Whether the text model is there ([`crate::ui_contract::model_ready`]).
    model: fn(&App) -> bool,
    /// Opens the pasteboard Copy writes to ([`toolcrab_platform::system_pasteboard`]).
    board: fn() -> anyhow::Result<Box<dyn Pasteboard>>,
    /// Whether Paste is offered at a place of this editability ([`paste::system_pastes`]).
    pastes: fn(Editability) -> bool,
    /// The OS calls of Paste ([`PasteOs::system`]).
    paste: fn() -> PasteOs,
}

/// A platform watch (activations, the pointer), held as a hold of [`EscapeHold`].
struct Watch<W: ?Sized> {
    _watch: Box<W>,
}

impl<W: ?Sized> HotkeyRegistration for Watch<W> {}

fn watch_escape(press: Box<dyn Fn() + Send>) -> anyhow::Result<Box<dyn HotkeyRegistration>> {
    toolcrab_platform::watch_escape(press)
}

fn watch_activations(press: Box<dyn Fn() + Send>) -> anyhow::Result<Box<dyn HotkeyRegistration>> {
    Ok(Box::new(Watch {
        _watch: toolcrab_platform::watch_activations(press)?,
    }))
}

/// Reports the press point of each [`PointerEvent::Down`], its moves and releases left out.
fn watch_presses(press: Box<dyn Fn(At) + Send>) -> anyhow::Result<Box<dyn HotkeyRegistration>> {
    let watch = toolcrab_platform::watch_pointer(Box::new(move |event| {
        if let PointerEvent::Down { at, .. } = event {
            press(at);
        }
    }))?;
    Ok(Box::new(Watch { _watch: watch }))
}

/// The window, a global set where overlay windows are usable. Main thread only.
struct TextWindow {
    system: System,
    /// What runs the actions.
    service: TextService,
    window: PopupWindow,
    /// The tooltips of its buttons, each in a window of its own ([`PopupTips::tipped`]).
    tips: PopupTips,
    /// What the window shows while it is to show (also where it could not be opened).
    shown: Option<Shown>,
    /// Escape, held while it shows.
    escape: EscapeHold,
    /// App activations, held while it shows.
    activations: EscapeHold,
    /// Mouse presses, held while it shows.
    presses: EscapeHold<At>,
}

impl Global for TextWindow {}

/// What the window shows, and the one owner of its run.
struct Shown {
    /// The action that showed it.
    id: &'static str,
    /// The app the text was selected in; `None`: unknown, or no selection.
    app: Option<AppId>,
    /// The frame the window was put at.
    frame: ScreenRect,
    view: Entity<TextView>,
    /// The last run started on the shown text; `None` when none started. Ended only by [`cancel`]
    /// and [`quit`].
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

/// The window's frame for a text selected at `origin` ([`panel::result_frame`]); without an
/// origin, at the bottom centre of the primary display. `None` without a display.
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
    /// Its Copy button copied the text shown.
    Copy,
    /// Its Paste button started the paste of the text shown.
    Paste,
    Escape,
    /// An app other than Toolcrab became active; the app in front now, when known.
    Activated(Option<AppId>),
    /// A mouse button went down at this point, in any app or window.
    Pressed(At),
}

/// Why the window closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Why {
    Button,
    Copy,
    Paste,
    Escape,
    OtherApp,
    PressOutside,
}

impl Why {
    fn describe(self) -> &'static str {
        match self {
            Why::Button => "its close button",
            Why::Copy => "copy",
            Why::Paste => "paste",
            Why::Escape => "Escape",
            Why::OtherApp => "another app in front",
            Why::PressOutside => "a press outside it",
        }
    }
}

/// Whether `event` closes the window shown at `frame` for a text selected in `app` (`None`:
/// unknown, or no selection), with `panel` the frame of the panel shown at the one panel place,
/// and why. An activation closes it unless the app in front is known to be `app`; a press, unless
/// it is inside the window or the panel.
fn closes(
    event: &Event,
    app: Option<&AppId>,
    frame: ScreenRect,
    panel: Option<ScreenRect>,
) -> Option<Why> {
    match event {
        Event::Button => Some(Why::Button),
        Event::Copy => Some(Why::Copy),
        Event::Paste => Some(Why::Paste),
        Event::Escape => Some(Why::Escape),
        Event::Activated(front) => {
            (app.is_none() || front.as_ref() != app).then_some(Why::OtherApp)
        }
        Event::Pressed(at) => {
            let inside = frame.contains(*at) || panel.is_some_and(|panel| panel.contains(*at));
            (!inside).then_some(Why::PressOutside)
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
            presses: watch_presses,
            panel: panel::shown_panel_frame,
            languages: toolcrab_platform::preferred_languages,
            model: crate::ui_contract::model_ready,
            board: toolcrab_platform::system_pasteboard,
            pastes: paste::system_pastes,
            paste: PasteOs::system,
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
    let presses = EscapeHold::with_payload(
        system.presses,
        "a press outside cannot close the text window",
        |at, cx| on(Event::Pressed(at), cx),
        cx,
    );
    cx.set_global(TextWindow {
        system,
        service,
        window: PopupWindow::default(),
        tips: PopupTips::with_displays(system.displays),
        shown: None,
        escape,
        activations,
        presses,
    });
    cx.on_app_quit(|cx| {
        quit(cx);
        async {}
    })
    .detach();
}

pub(crate) fn installed(cx: &App) -> bool {
    cx.has_global::<TextWindow>()
}

/// A language code for the log; `none` without one.
fn code(code: Option<&str>) -> &str {
    code.unwrap_or("none")
}

/// Shows `given`'s text for the selection action `id`, by its selection, in place of what the
/// window showed, and runs the text model's `action` on it ([`run()`]). Without a display it shows
/// nothing. Does not block.
///
/// Decision record: `docs/adr/0084-gpui-window-updates.md`.
pub(crate) fn show(id: &'static str, action: &'static str, given: Given, cx: &mut App) {
    let Some(system) = cx.try_global::<TextWindow>().map(|text| text.system) else {
        return;
    };
    let Some((frame, by)) = place(given.origin.as_ref(), &(system.displays)()) else {
        log::debug!("text window: no display, {id} shows nothing");
        return;
    };
    let replaced = cx.update_global::<TextWindow, _>(|text, _| text.shown.take());
    if let Some(replaced) = replaced {
        cancel(&replaced, "a new run", cx);
    }
    log::debug!(
        "text window: shown for {id}, {} chars, at {frame:?} {}",
        given.text.chars().count(),
        by.describe()
    );
    let model = (system.model)(cx);
    let languages = Languages {
        remembered: text_settings(cx).translate_to(),
        system: (system.languages)(),
    };
    let read_aloud = ready_action(read_given::ID, cx).is_some();
    let pastes = given
        .origin
        .as_ref()
        .is_some_and(|origin| origin.app.is_some() && (system.pastes)(origin.editability));
    let tips = cx.global::<TextWindow>().tips.clone();
    let view = cx.new(|_| TextView {
        read_aloud,
        pastes,
        tips,
        ..TextView::new(Work::new(given.text, None), model, languages)
    });
    let job = run(id, action, None, &view, cx);
    let app = given.origin.and_then(|origin| origin.app);
    cx.update_global::<TextWindow, _>(|text, cx| {
        text.window
            .show(frame, view.clone().into(), "text window", cx);
        text.tips.hide(cx);
        text.tips.set_body(Some((frame, CaretSide::Above)), cx);
        text.shown = Some(Shown {
            id,
            app,
            frame,
            view,
            job,
        });
        text.escape.set(true);
        text.activations.set(true);
        text.presses.set(true);
    });
}

/// Runs the built-in `action` on the text `view` shows ([`plan`]), Translate writing in `picked`
/// or else by the rule under the languages the view holds; `label` only names the run in the log
/// (a selection action's id, which is not a model action). `None` when nothing runs (no language
/// to translate into, which sets the view's [`Work::choose`], or a run at work), or when the
/// job's thread cannot start.
fn run(
    label: &'static str,
    action: &'static str,
    picked: Option<&'static str>,
    view: &Entity<TextView>,
    cx: &mut App,
) -> Option<Job> {
    let service = cx
        .try_global::<TextWindow>()
        .map(|text| text.service.clone())?;
    let shown = view.read(cx);
    let into = match picked {
        Some(code) => Target::Picked(code),
        None => shown.languages.rule(),
    };
    let text = &shown.work.text;
    let chars = text.chars().count();
    let (system, user) = match plan(action, text, into) {
        Plan::Run {
            system,
            user,
            detected,
            candidates,
            target,
        } => {
            log::debug!(
                "text window: {label} runs: {chars} chars, detected {}, candidates [{}], target {}",
                code(detected),
                candidates.join(", "),
                code(target)
            );
            (system, user)
        }
        Plan::NoTarget {
            detected,
            candidates,
        } => {
            log::debug!(
                "text window: {label} no language to translate into: detected {}, candidates [{}]",
                code(detected),
                candidates.join(", ")
            );
            view.update(cx, |view, cx| {
                view.work.choose = true;
                cx.notify();
            });
            return None;
        }
    };
    if !view.update(cx, |view, cx| {
        cx.notify();
        view.start(action)
    }) {
        return None;
    }
    start(
        label,
        system,
        user,
        actions::options(action),
        service,
        view,
        cx,
    )
}

/// Starts the model call, with `opts`, on a job whose events reach `view` and no other view;
/// `label` names it in the log. `None`, with the failure in `view`, when the job's thread cannot
/// start.
fn start(
    label: &'static str,
    system: String,
    user: String,
    opts: Options,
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
                        "text window: {label} ended: {} chars in {} ms",
                        answer.chars().count(),
                        started.elapsed().as_millis()
                    ),
                    Err(RewriteError::Cancelled) => {}
                    Err(error) => log::warn!("text window: {label} failed: {error}"),
                }
            }
            lock(&events).push(event);
            on_change();
        }
    };
    let started_job = Job::start(
        "toolcrab-text-window",
        move |on_piece, cancel| service.run(&system, &user, &opts, on_piece, cancel),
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
            log::warn!("text window: {label} failed: {failure}");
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

/// Cancels the run of `shown` without waiting for it: it ends by itself soon, and its end keeps
/// the text ([`Work::cancel`]). The one cancel of a run that goes on living. `by` names why, for
/// the log.
fn cancel(shown: &Shown, by: &str, cx: &mut App) {
    let Some(job) = &shown.job else {
        return;
    };
    job.cancel();
    let cancelled = shown.view.update(cx, |view, cx| {
        cx.notify();
        view.work.cancel()
    });
    if cancelled {
        log::debug!("text window: {} cancelled by {by}", shown.id);
    }
}

/// The action `id` of the two the row runs, Summarize and Translate; `None` for any other id, a
/// built-in one too.
fn builtin(id: &str) -> Option<&'static str> {
    [actions::SUMMARIZE, actions::TRANSLATE]
        .into_iter()
        .find(|action| *action == id)
}

/// Takes a click in the row of the window shown: a run on the text it shows, Undo, Cancel. A
/// language picked in the Translate menu that is not the button's target is stored as
/// `text.translate_to` before it runs. While a run is at work only Cancel does something; with no
/// window shown nothing does.
fn clicked(click: GroupClick, cx: &mut App) {
    let Some((id, view)) = cx
        .try_global::<TextWindow>()
        .and_then(|text| text.shown.as_ref())
        .map(|shown| (shown.id, shown.view.clone()))
    else {
        return;
    };
    if click == GroupClick::Cancel {
        cx.update_global::<TextWindow, _>(|text, cx| {
            if let Some(shown) = &text.shown {
                cancel(shown, "the button", cx);
            }
        });
        return;
    }
    if view.read(cx).work.at_work.is_some() {
        return;
    }
    let (action, picked) = match &click {
        GroupClick::Run(action) => {
            let Some(action) = builtin(action) else {
                return;
            };
            (action, None)
        }
        GroupClick::Translate(code) | GroupClick::TranslateTo(code) => {
            let Some(code) = prompt::offered(code) else {
                log::debug!("text window: {code} is not offered, nothing runs");
                return;
            };
            if matches!(click, GroupClick::TranslateTo(_))
                && action_row::stores_target(&view.read(cx).translate, code)
            {
                host::store(&format!("{ID}.{TRANSLATE_TO}"), json!(code), cx);
                log::debug!("text window: translate_to stored: {code}");
                view.update(cx, |view, _| {
                    view.languages.remembered = Some(code);
                    view.rule();
                });
            }
            (actions::TRANSLATE, Some(code))
        }
        GroupClick::Undo => {
            let left = view.update(cx, |view, cx| {
                cx.notify();
                view.undo().then(|| view.work.versions())
            });
            if let Some(left) = left {
                log::debug!("text window: {id} undo, {left} versions left");
            }
            return;
        }
        GroupClick::Cancel => return,
    };
    let Some(job) = run(action, action, picked, &view, cx) else {
        return;
    };
    cx.update_global::<TextWindow, _>(|text, _| {
        if let Some(shown) = &mut text.shown {
            shown.job = Some(job);
        }
    });
}

/// The text the window shown shows, while no run is at work there.
fn idle_text(cx: &App) -> Option<String> {
    let shown = cx.try_global::<TextWindow>()?.shown.as_ref()?;
    let work = &shown.view.read(cx).work;
    work.at_work.is_none().then(|| work.text.clone())
}

/// Copy: the text shown goes to the clipboard as the user's plain copy, then the window closes.
/// Nothing while a run is at work or with no window shown.
fn copy_shown(cx: &mut App) {
    let Some(text) = idle_text(cx) else {
        return;
    };
    let board = cx.global::<TextWindow>().system.board;
    copy::copy_in_background(Arc::new(board), text, "text window:".into(), cx);
    on(Event::Copy, cx);
}

/// Paste: the text shown goes in place of the selection ([`paste::paste_text`]) while the app it
/// was selected in is in front, at the click and again before the keys; the window closes once
/// the paste started. Nothing while a run is at work or with no window shown; the window stays,
/// its text kept, when another app is in front.
fn paste_shown(cx: &mut App) {
    let Some(text) = idle_text(cx) else {
        return;
    };
    let Some((system, app)) = cx
        .try_global::<TextWindow>()
        .and_then(|window| Some((window.system, window.shown.as_ref()?.app.clone())))
    else {
        return;
    };
    let still_in_front = move || paste::pastes_into(app.clone(), (system.front)());
    if paste::paste_text((system.paste)(), text, still_in_front, |_| {}, cx) {
        on(Event::Paste, cx);
    }
}

/// Read aloud: the read aloud action runs on the text shown, after this turn, as it may open a
/// window; the window stays. Nothing while a run is at work, with no window shown, or when the
/// action is no longer ready.
fn read_shown(cx: &mut App) {
    let Some(text) = idle_text(cx) else {
        return;
    };
    let Some(action) = ready_action(read_given::ID, cx) else {
        log::debug!("text window: {} is not ready, not run", read_given::ID);
        return;
    };
    let given = Given {
        text,
        blocks: Vec::new(),
        origin: None,
    };
    cx.defer(move |cx| {
        run_if_ready(&action, given, cx);
    });
}

/// Cancels the run in flight and waits up to [`job::QUIT_WAIT`] for it, so none is mid-answer
/// when the app exits unless one model step outlasts that wait; the app then exits without it.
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
    if !job.end_within(job::QUIT_WAIT) {
        log::warn!(
            "text window: {id} still running at quit after {:?}",
            job::QUIT_WAIT
        );
    }
}

/// Closes the window when `event` closes it ([`closes`]), cancelling its run; an event while it
/// does not show, such as a press queued before it hid, does nothing.
fn on(event: Event, cx: &mut App) {
    let Some(text) = cx.try_global::<TextWindow>() else {
        return;
    };
    let Some(shown) = &text.shown else {
        return;
    };
    let panel = (text.system.panel)(cx);
    let Some(why) = closes(&event, shown.app.as_ref(), shown.frame, panel) else {
        return;
    };
    let shown = cx.update_global::<TextWindow, _>(|text, cx| {
        text.tips.set_body(None, cx);
        text.window.close(cx);
        text.escape.set(false);
        text.activations.set(false);
        text.presses.set(false);
        text.shown.take()
    });
    let Some(shown) = shown else {
        return;
    };
    log::debug!("text window: closed for {} by {}", shown.id, why.describe());
    cancel(&shown, "close", cx);
}

/// The window's content. No `Debug`: it holds the selected text.
struct TextView {
    title: SharedString,
    work: Work,
    /// The text model is there.
    model: bool,
    /// The read aloud action was ready when the window showed: Read aloud is offered.
    read_aloud: bool,
    /// When the window showed, the selection's place took text in a known app and a paste
    /// could work there ([`System::pastes`]): Paste is offered.
    pastes: bool,
    /// The window's tooltips ([`TextWindow::tips`]); a view made without the installed window
    /// (tests only) has its own, which never show.
    tips: PopupTips,
    /// What the rule needs besides the text; the remembered one changes with a stored pick.
    languages: Languages,
    /// The Translate button for the text shown ([`Languages::button`]), made again only when that
    /// text changes while nothing is at work and when a pick is stored, never in `render`.
    translate: Translate,
    /// What the body shows, split when the view is made and at each update, never in `render`.
    paragraphs: Vec<Paragraph>,
    /// The body shows the text muted, waiting for the answer; set with `paragraphs`.
    muted: bool,
    scroll: ScrollHandle,
}

impl TextView {
    fn new(work: Work, model: bool, languages: Languages) -> Self {
        let mut view = Self {
            title: t!("features.text.name").into(),
            work,
            model,
            read_aloud: false,
            pastes: false,
            tips: PopupTips::default(),
            languages,
            translate: action_row::translate(None, &[], None),
            paragraphs: Vec::new(),
            muted: false,
            scroll: ScrollHandle::new(),
        };
        view.split();
        if view.work.at_work.is_none() {
            view.rule();
        }
        view
    }

    /// Makes the Translate button for the text shown.
    fn rule(&mut self) {
        self.translate = self.languages.button(&self.work.text);
    }

    fn split(&mut self) {
        let shows = action_row::field_shows(&self.work.row(self.model));
        self.muted = shows == FieldShows::Waiting;
        self.paragraphs = match shows {
            FieldShows::Answer(answer) => paragraphs(&answer),
            FieldShows::Field | FieldShows::Waiting => paragraphs(&self.work.text),
        };
    }

    /// Puts `action` at work on the text shown ([`Work::start`]); whether it did.
    fn start(&mut self, action: &'static str) -> bool {
        let started = self.work.start(action);
        self.split();
        started
    }

    /// Steps back one version ([`Work::undo`]), the body back at the top; whether it did.
    fn undo(&mut self) -> bool {
        let undone = self.work.undo();
        if undone {
            self.split();
            self.rule();
            self.scroll.set_offset(Point::default());
        }
        undone
    }

    /// Takes the run's `events` ([`Work::apply`]); whether there were any. The body goes back to
    /// the top when the answer replaces the waiting text, and does not follow the answer's end.
    fn take(&mut self, events: Vec<job::Event>) -> bool {
        if events.is_empty() {
            return false;
        }
        let waiting = self.muted;
        let at_work = self.work.at_work.is_some();
        for event in events {
            self.work.apply(event);
        }
        self.split();
        if at_work && self.work.at_work.is_none() {
            self.rule();
        }
        if waiting && !self.muted {
            self.scroll.set_offset(Point::default());
        }
        true
    }
}

impl Render for TextView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let row = self.work.row(self.model);
        let line = action_row::line(&row, self.work.failure.as_ref());
        let close = t!("menus.window.close");
        let tips = self.tips.clone();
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
                tips.tipped(
                    "text-window-close-tip",
                    Some(close.clone().into()),
                    toolcrab_ui::panel_close_button("text-window-close", close)
                        .on_first_click(|_, _, cx| on(Event::Button, cx)),
                ),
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
        let boxed = |shell: gpui::Div| {
            shell
                .px_3()
                .pb_3()
                .text_size(px(tokens::TEXT_SMALL))
                .text_color(cx.theme().muted_foreground)
                .debug_selector(|| "text-window-line".into())
        };
        let line = match line {
            Some(line) => {
                let shell = match line {
                    Line::GetModel => h_flex().gap_1().items_center(),
                    Line::Failed(_) => div(),
                };
                Some(boxed(shell).children(action_row::line_content(
                    &line,
                    "text-window-get-model",
                    |cx| host::show_settings(toolcrab_text_service::MODULE_ID, cx),
                    ("text-window-line-tip".into(), &|id, tip, element| {
                        tips.tipped_line(id, tip, element)
                    }),
                )))
            }
            None => self
                .work
                .choose
                .then(|| boxed(div()).child(t!(action_row::TRANSLATE_CHOOSE_TOOLTIP))),
        };
        let translate = &self.translate;
        let measured = Measured::of(&row, translate, window);
        let at_work = row.at_work.is_some();
        let mut right = Vec::new();
        if self.read_aloud {
            let title: SharedString = t!("features.read_aloud.name").into();
            let button =
                labelled_icon_button("text-window-read-aloud", read_given::ICON, title.clone())
                    .disabled(at_work)
                    .debug_selector(|| "text-window-read-aloud".into())
                    .on_first_click(|_, _, cx| read_shown(cx));
            right.push(tips.tipped("text-window-read-aloud-tip", Some(title), button));
        }
        if self.pastes {
            let label: SharedString = t!("menus.edit.paste").into();
            let button = labelled_icon_button("text-window-paste", copy::PASTE_ICON, label)
                .disabled(at_work)
                .debug_selector(|| "text-window-paste".into())
                .on_first_click(|_, _, cx| paste_shown(cx));
            let tip: SharedString = t!("text.window.paste").into();
            right.push(tips.tipped("text-window-paste-tip", Some(tip), button));
        }
        let title: SharedString = t!("menus.edit.copy").into();
        let button = labelled_icon_button("text-window-copy", copy::COPY_ICON, title.clone())
            .disabled(at_work)
            .debug_selector(|| "text-window-copy".into())
            .on_first_click(|_, _, cx| copy_shown(cx));
        right.push(tips.tipped("text-window-copy-tip", Some(title), button));
        let widths = vec![action_row::ICON_BUTTON; right.len()];
        let fit = measured.fit(action_row::left_room(SIZE.0, &widths, measured.translate()));
        let group = action_group(
            &action_row::left(&row, true, fit),
            &self.work.actions,
            measured,
            translate,
            "text-window-action",
            (gpui::Anchor::BottomLeft, menu_room(window)),
            Rc::new(|click, _, cx| clicked(click, cx)),
            &|id, tip, element| tips.tipped(id, tip, element).into_any_element(),
        );
        let gap = px(action_row::GAP as f32);
        let actions = (!group.is_empty()).then(|| {
            h_flex()
                .gap(gap)
                .items_center()
                .px_3()
                .pb_3()
                .debug_selector(|| "text-window-row".into())
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(gap)
                        .items_center()
                        .children(group),
                )
                .child(h_flex().flex_none().gap(gap).items_center().children(right))
        });
        let root = v_flex()
            .id("text-window")
            .size_full()
            .on_hover(move |over, _, cx| {
                if !over {
                    tips.hide(cx);
                }
            });
        toolcrab_ui::popup_surface(root, px(tokens::RADIUS_PANEL), cx)
            .child(header)
            .child(body)
            .children(line)
            .children(actions)
    }
}

/// The Translate menu's room, in points: the window's height above the row, as it opens upward.
fn menu_room(window: &Window) -> f32 {
    f32::from(window.viewport_size().height) - ROW_BOX as f32
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::sync::mpsc::{Receiver, Sender};
    use std::thread::LocalKey;
    use std::time::Duration;

    use gpui::{Modifiers, Pixels, TestAppContext, VisualTestContext};
    use toolcrab_core::testing::{capture_logs, logged};
    use toolcrab_core::{Feature as _, Settings};
    use toolcrab_llm::fake::{FakeEngine, Reply};
    use toolcrab_platform::keeper::{Board, RESTORE_DELAY};
    use toolcrab_platform::{
        Capabilities, DisplayId, PASTE_DELAY, PasteboardContent, PasteboardRead, RichText,
    };
    use toolcrab_text_service::actions;
    use toolcrab_text_service::testing::Gate;
    use toolcrab_ui::failure_line::{FAILURE_LINE_HEIGHT, failure_height};
    use toolcrab_ui::popup_tip::Tip;
    use toolcrab_ui::testing::{SharedBoard, TestSettings, quiet_host};

    use super::*;
    use crate::testing::{Rig, rig, rig_with};
    use crate::ui_contract::{summarize, translate};

    /// The longest wait for the job's thread.
    const WAIT: Duration = Duration::from_secs(5);

    type Press = Box<dyn Fn() + Send>;
    type PressAt = Box<dyn Fn(At) + Send>;

    thread_local! {
        static ESCAPES: RefCell<Vec<Press>> = RefCell::default();
        static ACTIVATIONS: RefCell<Vec<Press>> = RefCell::default();
        static PRESSES: RefCell<Vec<PressAt>> = RefCell::default();
        static ESCAPE_LIVE: Cell<usize> = const { Cell::new(0) };
        static ACTIVATION_LIVE: Cell<usize> = const { Cell::new(0) };
        static PRESS_LIVE: Cell<usize> = const { Cell::new(0) };
        /// The frame of the panel shown at the one panel place.
        static PANEL: Cell<Option<ScreenRect>> = const { Cell::new(None) };
        static FRONT: RefCell<Option<AppId>> = const { RefCell::new(None) };
        static BOARD: RefCell<SharedBoard> = RefCell::new(SharedBoard::new(Board::default()));
        /// Whether the session sends the paste keys with Accessibility granted.
        static PASTE_ALLOWED: Cell<bool> = const { Cell::new(true) };
        /// What the board held each time the paste keys went out.
        static KEYS: RefCell<Vec<Option<(PasteboardContent, bool)>>> = RefCell::default();
    }

    /// A fake watch; dropping it counts it gone.
    struct Held(&'static LocalKey<Cell<usize>>);

    impl HotkeyRegistration for Held {}

    impl Drop for Held {
        fn drop(&mut self) {
            self.0.with(|live| live.set(live.get() - 1));
        }
    }

    fn hold<P>(
        live: &'static LocalKey<Cell<usize>>,
        presses: &'static LocalKey<RefCell<Vec<P>>>,
        press: P,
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

    fn fake_presses(press: PressAt) -> anyhow::Result<Box<dyn HotkeyRegistration>> {
        hold(&PRESS_LIVE, &PRESSES, press)
    }

    fn fake_panel(_: &App) -> Option<ScreenRect> {
        PANEL.with(Cell::get)
    }

    /// Opens this thread's `BOARD`, as the background executor of a gpui test runs here too.
    fn fake_board() -> anyhow::Result<Box<dyn Pasteboard>> {
        Ok(Box::new(BOARD.with(|board| board.borrow().clone())))
    }

    fn fake_front() -> Option<AppId> {
        FRONT.with(|front| front.borrow().clone())
    }

    /// The real rule, with `PASTE_ALLOWED` for the session's keys and permission.
    fn fake_pastes(editability: Editability) -> bool {
        paste::pastes(
            editability,
            &Capabilities::ALL,
            PASTE_ALLOWED.with(Cell::get),
        )
    }

    fn fake_keys() -> anyhow::Result<()> {
        let held = BOARD.with(|board| board.borrow().0.held());
        KEYS.with(|keys| keys.borrow_mut().push(held));
        Ok(())
    }

    /// `BOARD` and keys that record, with Toolcrab never the active app.
    fn fake_paste() -> PasteOs {
        PasteOs {
            board: Arc::new(fake_board),
            is_active: || false,
            send_keys: fake_keys,
        }
    }

    fn sent_keys() -> Vec<Option<(PasteboardContent, bool)>> {
        KEYS.with(|keys| keys.borrow().clone())
    }

    /// The watches held now: Escape's, the activations', the presses'.
    fn live() -> (usize, usize, usize) {
        (
            ESCAPE_LIVE.with(Cell::get),
            ACTIVATION_LIVE.with(Cell::get),
            PRESS_LIVE.with(Cell::get),
        )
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

    /// The last press watch reports a mouse press at `at`.
    fn press_at(at: At, cx: &mut TestAppContext) {
        PRESSES.with(|presses| presses.borrow().last().expect("watched")(at));
        cx.run_until_parked();
    }

    /// The frame the shown window was put at.
    fn shown_frame(cx: &mut TestAppContext) -> ScreenRect {
        cx.update(|cx| {
            cx.global::<TextWindow>()
                .shown
                .as_ref()
                .expect("shown")
                .frame
        })
    }

    /// A point just outside `frame`, past its right edge.
    fn right_of(frame: ScreenRect) -> At {
        (frame.x + frame.width + 1.0, frame.y + 1.0)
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

    /// The rule's languages with nothing remembered and English, then Russian, from the OS.
    fn languages() -> Languages {
        Languages {
            remembered: None,
            system: english_then_russian(),
        }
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
        PASTE_ALLOWED.with(|allowed| allowed.set(true));
        PANEL.with(|panel| panel.set(None));
        KEYS.with(|keys| keys.borrow_mut().clear());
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
                    presses: fake_presses,
                    panel: fake_panel,
                    languages,
                    model: |_| true,
                    board: fake_board,
                    pastes: fake_pastes,
                    paste: fake_paste,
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
        let action = if id == translate::ID {
            translate::ACTION
        } else {
            summarize::ACTION
        };
        cx.update(|cx| show(id, action, given, cx));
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
        let frame = rect(100.0, 100.0, 420.0, 260.0);
        let closes = |event: &Event, app| closes(event, app, frame, None);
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

    #[test]
    fn a_press_closes_it_unless_inside_the_window_or_the_panel_shown_at_the_panel_place() {
        let a = AppId::bundle("com.example.a");
        let frame = rect(100.0, 100.0, 420.0, 260.0);
        let panel = rect(540.0, 676.0, 200.0, 100.0);
        let pressed = |at, panel| closes(&Event::Pressed(at), Some(&a), frame, panel);
        assert_eq!(
            pressed((50.0, 50.0), Some(panel)),
            Some(Why::PressOutside),
            "outside both"
        );
        assert_eq!(pressed((100.0, 100.0), Some(panel)), None, "in the window");
        assert_eq!(pressed((519.0, 359.0), None), None, "in the window");
        assert_eq!(pressed((600.0, 700.0), Some(panel)), None, "in the panel");
        assert_eq!(
            pressed((600.0, 700.0), None),
            Some(Why::PressOutside),
            "no panel shown: only the window counts"
        );
        assert_eq!(
            pressed((520.0, 200.0), None),
            Some(Why::PressOutside),
            "the window's right edge is outside it"
        );
    }

    #[gpui::test]
    fn a_run_shows_the_window_and_holds_escape_presses_and_app_switches_until_it_closes(
        cx: &mut TestAppContext,
    ) {
        installed_on(desk, cx);
        assert_eq!(live(), (0, 0, 0), "nothing watched while closed");
        run(translate::ID, Some("com.example.a"), cx);
        assert_eq!(
            shown(cx),
            Some((translate::ID, Some(AppId::bundle("com.example.a"))))
        );
        assert_eq!(live(), (1, 1, 1));

        report(&ACTIVATIONS, Some("com.example.a"), cx);
        assert!(shown(cx).is_some(), "the selection's app back in front");
        report(&ACTIVATIONS, Some("com.example.b"), cx);
        assert_eq!(shown(cx), None, "another app in front");
        assert_eq!(live(), (0, 0, 0));

        run(translate::ID, Some("com.example.a"), cx);
        report(&ESCAPES, None, cx);
        assert_eq!(shown(cx), None, "Escape");
        assert_eq!(live(), (0, 0, 0));

        run(translate::ID, None, cx);
        report(&ACTIVATIONS, Some("com.example.a"), cx);
        assert_eq!(
            shown(cx),
            None,
            "any app in front: the selection's is unknown"
        );

        run(translate::ID, Some("com.example.a"), cx);
        let frame = shown_frame(cx);
        press_at((frame.x, frame.y), cx);
        assert!(shown(cx).is_some(), "a press inside the window");
        let panel = rect(frame.x + frame.width + 20.0, frame.y, 200.0, 100.0);
        PANEL.with(|shown| shown.set(Some(panel)));
        press_at((panel.x + 1.0, panel.y + 1.0), cx);
        assert!(
            shown(cx).is_some(),
            "a press inside the panel shown at the panel place"
        );
        press_at(right_of(panel), cx);
        assert_eq!(shown(cx), None, "a press outside both");
        assert_eq!(live(), (0, 0, 0));

        run(translate::ID, Some("com.example.a"), cx);
        cx.update(|cx| on(Event::Button, cx));
        assert_eq!(shown(cx), None, "its close button");
        report(&ESCAPES, None, cx);
        report(&ACTIVATIONS, Some("com.example.b"), cx);
        press_at(right_of(frame), cx);
        assert_eq!(shown(cx), None, "a press after it hid does nothing");
        assert_eq!(live(), (0, 0, 0));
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
        assert_eq!(live(), (1, 1, 1));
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
            show(translate::ID, translate::ACTION, given("One", None), cx);
        });
        assert_eq!(shown(cx), None);
        assert_eq!(live(), (0, 0, 0));
    }

    #[gpui::test]
    fn the_view_draws_the_title_and_one_element_per_paragraph_split_once_per_update_never_in_render(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_component::init);
        let (_, window) = cx.add_window_view(|_, _| {
            TextView::new(idle("First\n\nSecond\nThird"), true, languages())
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
        let (view_of_long, window) = cx.add_window_view(|_, _| {
            TextView::new(Work::new(long, Some(actions::SUMMARIZE)), true, languages())
        });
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

    /// Shows "Hello there" for the selection action `id` and returns whether its model call
    /// restated the text (`Options::restates`).
    fn restates_from_selection(id: &'static str, cx: &mut TestAppContext) -> bool {
        let (rig, starts, _pass) = gated(&format!("window-restates-{id}"));
        let engine = rig.holder.engine();
        engine.reply(Reply::text("Hola"));
        installed_over(
            desk,
            english_then_russian,
            rig.feature.service().clone(),
            cx,
        );
        show_text(id, "Hello there", Some("com.example.a"), cx);
        starts.recv_timeout(WAIT).unwrap();
        let calls = engine.calls();
        assert_eq!(calls.len(), 1, "one run");
        calls[0].restates
    }

    #[gpui::test]
    fn translate_from_a_selection_restates_the_text(cx: &mut TestAppContext) {
        assert!(restates_from_selection(translate::ID, cx));
    }

    #[gpui::test]
    fn summarize_from_a_selection_does_not_restate_the_text(cx: &mut TestAppContext) {
        assert!(!restates_from_selection(summarize::ID, cx));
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
        let languages = english_then_russian();
        let into = Target::Rule {
            remembered: None,
            languages: &languages,
        };
        let Plan::Run { system, user, .. } = plan(actions::TRANSLATE, "Hello there", into) else {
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
        let closes: [Close; 4] = [
            ("its close button", |cx| {
                cx.update(|cx| on(Event::Button, cx))
            }),
            ("Escape", |cx| report(&ESCAPES, None, cx)),
            ("another app", |cx| {
                report(&ACTIVATIONS, Some("com.example.b"), cx);
            }),
            ("a press outside", |cx| {
                let frame = shown_frame(cx);
                press_at(right_of(frame), cx);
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
        let (view, window) = cx.add_window_view(|_, _| TextView::new(work, true, languages()));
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

    #[gpui::test]
    fn a_failure_is_drawn_whole_beside_its_icon_and_the_text_gives_it_room(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_component::init);
        for (error, width, height, lines) in [
            (RewriteError::TooLong, SIZE.0, SIZE.1, 1..=1),
            (RewriteError::TooLong, SIZE.0, FLOOR, 1..=1),
            (RewriteError::OutOfMemory, SIZE.0, FLOOR, 2..=3),
            (RewriteError::OutOfMemory, 240.0, SIZE.1, 3..=9),
        ] {
            let at = format!("{error:?} at {width} x {height}");
            let text = action_row::failure_text("en", &error).unwrap();
            let work = Work::new("Selected\n".repeat(50), Some(actions::SUMMARIZE));
            let (view, window) = cx.add_window_view(|_, _| TextView::new(work, true, languages()));
            window.simulate_resize(gpui::size(px(width as f32), px(height as f32)));
            view.update(window, |view, cx| {
                view.take(vec![job::Event::End(Err(error))]);
                cx.notify();
            });
            window.run_until_parked();
            let line = window.debug_bounds(action_row::FAILED_LINE).expect(&at);
            let measured =
                window.update(|_, cx| failure_height(&text, f32::from(line.size.width), cx));
            assert_eq!(f32::from(line.size.height), measured, "{at}");
            let drawn = (measured / FAILURE_LINE_HEIGHT) as usize;
            assert!(lines.contains(&drawn), "{at}: {drawn} lines");
            let row = window.debug_bounds("text-window-row").expect("the row");
            assert!(line.bottom() <= row.top(), "{at}: {line:?} {row:?}");
            assert!(row.bottom() <= px(height as f32), "{at}: {row:?}");
            assert!(line.right() <= px(width as f32 - 12.0), "{at}: {line:?}");
        }
    }

    #[gpui::test]
    fn the_least_window_has_room_for_every_failure_in_every_language(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let width = SIZE.0 as f32 - 2.0 - 2.0 * 12.0;
        let around = 1.0 + tokens::PANEL_TOP_ROW + 12.0 + ROW_BOX as f32;
        for locale in toolcrab_ui::i18n::available() {
            for key in [
                action_row::ACTION_NO_MODEL,
                action_row::ACTION_TOO_LONG,
                action_row::ACTION_EMPTY_RESULT,
                action_row::ACTION_CUT,
                action_row::ACTION_NO_ROOM,
                action_row::ACTION_OUT_OF_MEMORY,
                action_row::ACTION_UNKNOWN,
                action_row::ACTION_DROPPED,
                action_row::ACTION_FAILED,
            ] {
                let sizes: [(&str, &dyn std::fmt::Display); 2] =
                    [("needs", &12_345), ("busy", &12_345)];
                let text = toolcrab_ui::i18n::text_in(locale, key, &sizes);
                let line = cx.update(|cx| failure_height(&text, width, cx));
                let left = FLOOR as f32 - around - line;
                assert!(left >= FAILURE_LINE_HEIGHT, "{locale}: {left} left: {text}");
            }
        }
    }

    /// A click in the row of the window shown. Nothing runs after it: a fast run's end could
    /// reach the view before the test reads what the click started.
    fn click(click: GroupClick, cx: &mut TestAppContext) {
        cx.update(|cx| clicked(click, cx));
    }

    fn summarize_click() -> GroupClick {
        GroupClick::Run(action_row::SUMMARIZE.into())
    }

    /// The left group of `view`'s row, with room for its one action.
    fn left(view: &Entity<TextView>, cx: &mut TestAppContext) -> action_row::Left {
        view.read_with(cx, |view, _| {
            action_row::left(&view.work.row(view.model), true, 1)
        })
    }

    fn at_work(view: &Entity<TextView>, cx: &mut TestAppContext) -> Option<&'static str> {
        view.read_with(cx, |view, _| {
            view.work.at_work.as_ref().map(|running| running.action)
        })
    }

    #[gpui::test]
    fn summarize_in_the_row_runs_on_the_result_shown_and_undo_steps_back_to_the_selected_text(
        cx: &mut TestAppContext,
    ) {
        let mut rig = rig("window-row-summarize");
        rig.feature.start().unwrap();
        let engine = rig.holder.engine();
        engine.reply(Reply::text("Hola amigo"));
        engine.reply(Reply::text("Hola"));
        installed_over(
            desk,
            english_then_russian,
            rig.feature.service().clone(),
            cx,
        );
        show_text(translate::ID, "Hello there", None, cx);
        let view = view(cx);
        until(&view, "the first run's end", ended, cx);
        assert_eq!(seen(&view, cx).0, "Hola amigo");

        click(summarize_click(), cx);
        assert_eq!(at_work(&view, cx), Some(actions::SUMMARIZE));
        until(&view, "the summary's end", ended, cx);
        assert_eq!(seen(&view, cx), ("Hola".into(), false, false, None));
        let calls = engine.calls();
        assert_eq!(calls.len(), 2, "two runs");
        assert_eq!(
            calls[1].user,
            prompt::message("Hola amigo"),
            "on the result"
        );

        click(GroupClick::Undo, cx);
        assert_eq!(seen(&view, cx), ("Hola amigo".into(), false, false, None));
        click(GroupClick::Undo, cx);
        assert_eq!(seen(&view, cx), ("Hello there".into(), false, false, None));
        assert!(matches!(
            left(&view, cx),
            action_row::Left::Actions { undo: None, .. }
        ));
        click(GroupClick::Undo, cx);
        assert_eq!(seen(&view, cx).0, "Hello there");
        assert_eq!(engine.calls().len(), 2);
    }

    #[gpui::test]
    fn the_cancel_button_cancels_the_run_shows_the_text_again_and_the_row_comes_back(
        cx: &mut TestAppContext,
    ) {
        let (rig, starts, pass) = gated("window-row-cancel");
        let engine = rig.holder.engine();
        engine.reply(Reply::text("Uno dos"));
        engine.reply(Reply::text("Tres"));
        installed_over(
            desk,
            english_then_russian,
            rig.feature.service().clone(),
            cx,
        );
        show_text(summarize::ID, "Selected", None, cx);
        let view = view(cx);
        starts.recv_timeout(WAIT).unwrap();

        click(GroupClick::Cancel, cx);
        assert!(matches!(
            left(&view, cx),
            action_row::Left::Running {
                cancelling: true,
                ..
            }
        ));
        pass.send(()).unwrap();
        until(&view, "the cancelled run's end", ended, cx);
        assert_eq!(seen(&view, cx), ("Selected".into(), false, false, None));
        assert!(matches!(
            left(&view, cx),
            action_row::Left::Actions {
                enabled: true,
                undo: None,
                ..
            }
        ));
        assert!(shown(cx).is_some(), "the window stays");

        click(summarize_click(), cx);
        starts.recv_timeout(WAIT).unwrap();
        assert_eq!(
            engine.calls().len(),
            2,
            "the cancelled run stopped at its cancel flag before its first piece, so the next runs"
        );
        pass.send(()).unwrap();
        until(&view, "the next run's end", ended, cx);
        assert_eq!(seen(&view, cx), ("Tres".into(), false, false, None));
    }

    #[gpui::test]
    fn translate_to_a_picked_language_runs_into_it_and_a_code_not_offered_runs_nothing(
        cx: &mut TestAppContext,
    ) {
        let mut rig = rig("window-row-translate");
        rig.feature.start().unwrap();
        let engine = rig.holder.engine();
        engine.reply(Reply::text("Short"));
        engine.reply(Reply::text("Kurz"));
        installed_over(
            desk,
            english_then_russian,
            rig.feature.service().clone(),
            cx,
        );
        show_text(summarize::ID, "Hello there", None, cx);
        let view = view(cx);
        until(&view, "the summary's end", ended, cx);

        click(GroupClick::TranslateTo("xx".into()), cx);
        assert_eq!(at_work(&view, cx), None, "not offered");
        click(GroupClick::TranslateTo("de".into()), cx);
        assert_eq!(at_work(&view, cx), Some(actions::TRANSLATE));
        until(&view, "the translation's end", ended, cx);
        assert_eq!(seen(&view, cx).0, "Kurz");
        let Plan::Run { system, user, .. } =
            plan(actions::TRANSLATE, "Short", Target::Picked("de"))
        else {
            panic!("a run");
        };
        let calls = engine.calls();
        assert_eq!(calls.len(), 2);
        assert_eq!((&calls[1].system, &calls[1].user), (&system, &user));
    }

    #[gpui::test]
    fn a_click_while_a_run_is_at_work_or_with_no_window_starts_nothing(cx: &mut TestAppContext) {
        let (rig, starts, pass) = gated("window-row-busy");
        let engine = rig.holder.engine();
        engine.reply(Reply::text("Hola"));
        installed_over(
            desk,
            english_then_russian,
            rig.feature.service().clone(),
            cx,
        );
        show_text(translate::ID, "Hello there", None, cx);
        let view = view(cx);
        starts.recv_timeout(WAIT).unwrap();
        for busy in [
            summarize_click(),
            GroupClick::TranslateTo("de".into()),
            GroupClick::Translate("de".into()),
            GroupClick::Undo,
        ] {
            click(busy.clone(), cx);
            assert_eq!(at_work(&view, cx), Some(actions::TRANSLATE), "{busy:?}");
        }
        pass.send(()).unwrap();
        until(&view, "the run's end", ended, cx);
        assert_eq!(seen(&view, cx).0, "Hola");
        assert_eq!(engine.calls().len(), 1, "one run");

        cx.update(|cx| on(Event::Button, cx));
        click(summarize_click(), cx);
        click(GroupClick::Cancel, cx);
        assert_eq!((at_work(&view, cx), engine.calls().len()), (None, 1));
    }

    #[gpui::test]
    fn the_view_draws_the_row_under_the_text_cancel_alone_while_at_work_and_no_row_without_the_model(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_component::init);
        let work = Work::new("Selected".into(), Some(actions::SUMMARIZE));
        let (view, window) = cx.add_window_view(|_, _| TextView::new(work, true, languages()));
        window.run_until_parked();
        assert!(window.debug_bounds("text-window-action-cancel").is_some());
        assert!(
            window
                .debug_bounds("text-window-action-summarize-tip")
                .is_none()
        );
        assert!(window.debug_bounds("text-window-action-undo-tip").is_none());

        view.update(window, |view, cx| {
            view.take(vec![job::Event::End(Ok("Short".into()))]);
            cx.notify();
        });
        window.run_until_parked();
        assert!(window.debug_bounds("text-window-action-cancel").is_none());
        assert!(
            window
                .debug_bounds("text-window-action-summarize-tip")
                .is_some()
        );
        assert!(window.debug_bounds("text-window-action-undo-tip").is_some());
        let row = window.debug_bounds("text-window-row").expect("the row");
        let text = window
            .debug_bounds("text-window-paragraph-0")
            .expect("the text");
        assert!(row.origin.y > text.origin.y, "under the text");

        let (view, window) =
            cx.add_window_view(|_, _| TextView::new(idle("Selected"), false, languages()));
        window.run_until_parked();
        assert!(window.debug_bounds("text-window-row").is_none());
        assert!(window.debug_bounds("text-window-line").is_some());
        assert_eq!(
            view.read_with(window, |view, _| action_row::line(
                &view.work.row(view.model),
                None
            )),
            Some(Line::GetModel)
        );
    }

    /// Draws a view as the text window does.
    struct Hosted(Entity<TextView>);

    impl Render for Hosted {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.0.clone()
        }
    }

    /// The view the window shows, drawn in a test window at `frame`.
    fn hosted(frame: ScreenRect, cx: &mut TestAppContext) -> &'static mut VisualTestContext {
        let view = view(cx);
        let bounds = gpui::Bounds::new(
            gpui::point(px(frame.x as f32), px(frame.y as f32)),
            gpui::size(px(frame.width as f32), px(frame.height as f32)),
        );
        let window = cx
            .update(|cx| {
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    |_, cx| cx.new(|_| Hosted(view)),
                )
            })
            .expect("a test window");
        let window = VisualTestContext::from_window(window.into(), cx).into_mut();
        window.run_until_parked();
        window
    }

    fn tips(cx: &mut TestAppContext) -> PopupTips {
        cx.update(|cx| cx.global::<TextWindow>().tips.clone())
    }

    /// Shows "Hello there" for Translate by a selection at `selection` in `app`; the window's
    /// frame.
    fn show_by(selection: ScreenRect, app: Option<&str>, cx: &mut TestAppContext) -> ScreenRect {
        let origin = origin(app, Some(selection));
        let (frame, _) = place(Some(&origin), &desk()).expect("a frame");
        let given = given("Hello there", Some(origin));
        cx.update(|cx| show(translate::ID, translate::ACTION, given, cx));
        cx.run_until_parked();
        frame
    }

    /// Moves the pointer over `selector` of the window at `frame` and waits out a tooltip's
    /// delay; the element's frame in global points.
    fn hover(
        window: &mut VisualTestContext,
        frame: ScreenRect,
        selector: &'static str,
    ) -> ScreenRect {
        let bounds = window.debug_bounds(selector).expect(selector);
        window.simulate_mouse_move(bounds.center(), None, Modifiers::none());
        window.executor().advance_clock(Duration::from_millis(500));
        window.run_until_parked();
        let points = |pixels: Pixels| f64::from(f32::from(pixels));
        rect(
            frame.x + points(bounds.origin.x),
            frame.y + points(bounds.origin.y),
            points(bounds.size.width),
            points(bounds.size.height),
        )
    }

    #[gpui::test]
    fn a_tooltip_shows_in_a_window_of_its_own_right_against_its_button_below_or_above_a_selection(
        cx: &mut TestAppContext,
    ) {
        let mut rig = rig("window-tips");
        rig.feature.start().unwrap();
        let engine = rig.holder.engine();
        installed_over(
            desk,
            english_then_russian,
            rig.feature.service().clone(),
            cx,
        );
        let tips = tips(cx);
        let close = toolcrab_ui::tooltip::text(t!("menus.window.close"));
        let visible = desk()[0].visible;
        let high = rect(300.0, 200.0, 200.0, 20.0);
        let low = rect(300.0, 700.0, 200.0, 20.0);
        for (selection, below) in [(high, true), (low, false)] {
            engine.reply(Reply::text("Hola amigo"));
            let frame = show_by(selection, None, cx);
            assert_eq!(
                frame.y >= selection.y + selection.height,
                below,
                "{frame:?}"
            );
            until(&view(cx), "the run's end", ended, cx);
            let window = hosted(frame, cx);
            for selector in [
                "text-window-close-tip",
                "text-window-action-translate-tip",
                "text-window-action-undo-tip",
            ] {
                let on = hover(window, frame, selector);
                let (text, tip) = tips.shown().expect(selector);
                if selector == "text-window-close-tip" {
                    assert_eq!(text, close);
                }
                let centre = |r: ScreenRect| r.x + r.width / 2.0;
                assert!(
                    (centre(tip) - centre(on)).abs() <= 0.5,
                    "centred: {selector} {tip:?} {on:?}"
                );
                let against = (tip.y + tip.height - on.y).abs() < 0.01
                    || (tip.y - (on.y + on.height)).abs() < 0.01;
                assert!(against, "against: {selector} {tip:?} {on:?}");
                let overlaps = tip.x < on.x + on.width
                    && on.x < tip.x + tip.width
                    && tip.y < on.y + on.height
                    && on.y < tip.y + tip.height;
                assert!(!overlaps, "{selector} {tip:?} {on:?}");
                assert!(
                    tip.x >= visible.x
                        && tip.y >= visible.y
                        && tip.x + tip.width <= visible.x + visible.width
                        && tip.y + tip.height <= visible.y + visible.height,
                    "inside the display: {selector} {tip:?}"
                );
            }
        }
    }

    #[gpui::test]
    fn the_line_that_offers_the_text_model_gives_its_whole_sentence_in_a_tooltip(
        cx: &mut TestAppContext,
    ) {
        installed_on(desk, cx);
        let frame = show_by(rect(300.0, 200.0, 200.0, 20.0), None, cx);
        until(&view(cx), "the run's end", ended, cx);
        view(cx).update(cx, |view, cx| {
            (view.model, view.work.failure) = (false, None);
            cx.notify();
        });
        let tips = tips(cx);
        let window = hosted(frame, cx);
        let on = hover(window, frame, "text-window-line-tip");
        let (text, _) = tips.shown().expect("a tooltip");
        let whole = t!(action_row::GET_MODEL);
        assert_eq!(text, toolcrab_ui::tooltip::text(whole));
        assert!(
            on.width > 0.0 && on.x + on.width <= frame.x + frame.width - 12.0,
            "inside the window's padding: {on:?}"
        );
    }

    #[gpui::test]
    fn the_tooltip_goes_when_the_window_closes_or_a_new_click_replaces_what_it_shows(
        cx: &mut TestAppContext,
    ) {
        installed_on(desk, cx);
        let tips = tips(cx);
        let selection = rect(300.0, 200.0, 200.0, 20.0);
        let app = Some("com.example.notes");
        let up = |cx: &mut TestAppContext| {
            let frame = show_by(selection, app, cx);
            hover(hosted(frame, cx), frame, "text-window-close-tip");
            assert!(tips.shown().is_some(), "up");
        };

        up(cx);
        cx.update(|cx| on(Event::Button, cx));
        assert_eq!(tips.shown(), None, "gone with the close button");

        up(cx);
        show_by(selection, app, cx);
        assert_eq!(
            tips.shown(),
            None,
            "gone with a new click at the same frame"
        );

        up(cx);
        report(&ESCAPES, app, cx);
        assert_eq!(tips.shown(), None, "gone with Escape");

        up(cx);
        report(&ACTIVATIONS, Some("com.example.other"), cx);
        assert_eq!(shown(cx), None);
        assert_eq!(tips.shown(), None, "gone with another app in front");
    }

    #[gpui::test]
    fn the_tooltip_goes_when_the_pointer_leaves_the_window(cx: &mut TestAppContext) {
        installed_on(desk, cx);
        let tips = tips(cx);
        let frame = show_by(rect(300.0, 200.0, 200.0, 20.0), None, cx);
        let window = hosted(frame, cx);
        let text = window
            .debug_bounds("text-window-paragraph-0")
            .expect("the text");
        window.simulate_mouse_move(text.center(), None, Modifiers::none());
        let elsewhere = Tip {
            id: "elsewhere".into(),
            text: "Elsewhere".into(),
            span: (0.0, 20.0),
            extent: None,
        };
        cx.update(|cx| tips.hover(elsewhere, true, cx));
        window.executor().advance_clock(Duration::from_millis(500));
        window.run_until_parked();
        assert!(tips.shown().is_some(), "up");

        window.simulate_mouse_move(gpui::point(px(-10.0), px(-10.0)), None, Modifiers::none());
        window.run_until_parked();
        assert_eq!(
            tips.shown(),
            None,
            "gone with the pointer out of the window"
        );
    }

    #[gpui::test]
    fn with_nothing_to_translate_into_the_first_right_button_shows_its_tooltip(
        cx: &mut TestAppContext,
    ) {
        installed_over(desk, only_english, unstarted(), cx);
        let tips = tips(cx);
        show_text(translate::ID, ENGLISH, None, cx);
        let selection = rect(300.0, 200.0, 200.0, 20.0);
        let (frame, _) = place(Some(&origin(None, Some(selection))), &desk()).expect("a frame");
        assert!(choose(&view(cx), cx), "no language to translate into");
        hover(hosted(frame, cx), frame, "text-window-copy-tip");
        let (text, _) = tips.shown().expect("the copy tooltip");
        assert_eq!(text, toolcrab_ui::tooltip::text(t!("menus.edit.copy")));
    }

    const ENGLISH: &str = "Yesterday evening we walked for a long time in the old park and \
        talked about our plans for the summer.";
    const RUSSIAN: &str = "Вчера вечером мы долго гуляли по старому парку и разговаривали о \
        планах на лето.";

    thread_local! {
        static STORED: RefCell<Vec<(String, serde_json::Value)>> = RefCell::default();
    }

    /// Makes the host's `store` keep each value in `STORED` and put it into the test settings.
    fn record_stores(cx: &mut TestAppContext) {
        STORED.with(|stored| stored.borrow_mut().clear());
        cx.update(|cx| {
            cx.set_global(toolcrab_ui::host::Host {
                store: |name, value, cx| {
                    let (section, key) = name.split_once('.').unwrap();
                    let word = value.as_str().unwrap().to_owned();
                    cx.global_mut::<TestSettings>()
                        .0
                        .set_key(section, key, word);
                    STORED.with(|stored| stored.borrow_mut().push((name.into(), value)));
                },
                ..quiet_host()
            });
        });
    }

    fn stored() -> Vec<(String, serde_json::Value)> {
        STORED.with(|stored| stored.borrow().clone())
    }

    /// The target of `view`'s Translate button.
    fn button_target(view: &Entity<TextView>, cx: &mut TestAppContext) -> Option<String> {
        view.read_with(cx, |view, _| view.translate.target.clone())
    }

    fn choose(view: &Entity<TextView>, cx: &mut TestAppContext) -> bool {
        view.read_with(cx, |view, _| view.work.choose)
    }

    #[gpui::test]
    fn a_window_opened_by_summarize_translates_by_its_button_into_the_rules_target_for_the_text_shown(
        cx: &mut TestAppContext,
    ) {
        let mut rig = rig("window-row-button");
        rig.feature.start().unwrap();
        let engine = rig.holder.engine();
        engine.reply(Reply::text(ENGLISH));
        engine.reply(Reply::text(RUSSIAN));
        installed_over(
            desk,
            english_then_russian,
            rig.feature.service().clone(),
            cx,
        );
        show_text(summarize::ID, "Selected text", None, cx);
        let view = view(cx);
        until(&view, "the summary's end", ended, cx);
        assert_eq!(button_target(&view, cx).as_deref(), Some("ru"));
        assert!(matches!(
            left(&view, cx),
            action_row::Left::Actions {
                translate: true,
                ..
            }
        ));

        click(GroupClick::Translate("ru".into()), cx);
        until(&view, "the translation's end", ended, cx);
        assert_eq!(seen(&view, cx).0, RUSSIAN);
        let Plan::Run { system, user, .. } =
            plan(actions::TRANSLATE, ENGLISH, Target::Picked("ru"))
        else {
            panic!("a run");
        };
        let calls = engine.calls();
        assert_eq!((&calls[1].system, &calls[1].user), (&system, &user));
        assert_eq!(
            button_target(&view, cx).as_deref(),
            Some("en"),
            "the target for the new text"
        );
        assert!(stored().is_empty() && !choose(&view, cx));
    }

    #[gpui::test]
    fn a_pick_other_than_the_buttons_target_is_stored_once_and_a_later_run_by_the_rule_uses_it(
        cx: &mut TestAppContext,
    ) {
        let mut rig = rig("window-row-pick");
        rig.feature.start().unwrap();
        let engine = rig.holder.engine();
        for reply in [ENGLISH, RUSSIAN, "Kurz", "Gut"] {
            engine.reply(Reply::text(reply));
        }
        installed_over(
            desk,
            english_then_russian,
            rig.feature.service().clone(),
            cx,
        );
        record_stores(cx);
        show_text(summarize::ID, "Selected text", None, cx);
        let view = view(cx);
        until(&view, "the summary's end", ended, cx);

        click(GroupClick::TranslateTo("ru".into()), cx);
        assert!(stored().is_empty(), "the button's own target");
        until(&view, "the translation's end", ended, cx);
        assert_eq!(seen(&view, cx).0, RUSSIAN, "it ran");

        click(GroupClick::TranslateTo("de".into()), cx);
        assert_eq!(
            stored(),
            [("text.translate_to".to_owned(), serde_json::json!("de"))]
        );
        until(&view, "the second translation's end", ended, cx);
        assert_eq!(seen(&view, cx).0, "Kurz");
        assert_eq!(
            view.read_with(cx, |view, _| view.languages.remembered),
            Some("de")
        );

        show_text(translate::ID, RUSSIAN, None, cx);
        let next = self::view(cx);
        until(&next, "the run by the rule", ended, cx);
        let languages = english_then_russian();
        let into = Target::Rule {
            remembered: Some("de"),
            languages: &languages,
        };
        let Plan::Run { system, target, .. } = plan(actions::TRANSLATE, RUSSIAN, into) else {
            panic!("a run");
        };
        assert_eq!(target, Some("de"));
        assert_eq!(engine.calls()[3].system, system);
        assert_eq!(stored().len(), 1);
    }

    #[gpui::test]
    fn translate_without_a_target_asks_for_a_language_until_a_pick_runs_and_summarize_never_does(
        cx: &mut TestAppContext,
    ) {
        let mut rig = rig("window-row-choose");
        rig.feature.start().unwrap();
        let engine = rig.holder.engine();
        engine.reply(Reply::text("Kurz"));
        engine.reply(Reply::text("Short"));
        installed_over(desk, only_english, rig.feature.service().clone(), cx);
        record_stores(cx);
        show_text(translate::ID, ENGLISH, None, cx);
        let view = view(cx);
        assert_eq!(seen(&view, cx), (ENGLISH.into(), false, false, None));
        assert!(choose(&view, cx));
        assert_eq!(
            button_target(&view, cx),
            None,
            "the button only opens the menu"
        );

        click(GroupClick::TranslateTo("de".into()), cx);
        assert!(!choose(&view, cx), "the pick runs and the hint goes");
        assert_eq!(stored().len(), 1);
        until(&view, "the translation's end", ended, cx);
        assert_eq!(seen(&view, cx).0, "Kurz", "the pick ran");

        show_text(summarize::ID, ENGLISH, None, cx);
        let summary = self::view(cx);
        assert!(!choose(&summary, cx));
        until(&summary, "the summary's end", ended, cx);
        assert!(!choose(&summary, cx));
    }

    #[gpui::test]
    fn the_view_draws_the_hint_only_while_it_is_to_choose_and_the_menu_has_the_room_above_the_row(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_component::init);
        let english = Languages {
            remembered: None,
            system: only_english(),
        };
        let (view, window) = cx.add_window_view(|_, _| TextView::new(idle(ENGLISH), true, english));
        window.run_until_parked();
        assert!(window.debug_bounds("text-window-line").is_none());
        assert!(
            window
                .debug_bounds("text-window-action-translate-tip")
                .is_some()
        );
        let row = window.debug_bounds("text-window-row").expect("the row");
        let room = window.update(|window, _| menu_room(window));
        assert_eq!(f32::from(row.origin.y), room, "the height above the row");

        view.update(window, |view, cx| {
            view.work.choose = true;
            cx.notify();
        });
        window.run_until_parked();
        assert!(
            window.debug_bounds("text-window-line").is_some(),
            "the hint"
        );
        assert_eq!(
            view.read_with(window, |view, _| {
                action_row::line(&view.work.row(view.model), view.work.failure.as_ref())
            }),
            None,
            "no other line"
        );
        assert!(
            window
                .debug_bounds("text-window-action-translate-tip")
                .is_some()
        );
    }

    /// What the fake read aloud action ran on: the text, the number of blocks, the origin.
    type Reads = Rc<RefCell<Vec<(String, usize, Option<Origin>)>>>;

    /// Registers a read aloud action that is ready while `ready` holds and keeps what it runs on.
    fn register_reader(ready: &Rc<Cell<bool>>, cx: &mut TestAppContext) -> Reads {
        let (ready, reads) = (ready.clone(), Reads::default());
        let kept = reads.clone();
        let action = toolcrab_ui::feature::SelectionAction {
            id: read_given::ID,
            title_key: read_given::TITLE_KEY,
            hint_key: read_given::HINT_KEY,
            icon: read_given::ICON,
            rank: read_given::RANK,
            ready: Rc::new(move |_| ready.get()),
            run: Rc::new(move |given, _| {
                kept.borrow_mut()
                    .push((given.text, given.blocks.len(), given.origin))
            }),
        };
        cx.update(|cx| toolcrab_ui::testing::register(vec![action], cx));
        reads
    }

    /// A new empty board behind the window's Copy; it is returned.
    fn fresh_board() -> SharedBoard {
        let board = SharedBoard::new(Board::default());
        BOARD.with(|shared| *shared.borrow_mut() = board.clone());
        board
    }

    /// The plain texts written to `board`, each with whether it was concealed.
    fn copies(board: &SharedBoard) -> Vec<(String, bool)> {
        board
            .0
            .writes()
            .into_iter()
            .map(|(content, rich, concealed)| {
                assert_eq!(rich, RichText::default(), "plain");
                let PasteboardContent::Text(text) = content else {
                    panic!("a text");
                };
                (text, concealed)
            })
            .collect()
    }

    /// Clicks `selector` drawn in `window`.
    fn press(window: &mut VisualTestContext, selector: &'static str) {
        let bounds = window.debug_bounds(selector).expect(selector);
        window.simulate_click(bounds.center(), Modifiers::none());
        window.run_until_parked();
    }

    #[gpui::test]
    fn copy_writes_the_text_shown_as_a_plain_copy_and_closes_the_window(cx: &mut TestAppContext) {
        capture_logs();
        let mut rig = rig("window-copy");
        rig.feature.start().unwrap();
        let engine = rig.holder.engine();
        installed_over(
            desk,
            english_then_russian,
            rig.feature.service().clone(),
            cx,
        );
        let board = fresh_board();
        let selection = rect(300.0, 200.0, 200.0, 20.0);

        engine.reply(Reply::text("Hola amigo"));
        let frame = show_by(selection, None, cx);
        until(&view(cx), "the translation's end", ended, cx);
        let window = hosted(frame, cx);
        assert!(
            window.debug_bounds("text-window-read-aloud").is_none(),
            "no read aloud registered"
        );
        press(window, "text-window-copy");
        cx.run_until_parked();
        assert_eq!(copies(&board), [("Hola amigo".into(), false)]);
        assert_eq!(shown(cx), None, "closed");
        assert_eq!(live(), (0, 0, 0), "nothing watched");
        let closed = format!("text window: closed for {} by copy", translate::ID);
        assert!(logged().iter().any(|line| line.contains(&closed)));
        assert!(
            logged()
                .iter()
                .any(|line| line == "text window: copy written")
        );

        engine.reply(Reply::text("Hola amigo"));
        show_by(selection, None, cx);
        let view = view(cx);
        until(&view, "the translation's end", ended, cx);
        click(GroupClick::Undo, cx);
        assert_eq!(seen(&view, cx).0, "Hello there");
        cx.update(copy_shown);
        cx.run_until_parked();
        assert_eq!(
            copies(&board),
            [("Hola amigo".into(), false), ("Hello there".into(), false)],
            "the earlier text after an undo"
        );
        assert_eq!(shown(cx), None);
    }

    #[gpui::test]
    fn read_aloud_runs_the_action_once_on_the_text_shown_and_the_window_stays(
        cx: &mut TestAppContext,
    ) {
        installed_on(desk, cx);
        let board = fresh_board();
        let ready = Rc::new(Cell::new(true));
        let reads = register_reader(&ready, cx);
        let selection = rect(300.0, 200.0, 200.0, 20.0);
        let frame = show_by(selection, Some("com.example.notes"), cx);
        until(&view(cx), "the run's end", ended, cx);
        let window = hosted(frame, cx);
        let tips = tips(cx);
        for (selector, title) in [
            ("text-window-read-aloud-tip", t!("features.read_aloud.name")),
            ("text-window-copy-tip", t!("menus.edit.copy")),
        ] {
            hover(window, frame, selector);
            let (text, _) = tips.shown().expect(selector);
            assert_eq!(text, toolcrab_ui::tooltip::text(title), "{selector}");
        }
        press(window, "text-window-read-aloud");
        cx.run_until_parked();
        assert_eq!(*reads.borrow(), [("Hello there".into(), 0, None)]);
        assert!(shown(cx).is_some(), "the window stays");
        assert!(copies(&board).is_empty());

        ready.set(false);
        press(window, "text-window-read-aloud");
        cx.run_until_parked();
        assert_eq!(
            reads.borrow().len(),
            1,
            "not ready at the click: nothing runs"
        );

        let frame = show_by(selection, None, cx);
        until(&view(cx), "the run's end", ended, cx);
        let window = hosted(frame, cx);
        assert!(
            window.debug_bounds("text-window-read-aloud").is_none(),
            "not ready as the window shows"
        );
        assert!(window.debug_bounds("text-window-copy").is_some());
    }

    /// The click number `click_count` of a row of clicks on `selector` drawn in `window`.
    fn click_number(
        click_count: usize,
        selector: &'static str,
        window: &mut VisualTestContext,
        cx: &mut TestAppContext,
    ) {
        let position = window.debug_bounds(selector).expect(selector).center();
        let button = gpui::MouseButton::Left;
        window.simulate_event(gpui::MouseDownEvent {
            button,
            position,
            click_count,
            ..Default::default()
        });
        window.simulate_event(gpui::MouseUpEvent {
            button,
            position,
            click_count,
            ..Default::default()
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn a_double_click_on_read_aloud_reads_once(cx: &mut TestAppContext) {
        installed_on(desk, cx);
        let reads = register_reader(&Rc::new(Cell::new(true)), cx);
        let frame = show_by(rect(300.0, 200.0, 200.0, 20.0), None, cx);
        until(&view(cx), "the run's end", ended, cx);
        let window = hosted(frame, cx);
        for row in [1, 2] {
            for click_count in [1, 2, 3] {
                click_number(click_count, "text-window-read-aloud", window, cx);
                assert_eq!(reads.borrow().len(), row, "row {row}, click {click_count}");
            }
        }
    }

    #[gpui::test]
    fn the_later_clicks_of_a_row_begun_elsewhere_neither_close_the_window_nor_copy_nor_paste(
        cx: &mut TestAppContext,
    ) {
        installed_on(desk, cx);
        let board = board_holding_x();
        FRONT.with(|front| *front.borrow_mut() = Some(AppId::bundle(NOTES)));
        for (selector, writes) in [
            ("text-window-close-tip", 0),
            ("text-window-copy", 1),
            ("text-window-paste", 2),
        ] {
            let frame = show_by(rect(300.0, 200.0, 200.0, 20.0), Some(NOTES), cx);
            until(&view(cx), "the run's end", ended, cx);
            let before = board.0.writes().len();
            let window = hosted(frame, cx);
            for click_count in [2, 3] {
                click_number(click_count, selector, window, cx);
                after(PASTE_DELAY, cx);
                assert!(shown(cx).is_some(), "{selector}, click {click_count}");
                assert_eq!(board.0.writes().len(), before, "{selector}");
            }
            click_number(1, selector, window, cx);
            after(PASTE_DELAY, cx);
            assert_eq!(shown(cx), None, "{selector}: a click of its own");
            assert_eq!(board.0.writes().len(), writes, "{selector}");
        }
    }

    #[gpui::test]
    fn while_a_run_is_at_work_a_click_on_read_aloud_or_copy_does_nothing(cx: &mut TestAppContext) {
        let (rig, starts, pass) = gated("window-right-busy");
        let engine = rig.holder.engine();
        engine.reply(Reply::text("Hola"));
        installed_over(
            desk,
            english_then_russian,
            rig.feature.service().clone(),
            cx,
        );
        let board = fresh_board();
        let reads = register_reader(&Rc::new(Cell::new(true)), cx);
        let frame = show_by(rect(300.0, 200.0, 200.0, 20.0), None, cx);
        let view = view(cx);
        starts.recv_timeout(WAIT).unwrap();
        let window = hosted(frame, cx);
        press(window, "text-window-read-aloud");
        press(window, "text-window-copy");
        cx.update(|cx| {
            read_shown(cx);
            copy_shown(cx);
        });
        cx.run_until_parked();
        assert!(reads.borrow().is_empty());
        assert!(copies(&board).is_empty());
        assert!(shown(cx).is_some(), "still shown");
        assert_eq!(at_work(&view, cx), Some(actions::TRANSLATE));
        pass.send(()).unwrap();
        until(&view, "the run's end", ended, cx);
    }

    const NOTES: &str = "com.example.notes";

    /// A new board behind the window's Copy and Paste, holding the user's "X"; it is returned.
    fn board_holding_x() -> SharedBoard {
        let board = SharedBoard::new(Board::holding(PasteboardRead::Content {
            content: PasteboardContent::Text("X".into()),
            source_app: None,
            rich: RichText::default(),
        }));
        BOARD.with(|shared| *shared.borrow_mut() = board.clone());
        board
    }

    fn held(text: &str, concealed: bool) -> Option<(PasteboardContent, bool)> {
        Some((PasteboardContent::Text(text.into()), concealed))
    }

    fn after(elapsed: Duration, cx: &mut TestAppContext) {
        cx.executor().advance_clock(elapsed);
        cx.run_until_parked();
    }

    #[gpui::test]
    fn paste_shows_only_where_the_selection_takes_text_in_a_known_app_and_a_paste_can_work(
        cx: &mut TestAppContext,
    ) {
        installed_on(desk, cx);
        let at = |editability, app: Option<&str>| {
            Some(Origin {
                editability,
                ..origin(app, Some(rect(300.0, 200.0, 200.0, 20.0)))
            })
        };
        for (origin, allowed, offered, case) in [
            (
                at(Editability::Editable, Some(NOTES)),
                true,
                true,
                "editable",
            ),
            (at(Editability::Unknown, Some(NOTES)), true, true, "unknown"),
            (
                at(Editability::ReadOnly, Some(NOTES)),
                true,
                false,
                "read-only",
            ),
            (at(Editability::Editable, None), true, false, "no app"),
            (None, true, false, "no origin"),
            (
                at(Editability::Editable, Some(NOTES)),
                false,
                false,
                "not allowed",
            ),
        ] {
            PASTE_ALLOWED.with(|cell| cell.set(allowed));
            let (frame, _) = place(origin.as_ref(), &desk()).expect("a frame");
            let given = given("Hello there", origin);
            cx.update(|cx| show(translate::ID, translate::ACTION, given, cx));
            until(&view(cx), "the run's end", ended, cx);
            assert_eq!(
                view(cx).read_with(cx, |view, _| view.pastes),
                offered,
                "{case}"
            );
            let window = hosted(frame, cx);
            assert_eq!(
                window.debug_bounds("text-window-paste").is_some(),
                offered,
                "{case}"
            );
            assert!(window.debug_bounds("text-window-copy").is_some(), "{case}");
        }
    }

    #[gpui::test]
    fn paste_puts_the_result_shown_over_the_selection_then_the_clipboard_back_and_closes_the_window(
        cx: &mut TestAppContext,
    ) {
        capture_logs();
        let mut rig = rig("window-paste");
        rig.feature.start().unwrap();
        let engine = rig.holder.engine();
        installed_over(
            desk,
            english_then_russian,
            rig.feature.service().clone(),
            cx,
        );
        let board = board_holding_x();
        engine.reply(Reply::text("Hola amigo"));
        let frame = show_by(rect(300.0, 200.0, 200.0, 20.0), Some(NOTES), cx);
        until(&view(cx), "the translation's end", ended, cx);
        let window = hosted(frame, cx);
        hover(window, frame, "text-window-paste-tip");
        let (tip, _) = tips(cx).shown().expect("the tooltip");
        assert_eq!(tip, toolcrab_ui::tooltip::text(t!("text.window.paste")));

        FRONT.with(|front| *front.borrow_mut() = Some(AppId::bundle(NOTES)));
        press(window, "text-window-paste");
        assert_eq!(shown(cx), None, "closed before the keys");
        assert!(sent_keys().is_empty());
        let closed = format!("text window: closed for {} by paste", translate::ID);
        assert!(logged().iter().any(|line| line.contains(&closed)));
        after(PASTE_DELAY, cx);
        assert_eq!(sent_keys(), [held("Hola amigo", true)], "the result, once");
        after(RESTORE_DELAY, cx);
        assert_eq!(board.0.held(), held("X", true), "put back");
        assert_eq!(sent_keys().len(), 1);
        assert_eq!(live(), (0, 0, 0), "nothing watched");
    }

    #[gpui::test]
    fn paste_with_another_app_in_front_keeps_the_window_and_its_text(cx: &mut TestAppContext) {
        installed_on(desk, cx);
        let board = board_holding_x();
        let frame = show_by(rect(300.0, 200.0, 200.0, 20.0), Some(NOTES), cx);
        let view = view(cx);
        until(&view, "the run's end", ended, cx);
        let before = seen(&view, cx).0;
        let window = hosted(frame, cx);
        FRONT.with(|front| *front.borrow_mut() = Some(AppId::bundle("com.example.mail")));
        press(window, "text-window-paste");
        assert!(shown(cx).is_some(), "the window stays");
        assert_eq!(seen(&view, cx).0, before);
        after(RESTORE_DELAY * 2, cx);
        assert!(board.0.writes().is_empty(), "the board untouched");
        assert!(sent_keys().is_empty());
        assert!(shown(cx).is_some());
    }

    #[gpui::test]
    fn while_a_run_is_at_work_a_click_on_paste_does_nothing(cx: &mut TestAppContext) {
        let (rig, starts, pass) = gated("window-paste-busy");
        let engine = rig.holder.engine();
        engine.reply(Reply::text("Hola"));
        installed_over(
            desk,
            english_then_russian,
            rig.feature.service().clone(),
            cx,
        );
        let board = board_holding_x();
        FRONT.with(|front| *front.borrow_mut() = Some(AppId::bundle(NOTES)));
        let frame = show_by(rect(300.0, 200.0, 200.0, 20.0), Some(NOTES), cx);
        let view = view(cx);
        starts.recv_timeout(WAIT).unwrap();
        let window = hosted(frame, cx);
        press(window, "text-window-paste");
        cx.update(paste_shown);
        after(RESTORE_DELAY * 2, cx);
        assert!(board.0.writes().is_empty());
        assert!(sent_keys().is_empty());
        assert!(shown(cx).is_some(), "still shown");
        assert_eq!(at_work(&view, cx), Some(actions::TRANSLATE));
        pass.send(()).unwrap();
        until(&view, "the run's end", ended, cx);
    }

    /// Decision record: `docs/adr/0096-section-and-row-layout.md`.
    #[gpui::test]
    fn the_right_group_fits_beside_the_left_group_in_every_locale(cx: &mut TestAppContext) {
        let mut rig = rig("window-right-fit");
        rig.feature.start().unwrap();
        let engine = rig.holder.engine();
        installed_over(
            desk,
            english_then_russian,
            rig.feature.service().clone(),
            cx,
        );
        register_reader(&Rc::new(Cell::new(true)), cx);
        engine.reply(Reply::text(RUSSIAN));
        let frame = show_by(rect(300.0, 200.0, 200.0, 20.0), Some(NOTES), cx);
        let view = view(cx);
        until(&view, "the translation's end", ended, cx);
        assert!(
            button_target(&view, cx).is_some(),
            "a Translate target shows"
        );
        let window = hosted(frame, cx);

        let points = |pixels: Pixels| f64::from(f32::from(pixels));
        let drawn = |window: &mut VisualTestContext, selector: &'static str| {
            window.debug_bounds(selector).map(|bounds| {
                let x = points(bounds.origin.x);
                (selector, x, x + points(bounds.size.width))
            })
        };
        let first = drawn(window, "text-window-action-summarize-tip")
            .or_else(|| drawn(window, "text-window-action-more"))
            .expect("Summarize or More");
        let row: Vec<_> = [
            "text-window-action-translate-tip",
            "text-window-action-undo-tip",
            "text-window-read-aloud-tip",
            "text-window-paste-tip",
            "text-window-copy-tip",
        ]
        .into_iter()
        .map(|selector| drawn(window, selector).expect(selector))
        .collect();
        let row: Vec<_> = std::iter::once(first).chain(row).collect();
        for pair in row.windows(2) {
            let ((left, _, end), (right, start, _)) = (pair[0], pair[1]);
            assert!(
                end <= start + 0.5,
                "{left} ends at {end}, {right} starts at {start}"
            );
        }
        let inner = SIZE.0 - action_row::ROW_PADDING - 2.0;
        let (_, _, end) = row[row.len() - 1];
        assert!(
            end <= 1.0 + 12.0 + inner + 0.5,
            "the last right button ends at {end}"
        );

        let (_, start, end) = row[1];
        let translate = end - start;
        let icon = action_row::ICON_BUTTON;
        let right = [icon, icon, icon];
        let room = action_row::left_room(SIZE.0, &right, translate);
        let locales = toolcrab_ui::i18n::available();
        assert_eq!(locales.len(), 12);
        for locale in locales {
            let (summarize, more) = window.update(|window, _| {
                let text = |key| toolcrab_ui::i18n::text_in(locale, key, &[]);
                (
                    action_row::button_width(action_row::label_width(
                        &text(action_row::SUMMARIZE_LABEL),
                        window,
                    )),
                    action_row::more_width(&text("dictation.panel.more"), window),
                )
            });
            let first = match action_row::fitting(&[summarize], more, room) {
                1 => summarize,
                _ => more,
            };
            let used = action_row::spread(&[first, translate, icon])
                + action_row::GAP
                + action_row::spread(&right);
            assert!(used <= inner + 0.5, "{locale}: the row takes {used}");
        }
    }
}
