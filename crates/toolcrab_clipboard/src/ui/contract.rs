//! The clipboard's [`FeatureUi`]: its model global, its section, the privacy quick item, the
//! likely-password and agent-delete attention items, its settings page and what applies a stored
//! change. It owns a second section, `[selection]`: its settings, their live apply, and the groups
//! ([`selection_groups`]) of the Selection page the binary declares.

use std::rc::Rc;

use futures::StreamExt;
use futures::channel::mpsc;
use gpui::prelude::*;
use gpui::{App, Entity, Global, SharedString, Subscription, Window, div};
use gpui_component::button::Button;
use gpui_component::{Disableable, Sizable, v_flex};
use toolcrab_core::Settings;
use toolcrab_ui::attention::{Item, Target, Tone};
use toolcrab_ui::capture::{CaptureMode, mode_of};
use toolcrab_ui::clicks::OnFirstClick;
use toolcrab_ui::feature::{
    FeatureUi, HasUi, OnChange, QuickSpec, SectionContext, SectionSpec, read_given,
};
use toolcrab_ui::settings_page::{
    Control, Group, PageSpec, PermissionNeed, Row, Text, capped, paste_permission,
};
use toolcrab_ui::{Lucide, QuickItem, Section, ShowSection, host, key, t, tn};

use super::app_rules::{rules_list, select_apps_list};
use super::apps_logic::{Banner, deletion_text};
use super::secret_logic::{password_mode_choices, password_mode_texts};
use super::{ClipboardModel, PRIVACY_QUICK_ID, privacy_quick_item, section, section_height};
use crate::service::{LoadDamage, PasswordMode};
use toolcrab_platform::Capability;

use crate::{
    ClipboardFeature, ClipboardHandle, ClipboardSettings, QuickAction, Readiness, SELECTION,
    SelectionSettings,
};

const ID: &str = "clipboard";

/// The clipboard history as a GPUI entity.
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
/// the app rules (and see [`ClipboardSettings::private_unless_chosen`]).
fn clipboard_settings(cx: &App) -> ClipboardSettings {
    host::section::<ClipboardSettings>(cx, ID)
        .private_unless_chosen(host::loaded_at_start(cx), host::settings(cx))
}

fn model(cx: &App) -> Entity<ClipboardModel> {
    cx.global::<ClipboardUi>().0.clone()
}

/// Whether choosing an entry pastes it here ([`toolcrab_ui::paste::wants_paste`]).
fn pastes_on_select(cx: &App) -> bool {
    toolcrab_ui::paste::wants_paste(
        clipboard_settings(cx).paste_on_select,
        &toolcrab_platform::capabilities(),
    )
}

