//! The Read aloud [`FeatureUi`]: its quick-strip buttons ([`quick`]), its action on a selected
//! text, the player bar while a reading other than a sample runs ([`player`], where overlay windows
//! can show), its Settings page (the voice model's state, how long it stays in memory, how it
//! reads) and its `[read_aloud]` settings, given to the feature at start and after every change.

mod player;
mod quick;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    Anchor, App, AppContext, Div, Entity, Global, IntoElement, ParentElement, SharedString, Styled,
    Subscription, SystemNotification, Window, div, px,
};
use gpui_component::button::Button;
use gpui_component::menu::PopupMenuItem;
use gpui_component::setting::RenderOptions;
use gpui_component::{Disableable, Sizable, h_flex};
use serde_json::json;
use toolcrab_core::setting::SettingSpec;
use toolcrab_core::{Command, Settings};
use toolcrab_fetch::set::ModelState;
use toolcrab_ui::attention::Tone;
use toolcrab_ui::clicks::{MenuOnFirstClick, OnFirstClick};
use toolcrab_ui::feature::{
    Automatic, FeatureUi, HasUi, OnChange, QuickSpec, SelectionAction, read_given,
};
use toolcrab_ui::follow;
use toolcrab_ui::i18n::{bytes, speech_language_name};
use toolcrab_ui::model_block::{self, ModelView};
use toolcrab_ui::permission::{AskNotifications, post_when_answered};
use toolcrab_ui::settings_page::{Control, Group, PageSpec, Row, Text, duck_rows, setting_label};
use toolcrab_ui::{Lucide, QuickItem, ShowSection, host, key, t};

use toolcrab_tts::voices::{self, Voice as TtsVoice, VoiceKind, recommended_voice};
use toolcrab_tts::{Language, Portuguese};

use crate::service::{ReadError, ReadPlace, Reason, Sampled, State, Status};
use crate::{
    AUTO, ID, LANGUAGES, MODEL_CANCEL, MODEL_DELETE, MODEL_DOWNLOAD, PLAY_SAMPLE, ReadAloudFeature,
    ReadAloudSettings, STOP, Shared, portuguese_word, read_error_text, voice_of, voice_setting,
};

/// The registry name of the choice of Portuguese number words.
const PORTUGUESE_NUMBERS: &str = "read_aloud.portuguese_numbers";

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

/// Follows the service's changes for the observers of the settings page and the player.
pub struct ReadAloudModel {
    /// The service's status as the main thread last heard (`None`: it does not run).
    status: Option<Status>,
    /// Where the reading is, in an entity of its own so a move notifies only the player.
    place: Entity<PlaceModel>,
}

/// Where the reading that runs is, for the player only ([`Shared::place`]).
pub(crate) struct PlaceModel {
    place: Option<ReadPlace>,
}

impl ReadAloudModel {
    /// Creates the model and follows the service's changes; it notifies only when the status
    /// changes, its `place` only when the place does, each at most once per
    /// [`follow::UPDATE_GAP`] and always with the latest one. Create it once per app.
    pub fn new(shared: Arc<Shared>, cx: &mut App) -> Entity<Self> {
        let (on_status, statuses) = follow::changes();
        let (on_place, places) = follow::changes();
        shared.set_on_change(Arc::new(move || {
            on_status();
            on_place();
        }));
        let place = cx.new(|_| PlaceModel {
            place: shared.place(),
        });
        let model = cx.new(|_| Self {
            status: shared.status(),
            place: place.clone(),
        });
        let source = shared.clone();
        places.follow(
            &place,
            move |model| {
                let place = source.place();
                let changed = model.place != place;
                model.place = place;
                changed
            },
            cx,
        );
        statuses.follow(
            &model,
            move |model| {
                let status = shared.status();
                let changed = model.status != status;
                model.status = status;
                changed
            },
            cx,
        );
        model
    }
}

struct ReadAloudGlobal(Entity<ReadAloudModel>);

impl Global for ReadAloudGlobal {}

/// The feature's shared state, for the settings' live apply.
struct SharedGlobal(Arc<Shared>);

impl Global for SharedGlobal {}

/// The tag of the notification of a refused or failed reading: a newer one replaces it where the
/// system can.
const REFUSED_TAG: &str = "read_aloud.refused";

/// Shows each refusal or failure `shared` is told of as a system notification in the app's
/// language, once `ask` answered ([`post_when_answered`]).
fn connect_notices(shared: &Shared, ask: AskNotifications, cx: &mut App) {
    shared.set_on_refused(post_when_answered(
        ask,
        |error: ReadError, _, _| refusal_notification(&toolcrab_ui::i18n::locale(), &error),
        cx,
    ));
}

/// The notification of `error` in `locale`: the module's name as the title, the reason as the
/// body ([`read_error_text`]); never the text read.
fn refusal_notification(locale: &str, error: &ReadError) -> SystemNotification {
    SystemNotification {
        tag: REFUSED_TAG.into(),
        title: toolcrab_ui::i18n::text_in(locale, key!("settings.pages.read_aloud"), &[]).into(),
        body: read_error_text(locale, error).into(),
        actions: Vec::new(),
    }
}

/// The `[read_aloud]` section, its defaults for what does not fit.
fn read_aloud_settings(cx: &App) -> ReadAloudSettings {
    host::section::<ReadAloudSettings>(cx, ID)
}

/// Gives the feature the saved settings.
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
        if toolcrab_platform::capabilities().overlay_windows.usable() {
            player::install(model.clone(), cx);
        }
        cx.set_global(ReadAloudGlobal(model));
        cx.set_global(SharedGlobal(self.shared.clone()));
        connect_notices(&self.shared, toolcrab_platform::request_notifications, cx);
        apply(cx);
    }

    /// The notification of a refused reading is how its reason is heard.
    fn posts_notifications(&self, _cx: &App) -> Option<bool> {
        self.shared.status().is_some().then_some(true)
    }

    /// No items; keeps the voice model row of the settings page live.
    fn observe_attention(&self, on_change: OnChange, cx: &mut App) -> Option<Subscription> {
        self.observe_quick(on_change, cx)
    }

    fn quick_items(&self) -> Vec<QuickSpec> {
        quick::specs()
    }

    fn actions(&self, _: &App) -> Vec<toolcrab_ui::feature::Action> {
        quick::actions(self.shared.status().as_ref())
    }

    fn selection_actions(&self) -> Vec<SelectionAction> {
        vec![read_given_action(self.shared.clone())]
    }

    fn build_quick(&self, ids: &[&str], _: &ShowSection, cx: &mut App) -> Vec<QuickItem> {
        quick::build(ids, cx)
    }

    fn automatic_quick(&self, _cx: &App) -> Vec<Automatic> {
        quick::automatic(self.shared.status().as_ref())
    }

    fn observe_quick(&self, on_change: OnChange, cx: &mut App) -> Option<Subscription> {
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
            "keep" | "speed_percent" | "default_language" | "duck_others" | "duck_percent" => {
                Some(apply)
            }
            "portuguese_numbers" => Some(apply),
            key if key.starts_with("voice_") => Some(apply),
            _ => None,
        }
    }
}

