//! The dictation's `FeatureUi`: its `[dictation]` settings and their page, the global hotkey
//! that toggles a recording and the tray mark while one records. It declares no section, so
//! it has no tab, tool, quick item or widget.

use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    App, Entity, Global, IntoElement, ParentElement, SharedString, Styled, Subscription, div,
};
use gpui_component::button::Button;
use gpui_component::progress::Progress;
use gpui_component::{Disableable, Icon, Sizable, h_flex};
use serde_json::json;
use toolcrab_core::setting::SettingSpec;
use toolcrab_core::{Command, Settings};
use toolcrab_platform::{Capability, TrayMark};
use toolcrab_speech::languages::{LANGUAGES, Tier};
use toolcrab_speech::models::{MODELS, SMALL_Q5, TURBO_Q5};
use toolcrab_ui::feature::{FeatureUi, HasUi, OnChange};
use toolcrab_ui::settings_page::{Control, Group, PageSpec, Row, Text, capped};
use toolcrab_ui::{Lucide, host, key, t};

use super::{DictationModel, language_name, model_view};
use crate::commands::TOGGLE;
use crate::service::AudioDays;
use crate::{AUTO, DictationFeature, DictationSettings, ID, Shared};

/// The texts of the service's notices; the service names them by these keys.
pub const NOTICE_TEXTS: [&str; 6] = [
    key!("dictation.notice.copied"),
    key!("dictation.notice.saved"),
    key!("dictation.notice.empty"),
    key!("dictation.notice.failed"),
    key!("dictation.notice.copy_failed"),
    key!("dictation.notice.paste_failed"),
];

/// Whether a dictation records, as a GPUI entity.
pub struct DictationUi(pub Entity<DictationModel>);

impl Global for DictationUi {}

/// The `[dictation]` section, or its defaults when it is broken.
pub fn dictation_settings(cx: &App) -> DictationSettings {
    host::section(cx, ID)
}

fn nothing(_: &mut App) {}

pub struct DictationFeatureUi {
    shared: Arc<Shared>,
}

impl HasUi for DictationFeature {
    fn ui(&self) -> Rc<dyn FeatureUi> {
        Rc::new(DictationFeatureUi {
            shared: self.shared(),
        })
    }
}

/// What the hotkey does: `dispatch` the toggle. Always handled, so no panel opens.
fn press(dispatch: impl FnOnce(Command) -> bool) -> bool {
    dispatch(Command::new(TOGGLE, json!({})));
    true
}

/// Gives the feature the saved settings (at start and after every change).
fn apply(cx: &mut App) {
    if let Some(shared) = cx.try_global::<SharedGlobal>() {
        shared.0.set_settings(dictation_settings(cx));
    }
}

/// The feature's shared state, for the settings' live apply.
struct SharedGlobal(Arc<Shared>);

impl Global for SharedGlobal {}

impl FeatureUi for DictationFeatureUi {
    fn id(&self) -> &'static str {
        ID
    }

    fn install(&self, cx: &mut App) {
        let model = DictationModel::new(self.shared.clone(), cx);
        super::panel::install(model.clone(), self.shared.clone(), cx);
        cx.set_global(DictationUi(model));
        cx.set_global(SharedGlobal(self.shared.clone()));
        apply(cx);
    }

    fn hotkey(&self, cx: &App) -> Option<String> {
        Some(dictation_settings(cx).hotkey).filter(|text| !text.trim().is_empty())
    }

    fn hotkey_action(&self, cx: &mut App) -> bool {
        press(|command| host::dispatch(command, cx))
    }

    fn tray_mark(&self, cx: &App) -> Option<TrayMark> {
        let recording = cx
            .try_global::<DictationUi>()
            .is_some_and(|ui| ui.0.read(cx).recording);
        super::tray_mark(recording)
    }

    fn observe_quick(&self, on_change: OnChange, cx: &mut App) -> Option<Subscription> {
        let model = cx.try_global::<DictationUi>()?.0.clone();
        Some(cx.observe(&model, move |_, cx| on_change(cx)))
    }

    /// No attention items; the redraw it causes keeps the model row of the settings page live.
    fn observe_attention(&self, on_change: OnChange, cx: &mut App) -> Option<Subscription> {
        self.observe_quick(on_change, cx)
    }

    fn settings(&self) -> Vec<SettingSpec> {
        crate::settings()
    }

    fn settings_page(&self) -> Option<PageSpec> {
        Some(PageSpec {
            id: ID,
            label_key: key!("settings.pages.dictation"),
            icon: Lucide::Mic,
            rank: 85,
            groups: Rc::new(|settings, _| page_groups(settings)),
        })
    }

    fn live(&self, key: &str) -> Option<fn(&mut App)> {
        Some(match key {
            "hotkey" => nothing,
            "languages" | "fallback_language" | "model" | "audio_days" | "copy" | "auto_paste" => {
                apply
            }
            _ => return None,
        })
    }
}

