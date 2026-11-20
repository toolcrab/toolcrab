//! The clipboard's `FeatureUi`: its model global, its section, the privacy quick item, the
//! likely-password attention item, its settings page and what applies a stored change.

use std::rc::Rc;

use futures::StreamExt;
use futures::channel::mpsc;
use gpui::prelude::*;
use gpui::{App, Entity, Global, SharedString, Subscription, Window, div};
use gpui_component::button::Button;
use gpui_component::{Disableable, Sizable, v_flex};
use toolcrab_core::Settings;
use toolcrab_ui::attention::{Item, Severity, Target};
use toolcrab_ui::capture::{CaptureMode, mode_of};
use toolcrab_ui::feature::{FeatureUi, HasUi, OnChange, QuickSpec, SectionContext, SectionSpec};
use toolcrab_ui::settings_page::{Control, Group, PageSpec, Row, Text, capped};
use toolcrab_ui::{Lucide, QuickItem, Section, ShowSection, host, key, t, tn};

use super::app_rules::rules_list;
use super::secret_logic::{password_mode_choices, password_mode_texts};
use super::{ClipboardModel, PRIVACY_QUICK_ID, privacy_quick_item, section, section_height};
use crate::service::PasswordMode;
use toolcrab_platform::Capabilities;

use crate::{ClipboardFeature, ClipboardHandle, ClipboardSettings};

const ID: &str = "clipboard";

/// The clipboard history as a GPUI entity, for the sections, the settings page and attention.
#[derive(Clone)]
pub struct ClipboardUi(pub Entity<ClipboardModel>);

impl Global for ClipboardUi {}

/// The clipboard's UI, over the feature's read handle.
pub struct ClipboardFeatureUi {
    handle: ClipboardHandle,
}

impl HasUi for ClipboardFeature {
    fn ui(&self) -> Rc<dyn FeatureUi> {
        Rc::new(ClipboardFeatureUi {
            handle: self.clipboard_handle(),
        })
    }
}

/// `[clipboard]` with each key that does not fit at its default, so one bad key never drops
/// the app rules.
fn clipboard_settings(cx: &App) -> ClipboardSettings {
    host::section_by_key(cx, ID)
}

fn model(cx: &App) -> Entity<ClipboardModel> {
    cx.global::<ClipboardUi>().0.clone()
}

/// Tells the popover the saved `[clipboard] paste_on_select`.
fn apply_paste_on_select(cx: &mut App) {
    let on = clipboard_settings(cx).paste_on_select;
    let model = model(cx);
    model.update(cx, |model, _| model.set_paste_on_select(on));
}

/// Gives every history view the saved `[clipboard] privacy`.
fn apply_privacy(cx: &mut App) {
    let on = clipboard_settings(cx).privacy;
    let model = model(cx);
    model.update(cx, |model, cx| model.set_privacy(on, cx));
    cx.refresh_windows();
}

/// Saves `[clipboard] privacy` after the model has it; redraws the settings page's switch.
fn save_privacy(on: bool, cx: &mut App) {
    host::update(cx, |settings| settings.set_key(ID, "privacy", on));
    cx.refresh_windows();
}

/// Gives the clipboard the saved password mode and signal.
fn apply_secret_settings(cx: &mut App) {
    let secret = clipboard_settings(cx).secret_settings();
    let model = model(cx);
    model.update(cx, |model, cx| {
        model.handle().set_secret_settings(secret);
        cx.notify();
    });
    cx.refresh_windows();
}

fn nothing(_: &mut App) {}

/// Saves each change of a clipboard app rule (from the UI or a command) to
/// `[clipboard.apps]`, then fetches the app's look and redraws.
fn watch_app_rules(clipboard: &ClipboardHandle, cx: &mut App) {
    let (sender, mut changes) = mpsc::unbounded();
    clipboard.on_app_rule_change(move |app, rule| {
        let _ = sender.unbounded_send((app.clone(), rule));
    });
    cx.spawn(async move |cx| {
        while let Some((app, rule)) = changes.next().await {
            cx.update(|cx| {
                host::update(cx, |settings| crate::save_app_rule(settings, &app, rule));
                if let Some(ClipboardUi(model)) = cx.try_global::<ClipboardUi>().cloned() {
                    model.update(cx, |model, cx| model.load_looks(cx));
                }
                cx.refresh_windows();
            });
        }
    })
    .detach();
}