/// Read aloud on a selected text, ready while the module runs with its voice model ready.
fn read_given_action(shared: Arc<Shared>) -> SelectionAction {
    let asked = shared.clone();
    SelectionAction {
        id: read_given::ID,
        title_key: read_given::TITLE_KEY,
        hint_key: read_given::HINT_KEY,
        icon: read_given::ICON,
        rank: read_given::RANK,
        ready: Rc::new(move |_| {
            asked
                .status()
                .is_some_and(|status| status.state == State::Ready)
        }),
        run: Rc::new(move |given, _| {
            shared.service.read_text(given.text, given.blocks);
        }),
    }
}

/// The page with `settings` while the service last said `status` (`None`: it does not run).
fn page_groups(settings: &Settings, status: Option<&Status>) -> Vec<Group> {
    let current = host::read_section::<ReadAloudSettings>(settings, ID).0;
    let speaks = status.is_some_and(|status| status.state == State::Ready);
    vec![
        model_group(status),
        reading_group(settings, &current),
        voices_group(
            speaks,
            status.and_then(|status| status.sample),
            &toolcrab_platform::preferred_languages(),
        ),
    ]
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
                model_block::status_line(
                    h_flex().justify_end(),
                    view.clone(),
                    ("read-aloud-helper", 0),
                    cx,
                )
                .into_any_element()
            }),
        ));
    }
    let keep = Control::words("read_aloud.keep", model_block::keep_options(), |cx| {
        SharedString::from(read_aloud_settings(cx).keep().as_config())
    });
    group.row(
        Row::new(Text::SettingLabel("read_aloud.keep"), keep)
            .description(Text::Key(key!("settings.read_aloud.keep_description"))),
    )
}

/// What the voice model row shows for `status` and whether its buttons work: only while the
/// service runs and has looked at the files; until then the row says it is checking, with no
/// mark. The size is in the row's description, so a missing model just says so; a failed
/// deletion says why ([`model_block::delete_failed`]).
///
/// Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.
fn voice_model_view(status: Option<&Status>) -> (ModelView, bool) {
    let runs = status.is_some_and(|status| status.state != State::Unready(Reason::Starting));
    let state = status
        .map(|status| status.model.clone())
        .unwrap_or_default();
    let size = status.map_or(0, |status| status.set.bytes());
    let mut view = model_block::model_view(&state, size, MODEL_DOWNLOAD, MODEL_CANCEL);
    if !runs {
        view.text = t!("settings.read_aloud.model_checking");
        view.alert = None;
        view.fraction = None;
        return (view, runs);
    }
    if state == ModelState::Missing {
        view.text = t!("settings.read_aloud.model_missing");
    }
    if let Some(why) = status.and_then(|status| status.delete_failure.as_ref()) {
        view.text = model_block::delete_failed(why.cause);
        view.alert = Some(Tone::Error);
    }
    (view, runs)
}

/// The helper's line, shown as a failed download is, when it is missing (its path in the
/// tooltip) or did not start; `None` for another state.
///
/// Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.
fn helper_view(status: &Status) -> Option<ModelView> {
    let (text, detail) = match &status.state {
        State::Unready(Reason::HelperMissing(path)) => (
            t!("settings.read_aloud.helper_missing"),
            Some(path.display().to_string()),
        ),
        State::Unready(Reason::EngineFailed(_)) => (t!("settings.read_aloud.helper_failed"), None),
        _ => return None,
    };
    Some(ModelView {
        text,
        fraction: None,
        button: None,
        alert: Some(Tone::Error),
        shortens: false,
        detail,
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

/// How fast and, when unclear, in which language the voice reads, and whether other apps play
/// quieter meanwhile ([`duck_rows`]).
fn reading_group(settings: &Settings, current: &ReadAloudSettings) -> Group {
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
            SharedString::from(speech_language_name(code)),
        )
    }))
    .collect();
    let language = Control::words("read_aloud.default_language", languages, |cx| {
        SharedString::from(shown_language(&read_aloud_settings(cx)))
    });
    let duck = duck_rows(
        settings,
        "read_aloud.duck_others",
        "read_aloud.duck_percent",
        current.duck_level(),
        |cx| read_aloud_settings(cx).duck_others,
        Text::Key(key!("settings.read_aloud.duck_others_description")),
    );
    let group = Group::new()
        .title(Text::Key(key!("settings.read_aloud.reading_group")))
        .row(Row::new(
            Text::SettingLabel("read_aloud.speed_percent"),
            speed,
        ))
        .row(
            Row::new(Text::SettingLabel("read_aloud.default_language"), language).description(
                Text::Key(key!("settings.read_aloud.default_language_description")),
            ),
        );
    duck.into_iter().fold(group, Group::row)
}

/// One row per language read, by its own name, and under Portuguese one for whose number words it
/// takes ([`portuguese_numbers_row`]). A language's row has the voice it is read in, its dropdown
/// as wide in every row, and a play button at the edge that reads a sample in that voice; the button is
/// disabled, its tooltip saying why, until the voice model `speaks`. The row of the sample that
/// sounds (`sampled`) stops it instead.
///
/// `system`: the system's languages, most preferred first.
fn voices_group(speaks: bool, sampled: Option<Sampled>, system: &[String]) -> Group {
    let group = Group::new().title(Text::Key(key!("settings.read_aloud.voices_group")));
    let every = LANGUAGES
        .iter()
        .map(|&(code, language)| (code, voice_options(language)))
        .collect::<Vec<_>>();
    let numbers = portuguese_options(system);
    let labels = every_label(every.iter().map(|(_, options)| options).chain([&numbers]));
    let measured: Rc<RefCell<Option<Measured>>> = Rc::default();
    every.into_iter().fold(group, |group, (code, options)| {
        let kind = if speaks {
            "read_aloud_voice_and_sample"
        } else {
            "read_aloud_voice"
        };
        let width = {
            let (labels, measured) = (labels.clone(), measured.clone());
            move |window: &Window| dropdown_width(&labels, &measured, window)
        };
        let voice_width = width.clone();
        let control = Control::custom(kind, move |render, window, cx| {
            let width = voice_width(window);
            voice_row(code, &options, width, speaks, sampled, render, cx).into_any_element()
        });
        let group = group.row(Row::new(
            Text::SettingLabel(voice_setting(code).name),
            control,
        ));
        if code != "pt" {
            return group;
        }
        let numbers = numbers.clone();
        let control = Control::custom(
            "read_aloud_portuguese_numbers",
            move |render, window, cx| {
                portuguese_numbers_row(&numbers, width(window), render, cx).into_any_element()
            },
        );
        group.row(
            Row::new(Text::SettingLabel(PORTUGUESE_NUMBERS), control).description(Text::Key(key!(
                "settings.read_aloud.portuguese_numbers_description"
            ))),
        )
    })
}