/// `languages` with `code` turned `on` or off, in the applied order; the last one stays.
fn toggled(languages: Vec<String>, code: &str, on: bool) -> Vec<String> {
    let mut list = languages;
    if on && !list.iter().any(|known| known == code) {
        list.push(code.into());
    } else if !on && list.len() > 1 {
        list.retain(|known| known != code);
    }
    list
}

fn applied_codes(settings: &DictationSettings) -> Vec<String> {
    settings
        .languages()
        .into_iter()
        .map(|code| code.0)
        .collect()
}

fn language_row(code: &'static str) -> Row {
    let read = move |cx: &App| {
        applied_codes(&dictation_settings(cx))
            .iter()
            .any(|c| c == code)
    };
    let write =
        move |on: bool, cx: &App| json!(toggled(applied_codes(&dictation_settings(cx)), code, on));
    Row::new(
        Text::Plain(language_name(code).to_string()),
        Control::Checkbox {
            setting: "dictation.languages",
            read: Rc::new(read),
            write: Rc::new(write),
        },
    )
}

fn model_label(id: &str) -> String {
    let name = match id {
        TURBO_Q5 => t!("settings.dictation.model_turbo_q5"),
        SMALL_Q5 => t!("settings.dictation.model_small"),
        _ => t!("settings.dictation.model_turbo"),
    };
    let bytes = MODELS
        .iter()
        .find(|model| model.id == id)
        .map_or(0, |model| model.bytes);
    format!("{name} · {}", toolcrab_ui::i18n::bytes(bytes))
}

/// The chosen model's state with what can be done about it; disabled while the service does
/// not run, as the commands need it.
fn model_state_field() -> Control {
    Control::custom("dictation_model_state", |options, _, cx| {
        let state = cx
            .try_global::<DictationUi>()
            .and_then(|ui| ui.0.read(cx).model.clone());
        let model = dictation_settings(cx).model();
        let view = model_view(&state.clone().unwrap_or_default(), model.bytes);
        let mut row = capped(h_flex(), options.layout())
            .min_h_6()
            .gap_2()
            .items_center()
            .justify_end();
        if let Some(fraction) = view.fraction {
            row = row.child(
                Progress::new("dictation-model-progress")
                    .w_20()
                    .value(fraction * 100.0),
            );
        }
        if view.button.is_none() {
            row = row.child(Icon::from(Lucide::Check).small());
        }
        row = row.child(div().text_xs().child(view.text));
        if let Some((label, command)) = view.button {
            row = row.child(
                Button::new("dictation-model-action")
                    .label(label)
                    .small()
                    .disabled(state.is_none())
                    .on_click(move |_, _, cx| {
                        host::dispatch(Command::new(command, json!({})), cx);
                    }),
            );
        }
        row.into_any_element()
    })
}

fn days_label(days: AudioDays) -> String {
    match days {
        AudioDays::One => t!("settings.dictation.keep_one"),
        AudioDays::Seven => t!("settings.dictation.keep_seven"),
        AudioDays::Thirty => t!("settings.dictation.keep_thirty"),
        AudioDays::Forever => t!("settings.dictation.keep_forever"),
    }
}

