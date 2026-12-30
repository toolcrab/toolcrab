//! The window that asks whether to remove what Toolcrab left and then shows the clean-up, and the
//! way to it from the watcher's thread: [`with_windows`] gives [`Windows`], [`Windows::open`] gives
//! an [`OpenQuestion`], [`OpenQuestion::start_clean_up`] gives a [`Progress`]. GPUI starts with the
//! first question, so a normal login never starts it.

use std::convert::Infallible;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::path::Path;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::Duration;

use futures::channel::mpsc;
use futures::executor::block_on;
use futures::stream::Peekable;
use futures::{Stream, StreamExt};
use gpui::prelude::*;
use gpui::{
    App, Bounds, Context, Div, FocusHandle, Pixels, QuitMode, Role, SharedString, Size, Stateful,
    Subscription, TitlebarOptions, Window, WindowAppearance, WindowBounds, WindowOptions,
    WindowTextSystem, div, px, size,
};
use gpui_component::button::Button;
use gpui_component::{
    ActiveTheme, Disableable, Root, Sizable, StyledExt, Theme, ThemeRegistry, h_flex, v_flex,
};
use toolcrab_core::{Settings, ThemeMode};
use toolcrab_platform::removal_watch::{Answer, Removal, Unanswered};
use toolcrab_ui::clicks::OnFirstClick;
use toolcrab_ui::{i18n, key};

use super::clean_up;
use crate::uninstall::Downloads;
use crate::{config_migrations, language, main_window, theme};

mod progress;

pub use progress::Progress;
use progress::{News, Shown};

const WIDTH: f32 = 520.0;
const PADDING: f32 = 24.0;
const GAP: f32 = 12.0;
const TITLE_TEXT: f32 = 20.0;
const TITLE_LINE: f32 = 28.0;
const BODY_TEXT: f32 = 16.0;
const BODY_LINE: f32 = 24.0;
const BUTTON_HEIGHT: f32 = 36.0;

/// Asks for a question to be shown. `opened` is dropped unused when it cannot be.
struct Request {
    removal: Removal,
    /// What the answer Remove would delete of the downloads.
    downloads: Option<Downloads>,
    opened: Sender<OpenQuestion>,
}

type Requests = Peekable<mpsc::UnboundedReceiver<Request>>;

/// The way to the windows from the watcher's thread.
pub struct Windows(mpsc::UnboundedSender<Request>);

impl Windows {
    /// Looks for the downloads and shows the question, and returns when its window is open.
    pub fn open(&self, removal: Removal) -> Result<OpenQuestion, Unanswered> {
        let (opened, question) = channel();
        let request = Request {
            removal,
            downloads: clean_up::downloads(),
            opened,
        };
        self.0
            .unbounded_send(request)
            .map_err(|_| Unanswered::NoWindow)?;
        question.recv().map_err(|_| Unanswered::NoWindow)
    }
}

/// The question on the screen. Dropping it closes the window; a click after that answers nothing.
///
/// Decision record: `docs/adr/0139-removal-watcher-asks-never-acts-alone.md`.
pub struct OpenQuestion {
    answer: Receiver<Answer>,
    /// The window closes when this is dropped.
    news: mpsc::UnboundedSender<News>,
    /// Ends when the window is gone.
    closed: Receiver<Infallible>,
}

impl OpenQuestion {
    /// Waits up to `how_long` for the answer, or for the window to be closed without one. `None`:
    /// the time passed and the question is still open. The answer is given once; the window stays
    /// after it, with its buttons off.
    pub fn wait(&self, how_long: Duration) -> Option<Result<Answer, Unanswered>> {
        match self.answer.recv_timeout(how_long) {
            Ok(answer) => Some(Ok(answer)),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => Some(Err(Unanswered::NoAnswer)),
        }
    }

    /// Shows in the same window that the clean-up runs.
    pub fn start_clean_up(self) -> Progress {
        Progress::start(self.news, self.closed)
    }

    /// Says in the same window that nothing was removed, and returns once the person has closed it;
    /// at once when there is no window any more.
    pub fn show_nothing_removed(self) {
        let _ = self.news.unbounded_send(News::NothingRemoved);
        let _ = self.closed.recv();
    }
}

/// Runs `run` on a thread of its own and the windows on this one, which must be the main thread
/// and the only one. Returns when `run` has ended; on macOS the process ends with the exit code 0
/// instead when a question was shown.
///
/// Decision record: `docs/adr/0139-removal-watcher-asks-never-acts-alone.md`.
pub fn with_windows(run: impl FnOnce(Windows) + Send + 'static) {
    toolcrab_platform::choose_display_backend();
    host(run, start_gpui);
}

