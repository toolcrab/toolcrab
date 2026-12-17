//! The pill's keys in `[selection]`, next to the clipboard's: `buttons` (the pill on, by
//! default), `button_size` and `pinned` (the text actions shown as buttons, the others in
//! their service's "…" menu), with the rule of what `pinned` shows (`pinned`, `pin`).

use gpui::App;
use serde_json::json;
use toolcrab_clipboard::SELECTION;
use toolcrab_core::Settings;
use toolcrab_core::setting::{Kind, SettingSpec};
use toolcrab_ui::key;

use super::view::{COMPACT, LARGE, Metrics};

/// `[selection] button_size`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ButtonSize {
    #[default]
    Compact,
    Large,
}

impl ButtonSize {
    pub const ALL: [ButtonSize; 2] = [ButtonSize::Compact, ButtonSize::Large];

    /// Its word in the config.
    pub fn as_config(self) -> &'static str {
        match self {
            ButtonSize::Compact => "compact",
            ButtonSize::Large => "large",
        }
    }

    /// The locale key of its name in Settings.
    pub fn label_key(self) -> &'static str {
        match self {
            ButtonSize::Compact => key!("settings.selection.compact"),
            ButtonSize::Large => key!("settings.selection.large"),
        }
    }

    pub fn metrics(self) -> &'static Metrics {
        match self {
            ButtonSize::Compact => &COMPACT,
            ButtonSize::Large => &LARGE,
        }
    }
}

/// The pill's keys of `[selection]`; a missing or bad one takes its default.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(default)]
pub struct PillSettings {
    /// The pill shows at a selection. Default on.
    pub buttons: bool,
    pub button_size: ButtonSize,
    /// The ids of the selection actions shown as buttons (`pinned`). Default none.
    pub pinned: Vec<String>,
}

impl Default for PillSettings {
    fn default() -> Self {
        Self {
            buttons: true,
            button_size: ButtonSize::default(),
            pinned: Vec::new(),
        }
    }
}

/// The service of selection action `id`: its id before the first `.`, else the whole id.
pub fn service(id: &str) -> &str {
    id.split_once('.').map_or(id, |(service, _)| service)
}

/// The pinned ids among `actions` (ids in rank order) for the stored `list`: those in `list`,
/// in rank order, or the first of `actions` when none is.
pub fn pinned<'a>(actions: &[&'a str], list: &[String]) -> Vec<&'a str> {
    let listed: Vec<&'a str> = actions
        .iter()
        .copied()
        .filter(|id| list.iter().any(|item| item == id))
        .collect();
    if listed.is_empty() {
        actions.first().copied().into_iter().collect()
    } else {
        listed
    }
}

/// `list` after `id` among `actions` (ids in rank order) is pinned (`on`) or unpinned: the
/// ids of `actions` pinned after the change (`pinned` before it, `id` added or taken away),
/// in rank order after every other id of `list`, which stay in their order.
pub fn pin(actions: &[&str], list: &[String], id: &str, on: bool) -> Vec<String> {
    let before = pinned(actions, list);
    let after = actions
        .iter()
        .filter(|action| (**action == id && on) || (**action != id && before.contains(action)));
    list.iter()
        .filter(|item| !actions.contains(&item.as_str()))
        .cloned()
        .chain(after.map(|action| action.to_string()))
        .collect()
}

/// The pill's settings now.
pub fn read(cx: &App) -> PillSettings {
    crate::settings::section(cx, SELECTION)
}

/// The pill's settings in `settings`, for a Settings page drawn from them.
pub fn read_from(settings: &Settings) -> PillSettings {
    toolcrab_ui::host::read_section(settings, SELECTION).0
}

