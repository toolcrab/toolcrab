//! The model block of a Settings page: the state row of a model downloaded as a set of files
//! ([`toolcrab_fetch::set`]), with the progress of a download, a mark, the text and the button that
//! fits (Download, Cancel, Try again), or a button that removes the files once they are there. It
//! knows no feature: the caller gives the state, the size, the commands' names and what a click
//! does.

use std::rc::Rc;

use gpui::prelude::FluentBuilder;
use gpui::{App, Div, InteractiveElement, ParentElement, SharedString};
use gpui::{Styled, div, px};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::progress::Progress;
use gpui_component::{Disableable, Icon, Sizable, h_flex};
use toolcrab_core::fault::Cause;
use toolcrab_engine_kit::Keep;
use toolcrab_fetch::set::{DownloadFailure, FailureCause, ModelState};

use crate::attention::{self, Tone};
use crate::clicks::OnFirstClick;
use crate::failure_line::failure_line;
use crate::fault;
use crate::i18n::{bytes, percent, text_in};
use crate::{Lucide, icon_button, key, t};

/// The widest a failure stands with its button: a settings row gives its control the width it asks
/// for, and the row's label needs the rest.
const FAILURE_MAX_WIDTH: f32 = 240.0;

/// What the state row of a model shows.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelView {
    pub text: String,
    /// The share downloaded, `0.0..=1.0`; only while downloading.
    pub fraction: Option<f32>,
    /// The button's text and the command it dispatches.
    pub button: Option<(String, &'static str)>,
    /// Set while the model cannot be used: the row is marked and its button made primary.
    pub alert: Option<Tone>,
    /// The text may be cut short with an ellipsis; else it keeps its whole width on one line and
    /// the row's label gives way. A failure ([`Tone::Error`]) wraps whatever this says.
    pub shortens: bool,
    /// A second line of the text's tooltip; [`model_view`] gives none.
    pub detail: Option<String>,
}

/// The row of a model of `size` bytes in `state`, whose buttons dispatch `download` (also to try
/// again) and `cancel`. Progress past the total counts as the total; of a total of 0, as none.
/// A failed download says its cause ([`failure_reason`]) without [`DownloadFailure::detail`].
///
/// Decision record: `docs/adr/0130-dictation-refusal-reaches-its-reader.md`.
pub fn model_view(
    state: &ModelState,
    size: u64,
    download: &'static str,
    cancel: &'static str,
) -> ModelView {
    let button = |key: &str, command| Some((t!(key), command));
    match state {
        ModelState::Missing => ModelView {
            text: t!("settings.model.missing", size = bytes(size)),
            fraction: None,
            button: button(key!("settings.model.download"), download),
            alert: Some(Tone::Warning),
            shortens: false,
            detail: None,
        },
        ModelState::Downloading { done, total } => {
            let done = (*done).min(*total);
            let fraction = share(done, *total);
            let progress = t!(
                "settings.model.progress",
                done = bytes(done),
                total = bytes(*total)
            );
            ModelView {
                text: format!("{} · {progress}", percent((fraction * 100.0).floor())),
                fraction: Some(fraction as f32),
                button: button(key!("settings.model.cancel"), cancel),
                alert: None,
                shortens: false,
                detail: None,
            }
        }
        ModelState::Ready => ModelView {
            text: t!("settings.model.ready"),
            fraction: None,
            button: None,
            alert: None,
            shortens: false,
            detail: None,
        },
        ModelState::Failed(why) => ModelView {
            text: t!("settings.model.failed", reason = failure_reason(why)),
            fraction: None,
            button: button(key!("settings.model.retry"), download),
            alert: Some(Tone::Error),
            shortens: false,
            detail: None,
        },
    }
}

/// The part of `total` that `done` is, `0.0..=1.0`: past the total it is all, of a total of 0
/// nothing.
pub(crate) fn share(done: u64, total: u64) -> f64 {
    match total {
        0 => 0.0,
        _ => done.min(total) as f64 / total as f64,
    }
}

/// Why a model download failed and what to do, in the user's language, for the `%{reason}` of
/// `settings.model.failed`. It holds nothing of `failure.detail`, which is English.
///
/// Decision record: `docs/adr/0130-dictation-refusal-reaches-its-reader.md`.
pub fn failure_reason(failure: &DownloadFailure) -> String {
    reason_in(&crate::i18n::locale(), failure.cause)
}