/// [`with_windows`] with the `start` of GPUI, which is called at the first request. When `start`
/// panics or returns, every open request ends without a window.
fn host(run: impl FnOnce(Windows) + Send + 'static, start: impl FnOnce(Requests)) {
    let (sender, requests) = mpsc::unbounded();
    let watcher = std::thread::Builder::new()
        .name("toolcrab-removal".into())
        .spawn(move || run(Windows(sender)));
    let watcher = match watcher {
        Ok(watcher) => watcher,
        Err(error) => {
            log::error!("removal watcher: cannot start its thread: {error}");
            return;
        }
    };
    let mut requests = requests.peekable();
    if block_on(Pin::new(&mut requests).peek()).is_some()
        && catch_unwind(AssertUnwindSafe(|| start(requests))).is_err()
    {
        log::error!("removal watcher: cannot show the question: GPUI failed");
    }
    if let Err(panic) = watcher.join() {
        resume_unwind(panic);
    }
}

fn start_gpui(requests: Requests) {
    gpui_platform::application()
        .with_assets(toolcrab_ui::Assets)
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx: &mut App| {
            #[cfg(target_os = "linux")]
            cx.set_app_identity(crate::APP_ID, main_window::APP_NAME);
            let config = toolcrab_platform::app_dirs().map(|dirs| dirs.config.join("config.toml"));
            let settings = match config {
                Ok(config) => read_settings(&config),
                Err(error) => {
                    log::warn!("removal watcher: using default settings: {error:#}");
                    Settings::fresh(config_migrations::STEPS)
                }
            };
            i18n::init();
            language::init(&settings);
            gpui_component::init(cx);
            serve(requests, Rc::new(settings), cx);
        });
}

/// The settings in the file `config` as the app would read them; the defaults when it is missing
/// or broken. Writes nothing.
fn read_settings(config: &Path) -> Settings {
    match Settings::load_with(config, config_migrations::STEPS) {
        Ok(loaded) => loaded.settings,
        Err(error) => {
            log::warn!("removal watcher: using default settings: {error}");
            Settings::fresh(config_migrations::STEPS)
        }
    }
}

/// Shows each question of `requests`, and quits when no more can come.
fn serve(
    mut requests: impl Stream<Item = Request> + Unpin + 'static,
    settings: Rc<Settings>,
    cx: &mut App,
) {
    cx.set_window_appearance(match settings.theme {
        ThemeMode::System => None,
        ThemeMode::Light => Some(WindowAppearance::Light),
        ThemeMode::Dark => Some(WindowAppearance::Dark),
    });
    cx.spawn(async move |cx| {
        while let Some(request) = requests.next().await {
            cx.update(|cx| {
                let texts = Texts::new(&i18n::locale(), request.removal, request.downloads);
                match open_window(texts, &settings, cx) {
                    Ok(question) => drop(request.opened.send(question)),
                    Err(error) => {
                        log::error!("removal watcher: cannot show the question: {error:#}");
                    }
                }
            });
        }
        cx.update(|cx| cx.quit());
    })
    .detach();
}

/// Opens the window with `texts`, in front. An error without a display.
///
/// Decision record: `docs/adr/0139-removal-watcher-asks-never-acts-alone.md`.
fn open_window(
    texts: Texts,
    settings: &Rc<Settings>,
    cx: &mut App,
) -> anyhow::Result<OpenQuestion> {
    anyhow::ensure!(!cx.displays().is_empty(), "there is no display");
    show_theme(settings, cx.window_appearance(), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            window_size(&texts, cx),
            cx,
        ))),
        titlebar: Some(TitlebarOptions {
            title: Some(main_window::APP_NAME.into()),
            ..Default::default()
        }),
        focus: true,
        is_resizable: false,
        is_minimizable: false,
        app_id: Some(crate::APP_ID.into()),
        ..Default::default()
    };
    let (sender, answer) = channel();
    let (open, closed) = channel();
    let (news, told) = mpsc::unbounded();
    let settings = settings.clone();
    let window = cx.open_window(options, |window, cx| {
        let view = cx.new(|cx| QuestionView::new(texts, sender, open, settings, window, cx));
        view.update(cx, |_, cx| listen(told, window, cx));
        cx.new(|cx| Root::new(view, window, cx))
    })?;
    cx.activate(true);
    window.update(cx, |_, window, _| window.activate_window())?;
    Ok(OpenQuestion {
        answer,
        news,
        closed,
    })
}