/// Tells every history view whether choosing an entry pastes it.
fn apply_paste_on_select(cx: &mut App) {
    let on = pastes_on_select(cx);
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

/// Records no new copy while the config file failed to load and the user has not started
/// fresh: its per-app rules are unknown then.
pub fn apply_recording(cx: &mut App) {
    if let Some(ClipboardUi(model)) = cx.try_global::<ClipboardUi>().cloned() {
        model.read(cx).handle().set_paused(host::config_unread(cx));
    }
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

/// Saves each change of a clipboard app rule (from the UI or a command) to `[clipboard.apps]`.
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

/// `[selection]` with each key that does not fit at its default.
fn selection_settings(cx: &App) -> SelectionSettings {
    host::section::<SelectionSettings>(cx, SELECTION)
}

/// Gives the clipboard the saved `[selection]` switches.
fn apply_select_switches(cx: &mut App) {
    let switches = selection_settings(cx).select_switches();
    model(cx).read(cx).handle().set_select_switches(switches);
}

/// Saves each change of a per-app quick-action rule (from the UI or a command) to
/// `[selection.apps]`.
fn watch_select_apps(clipboard: &ClipboardHandle, cx: &mut App) {
    let (sender, mut changes) = mpsc::unbounded();
    clipboard.on_select_app_change(move |app, rule| {
        let _ = sender.unbounded_send((app.clone(), rule));
    });
    cx.spawn(async move |cx| {
        while let Some((app, rule)) = changes.next().await {
            cx.update(|cx| {
                host::update(cx, |settings| crate::save_select_app(settings, &app, rule));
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
/// ([`crate::service::SecretSettings::signals_attention`]): a count, never their text.
pub fn clipboard_items(likely: usize, signal: bool) -> Vec<Item> {
    if !signal || likely == 0 {
        return Vec::new();
    }
    vec![Item {
        source: ID,
        id: "clipboard.likely_passwords",
        count: Some(likely as u64),
        file: None,
        agent: None,
        tone: Tone::Warning,
        text: tn!("attention.clipboard.likely_passwords", likely as u64),
        target: Target::Tool(ID),
        activity: None,
        action: None,
        dismissible: false,
        version: None,
    }]
}

/// The id of the item [`agent_delete_items`] makes.
pub const AGENT_DELETE_ITEM: &str = "clipboard.agent_delete";

/// The clipboard's item while `count` entries agent `agent` (its settings key) deleted can be
/// brought back; `name`: its display name, `None` for an unnamed agent, which the text leaves out.
pub fn agent_delete_items(count: usize, agent: &str, name: Option<&str>) -> Vec<Item> {
    if count == 0 {
        return Vec::new();
    }
    let count = count as u64;
    let text = match name {
        Some(name) => tn!(
            "attention.clipboard.agent_delete.agent",
            count,
            agent = name
        ),
        None => tn!("attention.clipboard.agent_delete", count),
    };
    vec![Item {
        source: ID,
        id: AGENT_DELETE_ITEM,
        count: Some(count),
        file: None,
        agent: name.map(|_| agent.to_string()),
        tone: Tone::Warning,
        text,
        target: Target::Tool(ID),
        activity: None,
        action: None,
        dismissible: false,
        version: None,
    }]
}

/// The clipboard's item when the saved history did not load whole, naming where the old file is
/// kept; Dismiss lets it go until another file is kept.
pub fn damage_items(damage: Option<&LoadDamage>) -> Vec<Item> {
    let Some(damage) = damage else {
        return Vec::new();
    };
    let file = damage.kept.display().to_string();
    let (id, count, text) = match damage.dropped {
        Some(dropped) => (
            "clipboard.history_damaged",
            Some(dropped as u64),
            tn!(
                "attention.clipboard.history_damaged",
                dropped as u64,
                file = &file
            ),
        ),
        None => (
            "clipboard.history_reset",
            None,
            t!("attention.clipboard.history_reset", file = &file),
        ),
    };
    vec![Item {
        source: ID,
        id,
        count,
        file: Some(file.clone()),
        agent: None,
        tone: Tone::Error,
        text,
        target: Target::Tool(ID),
        activity: None,
        action: None,
        dismissible: true,
        version: Some(file),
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
        let selection = selection_settings(cx);
        self.handle.set_app_rules(config.app_rules());
        self.handle.set_paused(host::config_unread(cx));
        self.handle.set_secret_settings(config.secret_settings());
        self.handle.set_select_switches(selection.select_switches());
        self.handle
            .set_select_app_rules(selection.select_app_rules());
        watch_app_rules(&self.handle, cx);
        watch_select_apps(&self.handle, cx);
        // Created before the first sync so the models also hear about the initial load.
        let model = ClipboardModel::new(self.handle.clone(), cx);
        let pastes = pastes_on_select(cx);
        model.update(cx, |model, cx| {
            model.set_paste_on_select(pastes);
            model.set_privacy(config.privacy, cx);
            model.set_on_privacy_change(Rc::new(save_privacy));
        });
        cx.set_global(ClipboardUi(model));
    }

    fn section(&self) -> Option<SectionSpec> {
        Some(SectionSpec {
            title_key: key!("clipboard.section.title"),
            icon: Lucide::Clipboard,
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
            host::dispatcher(at.presentation),
            at.close.clone(),
            at.presentation,
            at.debug.clone(),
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
            needs: None,
            automatic_only: false,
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
        let model = cx.try_global::<ClipboardUi>().map(|ui| ui.0.read(cx));
        let mut items = clipboard_items(
            model.map_or(0, ClipboardModel::likely_count),
            clipboard_settings(cx).secret_settings().signals_attention(),
        );
        if let Some(Banner::AgentDelete {
            agent,
            name,
            count,
            saving_off,
            ..
        }) = model.and_then(ClipboardModel::agent_bar)
        {
            items.extend(
                agent_delete_items(*count, agent, name.as_deref())
                    .into_iter()
                    .map(|item| Item {
                        text: deletion_text(item.text, *saving_off),
                        ..item
                    }),
            );
        }
        items.extend(damage_items(self.handle.load_damage().as_ref()));
        items
    }

    fn observe_attention(&self, on_change: OnChange, cx: &mut App) -> Option<Subscription> {
        let model = model(cx);
        Some(cx.observe(&model, move |_, cx| on_change(cx)))
    }

    fn needs_accessibility(&self, cx: &App) -> bool {
        let denied =
            toolcrab_platform::selection_needs_accessibility() && self.handle.selection_denied();
        host::is_running(cx, ID) && (pastes_on_select(cx) || denied)
    }

    /// Its own `[clipboard]` settings and the `[selection]` ones, whose quick action Copy it runs.
    fn settings(&self) -> Vec<toolcrab_core::setting::SettingSpec> {
        let mut specs = crate::settings();
        specs.extend(crate::selection_specs());
        specs
    }

    fn settings_page(&self) -> Option<PageSpec> {
        Some(PageSpec {
            id: ID,
            label_key: key!("settings.pages.clipboard"),
            icon: Lucide::Clipboard,
            rank: 30,
            groups: Rc::new(|settings, _| page_groups(settings)),
        })
    }

    fn live(&self, key: &str) -> Option<fn(&mut App)> {
        Some(match key {
            "hotkey" => toolcrab_ui::hotkeys::rebind,
            "paste_on_select" => apply_paste_on_select,
            "passwords" | "password_signal" => apply_secret_settings,
            "privacy" => apply_privacy,
            "quick_action" | "read_only" | "fields" => apply_select_switches,
            _ => return None,
        })
    }
}

/// The `[clipboard]` settings. A row names the capability it needs beyond the page's, so it is not
/// shown where the session lacks it (capture hiding, the app rules that need the app a copy came
/// from, the synthetic paste and its permission, the hotkey).
fn page_groups(settings: &Settings) -> Vec<Group> {
    let section = host::read_section::<ClipboardSettings>(settings, ID).0;
    let current = section.hotkey.clone();
    let hotkey = if section.hotkey.trim().is_empty() {
        t!("settings.clipboard.hotkey_none")
    } else {
        section.hotkey
    };
    let hotkey_field = toolcrab_ui::hotkeys::field(ID, hotkey, current);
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
            .when(toolcrab_platform::REVEALS_FILES, |column| {
                column.child(
                    capped(Button::new("reveal-config"), options.layout())
                        .label(t!("settings.clipboard.reveal_config"))
                        .small()
                        .disabled(path.is_none())
                        .on_first_click(move |_, _, _| {
                            if let Some(path) = &path
                                && let Err(error) = toolcrab_platform::reveal_in_file_manager(path)
                            {
                                log::error!("{error:#}");
                            }
                        }),
                )
            })
            .into_any_element()
    });
    let paste_field = Control::switch("clipboard.paste_on_select", |cx| {
        clipboard_settings(cx).paste_on_select
    });
    let access_field = paste_permission(PermissionNeed::Paste);
    let mode = host::read_section::<ClipboardSettings>(settings, ID)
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
    let capture_field = Control::words("general.hide_from_capture", capture_options, |cx| {
        SharedString::from(mode_of(host::settings(cx), host::loaded_at_start(cx)).as_config())
    });
    let rules_field = Control::custom("app-rules", |_, _, cx| rules_list(cx).into_any_element());
    let privacy_field = Control::switch("clipboard.privacy", |cx| clipboard_settings(cx).privacy);
    vec![
        passwords,
        Group::new()
            .row(
                Row::new(
                    Text::SettingLabel("general.hide_from_capture"),
                    capture_field,
                )
                .description(Text::Key(key!("settings.clipboard.capture_description")))
                .needs(Some(Capability::CaptureHiding)),
            )
            .row(
                Row::new(Text::SettingLabel("clipboard.privacy"), privacy_field)
                    .description(Text::Key(key!("settings.clipboard.privacy_description"))),
            ),
        Group::new().row(
            Row::new(Text::SettingLabel("clipboard.apps"), rules_field)
                .vertical()
                .description(Text::Key(key!("settings.clipboard.apps_description")))
                .needs(Some(Capability::SourceApp)),
        ),
        Group::new()
            .row(
                Row::new(Text::SettingLabel("clipboard.paste_on_select"), paste_field)
                    .description(Text::Key(key!("settings.clipboard.paste_description")))
                    .needs(Some(Capability::SyntheticPaste)),
            )
            .row(
                Row::new(
                    Text::Key(key!("settings.clipboard.permission")),
                    access_field,
                )
                .needs(Some(Capability::SyntheticPaste)),
            )
            .row(
                Row::new(Text::SettingLabel("clipboard.hotkey"), hotkey_field)
                    .description(toolcrab_ui::hotkeys::description(key!(
                        "settings.clipboard.hotkey_description"
                    )))
                    .needs(Some(Capability::GlobalHotkeys)),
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

/// The groups of the Selection page (`settings`: the config they show; `read_aloud`: how Read
/// aloud stands, and `buttons`: whether the buttons at a selection are on, which only the app
/// knows): the quick action and, while one is chosen, the gates it runs behind.
pub fn selection_groups(settings: &Settings, read_aloud: Readiness, buttons: bool) -> Vec<Group> {
    let action = host::read_section::<SelectionSettings>(settings, SELECTION)
        .0
        .quick_action;
    let readiness = action.readiness(settings, read_aloud);
    let (action, readiness) = if readiness == Readiness::Absent {
        (QuickAction::Nothing, Readiness::Ready)
    } else {
        (action, readiness)
    };
    vec![quick_action_group(
        action,
        readiness,
        read_aloud == Readiness::Absent,
        toolcrab_platform::selection_tells_editability(),
        buttons,
    )]
}

/// The quick action: its choice (Read aloud only while it is offered: not `no_read_aloud`), and
/// while one is chosen the kinds of text (text that cannot be edited only where the system tells it
/// apart: `tells_editability`) and the per-app list; then the permission that reading the selection
/// needs, while an action is chosen or the buttons at a selection are on (`buttons`). While the
/// chosen action is not [`Readiness::Ready`], its description says what it waits for instead of
/// what it does.
fn quick_action_group(
    action: QuickAction,
    readiness: Readiness,
    no_read_aloud: bool,
    tells_editability: bool,
    buttons: bool,
) -> Group {
    let row = |label, control, description| {
        Row::new(Text::SettingLabel(label), control)
            .description(description)
            .needs(Some(Capability::SelectionCopy))
    };
    let options = QuickAction::ALL
        .into_iter()
        .filter(|action| !(no_read_aloud && *action == QuickAction::ReadAloud))
        .map(|action| {
            (
                SharedString::from(action.as_config()),
                SharedString::from(t!(action.label_key())),
            )
        })
        .collect();
    let description = Text::Key(match (action, readiness) {
        (QuickAction::Nothing, _) | (_, Readiness::Absent) if no_read_aloud => {
            key!("settings.selection.quick_action_copy_description")
        }
        (QuickAction::Nothing, _) | (_, Readiness::Absent) => {
            key!("settings.selection.quick_action_description")
        }
        (QuickAction::Copy, Readiness::ModuleOff) => key!("settings.selection.clipboard_off"),
        (QuickAction::Copy, Readiness::Ready | Readiness::NotReady) => {
            key!("settings.clipboard.copy_on_select_description")
        }
        (QuickAction::ReadAloud, Readiness::Ready) => {
            key!("settings.selection.read_aloud_description")
        }
        (QuickAction::ReadAloud, Readiness::ModuleOff) => key!("settings.selection.read_aloud_off"),
        (QuickAction::ReadAloud, Readiness::NotReady) => {
            key!("settings.selection.read_aloud_not_ready")
        }
    });
    let main = row(
        "selection.quick_action",
        Control::words("selection.quick_action", options, |cx| {
            SharedString::from(selection_settings(cx).quick_action.as_config())
        }),
        description,
    );
    let permission = (action != QuickAction::Nothing || buttons).then(|| {
        Row::new(
            Text::Key(key!("settings.clipboard.permission")),
            paste_permission(PermissionNeed::Selection),
        )
        .needs(Some(Capability::SelectionCopy))
    });
    if action == QuickAction::Nothing {
        return Group::new().row(main).rows(permission);
    }
    let read_only = tells_editability.then(|| {
        row(
            "selection.read_only",
            Control::switch("selection.read_only", |cx| selection_settings(cx).read_only),
            Text::Key(key!("settings.clipboard.select_read_only_description")),
        )
    });
    let fields = row(
        "selection.fields",
        Control::switch("selection.fields", |cx| selection_settings(cx).fields),
        Text::Key(if tells_editability {
            key!("settings.clipboard.select_fields_told_description")
        } else {
            key!("settings.clipboard.select_fields_description")
        }),
    );
    let apps = row(
        "selection.apps",
        Control::custom("select-apps", |_, _, cx| {
            select_apps_list(cx).into_any_element()
        }),
        Text::Key(key!("settings.clipboard.select_apps_description")),
    )
    .vertical();
    Group::new()
        .row(main)
        .rows(read_only)
        .rows([fields, apps])
        .rows(permission)
}

impl QuickAction {
    /// The locale key of its name.
    pub fn label_key(self) -> &'static str {
        match self {
            QuickAction::Nothing => key!("settings.selection.nothing"),
            QuickAction::Copy => key!("settings.selection.copy"),
            QuickAction::ReadAloud => read_given::TITLE_KEY,
        }
    }

    /// Its icon; Nothing's is never shown.
    pub fn icon(self) -> Lucide {
        match self {
            QuickAction::Nothing => Lucide::X,
            QuickAction::Copy => Lucide::Copy,
            QuickAction::ReadAloud => read_given::ICON,
        }
    }

    /// Whether it can run with `settings`: Copy runs in the clipboard, so only while that module
    /// is on; Read aloud as the app tells (`read_aloud`).
    pub fn readiness(self, settings: &Settings, read_aloud: Readiness) -> Readiness {
        match self {
            QuickAction::Nothing => Readiness::Ready,
            QuickAction::Copy if settings.feature_enabled(ID) => Readiness::Ready,
            QuickAction::Copy => Readiness::ModuleOff,
            QuickAction::ReadAloud => read_aloud,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The quick action's group with Read aloud offered.
    fn quick_action_group(
        action: QuickAction,
        readiness: Readiness,
        tells_editability: bool,
        buttons: bool,
    ) -> Group {
        super::quick_action_group(action, readiness, false, tells_editability, buttons)
    }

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
            (one[0].source, one[0].tone, one[0].target),
            (ID, Tone::Warning, Target::Tool(ID))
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
    fn entries_an_agent_deleted_are_one_item_that_names_a_known_agent() {
        assert!(agent_delete_items(0, "codex", Some("Codex")).is_empty());
        let one = agent_delete_items(1, "codex", Some("Codex"));
        assert_eq!(one.len(), 1);
        assert_eq!(
            (one[0].source, one[0].id, one[0].count, one[0].target),
            (ID, "clipboard.agent_delete", Some(1), Target::Tool(ID))
        );
        assert_eq!(one[0].agent.as_deref(), Some("codex"));
        assert_eq!(
            one[0].text,
            "Codex deleted 1 clipboard entry — you can bring it back"
        );
        assert_eq!(
            agent_delete_items(3, "codex", Some("Codex"))[0].text,
            "Codex deleted 3 clipboard entries — you can bring them back"
        );
        let unnamed = agent_delete_items(3, "unnamed", None);
        assert_eq!(unnamed[0].agent, None);
        assert_eq!(
            unnamed[0].text,
            "An agent deleted 3 clipboard entries — you can bring them back"
        );
    }

    #[test]
    fn a_history_that_did_not_load_whole_names_where_the_old_file_is_kept() {
        use std::path::PathBuf;
        assert!(damage_items(None).is_empty(), "loaded whole");
        let kept = PathBuf::from("/data/clipboard/history.json.broken.1");
        let reset = damage_items(Some(&LoadDamage {
            dropped: None,
            kept: kept.clone(),
        }));
        assert_eq!(reset.len(), 1);
        assert_eq!(
            (reset[0].source, reset[0].id, reset[0].count, reset[0].tone),
            (ID, "clipboard.history_reset", None, Tone::Error)
        );
        assert_eq!(
            reset[0].text,
            "The clipboard history could not be read and was reset; the old file is kept at \
             /data/clipboard/history.json.broken.1. It may still hold text you deleted; \
             “Clear all” deletes it"
        );
        assert!(reset[0].dismissible);
        assert_eq!(reset[0].version.as_deref(), reset[0].file.as_deref());
        for (dropped, text) in [
            (
                1,
                "1 clipboard entry could not be read and was left out; it is",
            ),
            (
                2,
                "2 clipboard entries could not be read and were left out; they are",
            ),
            (
                40,
                "40 clipboard entries could not be read and were left out; they are",
            ),
        ] {
            let items = damage_items(Some(&LoadDamage {
                dropped: Some(dropped),
                kept: kept.clone(),
            }));
            assert_eq!(
                (items[0].id, items[0].count),
                ("clipboard.history_damaged", Some(dropped as u64))
            );
            let told = format!(
                "{text} kept at {}. This file may still hold text you deleted; “Clear all” deletes it",
                kept.display()
            );
            assert_eq!(items[0].text, told);
        }
    }

    #[test]
    fn the_item_names_the_clear_button_as_the_button_reads_in_every_language() {
        for locale in toolcrab_ui::i18n::available() {
            let button = toolcrab_ui::i18n::text_in(locale, "clipboard.section.clear", &[]);
            let args: &[(&str, &dyn std::fmt::Display)] = &[("file", &"/f")];
            let reset =
                toolcrab_ui::i18n::text_in(locale, "attention.clipboard.history_reset", args);
            assert!(reset.contains(&button), "{locale}: {reset}");
            for count in [1, 2, 5] {
                let key = "attention.clipboard.history_damaged";
                let damaged = toolcrab_ui::i18n::plural_in(locale, key, count, args);
                assert!(damaged.contains(&button), "{locale}: {damaged}");
            }
        }
    }

    #[test]
    fn the_clipboard_item_clears_alone_beside_another_source() {
        let mut attention = toolcrab_ui::attention::Attention::default();
        let other = Item {
            source: "homebrew",
            id: "homebrew.updates",
            count: Some(2),
            file: None,
            agent: None,
            tone: Tone::Warning,
            text: String::new(),
            target: Target::Tool("homebrew"),
            activity: None,
            action: None,
            dismissible: false,
            version: None,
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
            "quick_action",
            "read_only",
            "fields",
        ] {
            assert!(ui.live(key).is_some(), "{key}");
        }
        for key in [
            "apps",
            "copy_on_select",
            "",
            "Privacy",
            "detect_passwords",
            "history_size",
        ] {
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

    #[test]
    fn the_quick_action_shows_its_own_rows_only_while_one_is_chosen() {
        let labels = |group: &Group| -> Vec<String> {
            group.rows.iter().map(|row| row.label.text()).collect()
        };
        let selection_rows = |settings: &Settings| -> Vec<Vec<String>> {
            selection_groups(settings, Readiness::Ready, false)
                .iter()
                .map(labels)
                .collect()
        };
        let main = t!("settings.specs.selection.quick_action.label");
        let tells = toolcrab_platform::selection_tells_editability();
        assert_eq!(
            selection_rows(&Settings::default()),
            [std::slice::from_ref(&main)]
        );
        for action in [QuickAction::Copy, QuickAction::ReadAloud] {
            let mut on = Settings::default();
            on.set_key(SELECTION, "quick_action", action.as_config());
            assert_eq!(
                selection_rows(&on),
                [labels(&quick_action_group(
                    action,
                    Readiness::Ready,
                    tells,
                    false
                ))],
                "this system's"
            );
        }
        for tells in [true, false] {
            assert_eq!(
                labels(&quick_action_group(
                    QuickAction::Nothing,
                    Readiness::Ready,
                    tells,
                    false
                )),
                std::slice::from_ref(&main),
                "off"
            );
            let mut expected = vec![main.clone()];
            if tells {
                expected.push(t!("settings.specs.selection.read_only.label"));
            }
            expected.extend([
                t!("settings.specs.selection.fields.label"),
                t!("settings.specs.selection.apps.label"),
            ]);
            expected.push(t!("settings.clipboard.permission"));
            let copy = quick_action_group(QuickAction::Copy, Readiness::Ready, tells, false);
            assert_eq!(labels(&copy), expected, "tells editability: {tells}");
            assert!(
                copy.rows
                    .iter()
                    .all(|row| row.needs == Some(Capability::SelectionCopy)),
                "hidden where selections cannot be read"
            );
            let apps = usize::from(tells) + 2;
            assert!(copy.rows[apps].vertical, "the app list is stacked");
            assert_eq!(kinds(std::slice::from_ref(&copy))[apps], "select-apps");
            for readiness in [Readiness::Ready, Readiness::ModuleOff, Readiness::NotReady] {
                let read = quick_action_group(QuickAction::ReadAloud, readiness, tells, false);
                assert_eq!(labels(&read), expected, "the gates of any quick action");
                assert_eq!(
                    kinds(std::slice::from_ref(&read)),
                    kinds(std::slice::from_ref(&copy)),
                    "{readiness:?}"
                );
            }
        }
    }

    /// The description of the quick action row while `action` is chosen and stands at
    /// `readiness`.
    fn description_of(action: QuickAction, readiness: Readiness) -> String {
        quick_action_group(action, readiness, true, false).rows[0]
            .description
            .as_ref()
            .unwrap()
            .text()
    }

    #[test]
    fn copy_says_to_turn_on_the_clipboard_only_while_its_module_is_off() {
        let note = t!("settings.selection.clipboard_off");
        let copy = t!("settings.clipboard.copy_on_select_description");
        assert_eq!(
            description_of(QuickAction::Copy, Readiness::ModuleOff),
            note
        );
        assert_eq!(description_of(QuickAction::Copy, Readiness::Ready), copy);
        for readiness in [Readiness::Ready, Readiness::ModuleOff, Readiness::NotReady] {
            assert_eq!(
                description_of(QuickAction::Nothing, readiness),
                t!("settings.selection.quick_action_description")
            );
        }
        let mut off = Settings::default();
        off.set_key(SELECTION, "quick_action", "copy");
        off.features.insert(ID.to_string(), false);
        let shown = selection_groups(&off, Readiness::Ready, false)[0].rows[0]
            .description
            .as_ref()
            .unwrap()
            .text();
        assert!(shown.ends_with(&note), "{shown}");
    }

    #[test]
    fn read_aloud_says_what_it_does_or_what_it_waits_for() {
        let mut chosen = Settings::default();
        chosen.set_key(SELECTION, "quick_action", "read_aloud");
        let shown = |readiness| {
            selection_groups(&chosen, readiness, false)[0].rows[0]
                .description
                .as_ref()
                .unwrap()
                .text()
        };
        let cases = [
            (
                Readiness::Ready,
                "Selected text is read aloud at once. Password fields are never read.",
            ),
            (
                Readiness::ModuleOff,
                "Read aloud works while its module is on: turn it on in Modules.",
            ),
            (
                Readiness::NotReady,
                "Read aloud works once its voice model is ready: download it on the Read aloud \
                 page.",
            ),
        ];
        for (readiness, text) in cases {
            assert_eq!(description_of(QuickAction::ReadAloud, readiness), text);
            assert_eq!(shown(readiness), text, "{readiness:?}");
        }
        assert_eq!(
            QuickAction::ReadAloud.readiness(&Settings::default(), Readiness::NotReady),
            Readiness::NotReady,
            "only the app knows"
        );
        let mut clipboard_off = chosen.clone();
        clipboard_off.features.insert(ID.to_string(), false);
        assert_eq!(
            shown(Readiness::Ready),
            selection_groups(&clipboard_off, Readiness::Ready, false)[0].rows[0]
                .description
                .as_ref()
                .unwrap()
                .text(),
            "the clipboard module does not matter"
        );
    }

    #[test]
    fn no_text_of_the_page_speaks_of_copying_while_read_aloud_is_chosen() {
        for readiness in [Readiness::Ready, Readiness::ModuleOff, Readiness::NotReady] {
            for tells in [true, false] {
                for row in &quick_action_group(QuickAction::ReadAloud, readiness, tells, false).rows
                {
                    for text in [Some(&row.label), row.description.as_ref()]
                        .into_iter()
                        .flatten()
                    {
                        let text = text.text().to_lowercase();
                        assert!(!text.contains("copied"), "{readiness:?}: {text}");
                        assert!(!text.contains("to the clipboard"), "{readiness:?}: {text}");
                        assert!(!text.contains("copy works"), "{readiness:?}: {text}");
                    }
                }
            }
        }
    }

    #[test]
    fn without_read_aloud_it_is_neither_offered_nor_described_and_a_stored_choice_acts_as_nothing()
    {
        let values = |group: &Group| -> Vec<String> {
            let Control::Dropdown { options, .. } = &group.rows[0].control else {
                panic!("a dropdown");
            };
            options.iter().map(|(value, _)| value.to_string()).collect()
        };
        let description = |group: &Group| group.rows[0].description.as_ref().map(Text::text);
        let mut stored = Settings::default();
        stored.set_key(SELECTION, "quick_action", "read_aloud");
        for buttons in [false, true] {
            for settings in [Settings::default(), stored.clone()] {
                let groups = selection_groups(&settings, Readiness::Absent, buttons);
                assert_eq!(values(&groups[0]), ["nothing", "copy"], "{buttons}");
                assert_eq!(
                    description(&groups[0]),
                    Some(t!("settings.selection.quick_action_copy_description").to_string())
                );
                assert!(!description(&groups[0]).unwrap().contains("Read aloud"));
                let nothing = selection_groups(&Settings::default(), Readiness::Absent, buttons);
                assert_eq!(groups[0].rows.len(), nothing[0].rows.len(), "no gates");
            }
        }
        for readiness in [Readiness::Ready, Readiness::ModuleOff, Readiness::NotReady] {
            let groups = selection_groups(&Settings::default(), readiness, false);
            assert_eq!(values(&groups[0]), ["nothing", "copy", "read_aloud"]);
        }
    }

    #[test]
    fn the_quick_action_offers_each_with_its_config_word_and_name() {
        let Control::Dropdown {
            setting, options, ..
        } = &quick_action_group(QuickAction::Nothing, Readiness::Ready, true, false).rows[0]
            .control
        else {
            panic!("a dropdown");
        };
        assert_eq!(*setting, "selection.quick_action");
        let values: Vec<&str> = options.iter().map(|(value, _)| value.as_ref()).collect();
        assert_eq!(values, ["nothing", "copy", "read_aloud"]);
        assert_eq!(
            options[1].1.as_ref(),
            t!("settings.selection.copy"),
            "a translated label"
        );
        assert_eq!(options[2].1.as_ref(), "Read aloud");
        assert_eq!(
            (
                QuickAction::ReadAloud.label_key(),
                QuickAction::ReadAloud.icon()
            ),
            (read_given::TITLE_KEY, read_given::ICON),
            "named as Read aloud's action on a selection"
        );
    }

    #[test]
    fn text_that_cannot_be_edited_has_a_row_only_where_the_system_tells_it_apart() {
        let read_only = "selection.read_only".to_string();
        let macos = kinds(&[quick_action_group(
            QuickAction::Copy,
            Readiness::Ready,
            true,
            false,
        )]);
        assert_eq!(
            macos[..3],
            [
                "selection.quick_action".to_string(),
                read_only.clone(),
                "selection.fields".into()
            ]
        );
        assert_eq!(macos[3], "select-apps");
        let x11 = kinds(&[quick_action_group(
            QuickAction::Copy,
            Readiness::Ready,
            false,
            false,
        )]);
        assert!(!x11.contains(&read_only), "never a dead switch");
        assert_eq!(
            x11[..3],
            [
                "selection.quick_action".to_string(),
                "selection.fields".into(),
                "select-apps".into()
            ]
        );
        assert_eq!(x11.len(), macos.len() - 1);
        assert_eq!(
            kinds(&[quick_action_group(
                QuickAction::Nothing,
                Readiness::Ready,
                true,
                false
            )])
            .len(),
            1,
            "off"
        );
        assert_eq!(
            toolcrab_platform::selection_tells_editability(),
            cfg!(any(target_os = "macos", target_os = "windows"))
        );
        let description = |tells| {
            let group = quick_action_group(QuickAction::Copy, Readiness::Ready, tells, false);
            let fields = group.rows.iter().find(
                |row| matches!(row.control, Control::Switch { setting, .. } if setting == "selection.fields"),
            );
            fields
                .and_then(|row| row.description.as_ref())
                .map(Text::text)
        };
        let told = description(true).unwrap();
        assert!(told.starts_with("Text fields and editors"), "{told}");
        let untold = description(false).unwrap();
        assert!(untold.contains("terminals"), "{untold}");
        assert!(untold.contains("Everywhere"), "{untold}");
    }

    #[test]
    fn the_selection_page_is_dropped_where_selections_cannot_be_read() {
        use toolcrab_platform::{Capabilities, Support};
        use toolcrab_ui::settings_page::offered;
        let chosen = |word| {
            let mut on = Settings::default();
            on.set_key(SELECTION, "quick_action", word);
            on
        };
        for settings in [Settings::default(), chosen("copy"), chosen("read_aloud")] {
            let without = Capabilities::ALL.with(Capability::SelectionCopy, Support::Absent);
            for read_aloud in [Readiness::Ready, Readiness::ModuleOff, Readiness::NotReady] {
                let groups = || selection_groups(&settings, read_aloud, false);
                assert!(offered(groups(), &without).is_empty());
                assert!(!offered(groups(), &Capabilities::ALL).is_empty());
            }
        }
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
    fn a_row_whose_capability_is_absent_is_not_shown_and_an_emptied_group_goes() {
        use toolcrab_platform::{Capabilities, Support};
        use toolcrab_ui::settings_page::offered;
        let settings = Settings::default();
        let all = kinds(&offered(page_groups(&settings), &Capabilities::ALL));
        assert_eq!(
            all,
            kinds(&page_groups(&settings)),
            "every row where all is offered"
        );
        let without = |capability| {
            offered(
                page_groups(&settings),
                &Capabilities::ALL.with(capability, Support::Absent),
            )
        };
        let no_capture = kinds(&without(Capability::CaptureHiding));
        assert!(!no_capture.contains(&"general.hide_from_capture".to_string()));
        assert!(
            no_capture.contains(&"clipboard.privacy".to_string()),
            "its group stays"
        );
        let no_source = without(Capability::SourceApp);
        assert_eq!(no_source.len(), 3, "the app rules' own group goes");
        assert!(!kinds(&no_source).contains(&"app-rules".to_string()));
        let no_paste = kinds(&without(Capability::SyntheticPaste));
        assert!(!no_paste.contains(&"clipboard.paste_on_select".to_string()));
        assert!(
            !no_paste.contains(&"accessibility".to_string()),
            "nothing to permit"
        );
        assert!(no_paste.contains(&"hotkey".to_string()));
        let no_selection = kinds(&without(Capability::SelectionCopy));
        assert_eq!(
            no_selection, all,
            "the quick action is on the Selection page"
        );
        let no_hotkeys = kinds(&without(Capability::GlobalHotkeys));
        assert!(!no_hotkeys.contains(&"hotkey".to_string()));
        assert_eq!(no_hotkeys.len(), all.len() - 1, "only the hotkey row");
        let limited = offered(
            page_groups(&settings),
            &Capabilities::ALL.with(Capability::CaptureHiding, Support::Limited("platform.x")),
        );
        assert_eq!(kinds(&limited), all, "a limit keeps the row");
        let none = kinds(&offered(page_groups(&settings), &Capabilities::NONE));
        assert_eq!(
            none,
            [
                "clipboard.passwords",
                "clipboard.password_signal",
                "clipboard.privacy",
                "config-file"
            ],
            "only rows of no narrower capability"
        );
    }
}
