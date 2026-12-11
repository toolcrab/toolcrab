//! The Read aloud `FeatureUi`: its Settings page (the voice model's state, how long it stays in
//! memory, how it reads) and its `[read_aloud]` settings, given to the feature at start and after
//! every change.

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use gpui::{App, AppContext, Div, Entity, Global, IntoElement, SharedString, Styled, Subscription};
use gpui_component::h_flex;
use serde_json::json;
use toolcrab_core::setting::SettingSpec;
use toolcrab_core::{Command, Settings};
use toolcrab_engine_kit::Keep;
use toolcrab_fetch::set::ModelState;
use toolcrab_ui::attention::Tone;
use toolcrab_ui::feature::{FeatureUi, HasUi, OnChange};
use toolcrab_ui::i18n::bytes;
use toolcrab_ui::model_block::{self, ModelView};
use toolcrab_ui::settings_page::{Control, Group, PageSpec, Row, Text};
use toolcrab_ui::{Lucide, host, key, t};

use crate::service::{Reason, State, Status};
use crate::{
    AUTO, ID, LANGUAGES, MODEL_CANCEL, MODEL_DELETE, MODEL_DOWNLOAD, ReadAloudFeature,
    ReadAloudSettings, Shared,
};

/// The shortest time between two redraws for the service's changes (a download reports often).
const UPDATE_GAP: Duration = Duration::from_millis(100);

/// The reading speeds offered, in percent.
const SPEEDS: [i64; 7] = [50, 75, 100, 125, 150, 175, 200];

pub struct ReadAloudUi {
    shared: Arc<Shared>,
}

impl HasUi for ReadAloudFeature {
    fn ui(&self) -> Rc<dyn FeatureUi> {
        Rc::new(ReadAloudUi {
            shared: self.shared(),
        })
    }
}

/// The service's status as the main thread last heard; `None` while it does not run.
pub struct ReadAloudModel {
    pub status: Option<Status>,
}