/// The line of a model whose files could not be deleted for `cause`: why and what to do, in the
/// user's language.
///
/// Decision record: `docs/adr/0130-dictation-refusal-reaches-its-reader.md`.
pub fn delete_failed(cause: FailureCause) -> String {
    delete_failed_in(&crate::i18n::locale(), cause)
}

fn delete_failed_in(locale: &str, cause: FailureCause) -> String {
    let reason = reason_in(locale, cause);
    text_in(
        locale,
        key!("settings.model.delete_failed"),
        &[("reason", &reason)],
    )
}

fn reason_in(locale: &str, cause: FailureCause) -> String {
    let text = |key, args: &[(&str, &dyn std::fmt::Display)]| text_in(locale, key, args);
    match cause {
        FailureCause::Network => text(key!("settings.model.failure.network"), &[]),
        FailureCause::Server(status) => text(
            key!("settings.model.failure.server"),
            &[("status", &status)],
        ),
        FailureCause::DiskFull => fault::reason_in(locale, Cause::DiskFull),
        FailureCause::Disk => text(key!("settings.model.failure.disk"), &[]),
        FailureCause::Corrupt => text(key!("settings.model.failure.corrupt"), &[]),
        FailureCause::Unexpected => fault::reason_in(locale, Cause::Other),
    }
}

/// The choices of a "keep the model in memory" dropdown: each [`Keep`]'s word ([`Keep::as_config`])
/// with its label, in [`Keep::ALL`] order.
pub fn keep_options() -> Vec<(SharedString, SharedString)> {
    Keep::ALL
        .into_iter()
        .map(|keep| {
            let label = match keep {
                Keep::AtOnce => t!("settings.model.keep_at_once"),
                Keep::FiveMinutes => t!("settings.model.keep_five_minutes"),
                Keep::WhileRunning => t!("settings.model.keep_while_running"),
            };
            (
                SharedString::from(keep.as_config()),
                SharedString::from(label),
            )
        })
        .collect()
}