/// Shows what `told` brings, and closes `window` when it ends.
fn listen(
    mut told: mpsc::UnboundedReceiver<News>,
    window: &mut Window,
    cx: &mut Context<QuestionView>,
) {
    cx.spawn_in(window, async move |view, cx| {
        while let Some(news) = told.next().await {
            let shown = view.update_in(cx, |view, window, cx| view.hear(news, window, cx));
            if shown.is_err() {
                return;
            }
        }
        let _ = view.update_in(cx, |_, window, _| window.remove_window());
    })
    .detach();
}

/// Shows the default light or dark theme, whichever `settings` ask for while the system looks
/// `system`.
fn show_theme(settings: &Settings, system: WindowAppearance, cx: &mut App) {
    let mode = theme::decide(settings, system, ThemeRegistry::global(cx).themes()).mode;
    Theme::change(mode, None, cx);
}

/// What the window says.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Texts {
    title: SharedString,
    /// Three, and a fourth about the downloads that would be deleted when there are any.
    sentences: Vec<SharedString>,
    remove: SharedString,
    keep: SharedString,
}

impl Texts {
    /// Decision record: `docs/adr/0142-uninstall-deletes-downloads-keeps-content.md`.
    fn new(locale: &str, removal: Removal, downloads: Option<Downloads>) -> Self {
        let text = |key: &str| i18n::text_in(locale, key, &[]);
        let remove = text(key!("removal_question.remove"));
        let keep = text(key!("removal_question.keep"));
        let what = match removal {
            Removal::InTrash => key!("removal_question.in_trash"),
            Removal::Gone => key!("removal_question.gone"),
        };
        let choices = i18n::text_in(
            locale,
            key!("removal_question.choices"),
            &[("remove", &remove), ("keep", &keep)],
        );
        let downloads = downloads.map(|downloads| match downloads.bytes {
            Some(bytes) => i18n::text_in(
                locale,
                key!("removal_question.downloads_sized"),
                &[("remove", &remove), ("size", &i18n::bytes(bytes))],
            ),
            None => i18n::text_in(
                locale,
                key!("removal_question.downloads"),
                &[("remove", &remove)],
            ),
        });
        let left = text(key!("removal_question.left"));
        let sentences = [text(what), left, choices].into_iter().chain(downloads);
        Self {
            title: text(key!("removal_question.title")).into(),
            sentences: sentences.map(SharedString::from).collect(),
            remove: remove.into(),
            keep: keep.into(),
        }
    }
}

/// The window's size, in which `texts` are drawn whole.
fn window_size(texts: &Texts, cx: &App) -> Size<Pixels> {
    let text_system = WindowTextSystem::new(cx.text_system().clone());
    let font = gpui::font(cx.theme().font_family.clone());
    let height = |text: &str, font, text_size, line: f32| {
        let width = WIDTH - 2.0 * PADDING;
        toolcrab_ui::wrapped_lines_in(text, font, px(text_size), width, &text_system) as f32 * line
    };
    let title = height(&texts.title, font.clone().bold(), TITLE_TEXT, TITLE_LINE);
    let body: f32 = texts
        .sentences
        .iter()
        .map(|text| GAP + height(text, font.clone(), BODY_TEXT, BODY_LINE))
        .sum();
    let buttons = PADDING + BUTTON_HEIGHT;
    size(px(WIDTH), px(2.0 * PADDING + title + body + buttons))
}

enum Stage {
    /// The question; `None` once a button was clicked.
    Question(Option<Sender<Answer>>),
    /// The clean-up and then its result, or only the result that nothing was removed.
    CleanUp(Shown),
}

/// The window's content. It has the focus when the window opens and when the clean-up starts, and
/// no button has it.
///
/// Decision record: `docs/adr/0139-removal-watcher-asks-never-acts-alone.md`.
struct QuestionView {
    texts: Texts,
    stage: Stage,
    focus: FocusHandle,
    /// Dropped with the window, which [`Progress::finish`] waits for.
    _open: Sender<Infallible>,
    _follows_system: Subscription,
}