impl ReadAloudModel {
    /// Creates the model and follows the service's changes; it notifies only when the status
    /// changes, at most once per `UPDATE_GAP`, and always with the latest one. Create it once per
    /// app.
    pub fn new(shared: Arc<Shared>, cx: &mut App) -> Entity<Self> {
        let (sender, mut changes) = futures::channel::mpsc::unbounded::<()>();
        shared.set_on_change(Arc::new(move || {
            let _ = sender.unbounded_send(());
        }));
        let model = cx.new(|_| Self {
            status: shared.status(),
        });
        let weak = model.downgrade();
        cx.spawn(async move |cx| {
            while changes.next().await.is_some() {
                while changes.try_recv().is_ok() {}
                let alive = weak.update(cx, |model, cx| {
                    let status = shared.status();
                    if model.status != status {
                        model.status = status;
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    return;
                }
                cx.background_executor().timer(UPDATE_GAP).await;
            }
        })
        .detach();
        model
    }
}

struct ReadAloudGlobal(Entity<ReadAloudModel>);

impl Global for ReadAloudGlobal {}

/// The feature's shared state, for the settings' live apply.
struct SharedGlobal(Arc<Shared>);

impl Global for SharedGlobal {}

/// The `[read_aloud]` section, its defaults for what does not fit.
fn read_aloud_settings(cx: &App) -> ReadAloudSettings {
    host::section::<ReadAloudSettings>(cx, ID)
}

/// Gives the feature the saved settings (at start and after every change).
fn apply(cx: &mut App) {
    if let Some(shared) = cx.try_global::<SharedGlobal>() {
        shared.0.set_settings(read_aloud_settings(cx));
    }
}

impl FeatureUi for ReadAloudUi {
    fn id(&self) -> &'static str {
        ID
    }

    fn install(&self, cx: &mut App) {
        let model = ReadAloudModel::new(self.shared.clone(), cx);
        cx.set_global(ReadAloudGlobal(model));
        cx.set_global(SharedGlobal(self.shared.clone()));
        apply(cx);
    }

    /// No items; keeps the voice model row of the settings page live.
    fn observe_attention(&self, on_change: OnChange, cx: &mut App) -> Option<Subscription> {
        let model = cx.try_global::<ReadAloudGlobal>()?.0.clone();
        Some(cx.observe(&model, move |_, cx| on_change(cx)))
    }

    fn settings(&self) -> Vec<SettingSpec> {
        crate::settings()
    }

    fn settings_page(&self) -> Option<PageSpec> {
        let shared = self.shared.clone();
        Some(PageSpec {
            id: ID,
            label_key: key!("settings.pages.read_aloud"),
            icon: Lucide::AudioLines,
            // Right after Dictation's (85).
            rank: 86,
            groups: Rc::new(move |settings, _| page_groups(settings, shared.status().as_ref())),
        })
    }

    fn live(&self, key: &str) -> Option<fn(&mut App)> {
        match key {
            "keep" | "speed_percent" | "default_language" => Some(apply),
            _ => None,
        }
    }
}

/// The page with `settings` while the service last said `status` (`None`: it does not run).
fn page_groups(settings: &Settings, status: Option<&Status>) -> Vec<Group> {
    let current = host::read_section::<ReadAloudSettings>(settings, ID).0;
    vec![model_group(status), reading_group(&current)]
}

/// The voice model's state row with its size and licence, a line when the helper is missing or
/// did not start, and how long the model stays in memory.
fn model_group(status: Option<&Status>) -> Group {
    let (view, runs) = voice_model_view(status);
    let licence = t!("settings.read_aloud.licence");
    let line = match status {
        Some(status) => format!("{} · {licence}", bytes(status.set.bytes())),
        None => licence,
    };
    let mut group = Group::new()
        .title(Text::Key(key!("settings.read_aloud.model_group")))
        .row(
            Row::new(
                Text::Key(key!("settings.read_aloud.model_state")),
                Control::custom("read_aloud_model_state", move |_, _, cx| {
                    model_state_row(view.clone(), runs, cx).into_any_element()
                }),
            )
            .description(Text::Plain(line)),
        );
    if let Some(view) = status.and_then(helper_view) {
        group = group.row(Row::new(
            Text::Key(key!("settings.read_aloud.helper")),
            Control::custom("read_aloud_helper", move |_, _, cx| {
                let row = h_flex().justify_end();
                model_block::state_row(
                    row,
                    view.clone(),
                    true,
                    ("read-aloud-helper", 0),
                    Rc::new(|_, _| {}),
                    None,
                    cx,
                )
                .into_any_element()
            }),
        ));
    }
    let keep = Control::words(
        "read_aloud.keep",
        model_block::keep_options(Keep::ALL.map(Keep::as_config)),
        |cx| SharedString::from(read_aloud_settings(cx).keep().as_config()),
    );
    group.row(
        Row::new(Text::SettingLabel("read_aloud.keep"), keep)
            .description(Text::Key(key!("settings.read_aloud.keep_description"))),
    )
}

/// What the voice model row shows for `status` and whether its buttons work: only while the
/// service runs and has looked at the files. The size is in the row's description, so a missing
/// model just says so; a failed deletion says so with its error in the tooltip.
fn voice_model_view(status: Option<&Status>) -> (ModelView, bool) {
    let runs = status.is_some_and(|status| status.state != State::Unready(Reason::Starting));
    let state = status
        .map(|status| status.model.clone())
        .unwrap_or_default();
    let size = status.map_or(0, |status| status.set.bytes());
    let mut view = model_block::model_view(&state, size, MODEL_DOWNLOAD, MODEL_CANCEL);
    if state == ModelState::Missing {
        view.text = t!("settings.read_aloud.model_missing");
    }
    if let Some(State::Unready(Reason::DeleteFailed(why))) = status.map(|status| &status.state) {
        view.text = t!("settings.read_aloud.delete_failed");
        view.alert = Some(Tone::Error);
        view.shortens = true;
        view.detail = Some(why.detail.clone());
    }
    (view, runs)
}

/// The helper's line, shown as a failed download is, when it is missing (its path in the
/// tooltip) or did not start (the error in the tooltip); `None` for another state.
fn helper_view(status: &Status) -> Option<ModelView> {
    let (text, detail) = match &status.state {
        State::Unready(Reason::HelperMissing(path)) => (
            t!("settings.read_aloud.helper_missing"),
            path.display().to_string(),
        ),
        State::Unready(Reason::EngineFailed(why)) => {
            (t!("settings.read_aloud.helper_failed"), why.clone())
        }
        _ => return None,
    };
    Some(ModelView {
        text,
        fraction: None,
        button: None,
        alert: Some(Tone::Error),
        shortens: true,
        detail: Some(detail),
    })
}

/// Fills a row with `view`: its buttons dispatch the feature's commands while the service `runs`,
/// the trash button deletes the downloaded files.
fn model_state_row(view: ModelView, runs: bool, cx: &App) -> Div {
    let remove = model_block::Remove {
        tooltip: t!("settings.read_aloud.model_delete"),
        on_click: Rc::new(|cx| {
            host::dispatch(Command::new(MODEL_DELETE, json!({})), cx);
        }),
    };
    model_block::state_row(
        h_flex().justify_end(),
        view,
        runs,
        ("read-aloud-model", 0),
        Rc::new(|command, cx| {
            host::dispatch(Command::new(command, json!({})), cx);
        }),
        Some(remove),
        cx,
    )
}

/// How fast and, when unclear, in which language the voice reads.
fn reading_group(current: &ReadAloudSettings) -> Group {
    let speed = Control::integers(
        "read_aloud.speed_percent",
        SPEEDS,
        shown_speed(current),
        speed_label,
    );
    let languages = std::iter::once((
        SharedString::from(AUTO),
        SharedString::from(t!("settings.read_aloud.language_auto")),
    ))
    .chain(LANGUAGES.iter().map(|(code, _)| {
        (
            SharedString::from(*code),
            SharedString::from(language_name(code)),
        )
    }))
    .collect();
    let language = Control::words("read_aloud.default_language", languages, |cx| {
        SharedString::from(shown_language(&read_aloud_settings(cx)))
    });
    Group::new()
        .title(Text::Key(key!("settings.read_aloud.reading_group")))
        .row(Row::new(
            Text::SettingLabel("read_aloud.speed_percent"),
            speed,
        ))
        .row(
            Row::new(Text::SettingLabel("read_aloud.default_language"), language).description(
                Text::Key(key!("settings.read_aloud.default_language_description")),
            ),
        )
}

/// The speed the dropdown shows: the one in use, 100 for a stored value out of range.
fn shown_speed(current: &ReadAloudSettings) -> i64 {
    (current.speed() * 100.0).round() as i64
}

/// A speed in percent as a factor of the voice's own pace: `0.5×`, `1×`, `1.25×`.
fn speed_label(percent: i64) -> String {
    format!("{}×", percent as f64 / 100.0)
}

/// The language the dropdown shows: the chosen one, `AUTO` also for an unknown code.
fn shown_language(current: &ReadAloudSettings) -> &'static str {
    current.chosen_language().unwrap_or(AUTO)
}