/// The languages in two groups, the weaker ones under their warning; then the language of
/// unclear speech, the model, the audio kept, the delivery and the hotkey.
fn page_groups(settings: &Settings) -> Vec<Group> {
    let section = settings.section::<DictationSettings>(ID);
    let current = section.as_ref().cloned().unwrap_or_default();
    let tier = |wanted: Tier| {
        LANGUAGES
            .iter()
            .filter(move |language| language.tier == wanted)
            .map(|language| language_row(language.code))
    };
    let fallback_options = std::iter::once((
        SharedString::from(AUTO),
        SharedString::from(t!("settings.dictation.fallback_auto")),
    ))
    .chain(current.languages().into_iter().map(|code| {
        let name = SharedString::from(language_name(&code.0).to_string());
        (SharedString::from(code.0), name)
    }))
    .collect();
    let fallback_field = Control::words("dictation.fallback_language", fallback_options, |cx| {
        let settings = dictation_settings(cx);
        SharedString::from(settings.fallback().map_or(AUTO.to_string(), |code| code.0))
    });
    let model_options = MODELS
        .iter()
        .map(|model| (SharedString::from(model.id), model_label(model.id).into()))
        .collect();
    let model_field = Control::words("dictation.model", model_options, |cx| {
        SharedString::from(dictation_settings(cx).model().id)
    });
    let days_options = AudioDays::ALL
        .into_iter()
        .map(|days| {
            (
                SharedString::from(days.as_config()),
                days_label(days).into(),
            )
        })
        .collect();
    let days_field = Control::words("dictation.audio_days", days_options, |cx| {
        SharedString::from(dictation_settings(cx).audio_days().as_config())
    });
    let hotkey = match &section {
        Ok(section) if section.hotkey.trim().is_empty() => t!("settings.hotkeys.none"),
        Ok(section) => section.hotkey.clone(),
        Err(_) => t!("settings.dictation.hotkey_invalid"),
    };
    let hotkey_field = toolcrab_ui::hotkeys::field(ID, hotkey, current.hotkey.clone());
    let mut delivery = Group::new().row(
        Row::new(
            Text::SettingLabel("dictation.copy"),
            Control::switch("dictation.copy", |cx| dictation_settings(cx).copy),
        )
        .description(Text::Key(key!("settings.dictation.copy_description"))),
    );
    if current.copy {
        delivery = delivery.row(
            Row::new(
                Text::SettingLabel("dictation.auto_paste"),
                Control::switch("dictation.auto_paste", |cx| {
                    dictation_settings(cx).auto_paste
                }),
            )
            .description(Text::Key(key!("settings.dictation.auto_paste_description")))
            .needs(Some(Capability::SyntheticPaste)),
        );
    }
    vec![
        Group::new()
            .title(Text::SettingLabel("dictation.languages"))
            .rows(tier(Tier::Main)),
        Group {
            description: Some(Text::Key(key!("settings.dictation.weaker_warning"))),
            ..Group::new()
                .title(Text::Key(key!("settings.dictation.weaker_languages")))
                .rows(tier(Tier::Weaker))
        },
        Group::new()
            .row(
                Row::new(
                    Text::SettingLabel("dictation.fallback_language"),
                    fallback_field,
                )
                .description(Text::Key(key!("settings.dictation.fallback_description"))),
            )
            .row(
                Row::new(Text::SettingLabel("dictation.model"), model_field)
                    .description(Text::Key(key!("settings.dictation.model_description"))),
            )
            .row(Row::new(
                Text::Key(key!("settings.dictation.model_state")),
                model_state_field(),
            ))
            .row(
                Row::new(Text::SettingLabel("dictation.audio_days"), days_field)
                    .description(Text::Key(key!("settings.dictation.audio_days_description"))),
            ),
        delivery,
        Group::new().row(
            Row::new(Text::SettingLabel("dictation.hotkey"), hotkey_field)
                .description(toolcrab_ui::hotkeys::description(key!(
                    "settings.dictation.hotkey_description"
                )))
                .needs(Some(Capability::GlobalHotkeys)),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service;

    #[test]
    fn the_hotkey_dispatches_the_toggle_and_is_always_handled() {
        let mut sent = Vec::new();
        assert!(press(|command| {
            sent.push(command);
            false
        }));
        assert_eq!(sent, [Command::new(TOGGLE, json!({}))]);
    }

    #[test]
    fn the_notice_texts_are_the_services_keys() {
        assert_eq!(
            NOTICE_TEXTS,
            [
                service::COPIED,
                service::SAVED,
                service::EMPTY,
                service::FAILED,
                service::COPY_FAILED,
                service::PASTE_FAILED
            ]
        );
    }

    #[test]
    fn a_language_box_adds_at_the_end_removes_and_keeps_the_last_one() {
        let list = |codes: &[&str]| codes.iter().map(|c| c.to_string()).collect::<Vec<_>>();
        assert_eq!(
            toggled(list(&["uk", "ru"]), "en", true),
            list(&["uk", "ru", "en"])
        );
        assert_eq!(
            toggled(list(&["uk", "ru"]), "uk", true),
            list(&["uk", "ru"])
        );
        assert_eq!(toggled(list(&["uk", "ru"]), "uk", false), list(&["ru"]));
        assert_eq!(
            toggled(list(&["ru"]), "ru", false),
            list(&["ru"]),
            "the last stays"
        );
        assert_eq!(toggled(list(&["ru"]), "en", false), list(&["ru"]));
    }

    #[test]
    fn the_page_offers_every_language_the_weaker_ones_apart_and_every_setting() {
        let page = DictationFeature::default().ui().settings_page().unwrap();
        let groups = (page.groups)(&Settings::default(), &toolcrab_platform::capabilities());
        let boxes = |group: &Group| group.rows.len();
        assert_eq!((boxes(&groups[0]), boxes(&groups[1])), (32, 12));
        let settings: std::collections::BTreeSet<&str> = groups
            .iter()
            .flat_map(|group| &group.rows)
            .filter_map(Row::setting)
            .collect();
        let declared: std::collections::BTreeSet<String> =
            crate::settings().iter().map(SettingSpec::name).collect();
        assert_eq!(
            settings
                .iter()
                .map(|s| s.to_string())
                .collect::<std::collections::BTreeSet<_>>(),
            declared
        );
    }
}