/// Each label the dropdowns of `every` list of options offer, once.
fn every_label<'a>(
    every: impl IntoIterator<Item = &'a Vec<(SharedString, SharedString)>>,
) -> Rc<[SharedString]> {
    every
        .into_iter()
        .flat_map(|options| options.iter().map(|(_, label)| label.clone()))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// The voice dropdowns' width for the rem size and font it was measured in.
type Measured = (gpui::Pixels, gpui::Font, f32);

/// The width of a voice dropdown that fits the widest of `labels`, in points; measured once for
/// every row while the window's rem size and font stay the same.
fn dropdown_width(
    labels: &[SharedString],
    measured: &RefCell<Option<Measured>>,
    window: &Window,
) -> f32 {
    let (rem, font) = (window.rem_size(), window.text_style().font());
    let mut measured = measured.borrow_mut();
    if let Some((at, of, width)) = &*measured
        && *at == rem
        && *of == font
    {
        return *width;
    }
    let width =
        widest_text(labels.iter().map(SharedString::as_ref), LABEL_REMS, window) + DROPDOWN_INSET;
    *measured = Some((rem, font, width));
    width
}

/// The reading that plays the sample of `code` in the voice `shown` (an id or [`AUTO`]), if
/// `sampled` is it.
fn sample_of_row(sampled: Option<Sampled>, code: &str, shown: &str) -> Option<u64> {
    sampled
        .filter(|sampled| {
            sampled.language == crate::language_of(code)
                && sampled.voice == voice_of(code, shown).map(|voice| voice.id)
        })
        .map(|sampled| sampled.reading)
}

/// The voice dropdown of `code` with `options`, `width` points wide, and its sample button
/// ([`sample_button`]).
fn voice_row(
    code: &'static str,
    options: &[(SharedString, SharedString)],
    width: f32,
    speaks: bool,
    sampled: Option<Sampled>,
    render: &RenderOptions,
    cx: &App,
) -> Div {
    let shown = SharedString::from(shown_voice(&read_aloud_settings(cx), code));
    let dropdown = dropdown(
        voice_setting(code).name,
        speech_language_name(code),
        options,
        &shown,
        width,
        render,
    );
    let button = sample_button(code, &shown, speaks, sample_of_row(sampled, code, &shown));
    let command = button.command;
    let play = Button::new((SharedString::from(format!("read-aloud-sample-{code}")), 0))
        .icon(button.icon)
        .outline()
        .accessibility_label(format!(
            "{}: {}",
            speech_language_name(code),
            t!(button.name)
        ))
        .tooltip(toolcrab_ui::tooltip::text(t!(button.tooltip)))
        .with_size(render.size())
        .disabled(button.disabled)
        .on_first_click(move |_, _, cx| {
            host::dispatch(command.clone(), cx);
        });
    voice_columns(dropdown, play)
}

/// A row of the voices group: `dropdown`, then `edge` at the edge.
fn voice_columns(dropdown: impl IntoElement, edge: impl IntoElement) -> Div {
    h_flex()
        .gap_2()
        .justify_end()
        .items_center()
        .child(dropdown)
        .child(edge)
}

/// A dropdown `width` points wide, named `name` to a screen reader, with the `options` of
/// `setting` and the one `shown`; a click on one stores it.
fn dropdown(
    setting: &'static str,
    name: &str,
    options: &[(SharedString, SharedString)],
    shown: &SharedString,
    width: f32,
    render: &RenderOptions,
) -> impl IntoElement + use<> {
    let label = options
        .iter()
        .find(|(value, _)| value == shown)
        .map_or_else(|| shown.clone(), |(_, label)| label.clone());
    let (options, current) = (options.to_vec(), shown.clone());
    Button::new((SharedString::from(setting), 0))
        .accessibility_label(format!("{name}: {label}"))
        .label(label)
        .dropdown_caret(true)
        .outline()
        .with_size(render.size())
        .w(px(width))
        .menu_on_first_click(Anchor::TopRight, move |menu, _, _| {
            options.iter().fold(menu, |menu, (value, label)| {
                let value = value.clone();
                menu.item(
                    PopupMenuItem::new(label.clone())
                        .checked(value == current)
                        .on_first_click(move |_, _, cx| {
                            host::store(setting, json!(value), cx);
                        }),
                )
            })
        })
}

/// The dropdown of whose number words Portuguese is read with, `width` points wide, over the
/// voice dropdowns' column: a hidden copy of the sample button fills the edge.
fn portuguese_numbers_row(
    options: &[(SharedString, SharedString)],
    width: f32,
    render: &RenderOptions,
    cx: &App,
) -> Div {
    let dropdown = dropdown(
        PORTUGUESE_NUMBERS,
        &setting_label(PORTUGUESE_NUMBERS),
        options,
        &SharedString::from(shown_portuguese(&read_aloud_settings(cx))),
        width,
        render,
    );
    let slot = Button::new("read-aloud-portuguese-numbers-slot")
        .icon(Lucide::Play)
        .outline()
        .with_size(render.size())
        .disabled(true);
    voice_columns(dropdown, div().invisible().child(slot))
}

/// A voice row's sample button: `name` and `tooltip` are translation keys.
struct SampleButton {
    icon: Lucide,
    name: &'static str,
    command: Command,
    disabled: bool,
    tooltip: &'static str,
}

/// The sample button of `code` in the voice `shown`: Stop for the reading `playing` while its
/// sample sounds, which stays enabled whatever the model's state, else Play, enabled only while
/// the model `speaks`.
fn sample_button(code: &str, shown: &str, speaks: bool, playing: Option<u64>) -> SampleButton {
    let (icon, name, command) = match playing {
        Some(reading) => (
            Lucide::Square,
            key!("settings.read_aloud.stop_sample"),
            Command::new(STOP, json!({ "reading": reading })),
        ),
        None => (
            Lucide::Play,
            key!("settings.read_aloud.play_sample"),
            Command::new(PLAY_SAMPLE, json!({ "language": code, "voice": shown })),
        ),
    };
    let disabled = playing.is_none() && !speaks;
    let tooltip = if disabled {
        key!("read_aloud.voices.sample_unavailable")
    } else {
        name
    };
    SampleButton {
        icon,
        name,
        command,
        disabled,
        tooltip,
    }
}

/// What a voice dropdown adds to its label: padding, the caret and its gap, the border and
/// slack, in points.
const DROPDOWN_INSET: f32 = 52.0;

/// The size of a voice dropdown's label, in rems: the button's small text.
const LABEL_REMS: f32 = 0.875;

/// The width of the widest of `texts` in the window's font at `rems`, in points.
fn widest_text<'a>(texts: impl IntoIterator<Item = &'a str>, rems: f32, window: &Window) -> f32 {
    let size = gpui::rems(rems).to_pixels(window.rem_size());
    texts
        .into_iter()
        .map(|text| toolcrab_ui::line_width(text, window.text_style().font(), size, window))
        .fold(0.0, f32::max)
}