/// The clipboard's item while `likely` entries are marked as likely passwords and `signal`
/// (`SecretSettings::signals_attention`): a count, never their text.
pub fn clipboard_items(likely: usize, signal: bool) -> Vec<Item> {
    if !signal || likely == 0 {
        return Vec::new();
    }
    vec![Item {
        source: ID,
        id: "clipboard.likely_passwords",
        count: Some(likely as u64),
        file: None,
        severity: Severity::Warning,
        text: tn!("attention.clipboard.likely_passwords", likely as u64),
        target: Target::Tool(ID),
    }]
}

impl FeatureUi for ClipboardFeatureUi {
    fn id(&self) -> &'static str {
        ID
    }

    fn init(&self, cx: &mut App) {
        super::init(cx);
    }

    fn hotkey(&self, cx: &App) -> Option<String> {
        Some(clipboard_settings(cx).hotkey)
    }

    fn install(&self, cx: &mut App) {
        let config = clipboard_settings(cx);
        self.handle.set_app_rules(config.app_rules());
        self.handle.set_secret_settings(config.secret_settings());
        watch_app_rules(&self.handle, cx);
        // Created before the first sync so the models also hear about the initial load.
        let model = ClipboardModel::new(self.handle.clone(), cx);
        model.update(cx, |model, cx| {
            model.set_paste_on_select(config.paste_on_select);
            model.set_privacy(config.privacy, cx);
            model.set_on_privacy_change(Rc::new(save_privacy));
        });
        cx.set_global(ClipboardUi(model));
    }

    fn section(&self) -> Option<SectionSpec> {
        Some(SectionSpec {
            title_key: key!("clipboard.section.title"),
            shows_clipboard: true,
        })
    }

    fn first_height(&self, cx: &App) -> f32 {
        section_height(cx.global::<ClipboardUi>().0.read(cx).len())
    }

    fn build_section(
        &self,
        at: &SectionContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Section> {
        Some(section(
            model(cx),
            Rc::new(host::dispatch),
            at.close.clone(),
            at.presentation,
            window,
            cx,
        ))
    }

    fn quick_items(&self) -> Vec<QuickSpec> {
        vec![QuickSpec {
            id: PRIVACY_QUICK_ID,
            title_key: key!("clipboard.quick.privacy.title"),
            rank: 40,
            default: true,
            actions: &["clipboard.privacy"],
        }]
    }

    fn build_quick(&self, ids: &[&str], _: &ShowSection, cx: &mut App) -> Vec<QuickItem> {
        if !ids.contains(&PRIVACY_QUICK_ID) {
            return Vec::new();
        }
        vec![privacy_quick_item(model(cx), cx)]
    }

    fn attention_rank(&self) -> u32 {
        20
    }

    fn attention(&self, cx: &App) -> Vec<Item> {
        let likely = cx
            .try_global::<ClipboardUi>()
            .map_or(0, |ui| ui.0.read(cx).likely_count());
        clipboard_items(
            likely,
            clipboard_settings(cx).secret_settings().signals_attention(),
        )
    }

    fn observe_attention(&self, on_change: OnChange, cx: &mut App) -> Option<Subscription> {
        let model = model(cx);
        Some(cx.observe(&model, move |_, cx| on_change(cx)))
    }

    fn needs_accessibility(&self, cx: &App) -> bool {
        host::is_running(cx, ID) && clipboard_settings(cx).paste_on_select
    }

    fn settings(&self) -> Vec<toolcrab_core::setting::SettingSpec> {
        crate::settings()
    }

    fn settings_page(&self) -> Option<PageSpec> {
        Some(PageSpec {
            id: ID,
            label_key: key!("settings.pages.clipboard"),
            icon: Lucide::Clipboard,
            rank: 30,
            groups: Rc::new(page_groups),
        })
    }

    fn live(&self, key: &str) -> Option<fn(&mut App)> {
        Some(match key {
            "hotkey" => nothing,
            "paste_on_select" => apply_paste_on_select,
            "passwords" | "password_signal" => apply_secret_settings,
            "privacy" => apply_privacy,
            _ => return None,
        })
    }
}