/// The native name of a code of `LANGUAGES`; the code itself for another.
fn language_name(code: &str) -> String {
    match code {
        "en" => "English",
        "de" => "Deutsch",
        "es" => "Español",
        "fr" => "Français",
        "it" => "Italiano",
        "pt" => "Português",
        "ru" => "Русский",
        "uk" => "Українська",
        other => other,
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use toolcrab_fetch::set::{DownloadFailure, FailureCause};
    use toolcrab_tts::models::Q8;

    use crate::service::DeleteFailure;

    use super::*;

    fn status(state: State, model: ModelState) -> Status {
        Status {
            state,
            set: &Q8,
            model,
        }
    }

    fn unready(reason: Reason, model: ModelState) -> Status {
        status(State::Unready(reason), model)
    }

    fn failure() -> DownloadFailure {
        DownloadFailure {
            cause: FailureCause::Network,
            detail: "connection reset".into(),
        }
    }

    fn delete_failure() -> DeleteFailure {
        DeleteFailure {
            kind: std::io::ErrorKind::PermissionDenied,
            detail: "/m/voice/codec.gguf: permission denied".into(),
        }
    }

    /// Each row: its setting, else its custom control's kind.
    fn rows(group: &Group) -> Vec<String> {
        group
            .rows
            .iter()
            .map(|row| match row.setting() {
                Some(setting) => setting.to_string(),
                None => row.describe()["control"]["custom"]
                    .as_str()
                    .unwrap()
                    .to_string(),
            })
            .collect()
    }

    fn model_group_of(status: Option<&Status>) -> Group {
        page_groups(&Settings::default(), status).remove(0)
    }

    fn description(row: &Row) -> String {
        row.description.as_ref().map(Text::text).unwrap_or_default()
    }

    fn button(view: &ModelView) -> Option<(&str, &str)> {
        view.button
            .as_ref()
            .map(|(label, command)| (label.as_str(), *command))
    }

    #[test]
    fn the_page_has_the_voice_model_and_the_reading_groups() {
        let groups = page_groups(&Settings::default(), None);
        assert_eq!(groups.len(), 2);
        assert_eq!(
            groups[0].title,
            Some(Text::Key("settings.read_aloud.model_group"))
        );
        assert_eq!(
            rows(&groups[0]),
            ["read_aloud_model_state", "read_aloud.keep"]
        );
        assert_eq!(
            groups[1].title,
            Some(Text::Key("settings.read_aloud.reading_group"))
        );
        assert_eq!(
            rows(&groups[1]),
            ["read_aloud.speed_percent", "read_aloud.default_language"]
        );
        let titles: Vec<String> = groups
            .iter()
            .map(|group| group.title.as_ref().unwrap().text())
            .collect();
        assert_eq!(titles, ["Voice model", "Reading"]);
        let ui = ReadAloudUi {
            shared: Arc::default(),
        };
        let page = ui.settings_page().unwrap();
        assert_eq!((page.id, page.label().as_str()), (ID, "Read aloud"));
        assert!(page.rank > 85, "after Dictation's");
    }

    #[test]
    fn keep_offers_the_three_choices_and_says_another_model_can_take_the_memory() {
        let group = model_group_of(None);
        let keep = group.rows.last().unwrap();
        let Control::Dropdown { options, .. } = &keep.control else {
            panic!("a dropdown");
        };
        let options: Vec<(&str, &str)> = options
            .iter()
            .map(|(value, label)| (value.as_ref(), label.as_ref()))
            .collect();
        assert_eq!(
            options,
            [
                ("at_once", "Unload at once"),
                ("five_minutes", "5 minutes"),
                ("while_running", "While the app runs")
            ]
        );
        assert!(
            description(keep).contains("unloaded sooner when another model needs the memory"),
            "{}",
            description(keep)
        );
    }

    #[test]
    fn each_state_shows_its_text_and_button_and_the_buttons_work_once_the_service_looked() {
        let cases = [
            (
                None,
                "Not downloaded",
                Some(("Download", MODEL_DOWNLOAD)),
                false,
            ),
            (
                Some(unready(Reason::Starting, ModelState::Missing)),
                "Not downloaded",
                Some(("Download", MODEL_DOWNLOAD)),
                false,
            ),
            (
                Some(unready(Reason::NoModel, ModelState::Missing)),
                "Not downloaded",
                Some(("Download", MODEL_DOWNLOAD)),
                true,
            ),
            (
                Some(unready(
                    Reason::Downloading { done: 0, total: 10 },
                    ModelState::Downloading { done: 0, total: 10 },
                )),
                "0% · 0 B of 10 B",
                Some(("Cancel", MODEL_CANCEL)),
                true,
            ),
            (
                Some(unready(
                    Reason::DownloadFailed(failure()),
                    ModelState::Failed(failure()),
                )),
                "Download failed: no internet connection, or it broke",
                Some(("Try again", MODEL_DOWNLOAD)),
                true,
            ),
            (
                Some(unready(
                    Reason::HelperMissing(PathBuf::from("/a/toolcrab-tts")),
                    ModelState::Missing,
                )),
                "Not downloaded",
                Some(("Download", MODEL_DOWNLOAD)),
                true,
            ),
            (
                Some(unready(
                    Reason::HelperMissing(PathBuf::from("/a/toolcrab-tts")),
                    ModelState::Downloading { done: 5, total: 10 },
                )),
                "50% · 5 B of 10 B",
                Some(("Cancel", MODEL_CANCEL)),
                true,
            ),
            (
                Some(unready(
                    Reason::EngineFailed("no threads".into()),
                    ModelState::Failed(failure()),
                )),
                "Download failed: no internet connection, or it broke",
                Some(("Try again", MODEL_DOWNLOAD)),
                true,
            ),
            (
                Some(unready(
                    Reason::DeleteFailed(delete_failure()),
                    ModelState::Missing,
                )),
                "Could not delete the files",
                Some(("Download", MODEL_DOWNLOAD)),
                true,
            ),
            (
                Some(unready(
                    Reason::DeleteFailed(delete_failure()),
                    ModelState::Ready,
                )),
                "Could not delete the files",
                None,
                true,
            ),
            (
                Some(status(State::Ready, ModelState::Ready)),
                "Downloaded",
                None,
                true,
            ),
        ];
        for (status, text, expected, works) in cases {
            let (view, runs) = voice_model_view(status.as_ref());
            assert_eq!(view.text, text, "{status:?}");
            assert_eq!(button(&view), expected, "{status:?}");
            assert_eq!(runs, works, "{status:?}");
        }
        let (failed, _) = voice_model_view(Some(&unready(
            Reason::DownloadFailed(failure()),
            ModelState::Failed(failure()),
        )));
        assert_eq!(failed.detail.as_deref(), Some("connection reset"));
        let (undeleted, _) = voice_model_view(Some(&unready(
            Reason::DeleteFailed(delete_failure()),
            ModelState::Missing,
        )));
        assert_eq!(
            (undeleted.alert, undeleted.detail.as_deref()),
            (
                Some(Tone::Error),
                Some("/m/voice/codec.gguf: permission denied")
            ),
            "the error with its path only in the tooltip"
        );
        let (missing, _) = voice_model_view(Some(&unready(Reason::NoModel, ModelState::Missing)));
        assert_eq!((missing.alert, missing.detail), (Some(Tone::Warning), None));
    }

    #[test]
    fn only_a_missing_or_failed_helper_adds_its_line_with_the_path_or_error_apart() {
        let path = PathBuf::from("/Applications/Toolcrab.app/Contents/MacOS/toolcrab-tts");
        let missing = unready(Reason::HelperMissing(path.clone()), ModelState::Ready);
        let failed = unready(
            Reason::EngineFailed("the voice model's holder did not start: no threads".into()),
            ModelState::Missing,
        );
        for (status, text, detail) in [
            (
                &missing,
                "Not found: install the app again",
                path.display().to_string(),
            ),
            (
                &failed,
                "Could not start: open the app again",
                "the voice model's holder did not start: no threads".to_string(),
            ),
        ] {
            let group = model_group_of(Some(status));
            assert_eq!(
                rows(&group),
                [
                    "read_aloud_model_state",
                    "read_aloud_helper",
                    "read_aloud.keep"
                ]
            );
            assert_eq!(group.rows[1].label.text(), "Speech helper");
            let view = helper_view(status).unwrap();
            assert_eq!(view.text, text);
            assert_eq!(view.alert, Some(Tone::Error));
            assert_eq!(view.detail, Some(detail.clone()));
            assert!(
                !view.text.contains(&detail),
                "the detail only in the tooltip"
            );
        }
        for other in [
            None,
            Some(unready(Reason::Starting, ModelState::Missing)),
            Some(unready(Reason::NoModel, ModelState::Missing)),
            Some(unready(
                Reason::DownloadFailed(failure()),
                ModelState::Failed(failure()),
            )),
            Some(unready(
                Reason::DeleteFailed(delete_failure()),
                ModelState::Missing,
            )),
            Some(status(State::Ready, ModelState::Ready)),
        ] {
            let shown = rows(&model_group_of(other.as_ref()));
            assert!(!shown.contains(&"read_aloud_helper".into()), "{other:?}");
        }
    }

    #[test]
    fn the_size_and_the_licence_stay_beside_the_model_before_and_after_the_download() {
        let line = |status: Option<Status>| description(&model_group_of(status.as_ref()).rows[0]);
        let expected = format!(
            "{} · Non-commercial use only (CC BY-NC 4.0)",
            bytes(Q8.bytes())
        );
        assert!(expected.ends_with("MB · Non-commercial use only (CC BY-NC 4.0)"));
        assert_eq!(
            line(Some(unready(Reason::NoModel, ModelState::Missing))),
            expected
        );
        assert_eq!(
            line(Some(unready(
                Reason::Downloading { done: 1, total: 2 },
                ModelState::Downloading { done: 1, total: 2 }
            ))),
            expected
        );
        assert_eq!(
            line(Some(status(State::Ready, ModelState::Ready))),
            expected
        );
        assert_eq!(
            line(None),
            "Non-commercial use only (CC BY-NC 4.0)",
            "no size before the service knows the set"
        );
    }

    fn speed_options(percent: i64) -> Vec<(String, String)> {
        let current = ReadAloudSettings {
            speed_percent: percent,
            ..ReadAloudSettings::default()
        };
        let Control::Dropdown { options, .. } = &reading_group(&current).rows[0].control else {
            panic!("a dropdown");
        };
        options
            .iter()
            .map(|(value, label)| (value.to_string(), label.to_string()))
            .collect()
    }

    #[test]
    fn speed_offers_half_to_twice_and_an_out_of_range_value_shows_as_normal() {
        let steps: Vec<(String, String)> = [
            ("50", "0.5×"),
            ("75", "0.75×"),
            ("100", "1×"),
            ("125", "1.25×"),
            ("150", "1.5×"),
            ("175", "1.75×"),
            ("200", "2×"),
        ]
        .map(|(value, label)| (value.to_string(), label.to_string()))
        .to_vec();
        assert_eq!(speed_options(100), steps);
        for edge in [50, 200] {
            assert_eq!(speed_options(edge), steps, "{edge}");
        }
        for out in [0, 49, 201, -100, i64::MAX] {
            let current = ReadAloudSettings {
                speed_percent: out,
                ..ReadAloudSettings::default()
            };
            assert_eq!(shown_speed(&current), 100, "{out}");
            assert_eq!(speed_options(out), steps, "{out} is not offered");
        }
        let between = speed_options(110);
        assert_eq!(between.len(), 8, "a value in range between steps stays");
        assert_eq!(between[3], ("110".into(), "1.1×".into()));
    }

    #[test]
    fn the_default_language_offers_the_apps_first_then_the_languages_by_their_own_names() {
        let Control::Dropdown { options, .. } =
            &reading_group(&ReadAloudSettings::default()).rows[1].control
        else {
            panic!("a dropdown");
        };
        let labels: Vec<(&str, &str)> = options
            .iter()
            .map(|(value, label)| (value.as_ref(), label.as_ref()))
            .collect();
        assert_eq!(
            labels,
            [
                ("auto", "Same as the app"),
                ("en", "English"),
                ("de", "Deutsch"),
                ("es", "Español"),
                ("fr", "Français"),
                ("it", "Italiano"),
                ("pt", "Português"),
                ("ru", "Русский"),
                ("uk", "Українська"),
            ]
        );
        let shown = |code: &str| {
            shown_language(&ReadAloudSettings {
                default_language: code.into(),
                ..ReadAloudSettings::default()
            })
        };
        assert_eq!(shown(AUTO), AUTO);
        assert_eq!(shown("uk"), "uk");
        assert_eq!(shown("xx"), AUTO, "an unknown code shows as the app's");
        assert_eq!(shown(""), AUTO);
    }

    #[test]
    fn the_page_texts_are_translated_in_every_language() {
        use toolcrab_ui::i18n::{LANGUAGES as UI_LANGUAGES, text_in};
        for key in [
            "settings.pages.read_aloud",
            "settings.read_aloud.model_group",
            "settings.read_aloud.model_state",
            "settings.read_aloud.model_missing",
            "settings.read_aloud.model_delete",
            "settings.read_aloud.delete_failed",
            "settings.read_aloud.helper",
            "settings.read_aloud.helper_missing",
            "settings.read_aloud.helper_failed",
            "settings.read_aloud.keep_description",
            "settings.read_aloud.reading_group",
            "settings.read_aloud.language_auto",
            "settings.read_aloud.default_language_description",
            "settings.model.keep_at_once",
            "settings.model.keep_while_running",
        ] {
            let english = text_in("en", key, &[]);
            for language in UI_LANGUAGES {
                let text = text_in(language.code, key, &[]);
                assert!(
                    !text.is_empty() && text != key,
                    "{key} in {}",
                    language.code
                );
                assert!(
                    language.code == "en" || text != english,
                    "{key} untranslated in {}",
                    language.code
                );
            }
        }
        for language in UI_LANGUAGES {
            let licence = text_in(language.code, "settings.read_aloud.licence", &[]);
            assert!(licence.contains("CC BY-NC 4.0"), "{licence}");
        }
    }
}