/// The choices of the voice of `language`: automatic, naming the recommended voice, then each
/// of its voices.
fn voice_options(language: Language) -> Vec<(SharedString, SharedString)> {
    let recommended = recommended_voice(language)
        .map(voice_label)
        .unwrap_or_default();
    std::iter::once((
        SharedString::from(AUTO),
        SharedString::from(t!("settings.read_aloud.voice_auto", voice = recommended)),
    ))
    .chain(
        voices::voices(language)
            .iter()
            .map(|voice| (voice.id.into(), voice_label(voice).into())),
    )
    .collect()
}

/// The choices of whose number words Portuguese is read with: automatic, naming the country it
/// gives on a system in the languages `system`, then each country.
fn portuguese_options(system: &[String]) -> Vec<(SharedString, SharedString)> {
    let country = |portuguese| match portuguese {
        Portuguese::Brazil => t!("settings.read_aloud.portuguese_brazil"),
        Portuguese::Portugal => t!("settings.read_aloud.portuguese_portugal"),
    };
    let automatic = country(ReadAloudSettings::default().portuguese(system));
    std::iter::once((
        SharedString::from(AUTO),
        SharedString::from(t!(
            "settings.read_aloud.portuguese_auto",
            country = automatic
        )),
    ))
    .chain(
        [Portuguese::Brazil, Portuguese::Portugal].map(|portuguese| {
            (
                portuguese_word(portuguese).into(),
                country(portuguese).into(),
            )
        }),
    )
    .collect()
}

/// The word the dropdown of the Portuguese number words shows: the chosen one, [`AUTO`] also for
/// an unknown word.
fn shown_portuguese(current: &ReadAloudSettings) -> &'static str {
    current.chosen_portuguese().map_or(AUTO, portuguese_word)
}

/// A voice's name in the app's language: its kind, with its number for a female or male one.
fn voice_label(voice: &TtsVoice) -> String {
    let number = voice.number.unwrap_or(1);
    match voice.kind {
        VoiceKind::Female => t!("settings.read_aloud.voice_female", number = number),
        VoiceKind::Male => t!("settings.read_aloud.voice_male", number = number),
        VoiceKind::Child => t!("settings.read_aloud.voice_child"),
        VoiceKind::Teenager => t!("settings.read_aloud.voice_teen"),
        VoiceKind::ElderlyMale => t!("settings.read_aloud.voice_elderly_male"),
        VoiceKind::ElderlyFemale => t!("settings.read_aloud.voice_elderly_female"),
        VoiceKind::VeryLowMale => t!("settings.read_aloud.voice_very_low_male"),
        VoiceKind::VeryHighFemale => t!("settings.read_aloud.voice_very_high_female"),
    }
}

/// The voice the dropdown of `code` shows: the chosen one, [`AUTO`] also for an unknown word.
fn shown_voice(current: &ReadAloudSettings, code: &str) -> &'static str {
    current.chosen_voice(code).map_or(AUTO, |voice| voice.id)
}

/// The speed the dropdown shows: the one in use, 100 for a stored value out of range.
fn shown_speed(current: &ReadAloudSettings) -> i64 {
    (current.speed() * 100.0).round() as i64
}

/// A speed in percent as a factor of the voice's own pace: `0.5×`, `1×`, `1.25×`.
fn speed_label(percent: i64) -> String {
    format!("{}×", percent as f64 / 100.0)
}