/// Runs a click of the row's button with the command it names (the removal goes through
/// [`OnRemove`]).
pub type OnButton = Rc<dyn Fn(&'static str, &mut App)>;
/// The removal of a model's files.
pub type OnRemove = Rc<dyn Fn(&mut App)>;

/// The button that removes the files of a model that is there: its tooltip and its click.
pub struct Remove {
    pub tooltip: String,
    pub on_click: OnRemove,
}

/// Fills `row` with `view`: the progress, a mark, the text and the button, which calls
/// `on_button` with its command and is disabled unless the service `runs`. With no button for
/// the state (the model is there), `remove` gives the trash button in its place. The element ids
/// start with `id` and end with `slot`, which keeps several rows apart. A failure
/// ([`Tone::Error`]) is whole: the row grows with it, so it must not have a fixed height.
pub fn state_row(
    row: Div,
    mut view: ModelView,
    runs: bool,
    (id, slot): (&'static str, usize),
    on_button: OnButton,
    remove: Option<Remove>,
    cx: &App,
) -> Div {
    let part = |name: &str| (SharedString::from(format!("{id}-{name}")), slot);
    let mut row = row.min_h_6().gap_2().items_center();
    if let Some(fraction) = view.fraction {
        row = row.child(
            Progress::new(part("progress"))
                .w_20()
                .value(fraction * 100.0),
        );
    }
    let alerted = view.alert.is_some();
    let command = view.button.take();
    let ready = command.is_none();
    let button = if let Some((label, command)) = command {
        let button = Button::new(part("action"))
            .debug_selector(|| "model-action".into())
            .label(label)
            .small()
            .flex_none()
            .disabled(!runs);
        let button = if alerted { button.primary() } else { button };
        Some(button.on_first_click(move |_, _, cx| on_button(command, cx)))
    } else {
        remove.map(|remove| {
            let on_click = remove.on_click;
            icon_button(part("remove"), Lucide::Trash, remove.tooltip)
                .debug_selector(|| "model-remove".into())
                .flex_none()
                .disabled(!runs)
                .on_first_click(move |_, _, cx| on_click(cx))
        })
    };
    if view.alert == Some(Tone::Error) {
        return row.child(failed(view, button, id, &part, cx));
    }
    mark_and_text(row, view, ready, &part, cx).children(button)
}

/// Fills `row` with a line that has no button: the mark of `view.alert` (else the check mark)
/// and `view.text`, whole when it is a failure, with `view.detail` in its tooltip; its button and
/// progress are not shown. The text's id is `id`-text with `slot`.
pub fn status_line(row: Div, view: ModelView, (id, slot): (&'static str, usize), cx: &App) -> Div {
    let part = |name: &str| (SharedString::from(format!("{id}-{name}")), slot);
    let row = row.min_h_6().gap_2().items_center();
    if view.alert == Some(Tone::Error) {
        return row.child(failed(view, None, id, &part, cx));
    }
    mark_and_text(row, view, true, &part, cx)
}

/// The sentence of a failed `view` whole, with `button` beside it, or under it when both do not
/// fit in [`FAILURE_MAX_WIDTH`]; `view.detail` is in the sentence's tooltip.
///
/// Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.
fn failed(
    view: ModelView,
    button: Option<Button>,
    id: &'static str,
    part: &dyn Fn(&str) -> (SharedString, usize),
    cx: &App,
) -> Div {
    let line = failure_line(id, Tone::Error, view.text, cx);
    let sentence = div().id(part("text")).min_w_0().child(line);
    let sentence = match view.detail.filter(|detail| !detail.trim().is_empty()) {
        Some(detail) => crate::tooltip::tipped(sentence, detail),
        None => sentence,
    };
    h_flex()
        .min_w_0()
        .max_w(px(FAILURE_MAX_WIDTH))
        .flex_wrap()
        .justify_end()
        .gap_x_2()
        .gap_y_1()
        .child(sentence)
        .children(button)
}

/// Adds to `row` the mark of `view.alert` (the check mark instead when `ready`) and
/// `view.text`, cut short when it `shortens`, with the whole text and the detail in its tooltip.
fn mark_and_text(
    mut row: Div,
    view: ModelView,
    ready: bool,
    part: &dyn Fn(&str) -> (SharedString, usize),
    cx: &App,
) -> Div {
    let ModelView {
        text,
        alert,
        shortens,
        detail,
        ..
    } = view;
    let alert = alert.map(|tone| (attention::icon(tone), attention::colour(tone, cx)));
    let mut line = div().text_xs().whitespace_nowrap();
    line = if shortens {
        line.min_w_0().truncate()
    } else {
        line.flex_none()
    };
    let detail = detail.filter(|detail| !detail.trim().is_empty());
    let mut line = line
        .id(part("text"))
        .when(shortens || detail.is_some(), |line| {
            let full = match &detail {
                Some(detail) => format!("{text}\n{detail}"),
                None => text.clone(),
            };
            crate::tooltip::tipped(line, full)
        })
        .child(text);
    if let Some((icon, color)) = alert {
        row = row.child(Icon::new(icon).small().flex_none().text_color(color));
        line = line.text_color(color);
    } else if ready {
        row = row.child(Icon::from(Lucide::Check).small());
    }
    row.child(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1 << 20;
    const DOWNLOAD: &str = "test.model_download";
    const CANCEL: &str = "test.model_cancel";

    fn view(state: &ModelState, size: u64) -> ModelView {
        model_view(state, size, DOWNLOAD, CANCEL)
    }

    fn downloading(done: u64, total: u64) -> ModelView {
        view(&ModelState::Downloading { done, total }, 574 * MB)
    }

    #[test]
    fn a_share_runs_from_none_to_all_and_never_past_it() {
        assert_eq!(share(0, 1000), 0.0);
        assert_eq!(share(1, 1000), 0.001);
        assert_eq!(share(250, 1000), 0.25);
        assert_eq!(share(999, 1000), 0.999);
        assert_eq!(share(1000, 1000), 1.0);
        assert_eq!(share(1001, 1000), 1.0, "past the total");
        assert_eq!(share(u64::MAX, 1), 1.0, "far past the total");
        assert_eq!(share(0, 0), 0.0, "nothing of nothing");
        assert_eq!(share(5, 0), 0.0, "something of nothing");
    }

    fn button(text: &str, command: &'static str) -> Option<(String, &'static str)> {
        Some((text.to_string(), command))
    }

    #[test]
    fn a_missing_ready_or_failed_model_says_so_and_offers_what_fits() {
        assert_eq!(
            view(&ModelState::Missing, 574 * MB),
            ModelView {
                text: "Not downloaded · 574 MB".into(),
                fraction: None,
                button: button("Download", DOWNLOAD),
                alert: Some(Tone::Warning),
                shortens: false,
                detail: None,
            }
        );
        assert_eq!(view(&ModelState::Missing, 0).text, "Not downloaded · 0 B");
        assert_eq!(
            view(&ModelState::Ready, 574 * MB),
            ModelView {
                text: "Downloaded".into(),
                fraction: None,
                button: None,
                alert: None,
                shortens: false,
                detail: None,
            }
        );
        let failed = |cause, detail: &str| {
            view(
                &ModelState::Failed(DownloadFailure {
                    cause,
                    detail: detail.into(),
                }),
                MB,
            )
        };
        assert_eq!(
            failed(FailureCause::Server(404), "HTTP status 404"),
            ModelView {
                text: "Download failed: the server answered with error 404. Try again later."
                    .into(),
                fraction: None,
                button: button("Try again", DOWNLOAD),
                alert: Some(Tone::Error),
                shortens: false,
                detail: None,
            }
        );
        let full = failed(
            FailureCause::DiskFull,
            "disk error: No space left (os error 28)",
        );
        assert_eq!(
            full.text,
            "Download failed: the disk is full. Free some space, then try again."
        );
        assert_eq!(full.detail, None, "the system's words are in the log");
    }

    #[test]
    fn a_download_shows_its_share_floored_and_can_be_cancelled() {
        assert_eq!(
            downloading(241 * MB, 574 * MB),
            ModelView {
                text: "41% · 241 MB of 574 MB".into(),
                fraction: Some(241.0 / 574.0),
                button: button("Cancel", CANCEL),
                alert: None,
                shortens: false,
                detail: None,
            }
        );
        let start = downloading(0, 574 * MB);
        assert_eq!(
            (start.text.as_str(), start.fraction),
            ("0% · 0 B of 574 MB", Some(0.0))
        );
        let first = downloading(1, 574 * MB);
        assert!(first.text.starts_with("0% · "), "{}", first.text);
        let almost = downloading(574 * MB - 1, 574 * MB);
        assert!(almost.text.starts_with("99% · "), "{}", almost.text);
        let end = downloading(574 * MB, 574 * MB);
        assert_eq!(
            (end.text.as_str(), end.fraction),
            ("100% · 574 MB of 574 MB", Some(1.0))
        );
    }

    #[test]
    fn progress_past_the_total_or_of_an_unknown_total_stays_in_range() {
        let past = downloading(600 * MB, 574 * MB);
        assert_eq!(
            (past.text.as_str(), past.fraction),
            ("100% · 574 MB of 574 MB", Some(1.0))
        );
        let empty = downloading(0, 0);
        assert_eq!(
            (empty.text.as_str(), empty.fraction),
            ("0% · 0 B of 0 B", Some(0.0))
        );
        let nothing_expected = downloading(5, 0);
        assert_eq!(nothing_expected.fraction, Some(0.0));
        assert_eq!(nothing_expected.button, button("Cancel", CANCEL));
        assert_eq!(
            nothing_expected.alert, None,
            "a download under way is no alert"
        );
        let largest = downloading(u64::MAX, u64::MAX);
        assert_eq!(
            largest.fraction,
            Some(1.0),
            "no overflow at the largest size"
        );
        assert!(largest.text.starts_with("100% · "), "{}", largest.text);
    }

    #[test]
    fn the_buttons_name_the_callers_commands() {
        let command = |state: ModelState| view(&state, 10).button.map(|(_, command)| command);
        assert_eq!(command(ModelState::Missing), Some(DOWNLOAD));
        assert_eq!(
            command(ModelState::Downloading { done: 1, total: 10 }),
            Some(CANCEL)
        );
        assert_eq!(
            command(ModelState::Failed(DownloadFailure {
                cause: FailureCause::Network,
                detail: String::new(),
            })),
            Some(DOWNLOAD),
            "Try again downloads"
        );
        assert_eq!(
            command(ModelState::Ready),
            None,
            "the removal takes its place"
        );
    }

    #[test]
    fn keep_offers_each_choice_by_its_stored_word_in_order() {
        let options: Vec<(String, String)> = keep_options()
            .into_iter()
            .map(|(word, label)| (word.to_string(), label.to_string()))
            .collect();
        assert_eq!(
            options,
            [
                ("at_once", "Unload at once"),
                ("five_minutes", "5 minutes"),
                ("while_running", "While the app runs"),
            ]
            .map(|(word, label)| (word.to_string(), label.to_string()))
        );
        for (word, _) in &options {
            assert!(Keep::from_config(word).is_some(), "{word} reads back");
        }
    }

    #[test]
    fn a_failed_download_says_its_cause_and_what_to_do_without_the_raw_text() {
        let reason = |cause| {
            failure_reason(&DownloadFailure {
                cause,
                detail: "raw: os error 28".into(),
            })
        };
        assert_eq!(
            reason(FailureCause::Network),
            "no internet connection, or it broke. Check the connection, then try again."
        );
        for status in [404, 500, 503] {
            assert_eq!(
                reason(FailureCause::Server(status)),
                format!("the server answered with error {status}. Try again later.")
            );
        }
        assert_eq!(
            reason(FailureCause::DiskFull),
            "the disk is full. Free some space, then try again."
        );
        assert_eq!(
            reason(FailureCause::Disk),
            "the models folder cannot be read or written. Check its permissions, then try again."
        );
        assert_eq!(
            reason(FailureCause::Corrupt),
            "the downloaded file was damaged and was removed. Try again."
        );
        assert_eq!(
            reason(FailureCause::Unexpected),
            "something unexpected went wrong. Try again; the log says why."
        );
        let causes = [
            FailureCause::Network,
            FailureCause::Server(404),
            FailureCause::DiskFull,
            FailureCause::Disk,
            FailureCause::Corrupt,
            FailureCause::Unexpected,
        ];
        for language in crate::i18n::LANGUAGES {
            let code = language.code;
            let texts = causes.map(|cause| reason_in(code, cause));
            for (n, text) in texts.iter().enumerate() {
                assert!(!text.contains("%{") && !text.contains("settings."));
                assert!(!texts[..n].contains(text), "{code}: {text} twice");
                assert!(
                    code == "en" || *text != reason(causes[n]),
                    "{text} untranslated in {code}"
                );
            }
            assert!(texts[1].contains("404"), "{code}: {}", texts[1]);
        }
    }

    #[test]
    fn a_failed_deletion_says_its_cause_and_what_to_do_in_each_language() {
        assert_eq!(
            delete_failed(FailureCause::DiskFull),
            "Could not delete the files: the disk is full. Free some space, then try again."
        );
        for language in crate::i18n::LANGUAGES {
            let code = language.code;
            for cause in [FailureCause::Disk, FailureCause::DiskFull] {
                let text = delete_failed_in(code, cause);
                assert!(text.ends_with(&reason_in(code, cause)), "{code}: {text}");
                assert!(!text.contains("%{") && !text.contains("settings."));
                assert!(
                    code == "en" || text != delete_failed(cause),
                    "{text} untranslated in {code}"
                );
            }
        }
    }

    /// A model row: its button downloads the model or cancels that, its trash removes it.
    struct ModelRow(ModelState, Rc<std::cell::RefCell<Vec<&'static str>>>);

    impl gpui::Render for ModelRow {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            cx: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            let (this, removed) = (cx.entity(), cx.entity());
            let on_button: OnButton = Rc::new(move |command, cx| {
                this.update(cx, |row, cx| {
                    row.0 = match command {
                        DOWNLOAD => ModelState::Downloading { done: 0, total: MB },
                        _ => ModelState::Missing,
                    };
                    row.1.borrow_mut().push(command);
                    cx.notify();
                });
            });
            let remove = Remove {
                tooltip: "Remove".into(),
                on_click: Rc::new(move |cx| {
                    removed.update(cx, |row, cx| {
                        row.0 = ModelState::Missing;
                        row.1.borrow_mut().push("remove");
                        cx.notify();
                    });
                }),
            };
            let (view, id) = (view(&self.0, MB), ("test-model", 0));
            state_row(
                gpui::div().flex(),
                view,
                true,
                id,
                on_button,
                Some(remove),
                cx,
            )
        }
    }

    /// A failed model of a settings page this wide, in a row as the pages draw it: the block is
    /// the control of the row, the button is Try again (`true`) or the trash.
    struct FailedRow(String, bool, f32);

    impl gpui::Render for FailedRow {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            use crate::settings_page::{Control, Group, PageSpec, Row, Text};
            use gpui::IntoElement;
            let (text, retry) = (self.0.clone(), self.1);
            let page = PageSpec {
                id: "test",
                label_key: key!("settings.pages.read_aloud"),
                icon: Lucide::AudioLines,
                rank: 0,
                groups: Rc::new(move |_, _| {
                    let text = text.clone();
                    let control = Control::custom("test_model", move |_, _, cx| {
                        let mut failed = view(
                            &ModelState::Failed(DownloadFailure {
                                cause: FailureCause::Disk,
                                detail: String::new(),
                            }),
                            MB,
                        );
                        failed.text = text.clone();
                        if !retry {
                            failed.button = None;
                        }
                        let remove = Remove {
                            tooltip: "Remove".into(),
                            on_click: Rc::new(|_| {}),
                        };
                        let on_button: OnButton = Rc::new(|_, _| {});
                        let row = h_flex().justify_end();
                        let id = ("test-model", 0);
                        state_row(row, failed, true, id, on_button, Some(remove), cx)
                            .debug_selector(|| "test-row".into())
                            .into_any_element()
                    });
                    vec![Group::new().row(Row::new(Text::Plain("Model file".into()), control))]
                }),
            };
            let layout = crate::settings_page::row_layout(px(self.2));
            let page = page.render(
                layout,
                &toolcrab_core::Settings::default(),
                &toolcrab_platform::Capabilities::ALL,
            );
            div().w(px(self.2 + 200.0)).h(px(600.0)).child(
                gpui_component::setting::Settings::new("test-settings")
                    .sidebar_width(px(200.0))
                    .page(page),
            )
        }
    }

    #[gpui::test]
    fn a_failed_model_is_drawn_whole_in_a_settings_row(cx: &mut gpui::TestAppContext) {
        use crate::failure_line::{FAILURE_LINE_HEIGHT, failure_height};
        cx.update(gpui_component::init);
        let short = "Disk full.";
        let long = delete_failed(FailureCause::Disk);
        for (text, retry, width) in [
            (short, true, 580.0),
            (short, false, 440.0),
            (long.as_str(), true, 580.0),
            (long.as_str(), false, 580.0),
            (long.as_str(), true, 440.0),
        ] {
            let row = FailedRow(text.into(), retry, width);
            let (_, cx) = cx.add_window_view(|_, _| row);
            cx.simulate_resize(gpui::size(px(width + 200.0), px(600.0)));
            cx.run_until_parked();
            let row = cx.debug_bounds("test-row").unwrap();
            let line = cx.debug_bounds("test-model").unwrap();
            let words = cx.debug_bounds("test-model-text").unwrap();
            let name = ["model-remove", "model-action"][usize::from(retry)];
            let button = cx.debug_bounds(name).unwrap();
            let measured = cx.update(|_, cx| failure_height(text, line.size.width.into(), cx));
            let at = format!("{text:?} at {width}, {name}: {row:?} {line:?} {button:?}");
            assert_eq!(f32::from(line.size.height), measured, "{at}");
            assert_eq!(words.size.height, line.size.height, "{at}");
            assert!(line.size.width <= px(FAILURE_MAX_WIDTH), "{at}");
            assert!(row.top() <= line.top(), "{at}");
            assert!(row.bottom() >= line.bottom(), "{at}");
            assert!(row.bottom() >= button.bottom(), "{at}");
            assert!(button.right() <= px(width + 200.0), "{at}: inside the page");
            assert_eq!(button.right(), row.right(), "{at}: at the edge");
            let one_line = measured == FAILURE_LINE_HEIGHT;
            assert_eq!(one_line, text == short, "{at}");
            assert_eq!(button.top() >= line.bottom(), !one_line, "{at}");
        }
    }

    #[gpui::test]
    fn a_double_click_on_a_models_button_runs_one_command(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_component::init);
        for (state, button, expected) in [
            (ModelState::Missing, "model-action", DOWNLOAD),
            (ModelState::Ready, "model-remove", "remove"),
        ] {
            let ran = Rc::default();
            let row = ModelRow(state, Rc::clone(&ran));
            let (_, cx) = cx.add_window_view(|_, _| row);
            cx.run_until_parked();
            let position = cx.debug_bounds(button).unwrap().center();
            for click_count in [1, 2, 3] {
                cx.simulate_event(gpui::MouseDownEvent {
                    button: gpui::MouseButton::Left,
                    position,
                    click_count,
                    ..Default::default()
                });
                cx.simulate_event(gpui::MouseUpEvent {
                    button: gpui::MouseButton::Left,
                    position,
                    click_count,
                    ..Default::default()
                });
                cx.run_until_parked();
                assert_eq!(*ran.borrow(), [expected], "{button} {click_count}");
            }
        }
    }
}