/// The hotkey `text` as the Settings row shows it, with what went wrong registering it.
pub(crate) fn hotkey_text(
    text: &str,
    problem: Option<toolcrab_ui::hotkeys::HotkeyProblem>,
) -> gpui::Div {
    let shown = match problem {
        Some(problem) => format!("{text} — {}", t!(problem.text_key())),
        None => text.to_string(),
    };
    div().text_sm().child(shown)
}

/// The `[clipboard]` settings: paste on choose (a switch) and the rest read-only, which are
/// edited in `config.toml`.
fn page_groups(settings: &Settings) -> Vec<Group> {
    page_groups_with(settings, toolcrab_platform::capabilities())
}

/// `page_groups` on a system with `capabilities`: a row whose function the system lacks says
/// so instead of offering a control that would do nothing (capture hiding) or a protection
/// that does not hold (the app rules, which need the app a copy came from).
fn page_groups_with(settings: &Settings, capabilities: Capabilities) -> Vec<Group> {
    let section = settings.section::<ClipboardSettings>(ID);
    let current = section
        .as_ref()
        .map_or_else(|_| String::new(), |section| section.hotkey.clone());
    let hotkey = match section {
        Ok(section) if section.hotkey.trim().is_empty() => t!("settings.clipboard.hotkey_none"),
        Ok(section) => section.hotkey,
        Err(_) => t!("settings.clipboard.hotkey_invalid"),
    };
    let hotkey_field = Control::custom("hotkey", move |_, _, cx| {
        hotkey_text(&hotkey, toolcrab_ui::hotkeys::problem(cx, ID, &current)).into_any_element()
    });
    let file_field = Control::custom("config-file", |options, _, cx| {
        let path = host::config_path(cx);
        let path_text = path.as_ref().map_or_else(
            || t!("settings.clipboard.config_unknown"),
            |path| path.display().to_string(),
        );
        capped(v_flex(), options.layout())
            .gap_1()
            .items_end()
            .child(div().text_xs().child(path_text))
            .child(
                capped(Button::new("reveal-config"), options.layout())
                    .label(t!("settings.clipboard.reveal_config"))
                    .small()
                    .disabled(path.is_none())
                    .on_click(move |_, _, _| {
                        if let Some(path) = &path
                            && let Err(error) = toolcrab_platform::reveal_in_file_manager(path)
                        {
                            eprintln!("toolcrab: {error:#}");
                        }
                    }),
            )
            .into_any_element()
    });
    let paste_field = Control::switch("clipboard.paste_on_select", |cx| {
        clipboard_settings(cx).paste_on_select
    });
    let access_field = Control::custom("accessibility", |options, _, _| {
        if toolcrab_platform::accessibility_granted() {
            return div()
                .text_xs()
                .child(t!("settings.clipboard.accessibility_allowed"))
                .into_any_element();
        }
        capped(v_flex(), options.layout())
            .gap_1()
            .items_end()
            .child(
                div()
                    .text_xs()
                    .child(t!("settings.clipboard.accessibility_why")),
            )
            .child(
                capped(Button::new("allow-accessibility"), options.layout())
                    .label(t!("settings.clipboard.allow_accessibility"))
                    .small()
                    .tooltip(toolcrab_ui::tooltip::text(t!(
                        "settings.clipboard.allow_accessibility_tooltip"
                    )))
                    .on_click(|_, _, _| {
                        toolcrab_platform::request_accessibility();
                    }),
            )
            .into_any_element()
    });
    let mode = host::read_section_by_key::<ClipboardSettings>(settings, ID)
        .0
        .password_mode();
    let mode_options = password_mode_choices()
        .into_iter()
        .map(|(mode, label, _)| {
            (
                SharedString::from(mode.as_config()),
                SharedString::from(label),
            )
        })
        .collect();
    let mode_field = Control::words("clipboard.passwords", mode_options, |cx| {
        SharedString::from(clipboard_settings(cx).password_mode().as_config())
    });
    let mut passwords = Group::new()
        .title(Text::Key(key!("settings.clipboard.passwords_group")))
        .row(
            Row::new(Text::SettingLabel("clipboard.passwords"), mode_field)
                .description(Text::Plain(password_mode_texts(mode).1)),
        );
    if mode != PasswordMode::Off {
        let signal_field = Control::switch("clipboard.password_signal", |cx| {
            clipboard_settings(cx).password_signal
        });
        passwords = passwords.row(
            Row::new(
                Text::SettingLabel("clipboard.password_signal"),
                signal_field,
            )
            .description(Text::Key(key!(
                "settings.clipboard.password_signal_description"
            ))),
        );
    }
    let capture_options = CaptureMode::ALL
        .into_iter()
        .map(|mode| {
            (
                SharedString::from(mode.as_config()),
                SharedString::from(mode.label()),
            )
        })
        .collect();
    let capture_field = if capabilities.capture_hiding.usable() {
        Control::words("general.hide_from_capture", capture_options, |cx| {
            SharedString::from(mode_of(host::settings(cx)).as_config())
        })
    } else {
        Control::unavailable()
    };
    let rules_field = if capabilities.source_app.usable() {
        Control::custom("app-rules", |_, _, cx| rules_list(cx).into_any_element())
    } else {
        Control::unavailable()
    };
    let privacy_field = Control::switch("clipboard.privacy", |cx| clipboard_settings(cx).privacy);
    vec![
        passwords,
        Group::new()
            .row(
                Row::new(
                    Text::SettingLabel("general.hide_from_capture"),
                    capture_field,
                )
                .description(Text::Key(key!("settings.clipboard.capture_description"))),
            )
            .row(
                Row::new(Text::SettingLabel("clipboard.privacy"), privacy_field)
                    .description(Text::Key(key!("settings.clipboard.privacy_description"))),
            ),
        Group::new().row(
            Row::new(Text::SettingLabel("clipboard.apps"), rules_field)
                .vertical()
                .description(Text::Key(key!("settings.clipboard.apps_description"))),
        ),
        Group::new()
            .row(
                Row::new(Text::SettingLabel("clipboard.paste_on_select"), paste_field)
                    .description(Text::Key(key!("settings.clipboard.paste_description"))),
            )
            .row(Row::new(
                Text::Key(key!("settings.clipboard.permission")),
                access_field,
            ))
            .row(
                Row::new(Text::SettingLabel("clipboard.hotkey"), hotkey_field)
                    .description(Text::Key(key!("settings.clipboard.hotkey_description"))),
            )
            .row(
                Row::new(
                    Text::Key(key!("settings.clipboard.config_file")),
                    file_field,
                )
                .description(Text::Key(key!(
                    "settings.clipboard.config_file_description"
                ))),
            ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clipboard_of(text: &str) -> ClipboardSettings {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let number = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = toolcrab_core::testing::TempDir::new(&format!("clipboard-section-{number}"));
        std::fs::write(dir.join("config.toml"), text).unwrap();
        toolcrab_core::Settings::load(&dir.join("config.toml"))
            .unwrap()
            .section_by_key::<ClipboardSettings>("clipboard")
            .0
    }

    #[test]
    fn a_wrong_clipboard_key_takes_its_default_alone_and_keeps_the_app_rules() {
        let rules = "[clipboard.apps]\n\"com.1password.1password\" = \"never\"\n\"com.b\" = \"passwords\"\n";
        for bad in [
            "privacy = \"on\"",
            "hotkey = 5",
            "paste_on_select = \"yes\"",
            "password_signal = []",
            "passwords = false",
        ] {
            let read = clipboard_of(&format!("[clipboard]\nhistory_size = 7\n{bad}\n{rules}"));
            assert_eq!(read.apps.len(), 2, "{bad}");
            assert_eq!(read.apps["com.1password.1password"], "never", "{bad}");
            assert_eq!(read.app_rules().len(), 2, "{bad}");
        }
        let read = clipboard_of(&format!(
            "[clipboard]\nprivacy = \"on\"\nhotkey = \"cmd+k\"\npaste_on_select = false\n{rules}"
        ));
        let defaults = ClipboardSettings::default();
        assert_eq!(
            read.privacy, defaults.privacy,
            "the bad key alone is the default"
        );
        assert_eq!(read.hotkey, "cmd+k");
        assert!(!read.paste_on_select);
    }

    #[test]
    fn several_wrong_clipboard_keys_and_a_wrong_rules_table_fall_back_one_by_one() {
        let read = clipboard_of(
            "[clipboard]\nprivacy = 1\nhotkey = 2\npassword_signal = false\napps = \"never\"\n",
        );
        let defaults = ClipboardSettings::default();
        assert_eq!(read.privacy, defaults.privacy);
        assert_eq!(read.hotkey, defaults.hotkey);
        assert!(read.apps.is_empty(), "the rules themselves are the bad key");
        assert!(!read.password_signal, "a good key next to bad ones is kept");
        assert!(clipboard_of("[clipboard]\nprivacy = true\n").privacy);
        assert_eq!(clipboard_of(""), defaults, "no section");
        assert_eq!(clipboard_of("clipboard = 3\n"), defaults, "not a table");
    }

    #[test]
    fn the_clipboard_counts_likely_passwords_while_the_signal_is_on() {
        assert!(clipboard_items(0, true).is_empty(), "none left");
        assert!(clipboard_items(3, false).is_empty(), "signal off");
        assert!(clipboard_items(0, false).is_empty());
        let one = clipboard_items(1, true);
        assert_eq!(one.len(), 1);
        assert_eq!(
            (one[0].source, one[0].severity, one[0].target),
            (ID, Severity::Warning, Target::Tool(ID))
        );
        assert_eq!(
            (one[0].id, one[0].count, one[0].file.as_deref()),
            ("clipboard.likely_passwords", Some(1), None)
        );
        assert_eq!(one[0].text, "1 copy looks like a password");
        for count in [2, 5, 21] {
            let items = clipboard_items(count, true);
            assert_eq!(items[0].text, format!("{count} copies look like passwords"));
            assert_eq!(items[0].count, Some(count as u64));
        }
        assert_eq!(
            clipboard_items(usize::MAX, true)[0].count,
            Some(usize::MAX as u64),
            "the largest count is kept"
        );
    }

    #[test]
    fn the_clipboard_item_clears_alone_beside_another_source() {
        let mut attention = toolcrab_ui::attention::Attention::default();
        let other = Item {
            source: "homebrew",
            id: "homebrew.updates",
            count: Some(2),
            file: None,
            severity: Severity::Warning,
            text: String::new(),
            target: Target::Tool("homebrew"),
        };
        attention.set("homebrew", vec![other]);
        attention.set(ID, clipboard_items(1, true));
        assert_eq!(attention.count(), 2, "both reasons at once");
        attention.set(ID, clipboard_items(0, true));
        assert_eq!(attention.count(), 1);
        assert_eq!(attention.items()[0].source, "homebrew");
    }

    #[test]
    fn live_knows_each_scalar_key_and_no_other() {
        let ui = ClipboardFeatureUi {
            handle: ClipboardFeature::default().clipboard_handle(),
        };
        for key in [
            "hotkey",
            "paste_on_select",
            "passwords",
            "password_signal",
            "privacy",
        ] {
            assert!(ui.live(key).is_some(), "{key}");
        }
        for key in ["apps", "", "Privacy", "detect_passwords", "history_size"] {
            assert!(ui.live(key).is_none(), "{key}");
        }
    }

    #[test]
    fn the_declarations_match_the_app() {
        let ui = ClipboardFeature::default().ui();
        assert_eq!(ui.id(), "clipboard");
        assert_eq!(ui.attention_rank(), 20);
        let quick = ui.quick_items();
        assert_eq!(quick.len(), 1);
        assert_eq!(
            (quick[0].id, quick[0].rank, quick[0].default),
            ("clipboard.privacy", 40, true)
        );
        let page = ui.settings_page().expect("a page");
        assert_eq!(
            (page.id, page.rank, page.icon),
            ("clipboard", 30, Lucide::Clipboard)
        );
        assert!(ui.section().is_some_and(|spec| spec.shows_clipboard));
    }

    fn rows(settings: &Settings) -> Vec<Vec<String>> {
        page_groups(settings)
            .iter()
            .map(|group| group.rows.iter().map(|row| row.label.text()).collect())
            .collect()
    }

    #[test]
    fn the_signal_row_shows_unless_detection_is_off() {
        let signal = t!("settings.specs.clipboard.password_signal.label");
        let with = |change: &dyn Fn(&mut Settings)| {
            let mut settings = Settings::default();
            change(&mut settings);
            rows(&settings)[0].clone()
        };
        assert!(with(&|_| {}).contains(&signal), "default mode");
        assert!(with(&|s| s.set_key(ID, "passwords", "mark")).contains(&signal));
        assert!(
            with(&|s| s.set_key(ID, "passwords", "nonsense")).contains(&signal),
            "an unknown word reads as the default"
        );
        assert!(!with(&|s| s.set_key(ID, "passwords", "off")).contains(&signal));
        assert!(
            !with(&|s| s.set_key(ID, "detect_passwords", false)).contains(&signal),
            "the earlier key that turned detection off"
        );
        assert_eq!(
            with(&|s| {
                s.set_key(ID, "passwords", "off");
                s.set_key(ID, "privacy", 3);
            })
            .len(),
            1,
            "a bad key elsewhere keeps the mode"
        );
    }

    #[test]
    fn the_page_keeps_its_groups_in_order() {
        let groups = rows(&Settings::default());
        assert_eq!(
            groups.iter().map(Vec::len).collect::<Vec<_>>(),
            [2, 2, 1, 4]
        );
        let page = page_groups(&Settings::default());
        assert!(page[2].rows[0].vertical, "the app rules are stacked");
    }

    fn kinds(groups: &[Group]) -> Vec<String> {
        groups
            .iter()
            .flat_map(|group| &group.rows)
            .map(|row| match &row.control {
                Control::Custom { kind, .. } => (*kind).to_string(),
                Control::Switch { setting, .. } | Control::Dropdown { setting, .. } => {
                    (*setting).to_string()
                }
                _ => "other".into(),
            })
            .collect()
    }

    #[test]
    fn a_system_without_capture_hiding_or_the_source_app_says_so_on_their_rows() {
        let settings = Settings::default();
        let all = kinds(&page_groups_with(
            &settings,
            toolcrab_platform::capabilities(),
        ));
        let none = kinds(&page_groups_with(&settings, Capabilities::NONE));
        assert_eq!(all.len(), none.len(), "the same rows");
        let at = |kinds: &[String], label: usize| kinds[label].clone();
        if cfg!(target_os = "macos") {
            assert_eq!(at(&all, 2), "general.hide_from_capture");
            assert_eq!(at(&all, 4), "app-rules");
        }
        assert_eq!(
            at(&none, 2),
            "unavailable",
            "not a dropdown that does nothing"
        );
        assert_eq!(
            at(&none, 4),
            "unavailable",
            "no rules list that cannot hold"
        );
        assert_eq!(
            none.iter().filter(|kind| *kind == "unavailable").count(),
            2,
            "the other rows stay"
        );
    }
}