/// The language the dropdown shows: the chosen one, [`AUTO`] also for an unknown code.
fn shown_language(current: &ReadAloudSettings) -> &'static str {
    current.chosen_language().unwrap_or(AUTO)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use toolcrab_core::fault::Fault;
    use toolcrab_fetch::set::{DownloadFailure, FailureCause};
    use toolcrab_tts::models::Q8;

    use crate::service::{DeleteFailure, Failure};
    use crate::tests::click_at;

    use super::*;

    fn status(state: State, model: ModelState) -> Status {
        Status {
            state,
            set: &Q8,
            model,
            delete_failure: None,
            reading: false,
            paused: false,
            sample: None,
            reading_number: None,
            no_room: None,
        }
    }

    fn unready(reason: Reason, model: ModelState) -> Status {
        status(State::Unready(reason), model)
    }

    /// `status` after a deletion that failed.
    fn undeleted(state: State, model: ModelState) -> Status {
        Status {
            delete_failure: Some(delete_failure()),
            ..status(state, model)
        }
    }

    fn failure() -> DownloadFailure {
        DownloadFailure {
            cause: FailureCause::Network,
            detail: "connection reset".into(),
        }
    }

    fn delete_failure() -> DeleteFailure {
        DeleteFailure {
            cause: FailureCause::Disk,
            kind: std::io::ErrorKind::PermissionDenied,
        }
    }

    /// The model row after [`delete_failure`].
    const UNDELETED: &str = "Could not delete the files: the models folder cannot be read or \
                             written. Check its permissions, then try again.";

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
    fn only_the_row_of_the_sample_that_sounds_stops_it() {
        let sampled = |language, voice| {
            Some(Sampled {
                reading: 9,
                language,
                voice,
            })
        };
        let en_auto = sampled(Language::En, None);
        assert_eq!(sample_of_row(en_auto, "en", AUTO), Some(9));
        assert_eq!(sample_of_row(en_auto, "en", "en-m1"), None, "another voice");
        assert_eq!(sample_of_row(en_auto, "de", AUTO), None, "another language");
        let uk = sampled(Language::Uk, Some("uk-m3"));
        assert_eq!(sample_of_row(uk, "uk", "uk-m3"), Some(9));
        assert_eq!(
            sample_of_row(uk, "uk", AUTO),
            None,
            "auto is not the voice set"
        );
        assert_eq!(sample_of_row(uk, "ru", "uk-m3"), None);
        assert_eq!(sample_of_row(None, "uk", "uk-m3"), None, "nothing sounds");
    }

    #[test]
    fn a_rows_stop_stays_enabled_while_its_sample_sounds_and_play_needs_the_model() {
        let play = Command::new(PLAY_SAMPLE, json!({ "language": "de", "voice": "de-f2" }));
        let stop = Command::new(STOP, json!({ "reading": 7 }));
        for (speaks, playing, stops, disabled) in [
            (true, None, false, false),
            (false, None, false, true),
            (true, Some(7), true, false),
            (false, Some(7), true, false),
        ] {
            let button = sample_button("de", "de-f2", speaks, playing);
            let case = format!("speaks {speaks}, playing {playing:?}");
            if stops {
                assert!(matches!(button.icon, Lucide::Square), "{case}");
                assert_eq!(button.name, "settings.read_aloud.stop_sample", "{case}");
                assert_eq!(button.command, stop, "{case}");
            } else {
                assert!(matches!(button.icon, Lucide::Play), "{case}");
                assert_eq!(button.name, "settings.read_aloud.play_sample", "{case}");
                assert_eq!(button.command, play, "{case}");
            }
            assert_eq!(button.disabled, disabled, "{case}");
            let tooltip = if disabled {
                "read_aloud.voices.sample_unavailable"
            } else {
                button.name
            };
            assert_eq!(button.tooltip, tooltip, "{case}");
        }
    }

    #[test]
    fn the_voices_group_has_a_row_per_language_and_its_sample_only_while_the_model_speaks() {
        let voices_of =
            |status: Option<Status>| page_groups(&Settings::default(), status.as_ref()).remove(2);
        let ready = Some(status(State::Ready, ModelState::Ready));
        let unready = [
            None,
            Some(unready(Reason::Starting, ModelState::Ready)),
            Some(unready(Reason::NoModel, ModelState::Missing)),
            Some(unready(
                Reason::Downloading { done: 1, total: 2 },
                ModelState::Downloading { done: 1, total: 2 },
            )),
            Some(unready(
                Reason::EngineFailed(Fault::other("no pipe")),
                ModelState::Ready,
            )),
        ];
        for (status, kind) in unready
            .into_iter()
            .map(|status| (status, "read_aloud_voice"))
            .chain([(ready, "read_aloud_voice_and_sample")])
        {
            let group = voices_of(status.clone());
            assert_eq!(
                group.title,
                Some(Text::Key("settings.read_aloud.voices_group"))
            );
            let settings: Vec<&str> = group
                .rows
                .iter()
                .map(|row| row.setting().unwrap())
                .collect();
            assert_eq!(
                settings,
                [
                    "read_aloud.voice_en",
                    "read_aloud.voice_de",
                    "read_aloud.voice_es",
                    "read_aloud.voice_fr",
                    "read_aloud.voice_it",
                    "read_aloud.voice_pt",
                    "read_aloud.portuguese_numbers",
                    "read_aloud.voice_ru",
                    "read_aloud.voice_uk",
                ]
            );
            let kinds: Vec<&str> = group
                .rows
                .iter()
                .map(|row| match &row.control {
                    Control::Custom { kind, .. } => *kind,
                    _ => panic!("a custom row"),
                })
                .collect();
            let mut expected = vec![kind; LANGUAGES.len()];
            expected.insert(6, "read_aloud_portuguese_numbers");
            assert_eq!(kinds, expected, "{status:?}");
            let labels: Vec<String> = group.rows.iter().map(|row| row.label.text()).collect();
            assert_eq!(
                labels,
                [
                    "English",
                    "Deutsch",
                    "Español",
                    "Français",
                    "Italiano",
                    "Português",
                    "Portuguese numbers",
                    "Русский",
                    "Українська"
                ]
            );
        }
    }

    #[test]
    fn the_voice_dropdowns_are_as_wide_as_the_longest_label_of_any_language() {
        let every: Vec<_> = LANGUAGES
            .iter()
            .map(|&(code, language)| (code, voice_options(language)))
            .collect();
        let labels = every_label(every.iter().map(|(_, options)| options));
        for (code, options) in &every {
            for (_, label) in options {
                assert!(labels.contains(label), "{code}: {label}");
            }
        }
        assert!(
            labels.windows(2).all(|pair| pair[0] < pair[1]),
            "each label once"
        );
        let longest = every
            .iter()
            .flat_map(|(_, options)| options.iter().map(|(_, label)| label.chars().count()))
            .max()
            .unwrap();
        assert!(
            labels.iter().any(|label| label.chars().count() == longest),
            "the longest label of any language counts"
        );
        assert!(every_label([]).is_empty(), "no languages, no labels");
        assert_eq!(
            every_label([&every[0].1]).len(),
            every[0].1.len(),
            "one language: its own labels, each once"
        );
    }

    #[test]
    fn each_voice_dropdown_offers_auto_naming_the_recommended_voice_then_every_voice() {
        let labels = |language| -> Vec<(String, String)> {
            voice_options(language)
                .into_iter()
                .map(|(value, label)| (value.to_string(), label.to_string()))
                .collect()
        };
        let uk = labels(Language::Uk);
        assert_eq!(uk.len(), 15, "auto and the 14 voices");
        assert_eq!(uk[0], ("auto".into(), "Automatic (Female 1)".into()));
        assert_eq!(uk[1], ("uk-f1".into(), "Female 1".into()));
        assert_eq!(uk[4], ("uk-f4".into(), "Female 4".into()));
        assert_eq!(uk[5], ("uk-m1".into(), "Male 1".into()));
        let rest: Vec<&str> = uk[9..].iter().map(|(_, label)| label.as_str()).collect();
        assert_eq!(
            rest,
            [
                "Child",
                "Teenager",
                "Elderly male",
                "Elderly female",
                "Very low male",
                "Very high female"
            ]
        );
        for (code, language) in LANGUAGES {
            let options = labels(language);
            assert_eq!(options.len(), voices::voices(language).len() + 1, "{code}");
            assert!(
                options[1..]
                    .iter()
                    .all(|(id, _)| id.starts_with(&format!("{code}-")))
            );
        }
        assert_eq!(labels(Language::En).len(), 13);
        let stored = |word: &str| ReadAloudSettings {
            voice_ru: word.into(),
            ..ReadAloudSettings::default()
        };
        assert_eq!(shown_voice(&stored("ru-m4"), "ru"), "ru-m4");
        for word in ["auto", "uk-m4", "nonsense", ""] {
            assert_eq!(shown_voice(&stored(word), "ru"), AUTO, "{word}");
        }
    }

    #[test]
    fn the_portuguese_numbers_offer_auto_naming_the_systems_country_then_both() {
        let labels = |system: &[&str]| -> Vec<(String, String)> {
            let system: Vec<String> = system.iter().map(|tag| tag.to_string()).collect();
            portuguese_options(&system)
                .into_iter()
                .map(|(word, label)| (word.to_string(), label.to_string()))
                .collect()
        };
        for (system, automatic) in [
            (&["pt-PT"][..], "Automatic (Portugal)"),
            (&["pt-AO", "pt-BR"], "Automatic (Portugal)"),
            (&["pt-BR", "pt-PT"], "Automatic (Brazil)"),
            (&["en-US", "pt-PT"], "Automatic (Portugal)"),
            (&["en-US"], "Automatic (Brazil)"),
            (&[], "Automatic (Brazil)"),
        ] {
            let want = [
                ("auto", automatic),
                ("brazil", "Brazil"),
                ("portugal", "Portugal"),
            ]
            .map(|(word, label)| (word.to_string(), label.to_string()));
            assert_eq!(labels(system), want, "{system:?}");
        }
        for (stored, shown) in [
            ("auto", "auto"),
            ("brazil", "brazil"),
            ("portugal", "portugal"),
            ("Portugal", "auto"),
            ("", "auto"),
        ] {
            let settings = ReadAloudSettings {
                portuguese_numbers: stored.into(),
                ..ReadAloudSettings::default()
            };
            assert_eq!(shown_portuguese(&settings), shown, "{stored:?}");
        }
    }

    #[test]
    fn the_portuguese_numbers_are_offered_exactly_where_the_portuguese_voice_is() {
        use toolcrab_platform::{Capabilities, Capability, Support};
        let page = ReadAloudUi {
            shared: Arc::default(),
        }
        .settings_page()
        .unwrap();
        let offered = |capabilities: &Capabilities, setting: &str| {
            page.offered(&Settings::default(), capabilities)
                .iter()
                .flat_map(|group| &group.rows)
                .any(|row| row.setting() == Some(setting))
        };
        let none = Capability::ALL
            .into_iter()
            .fold(Capabilities::ALL, |all, capability| {
                all.with(capability, Support::Absent)
            });
        for capabilities in [Capabilities::ALL, none] {
            assert_eq!(
                offered(&capabilities, PORTUGUESE_NUMBERS),
                offered(&capabilities, voice_setting("pt").name)
            );
        }
        assert!(offered(&Capabilities::ALL, PORTUGUESE_NUMBERS));
    }

    #[test]
    fn the_page_has_the_voice_model_and_the_reading_groups() {
        let groups = page_groups(&Settings::default(), None);
        assert_eq!(groups.len(), 3);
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
            [
                "read_aloud.speed_percent",
                "read_aloud.default_language",
                "read_aloud.duck_others",
                "read_aloud.duck_percent"
            ]
        );
        let titles: Vec<String> = groups
            .iter()
            .map(|group| group.title.as_ref().unwrap().text())
            .collect();
        assert_eq!(titles, ["Voice model", "Reading", "Voices"]);
        let ui = ReadAloudUi {
            shared: Arc::default(),
        };
        let page = ui.settings_page().unwrap();
        assert_eq!((page.id, page.label().as_str()), (ID, "Read aloud"));
        assert!(page.rank > 85, "after Dictation's");
    }

    #[test]
    fn lowering_other_apps_is_offered_only_with_per_app_volume_and_the_audio_module_on() {
        use toolcrab_platform::{Capabilities, Capability, Support};
        let page = ReadAloudUi {
            shared: Arc::default(),
        }
        .settings_page()
        .unwrap();
        let offered = |settings: &Settings, capabilities: &Capabilities| -> Vec<String> {
            page.offered(settings, capabilities)
                .into_iter()
                .flat_map(|group| group.rows)
                .filter_map(|row| row.setting().map(String::from))
                .filter(|setting| setting.starts_with("read_aloud.duck"))
                .collect()
        };
        let on = Settings::default();
        assert_eq!(
            offered(&on, &Capabilities::ALL),
            ["read_aloud.duck_others", "read_aloud.duck_percent"]
        );
        let no_volume = Capabilities::ALL.with(Capability::PerAppVolume, Support::Absent);
        assert!(
            offered(&on, &no_volume).is_empty(),
            "hidden, not a dead switch"
        );
        let mut audio_off = Settings::default();
        audio_off
            .features
            .insert(toolcrab_ui::settings_page::AUDIO_MODULE.into(), false);
        assert!(offered(&audio_off, &Capabilities::ALL).is_empty());
        let mut switch_off = Settings::default();
        switch_off.set_key(ID, "duck_others", false);
        assert_eq!(
            offered(&switch_off, &Capabilities::ALL),
            ["read_aloud.duck_others"],
            "no level while off"
        );
        let level = |percent: i64| {
            let mut settings = Settings::default();
            settings.set_key(ID, "duck_percent", percent);
            page.offered(&settings, &Capabilities::ALL)
                .into_iter()
                .flat_map(|group| group.rows)
                .find_map(|row| match row.control {
                    Control::Dropdown {
                        setting: "read_aloud.duck_percent",
                        options,
                        ..
                    } => Some(options.iter().map(|(value, _)| value.to_string()).collect()),
                    _ => None,
                })
                .unwrap_or_else(Vec::new)
        };
        assert_eq!(level(0), ["0", "20", "50"], "silent is a choice");
        assert_eq!(level(100), ["0", "20", "50", "100"]);
        assert_eq!(level(101), ["0", "20", "50"], "out of range: the default");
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
            (None, "Checking…", Some(("Download", MODEL_DOWNLOAD)), false),
            (
                Some(unready(Reason::Starting, ModelState::Missing)),
                "Checking…",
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
                "Download failed: no internet connection, or it broke. Check the connection, then try again.",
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
                    Reason::EngineFailed(Fault::other("no threads")),
                    ModelState::Failed(failure()),
                )),
                "Download failed: no internet connection, or it broke. Check the connection, then try again.",
                Some(("Try again", MODEL_DOWNLOAD)),
                true,
            ),
            (
                Some(undeleted(
                    State::Unready(Reason::NoModel),
                    ModelState::Missing,
                )),
                UNDELETED,
                Some(("Download", MODEL_DOWNLOAD)),
                true,
            ),
            (
                Some(undeleted(State::Ready, ModelState::Ready)),
                UNDELETED,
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
        assert_eq!(failed.detail, None);
        for (state, model) in [
            (State::Unready(Reason::NoModel), ModelState::Missing),
            (State::Ready, ModelState::Ready),
        ] {
            let (view, _) = voice_model_view(Some(&undeleted(state, model)));
            assert_eq!(
                (view.alert, view.shortens, view.detail),
                (Some(Tone::Error), false, None),
                "whole, and no raw error"
            );
        }
        let (missing, _) = voice_model_view(Some(&unready(Reason::NoModel, ModelState::Missing)));
        assert_eq!((missing.alert, missing.detail), (Some(Tone::Warning), None));
        for unlooked in [None, Some(unready(Reason::Starting, ModelState::Missing))] {
            let (checking, runs) = voice_model_view(unlooked.as_ref());
            assert!(!runs, "{unlooked:?}: its button is disabled");
            assert_eq!(
                (checking.alert, checking.fraction, checking.detail),
                (None, None, None),
                "{unlooked:?}: no warning before anything looked"
            );
        }
    }

    #[test]
    fn only_a_missing_or_failed_helper_adds_its_line_and_no_raw_error() {
        let path = PathBuf::from("/Applications/Toolcrab.app/Contents/MacOS/toolcrab-tts");
        let missing = unready(Reason::HelperMissing(path.clone()), ModelState::Ready);
        let failed = unready(
            Reason::EngineFailed(Fault::other(
                "the voice model's holder did not start: no threads",
            )),
            ModelState::Missing,
        );
        for (status, text, detail) in [
            (
                &missing,
                "Not found: install the app again",
                Some(path.display().to_string()),
            ),
            (&failed, "Could not start: open the app again", None),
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
            assert!(!view.shortens, "the text is whole");
            assert_eq!(view.detail, detail);
        }
        for other in [
            None,
            Some(unready(Reason::Starting, ModelState::Missing)),
            Some(unready(Reason::NoModel, ModelState::Missing)),
            Some(unready(
                Reason::DownloadFailed(failure()),
                ModelState::Failed(failure()),
            )),
            Some(undeleted(
                State::Unready(Reason::NoModel),
                ModelState::Missing,
            )),
            Some(undeleted(State::Ready, ModelState::Ready)),
            Some(status(State::Ready, ModelState::Ready)),
        ] {
            let shown = rows(&model_group_of(other.as_ref()));
            assert!(!shown.contains(&"read_aloud_helper".into()), "{other:?}");
        }
    }

    /// The controls of the model's and the helper's rows for this status, each this wide.
    struct ModelRows(Status, f32);

    impl gpui::Render for ModelRows {
        fn render(
            &mut self,
            window: &mut Window,
            cx: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            let group = model_group_of(Some(&self.0));
            let mut list = div().w(px(self.1));
            for row in &group.rows[..2] {
                let Control::Custom { draw, .. } = &row.control else {
                    panic!("a custom row");
                };
                list = list.child(draw(&RenderOptions::new(), window, cx));
            }
            list
        }
    }

    #[gpui::test]
    fn a_failed_deletion_and_a_missing_helper_are_drawn_whole(cx: &mut gpui::TestAppContext) {
        use toolcrab_ui::failure_line::{FAILURE_LINE_HEIGHT, failure_height};
        cx.update(gpui_component::init);
        let missing = State::Unready(Reason::HelperMissing("/Applications/a".into()));
        let status = undeleted(missing, ModelState::Ready);
        let deletion = voice_model_view(Some(&status)).0.text;
        let helper = helper_view(&status).unwrap().text;
        for (width, one_line) in [(500.0, true), (120.0, false)] {
            let status = status.clone();
            let (_, cx) = cx.add_window_view(|_, _| ModelRows(status, width));
            cx.run_until_parked();
            for (id, text) in [
                ("read-aloud-model", &deletion),
                ("read-aloud-helper", &helper),
            ] {
                let line = cx.debug_bounds(id).unwrap();
                let measured = cx.update(|_, cx| failure_height(text, line.size.width.into(), cx));
                assert_eq!(f32::from(line.size.height), measured, "{text} at {width}");
                assert!(line.right() <= px(width), "{text} at {width}: {line:?}");
                if id == "read-aloud-helper" {
                    assert_eq!(measured == FAILURE_LINE_HEIGHT, one_line, "{width}");
                } else {
                    assert!(measured > FAILURE_LINE_HEIGHT, "{width}");
                }
            }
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
        let Control::Dropdown { options, .. } =
            &reading_group(&Settings::default(), &current).rows[0].control
        else {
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
            &reading_group(&Settings::default(), &ReadAloudSettings::default()).rows[1].control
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
            "settings.read_aloud.model_checking",
            "settings.read_aloud.model_delete",
            "settings.read_aloud.helper",
            "settings.read_aloud.helper_missing",
            "settings.read_aloud.helper_failed",
            "settings.read_aloud.keep_description",
            "settings.read_aloud.reading_group",
            "settings.read_aloud.language_auto",
            "settings.read_aloud.default_language_description",
            "settings.read_aloud.voices_group",
            "settings.read_aloud.voice_auto",
            "settings.read_aloud.portuguese_auto",
            "settings.read_aloud.portuguese_brazil",
            "settings.read_aloud.portuguese_numbers_description",
            "settings.read_aloud.voice_female",
            "settings.read_aloud.voice_male",
            "settings.read_aloud.voice_child",
            "settings.read_aloud.voice_teen",
            "settings.read_aloud.voice_elderly_male",
            "settings.read_aloud.voice_elderly_female",
            "settings.read_aloud.voice_very_low_male",
            "settings.read_aloud.voice_very_high_female",
            "settings.read_aloud.play_sample",
            "settings.read_aloud.stop_sample",
            "read_aloud.voices.sample_unavailable",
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

    thread_local! {
        /// The answers `ask_later` holds back, as the system does while its prompt is up.
        static PENDING: std::cell::RefCell<Vec<toolcrab_platform::NotificationAnswer>> =
            std::cell::RefCell::default();
    }

    fn ask_later(answer: toolcrab_platform::NotificationAnswer) {
        PENDING.with(|pending| pending.borrow_mut().push(answer));
    }

    fn answer_all(allowed: bool) {
        for answer in PENDING.with(|pending| pending.take()) {
            answer(allowed, None);
        }
    }

    #[gpui::test]
    fn each_refusal_becomes_one_notification_with_its_reason_once_the_system_answered(
        cx: &mut gpui::TestAppContext,
    ) {
        let shared = Arc::new(Shared::default());
        cx.update(|cx| {
            cx.set_app_identity("dev.toolcrab.test", "Toolcrab");
            connect_notices(&shared, ask_later, cx);
        });
        cx.run_until_parked();
        assert!(
            cx.shown_system_notifications().is_empty(),
            "none before one"
        );
        let errors = [
            ReadError::Unready(Reason::NoModel),
            ReadError::FocusStayed,
            ReadError::NoRoom(toolcrab_engine_kit::NoRoom { needs: 1, busy: 2 }),
        ];
        for error in &errors[..2] {
            shared.refused(error.clone());
        }
        cx.run_until_parked();
        assert!(
            cx.shown_system_notifications().is_empty(),
            "not while the system's prompt is up"
        );
        answer_all(true);
        shared.refused(errors[2].clone());
        answer_all(false);
        cx.run_until_parked();
        let locale = toolcrab_ui::i18n::locale();
        let shown = cx.shown_system_notifications();
        assert_eq!(
            shown,
            errors
                .iter()
                .map(|error| refusal_notification(&locale, error))
                .collect::<Vec<_>>(),
            "one each, in order, a refused permission too"
        );
        let title = toolcrab_ui::i18n::text_in(&locale, "settings.pages.read_aloud", &[]);
        assert_eq!(shown[0].title.as_ref(), title);
        assert_eq!(shown[1].body.as_ref(), read_error_text(&locale, &errors[1]));
    }

    #[test]
    fn the_notification_says_the_reason_in_the_apps_language_and_never_the_text() {
        for language in toolcrab_ui::i18n::LANGUAGES {
            let raw = "the speech engine stopped: crash";
            let error = ReadError::Failed(Failure::EngineStopped(Fault::other(raw)));
            let shown = refusal_notification(language.code, &error);
            assert_eq!(shown.tag.as_ref(), REFUSED_TAG);
            assert_eq!(
                shown.body.as_ref(),
                read_error_text(language.code, &error),
                "{}",
                language.code
            );
            assert!(!shown.body.contains("crash"), "{}", shown.body);
            assert!(!shown.title.is_empty() && !shown.title.starts_with("settings."));
        }
    }

    thread_local! {
        static LOG: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    }

    fn logged() -> Vec<String> {
        LOG.with(|log| log.borrow().clone())
    }

    /// The row of the English voice; `sampled` once its sample plays.
    struct VoiceRow {
        sampled: Option<Sampled>,
    }

    impl gpui::Render for VoiceRow {
        fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
            let options =
                [("auto", "Automatic"), ("one", "One")].map(|(a, b)| (a.into(), b.into()));
            let render = RenderOptions::new();
            div().w(px(400.0)).h(px(300.0)).child(voice_row(
                "en",
                &options,
                200.0,
                true,
                self.sampled,
                &render,
                cx,
            ))
        }
    }

    fn voice_row_window(
        cx: &mut gpui::TestAppContext,
    ) -> (Entity<VoiceRow>, &mut gpui::VisualTestContext) {
        LOG.with(|log| log.borrow_mut().clear());
        cx.update(|cx| {
            gpui_component::init(cx);
            cx.set_global(host::Host {
                store: |name, value, _| {
                    LOG.with(|log| log.borrow_mut().push(format!("{name}={value}")));
                },
                dispatch: |command, _| {
                    LOG.with(|log| log.borrow_mut().push(command.name));
                    true
                },
                ..toolcrab_ui::testing::quiet_host()
            });
            cx.set_global(toolcrab_ui::testing::TestSettings(Settings::default()));
        });
        let (view, window) = cx.add_window_view(|_, _| VoiceRow { sampled: None });
        window.run_until_parked();
        (view, window)
    }

    #[gpui::test]
    fn a_double_click_on_the_sample_button_plays_it_and_does_not_stop_it(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, window) = voice_row_window(cx);
        let at = gpui::point(px(390.0), px(10.0));
        click_at(at, 2, window);
        assert!(logged().is_empty(), "a row begun elsewhere");
        click_at(at, 1, window);
        view.update(window, |view, cx| {
            view.sampled = Some(Sampled {
                reading: 7,
                language: Language::En,
                voice: voice_of("en", AUTO).map(|voice| voice.id),
            });
            cx.notify();
        });
        window.run_until_parked();
        for click_count in [2, 3] {
            click_at(at, click_count, window);
            assert_eq!(logged(), [PLAY_SAMPLE], "click {click_count}");
        }
        click_at(at, 1, window);
        assert_eq!(logged(), [PLAY_SAMPLE, STOP], "a new click stops it");
    }

    #[gpui::test]
    fn a_later_click_of_the_row_that_opened_the_voices_chooses_none(cx: &mut gpui::TestAppContext) {
        let (_, window) = voice_row_window(cx);
        let dropdown = gpui::point(px(300.0), px(10.0));
        let item = gpui::point(px(300.0), px(50.0));
        click_at(dropdown, 1, window);
        click_at(item, 2, window);
        assert!(logged().is_empty(), "{:?}", logged());
        click_at(dropdown, 1, window);
        click_at(item, 1, window);
        let stored = logged();
        assert_eq!(stored.len(), 1, "{stored:?}");
        assert!(
            stored[0].starts_with(voice_setting("en").name),
            "{stored:?}"
        );
    }

    #[gpui::test]
    fn a_double_click_on_the_voice_leaves_its_list_open(cx: &mut gpui::TestAppContext) {
        let (_, window) = voice_row_window(cx);
        for click_count in [1, 2] {
            click_at(gpui::point(px(300.0), px(10.0)), click_count, window);
        }
        assert!(logged().is_empty(), "{:?}", logged());
        click_at(gpui::point(px(300.0), px(50.0)), 1, window);
        assert_eq!(logged().len(), 1, "the list was open: {:?}", logged());
    }

    /// Read aloud's actions on a selection over `shared`.
    fn actions(shared: Arc<Shared>) -> Vec<SelectionAction> {
        ReadAloudUi { shared }.selection_actions()
    }

    #[test]
    fn read_aloud_offers_one_action_on_a_selection() {
        let actions = actions(Arc::default());
        assert_eq!(actions.len(), 1);
        let action = &actions[0];
        assert_eq!(action.id, "read_aloud.read_given");
        assert_eq!(action.title_key, "settings.pages.read_aloud");
        assert_eq!(action.icon, Lucide::TextQuote);
    }

    #[gpui::test]
    fn the_action_is_ready_only_while_the_module_runs_with_the_voice_model_ready(
        cx: &mut gpui::TestAppContext,
    ) {
        let shared = Arc::new(Shared::default());
        let action = actions(shared.clone()).remove(0);
        let ready = || cx.update(|cx| (action.ready)(cx));
        assert!(!ready(), "the module is off");
        for reason in [
            Reason::Starting,
            Reason::NoModel,
            Reason::Downloading { done: 1, total: 2 },
            Reason::DownloadFailed(failure()),
            Reason::EngineFailed(Fault::other("no Metal device")),
        ] {
            shared.publish(Some(unready(reason.clone(), ModelState::Missing)));
            assert!(!ready(), "{reason:?}");
        }
        shared.publish(Some(status(State::Ready, ModelState::Ready)));
        assert!(ready());
        shared.publish(None);
        assert!(!ready(), "switched off");
    }

    #[gpui::test]
    fn the_action_reads_the_text_and_blocks_it_is_handed_with_the_settings(
        cx: &mut gpui::TestAppContext,
    ) {
        let model = Arc::new(crate::tests::ReadsSeven::default());
        let shared = Arc::new(Shared::over(model.clone()));
        shared.run();
        shared.set_settings(ReadAloudSettings {
            speed_percent: 150,
            default_language: "de".into(),
            ..ReadAloudSettings::default()
        });
        let action = actions(shared).remove(0);
        let blocks = vec![toolcrab_platform::TextBlock {
            end: "Quokka marmalade.".len(),
            kind: toolcrab_platform::BlockKind::Heading,
            marker: 0,
        }];
        let given = toolcrab_ui::feature::Given {
            text: "Quokka marmalade.".into(),
            blocks: blocks.clone(),
            origin: None,
        };
        cx.update(|cx| (action.run)(given, cx));
        let handed = crate::lock(&model.given);
        assert_eq!(handed.len(), 1);
        assert_eq!(handed[0].0, "Quokka marmalade.");
        assert_eq!(handed[0].1, blocks);
        let reading = handed[0].2;
        assert_eq!(reading.source, crate::service::Source::Given);
        assert_eq!(reading.speed, 1.5);
        assert_eq!(reading.language, Language::De);
    }
}