/// `[selection] buttons`, `button_size` and `pinned` for the settings registry, on the
/// Selection page.
pub fn settings() -> Vec<SettingSpec> {
    let defaults = PillSettings::default();
    vec![
        SettingSpec::new(
            SELECTION,
            "buttons",
            "Buttons at the selection",
            Kind::Bool,
            json!(defaults.buttons),
            toolcrab_ui::i18n::english(
                "Shows buttons next to the text you select in any app: Read aloud, Translate, \
                 Summarize, Copy and Paste. Translate and Summarize need the text model \
                 (Settings → Text model). In Chromium browsers (Chrome, Edge, Brave…) Toolcrab \
                 turns on the browser's accessibility mode while it reads selections; \
                 window-arranging tools may move those windows less smoothly.",
                "Shows buttons next to the text you select in any app: Read aloud, Translate, \
                 Summarize, Copy and Paste. Translate and Summarize need the text model \
                 (Settings → Text model).",
            ),
        )
        .page("Selection")
        .privacy(),
        SettingSpec::new(
            SELECTION,
            "button_size",
            "Button size",
            Kind::Enum(ButtonSize::ALL.map(ButtonSize::as_config).to_vec()),
            json!(defaults.button_size.as_config()),
            "The size of the buttons at the selection: compact or large.",
        )
        .page("Selection"),
        SettingSpec::new(
            SELECTION,
            "pinned",
            "Text actions shown as buttons",
            Kind::List {
                members: Some(
                    crate::features::uis()
                        .selection_actions()
                        .into_iter()
                        .map(|action| action.id)
                        .collect(),
                ),
            },
            json!(defaults.pinned),
            "The text actions shown as buttons at the selection; the others are in the … menu. \
             Empty: the first one.",
        )
        .page("Selection"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_keys_read_as_on_and_compact_and_a_bad_one_as_its_default() {
        assert_eq!(read_from(&Settings::default()), PillSettings::default());
        assert!(PillSettings::default().buttons);
        assert_eq!(PillSettings::default().button_size, ButtonSize::Compact);
        let mut settings = Settings::default();
        settings.set_key(SELECTION, "buttons", false);
        settings.set_key(SELECTION, "button_size", "huge");
        assert_eq!(
            read_from(&settings),
            PillSettings {
                buttons: false,
                button_size: ButtonSize::Compact,
                pinned: Vec::new(),
            }
        );
        settings.set_key(SELECTION, "button_size", "large");
        assert_eq!(read_from(&settings).button_size, ButtonSize::Large);
        settings.set_key(SELECTION, "pinned", vec!["text.summarize"]);
        assert_eq!(read_from(&settings).pinned, ["text.summarize"]);
    }

    #[test]
    fn the_registry_knows_selection_pinned_with_the_registered_actions_ids_as_its_members() {
        let spec = crate::settings_commands::tests::registry()
            .into_iter()
            .find(|spec| spec.name() == "selection.pinned")
            .expect("in the registry");
        assert_eq!(spec.default, json!([]));
        let Kind::List {
            members: Some(members),
        } = spec.kind
        else {
            panic!("a list of known members")
        };
        assert_eq!(
            members,
            [
                toolcrab_ui::feature::read_given::ID,
                "text.translate",
                "text.summarize"
            ]
        );
    }

    const GROUP: [&str; 3] = ["t.one", "t.two", "t.three"];

    fn list(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| id.to_string()).collect()
    }

    #[test]
    fn an_actions_service_is_its_id_before_the_first_dot() {
        assert_eq!(service("text.translate"), "text");
        assert_eq!(service("text"), "text");
        assert_eq!(service("read_aloud.read.given"), "read_aloud");
    }

    #[test]
    fn with_none_of_the_actions_listed_the_first_by_rank_is_pinned() {
        assert_eq!(pinned(&GROUP, &[]), ["t.one"]);
        assert_eq!(pinned(&GROUP, &list(&["other.x"])), ["t.one"]);
        assert!(
            pinned(&[], &list(&["t.one"])).is_empty(),
            "no actions, none"
        );
    }

    #[test]
    fn the_listed_actions_are_pinned_in_rank_order_whatever_the_lists_order() {
        assert_eq!(pinned(&GROUP, &list(&["t.two"])), ["t.two"]);
        assert_eq!(
            pinned(&GROUP, &list(&["t.three", "other.x", "t.one"])),
            ["t.one", "t.three"]
        );
    }

    #[test]
    fn an_id_not_among_the_actions_given_pins_nothing() {
        let not_ready = list(&["t.gone"]);
        assert_eq!(pinned(&GROUP, &not_ready), ["t.one"], "the fall-back");
        assert_eq!(pinned(&GROUP[1..], &list(&["t.one"])), ["t.two"]);
    }

    #[test]
    fn pinning_from_the_empty_default_stores_the_fall_back_and_the_new_one() {
        assert_eq!(pin(&GROUP, &[], "t.two", true), ["t.one", "t.two"]);
    }

    #[test]
    fn unpinning_the_fall_back_after_pinning_another_leaves_the_other_alone() {
        let both = pin(&GROUP, &[], "t.two", true);
        assert_eq!(pin(&GROUP, &both, "t.one", false), ["t.two"]);
    }

    #[test]
    fn unpinning_down_to_nothing_leaves_none_of_the_given_ids_and_the_first_shows() {
        let after = pin(&GROUP, &list(&["t.two"]), "t.two", false);
        assert!(after.is_empty(), "{after:?}");
        assert_eq!(pinned(&GROUP, &after), ["t.one"]);
        assert!(
            pin(&GROUP, &[], "t.one", false).is_empty(),
            "the fall-back alone"
        );
    }

    #[test]
    fn the_ids_not_among_the_actions_given_stay_in_their_order() {
        let before = list(&["b.x", "t.two", "a.y", "t.gone"]);
        let given = &GROUP[..2];
        assert_eq!(
            pin(given, &before, "t.one", true),
            ["b.x", "a.y", "t.gone", "t.one", "t.two"]
        );
        assert_eq!(
            pin(given, &before, "t.two", false),
            ["b.x", "a.y", "t.gone"]
        );
    }
}