impl QuestionView {
    fn new(
        texts: Texts,
        answer: Sender<Answer>,
        open: Sender<Infallible>,
        settings: Rc<Settings>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let view = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            view.read_with(cx, |view, _| view.may_close())
                .unwrap_or(true)
        });
        Self {
            texts,
            stage: Stage::Question(Some(answer)),
            focus,
            _open: open,
            _follows_system: window.observe_window_appearance(move |window, cx| {
                show_theme(&settings, window.appearance(), cx);
                window.refresh();
            }),
        }
    }

    fn answer(&mut self, answer: Answer, cx: &mut Context<Self>) {
        if let Stage::Question(sender) = &mut self.stage
            && let Some(sender) = sender.take()
        {
            let _ = sender.send(answer);
            cx.notify();
        }
    }

    fn hear(&mut self, news: News, window: &mut Window, cx: &mut Context<Self>) {
        match (news, &mut self.stage) {
            (News::Started, stage) => {
                *stage = Stage::CleanUp(Shown::default());
                window.focus(&self.focus, cx);
            }
            (News::NothingRemoved, stage) => {
                *stage = Stage::CleanUp(Shown::nothing_removed());
                window.focus(&self.focus, cx);
            }
            (News::Line(line), Stage::CleanUp(shown)) => shown.add(line),
            (News::Ended { failed }, Stage::CleanUp(shown)) => shown.finish(failed),
            (News::Line(_) | News::Ended { .. }, Stage::Question(_)) => {
                unreachable!("only a `Progress` tells these, and it has told the start first")
            }
        }
        cx.notify();
    }

    /// Whether the person may close the window: not from the answer until the result is shown.
    ///
    /// Decision record: `docs/adr/0139-removal-watcher-asks-never-acts-alone.md`.
    fn may_close(&self) -> bool {
        match &self.stage {
            Stage::Question(answer) => answer.is_some(),
            Stage::CleanUp(shown) => shown.has_ended(),
        }
    }

    fn question(&self, open: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let button = |id, label: &SharedString, answer| {
            large_button(id, label.clone())
                .disabled(!open)
                .on_first_click(cx.listener(move |this, _, _, cx| this.answer(answer, cx)))
        };
        let keep = button(KEEP, &self.texts.keep, Answer::KeepEverything);
        let remove = button(REMOVE, &self.texts.remove, Answer::Remove);
        dialog(&self.texts)
            .child(
                v_flex()
                    .id("removal-question-texts")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .gap(px(GAP))
                    .child(title(&self.texts.title))
                    .children((0..).zip(&self.texts.sentences).map(sentence)),
            )
            .child(
                h_flex()
                    .flex_none()
                    .justify_end()
                    .gap(px(GAP))
                    .child(keep)
                    .child(remove),
            )
    }
}

impl Render for QuestionView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match &self.stage {
            Stage::Question(answer) => self.question(answer.is_some(), cx),
            Stage::CleanUp(shown) => shown.content(cx),
        };
        content
            .track_focus(&self.focus)
            .size_full()
            .p(px(PADDING))
            .gap(px(PADDING))
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .text_size(px(BODY_TEXT))
            .line_height(px(BODY_LINE))
    }
}

fn large_button(id: &'static str, label: SharedString) -> Button {
    Button::new(id)
        .debug_selector(|| id.into())
        .outline()
        .large()
        .h(px(BUTTON_HEIGHT))
        .label(label.clone())
        .accessibility_label(label)
}

const KEEP: &str = "removal-question-keep";
const REMOVE: &str = "removal-question-remove";

/// The window's content, which a screen reader reads out when the window opens.
fn dialog(texts: &Texts) -> Stateful<Div> {
    v_flex()
        .id("removal-question")
        .role(Role::AlertDialog)
        .aria_label(texts.title.clone())
        .aria_description(texts.sentences.join(" "))
}

fn title(text: &SharedString) -> Stateful<Div> {
    div()
        .id("removal-question-title")
        .role(Role::Heading)
        .aria_label(text.clone())
        .debug_selector(|| "removal-question-title".into())
        .flex_none()
        .text_size(px(TITLE_TEXT))
        .line_height(px(TITLE_LINE))
        .font_bold()
        .child(text.clone())
}

fn sentence((number, text): (usize, &SharedString)) -> Stateful<Div> {
    div()
        .id(("removal-question-sentence", number))
        .role(Role::Paragraph)
        .aria_label(text.clone())
        .debug_selector(|| format!("removal-question-sentence-{number}"))
        .flex_none()
        .text_size(px(BODY_TEXT))
        .line_height(px(BODY_LINE))
        .child(text.clone())
}

#[cfg(test)]
mod tests;
