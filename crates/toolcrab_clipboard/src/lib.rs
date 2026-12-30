//! Clipboard history feature: remembers copied text, links, images and files, saved under
//! `<app data>/clipboard/`. It also owns a second section, `[selection]`, whose quick action Copy
//! it runs, and gives [`ui::contract::selection_groups`] to the Selection page the binary declares.
//! [`service`] holds the logic and must not import gpui or gpui-component; [`ui`] holds the popover
//! section.

mod commands;
pub mod service;
#[cfg(test)]
mod test_support;
pub mod ui;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use serde_json::{Value, json};
use toolcrab_core::selection::{Prepared, PressEngine, SelectionHub};
use toolcrab_core::setting::{Kind, SettingSpec};
use toolcrab_core::{Command, CommandSpec, Feature};
use toolcrab_platform::{AppId, Capability, Pasteboard};

use service::select_copy::{self, SelectSwitches};
use service::{
    AppRule, AppRules, ClipboardService, Entry, PasswordMode, SecretSettings, SelectAppRule,
    SelectAppRules, SelectionCopier, Shared,
};

pub use commands::{
    APP_RULE, APPS, CLEAR, COPY, DELETE, GET, LIST, PIN, SELECT_APP, UNPIN, lasting_name,
    named_entry, names_likely_password,
};
pub use service::is_stored_image;

/// Where the app stores the clipboard history.
fn history_dir() -> Result<PathBuf> {
    Ok(toolcrab_platform::app_dirs()?.data.join("clipboard"))
}

/// Where the app stores the PNGs of image entries (what [`is_stored_image`] checks against).
pub fn images_dir() -> Result<PathBuf> {
    Ok(service::images_dir(&history_dir()?))
}

/// The `[clipboard]` section of the config, read at launch.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct ClipboardSettings {
    /// System-wide hotkey that opens the popover, e.g. `"ctrl+opt+cmd+v"`; empty for none.
    /// The default is the OS's ([`toolcrab_platform::OsWords::clipboard_hotkey`]); on macOS it
    /// avoids ⌘⇧V, which many apps use for "Paste and Match Style".
    pub hotkey: String,
    /// After an entry is chosen in the popover, paste it into the active app (needs the
    /// Accessibility permission; without it the entry is only copied).
    pub paste_on_select: bool,
    /// `"skip"`, `"expire"`, `"mark"` or `"off"` ([`PasswordMode`]); an unknown word reads as
    /// `"skip"`. Absent: read from the keys of an earlier dev build (see
    /// [`ClipboardSettings::password_mode`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub passwords: Option<String>,
    /// An earlier dev build's key, read only while `passwords` is absent; never written. A
    /// value that is not a bool reads as absent.
    #[serde(skip_serializing, deserialize_with = "lenient_bool")]
    pub detect_passwords: Option<bool>,
    /// Like `detect_passwords`.
    #[serde(skip_serializing, deserialize_with = "lenient_bool")]
    pub password_auto_delete: Option<bool>,
    /// Island notices and the attention indicator for likely passwords
    /// ([`SecretSettings::signal`]); the entries are highlighted either way.
    pub password_signal: bool,
    /// Privacy mode: every history view hides the entries' content until the pointer is on
    /// one. Default off.
    pub privacy: bool,
    /// `[clipboard.apps]`: app → rule word (`"never"`, `"passwords"`), keyed by [`AppId`] text
    /// (a bare bundle id on macOS, `desktop:…` / `aumid:…` / `exe:…` for the other kinds). A
    /// word this version does not know is kept here and ignored (see
    /// [`ClipboardSettings::app_rules`]).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub apps: BTreeMap<String, String>,
}

/// The config section of what happens by itself when text is selected.
pub const SELECTION: &str = "selection";

/// What happens by itself when text is selected (`[selection] quick_action`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum QuickAction {
    #[default]
    Nothing,
    /// The selection goes to the clipboard, as if copied; runs while the clipboard runs.
    Copy,
    /// Read aloud's action on a selection ([`toolcrab_ui::feature::read_given`]), which the app
    /// runs.
    ReadAloud,
}

impl QuickAction {
    pub const ALL: [QuickAction; 3] = [
        QuickAction::Nothing,
        QuickAction::Copy,
        QuickAction::ReadAloud,
    ];

    pub fn as_config(self) -> &'static str {
        match self {
            QuickAction::Nothing => "nothing",
            QuickAction::Copy => "copy",
            QuickAction::ReadAloud => "read_aloud",
        }
    }
}

/// Whether a quick action can run now, else why not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Readiness {
    Ready,
    /// The module that runs it is off.
    ModuleOff,
    /// Its module is on but not ready to run it (Read aloud without its voice model).
    NotReady,
    /// Its module is not offered on this computer (Read aloud without its
    /// [`Capability::ModelGpu`]): the action is neither listed nor run, and a stored choice of it
    /// acts as [`QuickAction::Nothing`].
    Absent,
}

/// The `[selection]` section of the config: the quick action and the gates it runs behind.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct SelectionSettings {
    /// What happens by itself when text is selected. Default nothing.
    pub quick_action: QuickAction,
    /// With a quick action, text that cannot be edited counts in every app. Default on.
    pub read_only: bool,
    /// With a quick action, text in text fields counts in every app. Default off.
    pub fields: bool,
    /// `[selection.apps]`: app → word (`"everywhere"`, `"off"`), keyed like `[clipboard.apps]`.
    /// Absent: the terminals of this OS as `everywhere` ([`select_copy::presets`]). A word this
    /// version does not know is kept and ignored.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub apps: Option<BTreeMap<String, String>>,
}

impl Default for SelectionSettings {
    fn default() -> Self {
        Self {
            quick_action: QuickAction::Nothing,
            read_only: true,
            fields: false,
            apps: None,
        }
    }
}

impl SelectionSettings {
    /// The copy-on-select switches: on while the quick action is Copy.
    pub fn select_switches(&self) -> SelectSwitches {
        SelectSwitches {
            on: self.quick_action == QuickAction::Copy,
            read_only: self.read_only,
            fields_everywhere: self.fields,
        }
    }

    /// The per-app rules this version knows; the presets of this OS while `apps` is absent.
    pub fn select_app_rules(&self) -> SelectAppRules {
        select_copy::rules_from_config(self.apps.as_ref(), &toolcrab_ui::i18n::words())
    }
}

impl Default for ClipboardSettings {
    fn default() -> Self {
        Self {
            hotkey: toolcrab_ui::i18n::words().clipboard_hotkey.into(),
            paste_on_select: true,
            passwords: None,
            detect_passwords: None,
            password_auto_delete: None,
            password_signal: true,
            privacy: false,
            apps: BTreeMap::new(),
        }
    }
}

fn lenient_bool<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<bool>, D::Error> {
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum Lenient {
        Bool(bool),
        Other(serde::de::IgnoredAny),
    }
    Ok(match serde::Deserialize::deserialize(deserializer)? {
        Lenient::Bool(value) => Some(value),
        Lenient::Other(_) => None,
    })
}

impl ClipboardSettings {
    /// The rules this version knows.
    pub fn app_rules(&self) -> AppRules {
        service::apps::rules_from_config(&self.apps)
    }

    /// `passwords` when present, else the earlier keys: `detect_passwords = false` is
    /// [`PasswordMode::Off`], `password_auto_delete = false` is [`PasswordMode::Mark`], anything
    /// else the default.
    pub fn password_mode(&self) -> PasswordMode {
        match (
            &self.passwords,
            self.detect_passwords,
            self.password_auto_delete,
        ) {
            (Some(word), _, _) => PasswordMode::parse(word).unwrap_or_default(),
            (None, Some(false), _) => PasswordMode::Off,
            (None, _, Some(false)) => PasswordMode::Mark,
            _ => PasswordMode::default(),
        }
    }

    pub fn secret_settings(&self) -> SecretSettings {
        SecretSettings {
            mode: self.password_mode(),
            signal: self.password_signal,
        }
    }

    /// After a config file that failed to load (`loaded` false), privacy mode is on unless
    /// `raw` holds `privacy` set since: a default the user never chose shows no content.
    pub fn private_unless_chosen(mut self, loaded: bool, raw: &toolcrab_core::Settings) -> Self {
        let chosen = raw
            .other
            .get("clipboard")
            .is_some_and(|section| section.get("privacy").is_some());
        if !loaded && !chosen {
            self.privacy = true;
        }
        self
    }

    /// Writes into `raw` the `privacy` that [`Self::private_unless_chosen`] applies after a failed
    /// load when `raw` lacks it, so a file saved from `raw` keeps applying it once it loads.
    pub fn fill_unchosen(raw: &mut toolcrab_core::Settings) {
        raw.set_key_if_missing("clipboard", "privacy", true);
    }
}

/// The `[clipboard]` settings for the settings registry. The earlier dev build's keys
/// (`detect_passwords`, `password_auto_delete`) are only read, so they are not offered.
pub fn settings() -> Vec<SettingSpec> {
    let defaults = ClipboardSettings::default();
    let spec = |key, label, kind, default, description| {
        SettingSpec::new("clipboard", key, label, kind, default, description).page("Clipboard")
    };
    vec![
        toolcrab_ui::hotkeys::when_applied(spec(
            "hotkey",
            "Global hotkey",
            Kind::Text {
                check: Some(check_hotkey),
            },
            json!(defaults.hotkey),
            toolcrab_ui::hotkey_setting_description!(
                "Opens the clipboard from any app, such as \"ctrl+opt+cmd+v\"; empty for none."
            ),
        )),
        spec(
            "paste_on_select",
            "Paste into the active app after choosing an entry",
            Kind::Bool,
            json!(defaults.paste_on_select),
            "Choosing an entry also pastes it (needs Accessibility; without it, it only copies).",
        ),
        spec(
            "passwords",
            "When a password is copied",
            Kind::Enum(PasswordMode::ALL.map(PasswordMode::as_config).to_vec()),
            json!(defaults.password_mode().as_config()),
            "What happens to a copy that looks like a password: skip (not saved), expire (deleted \
             after 5 minutes), mark (saved, masked) or off (no detection).",
        )
        .privacy(),
        spec(
            "password_signal",
            "Show a signal when a password is detected",
            Kind::Bool,
            json!(defaults.password_signal),
            "A notice on the closed island and the attention indicator for likely passwords.",
        )
        .privacy(),
        spec(
            "privacy",
            "Privacy mode",
            Kind::Bool,
            json!(defaults.privacy),
            "Every history view hides the entries' content until you point at one.",
        )
        .privacy(),
        spec(
            "apps",
            "App rules",
            Kind::Table { command: APP_RULE },
            json!({}),
            "Per-app rules for text copies, by bundle id: never (save nothing) or passwords \
             (never save what looks like a password).",
        )
        .privacy(),
    ]
}

fn check_hotkey(text: &str) -> Result<(), String> {
    toolcrab_platform::Hotkey::parse(text).map(|_| ())
}

/// Writes one app's rule (`None`: removes it) to `[clipboard.apps]`, keeping the others.
pub fn save_app_rule(settings: &mut toolcrab_core::Settings, app: &AppId, rule: Option<AppRule>) {
    let key = app.to_string();
    settings.set_table_entry("clipboard", "apps", &key, rule.map(AppRule::as_config));
}

/// The `[selection]` settings for the settings registry, on the Selection page.
pub(crate) fn selection_specs() -> Vec<SettingSpec> {
    let defaults = SelectionSettings::default();
    let spec = |key, label, kind, default, description| {
        SettingSpec::new(SELECTION, key, label, kind, default, description)
            .page("Selection")
            .privacy()
    };
    vec![
        spec(
            "quick_action",
            "Quick action",
            Kind::Enum(QuickAction::ALL.map(QuickAction::as_config).to_vec()),
            json!(defaults.quick_action.as_config()),
            toolcrab_ui::i18n::english(
                "What happens by itself when you select text: nothing; copy (the selection goes \
                 to the clipboard at once, as if you had copied it; needs the Clipboard module \
                 on); or read_aloud (the selection is read aloud at once; needs the Read aloud \
                 module on with its voice model). Password fields are never read. In Chromium \
                 browsers (Chrome, Edge, Brave…) Toolcrab turns on the browser's accessibility \
                 mode while it reads selections; window-arranging tools may move those windows \
                 less smoothly.",
                "What happens by itself when you select text: nothing; copy (the selection goes \
                 to the clipboard at once, as if you had copied it; needs the Clipboard module \
                 on); or read_aloud (the selection is read aloud at once; needs the Read aloud \
                 module on with its voice model). Password fields are never read.",
            ),
        ),
        spec(
            "read_only",
            "Text that cannot be edited",
            Kind::Bool,
            json!(defaults.read_only),
            "With a quick action: text you cannot edit (web pages, documents, chats) counts in \
             every app.",
        ),
        spec(
            "fields",
            "Text in text fields",
            Kind::Bool,
            json!(defaults.fields),
            toolcrab_ui::i18n::english(
                "With a quick action: text in text fields and editors counts in every app.",
                "With a quick action: every selection counts in every app. Off: only in the apps \
                 set to everywhere (at first, the terminals), as this system cannot tell text \
                 fields from other text.",
            ),
        ),
        spec(
            "apps",
            "Quick action per app",
            Kind::Table {
                command: SELECT_APP,
            },
            json!(select_copy::presets(&toolcrab_ui::i18n::words())),
            "Per-app quick action, by bundle id: everywhere (every selection, in text fields too) \
             or off (none). Terminals start as everywhere.",
        ),
    ]
}

/// Writes one app's quick-action rule (`None`: removes it) to `[selection.apps]`, keeping the
/// others. While that table is absent it reads as the presets, so they are written first and a
/// removed preset stays removed.
pub fn save_select_app(
    settings: &mut toolcrab_core::Settings,
    app: &AppId,
    rule: Option<SelectAppRule>,
) {
    let (section, _) = settings.section_by_key::<SelectionSettings>(SELECTION);
    if section.apps.is_none() {
        let presets = select_copy::presets(&toolcrab_ui::i18n::words());
        for (preset, word) in &presets {
            settings.set_table_entry(SELECTION, "apps", preset, Some(word));
        }
    }
    let key = app.to_string();
    let word = rule.map(SelectAppRule::as_config);
    settings.set_table_entry(SELECTION, "apps", &key, word);
}

/// How often the pasteboard is checked for a new copy.
const POLL_INTERVAL: Duration = Duration::from_millis(800);

/// The [`Feature`] that runs a [`ClipboardService`] while enabled. Constructing it starts nothing.
#[derive(Default)]
pub struct ClipboardFeature {
    shared: Arc<Shared>,
    service: Option<ClipboardService>,
    /// Written by the `copy` command while running.
    writer: Option<Box<dyn Pasteboard>>,
    /// Copy on select while running where the session offers it; the handle turns its watch
    /// on and off with the quick action (`[selection] quick_action`).
    select: Rc<RefCell<Option<SelectionCopier>>>,
    /// The app's selections, which copy on select listens to, and the app's press engine;
    /// none: no copy on select.
    selection: Option<(SelectionHub, PressEngine)>,
    /// Tests start the service on a fake pasteboard and a temp dir instead of the system ones.
    #[cfg(test)]
    fake: Option<(test_support::FakePasteboard, PathBuf)>,
}

impl ClipboardFeature {
    /// Posts "Copied" to `notifier` when another app copies something.
    pub fn with_notifier(self, notifier: toolcrab_core::notice::Notifier) -> Self {
        self.shared.set_notifier(notifier);
        self
    }

    /// Copies selections from `hub` while running where the session offers it, pressing an
    /// app's own Copy through `engine`, whose marks the watcher reads. Call it before
    /// [`Self::clipboard_handle`] and [`Self::kept_check`].
    pub fn with_selection(mut self, hub: SelectionHub, engine: PressEngine) -> Self {
        Arc::get_mut(&mut self.shared)
            .expect("with_selection comes before any clipboard_handle")
            .set_marks(engine.marks());
        self.selection = Some((hub, engine));
        self
    }

    /// The press engine copy on select presses an app's own Copy through
    /// ([`Self::with_selection`]).
    pub fn press_engine(&self) -> Option<&PressEngine> {
        self.selection.as_ref().map(|(_, engine)| engine)
    }

    /// Whether what the clipboard holds is kept, for any thread, whether or not the feature
    /// runs.
    pub fn kept_check(&self) -> KeptCheck {
        KeptCheck {
            shared: self.shared.clone(),
        }
    }

    /// A handle for the UI, valid whether or not the feature runs.
    pub fn clipboard_handle(&self) -> ClipboardHandle {
        ClipboardHandle {
            shared: self.shared.clone(),
            select: self.select.clone(),
        }
    }

    /// Starts copy on select on `hub`, writing to `pasteboard`; it watches while the switch is
    /// on. Errs when the hub has no source.
    fn start_selection(
        &self,
        (hub, engine): &(SelectionHub, PressEngine),
        pasteboard: Box<dyn Pasteboard>,
    ) -> Result<()> {
        let mut copier =
            SelectionCopier::start(hub, engine.clone(), pasteboard, self.shared.clone())?;
        copier.set_watching(self.shared.select_switches().on);
        *self.select.borrow_mut() = Some(copier);
        Ok(())
    }
}

/// Whether what the clipboard held at a [`Prepared`] is kept ([`Shared::kept`]): not lost when an
/// app's pressed Copy leaves its copy on the clipboard. Cheap to clone; any thread.
#[derive(Clone)]
pub struct KeptCheck {
    shared: Arc<Shared>,
}

impl KeptCheck {
    pub fn kept(&self, prepared: &Prepared) -> bool {
        self.shared.kept(prepared)
    }
}

/// Typed, cheap-to-clone access to the history for the UI. Copying, pinning, deleting and clearing
/// go through commands. Main thread only.
#[derive(Clone)]
pub struct ClipboardHandle {
    shared: Arc<Shared>,
    select: Rc<RefCell<Option<SelectionCopier>>>,
}

impl ClipboardHandle {
    /// The entries, pinned first then newest first; empty while the feature is stopped.
    pub fn entries(&self) -> Vec<Entry> {
        self.shared.entries()
    }

    /// Whether `wanted` (as `clipboard.copy` takes it) names a likely password now.
    pub fn names_likely_password(&self, wanted: &str) -> bool {
        names_likely_password(&self.entries(), wanted)
    }

    /// Tells the user, on the island, about a paste of a chosen entry that failed with `error`
    /// when they can act on it ([`service::paste_failed_notice`]).
    pub fn paste_failed(&self, error: &anyhow::Error) {
        if let Some(notice) = service::paste_failed_notice(error) {
            self.shared.notice(notice);
        }
    }

    /// The stored PNG of an image entry, while the feature runs.
    pub fn image_path(&self, entry: &Entry) -> Option<PathBuf> {
        entry
            .kind
            .image_file()
            .and_then(|file| self.shared.image_path(file))
    }

    /// The stored HTML of a text or link entry, while the feature runs.
    pub fn rich_html_path(&self, entry: &Entry) -> Option<PathBuf> {
        let name = entry.rich.as_ref()?.html.as_deref()?;
        self.shared.rich_path(name)
    }

    /// Calls `callback` after every history change, from whichever thread made it.
    pub fn on_change(&self, callback: impl Fn() + Send + Sync + 'static) {
        self.shared.set_on_change(Arc::new(callback));
    }

    /// The per-app rules, also while the feature is stopped.
    pub fn app_rules(&self) -> AppRules {
        self.shared.app_rules()
    }

    /// See [`Shared::set_paused`].
    pub fn set_paused(&self, paused: bool) {
        self.shared.set_paused(paused);
    }

    /// Replaces every rule with the ones read from the config (reports no change).
    pub fn set_app_rules(&self, rules: AppRules) {
        self.shared.set_app_rules(rules);
    }

    /// Sets or removes (`None`) one app's rule; it applies to the next copy.
    pub fn set_app_rule(&self, app: &AppId, rule: Option<AppRule>) {
        self.shared.set_app_rule(app, rule);
    }

    /// Calls `callback` after a rule changed (from the UI or a command), so it can be saved.
    pub fn on_app_rule_change(
        &self,
        callback: impl Fn(&AppId, Option<AppRule>) + Send + Sync + 'static,
    ) {
        self.shared.set_on_rule_change(Arc::new(callback));
    }

    /// Applies the copy-on-select switches; `on` starts or stops watching selections at once.
    pub fn set_select_switches(&self, switches: SelectSwitches) {
        self.shared.set_select_switches(switches);
        if let Some(copier) = self.select.borrow_mut().as_mut() {
            copier.set_watching(switches.on);
        }
    }

    /// Whether copy on select failed to read a selection for want of a permission (see
    /// [`Shared::selection_denied()`]).
    pub fn selection_denied(&self) -> bool {
        self.shared.selection_denied()
    }

    /// What the last start could not load of the saved history (see [`Shared::load_damage()`]).
    pub fn load_damage(&self) -> Option<service::LoadDamage> {
        self.shared.load_damage()
    }

    /// How many damaged history files the user's clear would delete too (see
    /// [`Shared::damaged_files`]).
    pub fn damaged_files(&self) -> usize {
        self.shared.damaged_files()
    }

    /// Whether deletes last only until a restart (see [`Shared::saving_off`]).
    pub fn saving_off(&self) -> bool {
        self.shared.saving_off()
    }

    /// The copy-on-select switches applied now.
    pub fn select_switches(&self) -> SelectSwitches {
        self.shared.select_switches()
    }

    /// The per-app copy-on-select rules, also while the feature is stopped.
    pub fn select_app_rules(&self) -> SelectAppRules {
        self.shared.select_rules()
    }

    /// Sets or removes (`None`) one app's copy-on-select rule; it applies to the next
    /// selection.
    pub fn set_select_app_rule(&self, app: &AppId, rule: Option<SelectAppRule>) {
        self.shared.set_select_rule(app, rule);
    }

    /// Replaces every copy-on-select rule with the ones read from the config (reports no
    /// change).
    pub fn set_select_app_rules(&self, rules: SelectAppRules) {
        self.shared.set_select_rules(rules);
    }

    /// Calls `callback` after a copy-on-select rule changed (from the UI or a command), so it
    /// can be saved.
    pub fn on_select_app_change(
        &self,
        callback: impl Fn(&AppId, Option<SelectAppRule>) + Send + Sync + 'static,
    ) {
        self.shared.set_on_select_rule_change(Arc::new(callback));
    }

    /// "Never save from this entry's app": see [`Shared::never_save`].
    pub fn never_save(&self, id: &str) -> Result<Option<AppId>> {
        self.shared.never_save(id)
    }

    /// "Always delete passwords from this entry's app": see [`Shared::delete_passwords_from`].
    pub fn delete_passwords_from(&self, id: &str) -> Result<Option<AppId>> {
        self.shared.delete_passwords_from(id)
    }

    /// Undoes the last [`Self::never_save`]; see [`Shared::undo_never_save`].
    pub fn undo_never_save(&self) -> Result<bool> {
        self.shared.undo_never_save()
    }

    /// Ends the undo window of the last [`Self::never_save`], deleting its files.
    pub fn finish_never_save(&self) {
        self.shared.finish_never_save();
    }

    /// Applies `[clipboard] passwords` and `password_signal`.
    pub fn set_secret_settings(&self, settings: SecretSettings) {
        self.shared.set_secret_settings(settings);
    }

    /// The password settings applied now.
    pub fn secret_settings(&self) -> SecretSettings {
        self.shared.secret_settings()
    }

    /// "Keep" on a likely password: see [`Shared::keep_secret`].
    pub fn keep_secret(&self, id: &str) -> Result<bool> {
        self.shared.keep_secret(id)
    }

    /// The likely password held back now (for [`service::PASSWORD_UNDO_WINDOW`]):
    /// [`Self::keep_held`] stores it, [`Self::undo_never_save`] brings back one held by an
    /// [`AppRule::Passwords`] rule.
    pub fn held_password(&self) -> Option<service::HeldCopy> {
        self.shared.held_password()
    }

    /// "Keep" on a held password: see [`Shared::keep_held`].
    pub fn keep_held(&self) -> Result<bool> {
        self.shared.keep_held()
    }

    /// What an agent's deletes hold now (see [`toolcrab_core::as_agent`]).
    pub fn agent_delete(&self) -> Option<service::AgentDelete> {
        self.shared.agent_delete()
    }

    /// Brings back every entry an agent's deletes hold: see [`Shared::undo_agent_delete`].
    pub fn undo_agent_delete(&self) -> Result<usize> {
        self.shared.undo_agent_delete()
    }

    /// Ends the agent's hold now, deleting its entries' files.
    pub fn end_agent_delete(&self) {
        self.shared.end_agent_delete();
    }
}

impl Feature for ClipboardFeature {
    fn id(&self) -> &'static str {
        "clipboard"
    }

    fn needs(&self) -> Option<toolcrab_platform::Capability> {
        Some(Capability::PasteboardWatch)
    }

    /// Its own tests run it on any OS, with fakes.
    fn offers(&self, capability: Option<toolcrab_platform::Capability>) -> bool {
        cfg!(test) || toolcrab_platform::capabilities().offers(capability)
    }

    fn name(&self) -> &'static str {
        "Clipboard history"
    }

    fn description(&self) -> &'static str {
        "Remembers copied text, links, images and files."
    }

    /// The switch decides whether copies are kept at all.
    fn private_switch(&self) -> bool {
        true
    }

    fn start(&mut self) -> Result<()> {
        #[cfg(test)]
        if let Some((pasteboard, dir)) = &self.fake {
            let interval = Duration::from_millis(5);
            let reader = Box::new(pasteboard.clone());
            let service = ClipboardService::start(
                reader,
                dir.clone(),
                interval,
                self.shared.clone(),
                test_support::excluded,
            );
            self.service = Some(service);
            self.writer = Some(Box::new(pasteboard.clone()));
            if let Some(selection) = &self.selection {
                self.start_selection(selection, Box::new(pasteboard.clone()))?;
            }
            return Ok(());
        }
        let dir = history_dir()?;
        let reader = toolcrab_platform::system_pasteboard()?;
        self.writer = Some(toolcrab_platform::system_pasteboard()?);
        self.service = Some(ClipboardService::start(
            reader,
            dir,
            POLL_INTERVAL,
            self.shared.clone(),
            toolcrab_platform::exclude_from_backup,
        ));
        if let Some(selection) = &self.selection
            && toolcrab_platform::capabilities().offers(Some(Capability::SelectionCopy))
        {
            let started = toolcrab_platform::system_pasteboard()
                .and_then(|pasteboard| self.start_selection(selection, pasteboard));
            if let Err(error) = started {
                log::error!("copy on select is unavailable: {error:#}");
            }
        }
        Ok(())
    }

    fn stop(&mut self) {
        self.select.borrow_mut().take();
        self.service = None;
        self.writer = None;
    }

    fn commands(&self) -> Vec<CommandSpec> {
        commands::specs()
    }

    fn handle(&mut self, command: Command) -> Result<Value> {
        let (Some(service), Some(writer)) = (&self.service, &self.writer) else {
            anyhow::bail!("the clipboard is not running");
        };
        commands::handle(service, writer.as_ref(), &command)
    }
}

/// A test directory that is removed when the returned guard is dropped.
#[cfg(test)]
pub(crate) fn test_dir(name: &str) -> toolcrab_core::testing::TempDir {
    toolcrab_core::testing::TempDir::new(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{FakePasteboard, PATIENCE, content};
    use serde_json::json;
    use std::thread;
    use std::time::Instant;
    use toolcrab_core::{ErrorCode, Registry};
    use toolcrab_platform::{PasteboardContent, PasteboardRead};

    /// A registry with the clipboard on a fake pasteboard, synced with `enabled`.
    fn registry(
        name: &str,
        enabled: bool,
    ) -> (Registry, FakePasteboard, toolcrab_core::testing::TempDir) {
        let (registry, pasteboard, dir, _) = setup(name, enabled);
        (registry, pasteboard, dir)
    }

    /// Like `registry`, plus the UI read handle.
    fn setup(
        name: &str,
        enabled: bool,
    ) -> (
        Registry,
        FakePasteboard,
        toolcrab_core::testing::TempDir,
        ClipboardHandle,
    ) {
        let pasteboard = FakePasteboard::new();
        let dir = test_dir(name);
        let feature = ClipboardFeature {
            fake: Some((pasteboard.clone(), dir.to_path_buf())),
            ..ClipboardFeature::default()
        };
        let handle = feature.clipboard_handle();
        let mut registry = Registry::default();
        registry.register(Box::new(feature));
        assert!(registry.sync(&|_| enabled).is_empty());
        (registry, pasteboard, dir, handle)
    }

    /// Polls `list` until `done` holds for it (`PATIENCE` at most); returns the last list.
    fn wait_list(registry: &mut Registry, done: impl Fn(&[Value]) -> bool) -> Vec<Value> {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let listed = run(registry, commands::LIST, json!({})).unwrap();
            let items = listed.as_array().unwrap().clone();
            if done(&items) || Instant::now() > deadline {
                return items;
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// `(index, id, pinned, preview)` of every listed entry.
    fn summary(items: &[Value]) -> Vec<(u64, String, bool, String)> {
        items
            .iter()
            .map(|item| {
                (
                    item["index"].as_u64().unwrap(),
                    item["id"].as_str().unwrap().to_string(),
                    item["pinned"].as_bool().unwrap(),
                    item["preview"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    }

    fn previews(items: &[Value]) -> Vec<String> {
        items
            .iter()
            .map(|item| item["preview"].as_str().unwrap().to_string())
            .collect()
    }

    fn id_at(registry: &mut Registry, index: usize) -> String {
        let listed = run(registry, commands::LIST, json!({})).unwrap();
        listed[index - 1]["id"].as_str().unwrap().to_string()
    }

    /// Stops and starts the feature again, so the history is reloaded from disk.
    fn restart(registry: &mut Registry, expected: usize) -> Vec<Value> {
        registry.sync(&|_| false);
        registry.sync(&|_| true);
        wait_list(registry, |items| items.len() == expected)
    }

    fn run(
        registry: &mut Registry,
        name: &str,
        args: Value,
    ) -> Result<Value, toolcrab_core::CommandError> {
        registry.dispatch(Command::new(name, args))
    }

    /// Copies each text and waits until the history has that many entries.
    fn copy_all(
        registry: &mut Registry,
        pasteboard: &FakePasteboard,
        copies: &[PasteboardContent],
    ) {
        for (count, copy) in copies.iter().enumerate() {
            pasteboard.copy(content(copy.clone()));
            let deadline = Instant::now() + PATIENCE;
            loop {
                let listed = run(registry, commands::LIST, json!({})).unwrap();
                if listed.as_array().unwrap().len() == count + 1 {
                    break;
                }
                assert!(Instant::now() < deadline, "copy {count} not recorded");
                thread::sleep(Duration::from_millis(5));
            }
        }
    }

    fn text(text: &str) -> PasteboardContent {
        PasteboardContent::Text(text.into())
    }

    #[test]
    fn running_feature_offers_all_commands() {
        let (registry, _, _dir) = registry("feat-specs", true);
        let names: Vec<String> = registry.commands().into_iter().map(|s| s.name).collect();
        assert_eq!(
            names,
            [
                "commands",
                "clipboard.list",
                "clipboard.get",
                "clipboard.copy",
                "clipboard.pin",
                "clipboard.unpin",
                "clipboard.delete",
                "clipboard.clear",
                "clipboard.apps",
                "clipboard.app_rule",
                "clipboard.select_app",
            ]
        );
    }

    #[test]
    fn the_switch_starts_and_stops_watching_selections_while_the_feature_runs() {
        let selection = toolcrab_platform::FakeSelection::default();
        let pasteboard = FakePasteboard::new();
        let dir = test_dir("feat-select-watch");
        let feature = ClipboardFeature {
            fake: Some((pasteboard.clone(), dir.to_path_buf())),
            ..ClipboardFeature::default()
        }
        .with_selection(
            SelectionHub::new({
                let selection = selection.clone();
                move || Ok(Box::new(selection.clone()))
            }),
            PressEngine::default(),
        );
        let handle = feature.clipboard_handle();
        let mut registry = Registry::default();
        registry.register(Box::new(feature));
        let end = toolcrab_platform::SelectionEnd::default();
        let on = SelectSwitches {
            on: true,
            ..SelectSwitches::default()
        };
        assert!(registry.sync(&|_| true).is_empty());
        assert!(!selection.end(end), "off by default: nothing is watched");
        handle.set_select_switches(on);
        assert!(selection.end(end), "on: watching at once");
        handle.set_select_switches(SelectSwitches::default());
        assert!(!selection.end(end), "off: stopped at once");
        handle.set_select_switches(on);
        registry.sync(&|_| false);
        assert!(!selection.end(end), "the feature stopped");
        assert!(registry.sync(&|_| true).is_empty());
        assert!(selection.end(end), "started with the switch on");
    }

    #[test]
    fn feature_metadata_for_settings() {
        let (registry, _, _dir) = registry("feat-meta", false);
        let info = &registry.features()[0];
        assert_eq!(
            (info.id, info.name, info.running),
            ("clipboard", "Clipboard history", false)
        );
        assert!(!info.description.is_empty());
    }

    /// Like `setup`, with the notices the feature posts collected.
    fn with_notices(
        name: &str,
    ) -> (
        Registry,
        FakePasteboard,
        toolcrab_core::testing::TempDir,
        Arc<std::sync::Mutex<Vec<toolcrab_core::notice::Notice>>>,
    ) {
        use toolcrab_core::notice::{Glance, Notifier};
        let pasteboard = FakePasteboard::new();
        let dir = test_dir(name);
        let notifier = Notifier::default();
        let got: Arc<std::sync::Mutex<Vec<_>>> = Arc::default();
        let sink = got.clone();
        notifier.connect(Box::new(move |glance| {
            if let Glance::Notice(notice) = glance {
                sink.lock().unwrap().push(notice);
            }
        }));
        let feature = ClipboardFeature {
            fake: Some((pasteboard.clone(), dir.to_path_buf())),
            ..ClipboardFeature::default()
        }
        .with_notifier(notifier);
        let mut registry = Registry::default();
        registry.register(Box::new(feature));
        assert!(registry.sync(&|_| true).is_empty());
        (registry, pasteboard, dir, got)
    }

    /// The detail texts of the notices so far, after waiting (`PATIENCE` at most) for `count`
    /// of them.
    fn notice_details(
        got: &std::sync::Mutex<Vec<toolcrab_core::notice::Notice>>,
        count: usize,
    ) -> Vec<String> {
        use toolcrab_core::notice::Detail;
        let deadline = Instant::now() + PATIENCE;
        while got.lock().unwrap().len() < count && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        got.lock()
            .unwrap()
            .iter()
            .map(|notice| {
                assert_eq!(notice.kind, service::COPIED_NOTICE);
                assert_eq!(service::english(&notice.text), "Copied");
                match &notice.detail {
                    Some(Detail::Text(text)) => service::english(text),
                    other => panic!("{other:?}"),
                }
            })
            .collect()
    }

    #[test]
    fn another_apps_copy_posts_copied_with_the_kind_only() {
        let (mut registry, pasteboard, _dir, got) = with_notices("feat-notice-other");
        pasteboard.copy_text("a secret plan, never shown");
        assert_eq!(notice_details(&got, 1), ["Text"]);
        pasteboard.copy_text("https://example.com/page");
        assert_eq!(notice_details(&got, 2), ["Text", "Link"]);
        pasteboard.copy_text("a secret plan, never shown");
        assert_eq!(
            notice_details(&got, 3),
            ["Text", "Link", "Text"],
            "the second entry copied again: a new copy"
        );
        let paths = vec![PathBuf::from("/tmp/a.txt"), PathBuf::from("/tmp/b.txt")];
        pasteboard.copy(content(PasteboardContent::Files(paths)));
        assert_eq!(notice_details(&got, 4)[3], "2 files");
        wait_list(&mut registry, |items| items.len() == 3);
    }

    #[test]
    fn the_newest_entry_copied_again_posts_nothing_and_moves_nothing() {
        let (mut registry, pasteboard, _dir, got) = with_notices("feat-notice-repeat");
        pasteboard.copy_text("older");
        notice_details(&got, 1);
        pasteboard.copy_text("newer");
        notice_details(&got, 2);
        for again in ["newer", " newer\n"] {
            pasteboard.copy_text(again);
            assert!(pasteboard.wait_poll(), "{again:?} dealt with");
        }
        rich_copy(&pasteboard, "newer", Some(b"{\\rtf1 newer}"), None);
        assert!(pasteboard.wait_poll(), "formatted copy dealt with");
        assert_eq!(
            got.lock().unwrap().len(),
            2,
            "no notice for the same content"
        );
        assert_eq!(
            previews(&wait_list(&mut registry, |items| items.len() == 2)),
            ["newer", "older"]
        );
        pasteboard.copy_text("older");
        assert_eq!(
            notice_details(&got, 3),
            ["Text", "Text", "Text"],
            "an older one moves up"
        );
        assert_eq!(
            previews(&wait_list(&mut registry, |items| items[0]["preview"] == "older")),
            ["older", "newer"]
        );
    }

    #[test]
    fn concealed_and_empty_copies_post_nothing() {
        let (mut registry, pasteboard, _dir, got) = with_notices("feat-notice-hidden");
        for read in [
            PasteboardRead::Concealed,
            PasteboardRead::Empty,
            content(text("   ")),
        ] {
            let name = format!("{read:?}");
            pasteboard.copy(read);
            assert!(pasteboard.wait_poll(), "{name} dealt with");
            assert!(got.lock().unwrap().is_empty(), "{name}");
        }
        pasteboard.copy_text("after");
        assert_eq!(notice_details(&got, 1), ["Text"]);
        assert!(pasteboard.wait_poll(), "the watcher polled again");
        assert_eq!(got.lock().unwrap().len(), 1);
        assert_eq!(
            previews(&wait_list(&mut registry, |items| !items.is_empty())),
            ["after"]
        );
    }

    #[test]
    fn toolcrabs_own_copy_is_recorded_without_a_notice() {
        let (mut registry, pasteboard, _dir, got) = with_notices("feat-notice-own");
        pasteboard.copy_text("older");
        notice_details(&got, 1);
        pasteboard.copy_text("newer");
        notice_details(&got, 2);
        wait_list(&mut registry, |items| items.len() == 2);
        run(&mut registry, commands::COPY, json!({ "entry": "2" })).unwrap();
        let items = wait_list(&mut registry, |items| items[0]["preview"] == "older");
        assert_eq!(
            previews(&items),
            ["older", "newer"],
            "recorded: moved to the top"
        );
        assert!(pasteboard.wait_poll(), "the watcher polled again");
        assert_eq!(got.lock().unwrap().len(), 2, "no notice for our own write");
        pasteboard.copy_text("newer");
        assert_eq!(
            notice_details(&got, 3).len(),
            3,
            "the next copy of another app posts again"
        );
    }

    fn rich_copy(pasteboard: &FakePasteboard, body: &str, rtf: Option<&[u8]>, html: Option<&[u8]>) {
        pasteboard.copy(PasteboardRead::Content {
            content: text(body),
            source_app: None,
            rich: toolcrab_platform::RichText {
                rtf: rtf.map(<[u8]>::to_vec),
                html: html.map(<[u8]>::to_vec),
            },
        });
    }

    fn rich_files(dir: &std::path::Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir.join("rich"))
            .map(|dir| {
                dir.map(|e| e.unwrap().file_name().into_string().unwrap())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    fn extensions(names: &[String]) -> Vec<&str> {
        names
            .iter()
            .map(|name| name.rsplit('.').next().unwrap())
            .collect()
    }

    fn written_rich(pasteboard: &FakePasteboard) -> toolcrab_platform::RichText {
        match pasteboard.current() {
            PasteboardRead::Content { rich, .. } => rich,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn each_kept_flavour_gets_its_own_file() {
        let (mut registry, pasteboard, dir) = registry("feat-rich-flavours", true);
        rich_copy(&pasteboard, "both", Some(b"{\\rtf1 b}"), Some(b"<b>b</b>"));
        wait_list(&mut registry, |items| items.len() == 1);
        assert_eq!(extensions(&rich_files(&dir)), ["html", "rtf"]);
        rich_copy(&pasteboard, "only rtf", Some(b"{\\rtf1 r}"), None);
        wait_list(&mut registry, |items| items.len() == 2);
        rich_copy(&pasteboard, "only html", None, Some(b"<i>h</i>"));
        wait_list(&mut registry, |items| items.len() == 3);
        rich_copy(&pasteboard, "none", None, None);
        wait_list(&mut registry, |items| items.len() == 4);
        assert_eq!(rich_files(&dir).len(), 4, "2 + 1 + 1 + 0");
        let items = run(&mut registry, commands::LIST, json!({})).unwrap();
        assert_eq!(
            items[0]["preview"], "none",
            "lists show the plain text only"
        );
        assert!(!items.to_string().contains("\"rich\""), "{items}");
    }

    #[test]
    fn copy_writes_the_formatting_back_and_plain_writes_only_the_text() {
        let (mut registry, pasteboard, _dir, got) = with_notices("feat-rich-copy");
        rich_copy(
            &pasteboard,
            "styled",
            Some(b"{\\rtf1 s}"),
            Some(b"<b>s</b>"),
        );
        notice_details(&got, 1);
        pasteboard.copy_text("other");
        notice_details(&got, 2);
        wait_list(&mut registry, |items| items.len() == 2);

        run(
            &mut registry,
            commands::COPY,
            json!({ "entry": "2", "plain": true }),
        )
        .unwrap();
        assert_eq!(
            pasteboard.current(),
            content(text("styled")),
            "plain text only"
        );
        wait_list(&mut registry, |items| items[0]["preview"] == "styled");
        assert!(pasteboard.wait_poll(), "the watcher polled again");
        assert_eq!(
            got.lock().unwrap().len(),
            2,
            "no Copied for our own plain write"
        );
        assert_eq!(
            wait_list(&mut registry, |_| true).len(),
            2,
            "no duplicate entry"
        );

        run(&mut registry, commands::COPY, json!({ "entry": "1" })).unwrap();
        let rich = written_rich(&pasteboard);
        assert_eq!(
            rich.rtf.as_deref(),
            Some(b"{\\rtf1 s}".as_slice()),
            "the entry kept it"
        );
        assert_eq!(rich.html.as_deref(), Some(b"<b>s</b>".as_slice()));
        run(
            &mut registry,
            commands::COPY,
            json!({ "entry": "1", "plain": false }),
        )
        .unwrap();
        assert!(!written_rich(&pasteboard).is_empty());
        run(
            &mut registry,
            commands::COPY,
            json!({ "entry": "2", "plain": true }),
        )
        .unwrap();
        assert!(
            written_rich(&pasteboard).is_empty(),
            "plain on a plain entry: the same"
        );
    }

    #[test]
    fn a_copy_whose_formatting_failed_stays_own_and_keeps_the_entrys_formatting() {
        let (mut registry, pasteboard, dir, got) = with_notices("feat-rich-copy-failed");
        rich_copy(
            &pasteboard,
            "styled",
            Some(b"{\\rtf1 s}"),
            Some(b"<b>s</b>"),
        );
        notice_details(&got, 1);
        pasteboard.copy_text("other");
        notice_details(&got, 2);
        wait_list(&mut registry, |items| items.len() == 2);

        pasteboard.fail_next_write(true);
        assert!(run(&mut registry, commands::COPY, json!({ "entry": "2" })).is_err());
        assert_eq!(pasteboard.current(), content(text("styled")), "plain only");
        let items = wait_list(&mut registry, |items| items[0]["preview"] == "styled");
        assert_eq!(previews(&items), ["styled", "other"]);
        assert!(pasteboard.wait_poll(), "the watcher polled again");
        assert_eq!(got.lock().unwrap().len(), 2, "no Copied for our own write");
        assert_eq!(extensions(&rich_files(&dir)), ["html", "rtf"]);
        run(&mut registry, commands::COPY, json!({ "entry": "1" })).unwrap();
        assert_eq!(
            written_rich(&pasteboard).rtf.as_deref(),
            Some(b"{\\rtf1 s}".as_slice()),
            "the entry kept its formatting"
        );
    }

    #[test]
    fn a_copy_that_failed_before_writing_changes_nothing() {
        let (mut registry, pasteboard, _dir, got) = with_notices("feat-copy-failed-early");
        pasteboard.copy_text("older");
        notice_details(&got, 1);
        pasteboard.copy_text("newer");
        notice_details(&got, 2);
        wait_list(&mut registry, |items| items.len() == 2);
        pasteboard.fail_next_write(false);
        assert!(run(&mut registry, commands::COPY, json!({ "entry": "2" })).is_err());
        pasteboard.copy_text("third");
        assert_eq!(
            notice_details(&got, 3),
            ["Text", "Text", "Text"],
            "the next copy is another app's"
        );
        assert_eq!(
            previews(&wait_list(&mut registry, |items| items.len() == 3)),
            ["third", "newer", "older"]
        );
    }

    #[test]
    fn copied_again_with_other_formatting_replaces_it_and_delete_removes_the_files() {
        let (mut registry, pasteboard, dir) = registry("feat-rich-dedupe", true);
        rich_copy(
            &pasteboard,
            "same",
            Some(b"{\\rtf1 one}"),
            Some(b"<b>one</b>"),
        );
        wait_list(&mut registry, |items| items.len() == 1);
        assert_eq!(rich_files(&dir).len(), 2);
        rich_copy(&pasteboard, "same", None, Some(b"<i>two</i>"));
        let deadline = Instant::now() + PATIENCE;
        while rich_files(&dir).len() != 1 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            extensions(&rich_files(&dir)),
            ["html"],
            "the newest copy's only"
        );
        assert_eq!(wait_list(&mut registry, |_| true).len(), 1);
        run(&mut registry, commands::COPY, json!({ "entry": "1" })).unwrap();
        let rich = written_rich(&pasteboard);
        assert_eq!(
            (rich.rtf, rich.html.as_deref()),
            (None, Some(b"<i>two</i>".as_slice()))
        );
        run(&mut registry, commands::DELETE, json!({ "entry": "1" })).unwrap();
        assert!(rich_files(&dir).is_empty());
        rich_copy(&pasteboard, "again", Some(b"{\\rtf1 x}"), None);
        // Wait for this copy itself: the own write of the `copy` above may still be recorded
        // first (it is a copy on the pasteboard too), and its entry is not this one.
        wait_list(&mut registry, |items| {
            items.iter().any(|item| item["preview"] == "again")
        });
        run(&mut registry, commands::CLEAR, json!({ "all": true })).unwrap();
        assert!(rich_files(&dir).is_empty(), "clear removes them too");
    }

    #[test]
    fn copy_older_text_moves_it_to_top_keeping_id_and_source_app() {
        let (mut registry, pasteboard, _dir) = registry("feat-copy-text", true);
        pasteboard.copy(PasteboardRead::Content {
            content: text("oldest"),
            source_app: Some("com.apple.Notes".into()),
            rich: Default::default(),
        });
        wait_list(&mut registry, |items| items.len() == 1);
        copy_all_more(
            &mut registry,
            &pasteboard,
            &[text("middle"), text("newest")],
            1,
        );
        let oldest_id = id_at(&mut registry, 3);

        let result = run(&mut registry, commands::COPY, json!({ "entry": "3" })).unwrap();
        assert_eq!(result, json!({ "id": oldest_id, "type": "text" }));
        assert_eq!(pasteboard.current(), content(text("oldest")));

        let items = wait_list(&mut registry, |items| items[0]["preview"] == "oldest");
        assert_eq!(previews(&items), ["oldest", "newest", "middle"]);
        assert_eq!(items[0]["id"], oldest_id.as_str());
        assert_eq!(
            items[0]["source_app"], "com.apple.Notes",
            "the write carried no source app"
        );
    }

    #[test]
    fn copy_pinned_entry_keeps_pin_and_top_place() {
        let (mut registry, pasteboard, _dir) = registry("feat-copy-pinned", true);
        copy_all(
            &mut registry,
            &pasteboard,
            &[text("a"), text("b"), text("c")],
        );
        run(&mut registry, commands::PIN, json!({ "entry": "3" })).unwrap();
        let pinned_id = id_at(&mut registry, 1);
        run(&mut registry, commands::COPY, json!({ "entry": pinned_id })).unwrap();
        assert!(pasteboard.wait_poll(), "the own write dealt with");
        let items = wait_list(&mut registry, |_| true);
        assert_eq!(
            summary(&items)
                .into_iter()
                .map(|(i, _, p, t)| (i, p, t))
                .collect::<Vec<_>>(),
            [
                (1, true, "a".into()),
                (2, false, "c".into()),
                (3, false, "b".into())
            ]
        );
        assert_eq!(items[0]["id"], pinned_id.as_str());
    }

    #[test]
    fn copy_image_writes_its_png_and_files_write_paths() {
        let (mut registry, pasteboard, _dir) = registry("feat-copy-image", true);
        let png = service_png();
        let paths = vec![
            std::path::PathBuf::from("/tmp/a.txt"),
            std::path::PathBuf::from("/tmp/b c.txt"),
        ];
        copy_all(
            &mut registry,
            &pasteboard,
            &[
                PasteboardContent::Image(png.clone()),
                PasteboardContent::Files(paths.clone()),
                text("top"),
            ],
        );
        let image_id = id_at(&mut registry, 3);
        assert_eq!(
            run(&mut registry, commands::COPY, json!({ "entry": "3" })).unwrap(),
            json!({ "id": image_id, "type": "image" })
        );
        assert_eq!(pasteboard.current(), content(PasteboardContent::Image(png)));
        let items = wait_list(&mut registry, |items| items[0]["type"] == "image");
        assert_eq!(items[0]["id"], image_id.as_str(), "same image keeps its id");
        assert_eq!(items.len(), 3);

        run(&mut registry, commands::COPY, json!({ "entry": "3" })).unwrap();
        assert_eq!(
            pasteboard.current(),
            content(PasteboardContent::Files(paths))
        );
    }

    #[test]
    fn copy_image_whose_file_is_gone_fails() {
        let (mut registry, pasteboard, dir) = registry("feat-copy-gone", true);
        copy_all(
            &mut registry,
            &pasteboard,
            &[PasteboardContent::Image(service_png())],
        );
        let id = id_at(&mut registry, 1);
        std::fs::remove_file(dir.join("images").join(format!("{id}.png"))).unwrap();
        let error = run(&mut registry, commands::COPY, json!({ "entry": "1" })).unwrap_err();
        assert_eq!(
            error.code,
            ErrorCode::Internal,
            "its own file is gone: not the caller's fault"
        );
        assert!(
            error.message.starts_with("cannot read"),
            "{}",
            error.message
        );
    }

    #[test]
    fn entry_commands_reject_bad_values() {
        let (mut registry, pasteboard, _dir) = registry("feat-bad-entry", true);
        copy_all(&mut registry, &pasteboard, &[text("only")]);
        for name in [
            commands::COPY,
            commands::PIN,
            commands::UNPIN,
            commands::DELETE,
        ] {
            for (args, code, message) in [
                (
                    json!({}),
                    ErrorCode::InvalidArgs,
                    "missing required parameter `entry`".to_string(),
                ),
                (
                    json!({ "entry": 1 }),
                    ErrorCode::InvalidArgs,
                    "`entry` must be a string".to_string(),
                ),
                (
                    json!({ "entry": "0" }),
                    ErrorCode::Failed,
                    "entry indexes start at 1".to_string(),
                ),
                (
                    json!({ "entry": "2" }),
                    ErrorCode::Failed,
                    "no entry 2: the history has 1 entries".to_string(),
                ),
                (
                    json!({ "entry": "nope" }),
                    ErrorCode::Failed,
                    "no entry with id `nope`".to_string(),
                ),
            ] {
                let error = run(&mut registry, name, args.clone()).unwrap_err();
                assert_eq!(
                    (error.code, error.message),
                    (code, message),
                    "{name} {args}"
                );
            }
        }
        assert_eq!(
            previews(&wait_list(&mut registry, |_| true)),
            ["only"],
            "nothing changed"
        );
    }

    #[test]
    fn pin_moves_entry_first_and_shifts_indexes() {
        let (mut registry, pasteboard, _dir) = registry("feat-pin", true);
        copy_all(
            &mut registry,
            &pasteboard,
            &[text("a"), text("b"), text("c"), text("d")],
        );
        let id_b = id_at(&mut registry, 3);
        assert_eq!(
            run(&mut registry, commands::PIN, json!({ "entry": "3" })).unwrap(),
            json!({ "id": id_b, "pinned": true })
        );
        let items = wait_list(&mut registry, |_| true);
        assert_eq!(previews(&items), ["b", "d", "c", "a"]);
        assert_eq!(
            run(&mut registry, commands::GET, json!({ "entry": "1" })).unwrap(),
            json!({ "type": "text", "text": "b" })
        );
        let id_a = id_at(&mut registry, 4);
        run(&mut registry, commands::PIN, json!({ "entry": id_a })).unwrap();
        assert_eq!(
            previews(&wait_list(&mut registry, |_| true)),
            ["b", "a", "d", "c"]
        );
        run(&mut registry, commands::PIN, json!({ "entry": "1" })).unwrap();
        assert_eq!(
            previews(&wait_list(&mut registry, |_| true)),
            ["b", "a", "d", "c"]
        );
        assert_eq!(
            run(&mut registry, commands::UNPIN, json!({ "entry": "1" })).unwrap(),
            json!({ "id": id_b, "pinned": false })
        );
        let items = wait_list(&mut registry, |_| true);
        assert_eq!(
            summary(&items)
                .into_iter()
                .map(|(i, _, p, t)| (i, p, t))
                .collect::<Vec<_>>(),
            [
                (1, true, "a".into()),
                (2, false, "d".into()),
                (3, false, "c".into()),
                (4, false, "b".into())
            ]
        );
    }

    #[test]
    fn filtered_list_indexes_follow_pinned_first_order() {
        let (mut registry, pasteboard, _dir) = registry("feat-filter-pin", true);
        copy_all(
            &mut registry,
            &pasteboard,
            &[
                text("t1"),
                PasteboardContent::Image(service_png()),
                text("t2"),
            ],
        );
        run(&mut registry, commands::PIN, json!({ "entry": "3" })).unwrap();
        let texts = run(&mut registry, commands::LIST, json!({ "type": "text" })).unwrap();
        let found: Vec<(u64, String)> = texts
            .as_array()
            .unwrap()
            .iter()
            .map(|i| {
                (
                    i["index"].as_u64().unwrap(),
                    i["preview"].as_str().unwrap().to_string(),
                )
            })
            .collect();
        assert_eq!(found, [(1, "t1".into()), (2, "t2".into())]);
    }

    #[test]
    fn delete_by_index_and_id_removes_image_file() {
        let (mut registry, pasteboard, dir) = registry("feat-delete", true);
        copy_all(
            &mut registry,
            &pasteboard,
            &[
                PasteboardContent::Image(service_png()),
                text("b"),
                text("c"),
            ],
        );
        let image_id = id_at(&mut registry, 3);
        let png = dir.join("images").join(format!("{image_id}.png"));
        assert!(png.exists());

        assert_eq!(
            run(
                &mut registry,
                commands::DELETE,
                json!({ "entry": image_id })
            )
            .unwrap(),
            json!({ "id": image_id, "deleted": true })
        );
        assert!(!png.exists());
        run(&mut registry, commands::DELETE, json!({ "entry": "1" })).unwrap();
        assert_eq!(previews(&wait_list(&mut registry, |_| true)), ["b"]);
        run(&mut registry, commands::DELETE, json!({ "entry": "1" })).unwrap();
        assert_eq!(wait_list(&mut registry, |_| true), Vec::<Value>::new());
    }

    #[test]
    fn clear_keeps_pinned_and_clear_all_removes_everything_with_images() {
        let (mut registry, pasteboard, dir) = registry("feat-clear", true);
        copy_all(
            &mut registry,
            &pasteboard,
            &[
                PasteboardContent::Image(service_png()),
                text("b"),
                PasteboardContent::Image(service_png2()),
                text("d"),
            ],
        );
        run(&mut registry, commands::PIN, json!({ "entry": "4" })).unwrap();
        assert_eq!(
            run(&mut registry, commands::CLEAR, json!({})).unwrap(),
            json!({ "removed": 3 })
        );
        let items = wait_list(&mut registry, |_| true);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["type"], "image");
        assert_eq!(
            std::fs::read_dir(dir.join("images")).unwrap().count(),
            1,
            "unpinned image deleted"
        );

        assert_eq!(
            run(&mut registry, commands::CLEAR, json!({ "all": false })).unwrap(),
            json!({ "removed": 0 })
        );
        assert_eq!(
            run(&mut registry, commands::CLEAR, json!({ "all": true })).unwrap(),
            json!({ "removed": 1 })
        );
        assert_eq!(wait_list(&mut registry, |_| true), Vec::<Value>::new());
        assert_eq!(std::fs::read_dir(dir.join("images")).unwrap().count(), 0);
        assert_eq!(
            run(&mut registry, commands::CLEAR, json!({ "all": true })).unwrap(),
            json!({ "removed": 0 })
        );
        let error = run(&mut registry, commands::CLEAR, json!({ "all": "yes" })).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidArgs);
    }

    #[test]
    fn an_agent_delete_or_clear_answers_as_a_user_one_and_hides_what_it_holds() {
        let calls = [
            (commands::DELETE, json!({ "entry": "2" })),
            (commands::DELETE, json!({ "entry": "nope" })),
            (commands::CLEAR, json!({})),
            (commands::CLEAR, json!({ "all": true })),
            (commands::CLEAR, json!({ "all": "yes" })),
        ];
        for (at, (name, args)) in calls.into_iter().enumerate() {
            let (mut registry, pasteboard, _dir, handle) =
                setup(&format!("feat-agent-held-{at}"), true);
            copy_all(
                &mut registry,
                &pasteboard,
                &[text("a"), text("b"), text("c")],
            );
            run(&mut registry, commands::PIN, json!({ "entry": "3" })).unwrap();
            let before = wait_list(&mut registry, |_| true);

            let agent =
                toolcrab_core::as_agent("claude", || run(&mut registry, name, args.clone()));
            let held = handle.agent_delete().map_or(0, |held| held.count);
            assert_eq!(
                wait_list(&mut registry, |_| true).len(),
                before.len() - held
            );
            assert_eq!(handle.undo_agent_delete().unwrap(), held);
            assert_eq!(wait_list(&mut registry, |_| true), before, "{name} {args}");

            let user = run(&mut registry, name, args.clone());
            assert_eq!(format!("{agent:?}"), format!("{user:?}"), "{name} {args}");
            assert_eq!(handle.agent_delete(), None);
            if agent.is_ok() && name == commands::DELETE {
                assert_eq!(held, 1);
            }
        }
    }

    #[test]
    fn every_change_survives_a_restart() {
        let (mut registry, pasteboard, _dir) = registry("feat-persist", true);
        copy_all(
            &mut registry,
            &pasteboard,
            &[text("a"), text("b"), text("c"), text("d"), text("e")],
        );
        run(&mut registry, commands::PIN, json!({ "entry": "4" })).unwrap();
        run(&mut registry, commands::DELETE, json!({ "entry": "3" })).unwrap();
        let before = summary(&wait_list(&mut registry, |_| true));
        assert_eq!(
            before
                .iter()
                .map(|(_, _, p, t)| (*p, t.as_str()))
                .collect::<Vec<_>>(),
            [(true, "b"), (false, "e"), (false, "c"), (false, "a")]
        );
        assert_eq!(summary(&restart(&mut registry, 4)), before);

        run(&mut registry, commands::UNPIN, json!({ "entry": "1" })).unwrap();
        let unpinned = summary(&wait_list(&mut registry, |_| true));
        assert_eq!(summary(&restart(&mut registry, 4)), unpinned);

        run(&mut registry, commands::CLEAR, json!({})).unwrap();
        assert_eq!(restart(&mut registry, 0), Vec::<Value>::new());
    }

    #[test]
    fn a_change_listener_runs_after_the_copy_is_in_the_history() {
        let (mut registry, pasteboard, _dir, handle) = setup("feat-notify-order", false);
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let (reader, record) = (handle.shared.clone(), seen.clone());
        handle.on_change(move || {
            let count = reader.entries().len();
            if let Ok(mut seen) = record.lock() {
                seen.push(count);
            }
        });
        assert!(registry.sync(&|_| true).is_empty());
        copy_all(&mut registry, &pasteboard, &[text("a")]);
        let seen_now = || seen.lock().map(|seen| seen.clone()).unwrap_or_default();
        let deadline = Instant::now() + PATIENCE;
        while seen_now().last() != Some(&1) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(
            seen_now(),
            [0, 1],
            "the load (empty), then the copy (listed)"
        );
    }

    #[test]
    fn handle_reports_changes_and_is_empty_while_stopped() {
        let (mut registry, pasteboard, _dir, handle) = setup("feat-handle", false);
        let changes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = changes.clone();
        handle.on_change(move || {
            counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        });
        assert!(registry.sync(&|_| true).is_empty());
        copy_all(&mut registry, &pasteboard, &[text("a")]);
        // The watcher notifies after the copy is in the history, so the entry can be listed
        // before its notification has run: wait for it (one for the load, one for the copy).
        let deadline = Instant::now() + PATIENCE;
        while changes.load(std::sync::atomic::Ordering::SeqCst) < 2 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(1));
        }
        let after_copy = changes.load(std::sync::atomic::Ordering::SeqCst);
        assert_eq!(after_copy, 2, "the load and the copy notified, once each");
        assert_eq!(handle.entries().len(), 1);

        run(&mut registry, commands::PIN, json!({ "entry": "1" })).unwrap();
        assert_eq!(
            changes.load(std::sync::atomic::Ordering::SeqCst),
            after_copy + 1,
            "pin notified"
        );
        assert!(handle.entries()[0].pinned);

        let _ = run(&mut registry, commands::DELETE, json!({ "entry": "nope" }));
        assert_eq!(
            changes.load(std::sync::atomic::Ordering::SeqCst),
            after_copy + 1
        );

        registry.sync(&|_| false);
        assert_eq!(handle.entries(), Vec::new());
        assert_eq!(
            changes.load(std::sync::atomic::Ordering::SeqCst),
            after_copy + 2,
            "stop notified"
        );

        registry.sync(&|_| true);
        let deadline = Instant::now() + PATIENCE;
        while handle.entries().is_empty() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(handle.entries().len(), 1, "loaded again");
        assert!(
            changes.load(std::sync::atomic::Ordering::SeqCst) >= after_copy + 3,
            "load notified"
        );
    }

    #[test]
    fn handle_image_path_only_while_running() {
        let (mut registry, pasteboard, dir, handle) = setup("feat-handle-img", true);
        copy_all(
            &mut registry,
            &pasteboard,
            &[PasteboardContent::Image(service_png()), text("t")],
        );
        let entries = handle.entries();
        let id = &entries[1].id;
        assert_eq!(
            handle.image_path(&entries[1]),
            Some(dir.join("images").join(format!("{id}.png")))
        );
        assert_eq!(handle.image_path(&entries[0]), None, "text has no image");
        registry.sync(&|_| false);
        assert_eq!(handle.image_path(&entries[1]), None);
    }

    #[test]
    fn disabled_feature_offers_nothing_and_reports_not_running() {
        let (mut registry, _, _dir) = registry("feat-off", false);
        let names: Vec<String> = registry.commands().into_iter().map(|s| s.name).collect();
        assert_eq!(names, ["commands"]);
        let error = run(&mut registry, commands::LIST, json!({})).unwrap_err();
        assert_eq!(error.code, ErrorCode::FeatureNotRunning);
    }

    #[test]
    fn empty_history_lists_nothing_and_get_fails() {
        let (mut registry, _, _dir) = registry("feat-empty", true);
        assert_eq!(
            run(&mut registry, commands::LIST, json!({})).unwrap(),
            json!([])
        );
        let error = run(&mut registry, commands::GET, json!({ "entry": "1" })).unwrap_err();
        assert_eq!(error.code, ErrorCode::Failed);
        assert_eq!(error.message, "no entry 1: the history has 0 entries");
    }

    #[test]
    fn copies_are_listed_newest_first_and_filters_keep_indexes() {
        let (mut registry, pasteboard, _dir) = registry("feat-list", true);
        let png = service_png();
        copy_all(
            &mut registry,
            &pasteboard,
            &[text("one"), PasteboardContent::Image(png), text("three")],
        );
        let all = run(&mut registry, commands::LIST, json!({})).unwrap();
        let summary: Vec<(u64, &str, &str)> = all
            .as_array()
            .unwrap()
            .iter()
            .map(|i| {
                (
                    i["index"].as_u64().unwrap(),
                    i["type"].as_str().unwrap(),
                    i["preview"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            summary,
            [
                (1, "text", "three"),
                (2, "image", "2x1 image"),
                (3, "text", "one")
            ]
        );

        let images = run(&mut registry, commands::LIST, json!({ "type": "image" })).unwrap();
        assert_eq!(images.as_array().unwrap().len(), 1);
        assert_eq!(images[0]["index"], 2);
    }

    #[test]
    fn limit_is_validated_before_the_feature() {
        let (mut registry, _, _dir) = registry("feat-limit", true);
        for (limit, ok) in [(0, false), (1, true), (1000, true), (1001, false)] {
            let result = run(&mut registry, commands::LIST, json!({ "limit": limit }));
            assert_eq!(result.is_ok(), ok, "limit {limit}: {result:?}");
            if let Err(error) = result {
                assert_eq!(error.code, ErrorCode::InvalidArgs);
            }
        }
    }

    #[test]
    fn get_by_index_and_by_id_and_image_path_points_at_the_stored_png() {
        let (mut registry, pasteboard, dir) = registry("feat-get", true);
        let png = service_png();
        copy_all(
            &mut registry,
            &pasteboard,
            &[PasteboardContent::Image(png.clone()), text("hi 👋")],
        );
        assert_eq!(
            run(&mut registry, commands::GET, json!({ "entry": "1" })).unwrap(),
            json!({ "type": "text", "text": "hi 👋" })
        );
        let listed = run(&mut registry, commands::LIST, json!({})).unwrap();
        let image_id = listed[1]["id"].as_str().unwrap().to_string();
        let image = run(&mut registry, commands::GET, json!({ "entry": image_id })).unwrap();
        let path = std::path::PathBuf::from(image["path"].as_str().unwrap());
        assert!(path.is_absolute());
        assert!(path.starts_with(&dir));
        assert_eq!(std::fs::read(&path).unwrap(), png);
        assert_eq!(
            (image["width"].clone(), image["height"].clone()),
            (json!(2), json!(1))
        );
    }

    #[test]
    fn an_image_name_from_history_that_leaves_the_images_dir_is_never_read() {
        let (mut registry, pasteboard, dir, handle) = setup("feat-image-escape", true);
        registry.sync(&|_| false);
        let secret = dir.join("secret.png");
        std::fs::write(&secret, b"secret").unwrap();
        let image = |id: &str, file: &str| {
            json!({ "id": id, "kind": { "type": "image", "file": file, "sha256": id },
                    "created_at": 1, "pinned": false, "source_app": null })
        };
        let history = json!({ "version": 1, "entries": [
            image("up", "../secret.png"),
            image("abs", secret.to_str().unwrap()),
        ]});
        std::fs::create_dir_all(dir.join("images")).unwrap();
        std::fs::write(dir.join("history.json"), history.to_string()).unwrap();
        let entries = restart(&mut registry, 2);
        assert_eq!(entries.len(), 2);
        for id in ["up", "abs"] {
            let got = run(&mut registry, commands::GET, json!({ "entry": id })).unwrap();
            assert_eq!(got["path"], Value::Null, "{id}");
            assert!(run(&mut registry, commands::COPY, json!({ "entry": id })).is_err());
        }
        for entry in handle.entries() {
            assert_eq!(handle.image_path(&entry), None, "{}", entry.id);
        }
        assert!(matches!(pasteboard.current(), PasteboardRead::Empty));
        assert_eq!(std::fs::read(&secret).unwrap(), b"secret");
    }

    #[test]
    fn bad_get_arguments() {
        let (mut registry, pasteboard, _dir) = registry("feat-bad-get", true);
        copy_all(&mut registry, &pasteboard, &[text("only")]);
        let cases = [
            (
                json!({}),
                ErrorCode::InvalidArgs,
                "missing required parameter `entry`",
            ),
            (
                json!({ "entry": 1 }),
                ErrorCode::InvalidArgs,
                "`entry` must be a string",
            ),
            (
                json!({ "entry": "0" }),
                ErrorCode::Failed,
                "entry indexes start at 1",
            ),
            (
                json!({ "entry": "2" }),
                ErrorCode::Failed,
                "no entry 2: the history has 1 entries",
            ),
            (
                json!({ "entry": "zzz" }),
                ErrorCode::Failed,
                "no entry with id `zzz`",
            ),
            (
                json!({ "entry": "1", "x": 1 }),
                ErrorCode::InvalidArgs,
                "unknown parameter `x`",
            ),
        ];
        for (args, code, message) in cases {
            let error = run(&mut registry, commands::GET, args.clone()).unwrap_err();
            assert_eq!(
                (error.code, error.message.as_str()),
                (code, message),
                "{args}"
            );
        }
    }

    /// Like `copy_all` for a history that already has `already` entries.
    fn copy_all_more(
        registry: &mut Registry,
        pasteboard: &FakePasteboard,
        copies: &[PasteboardContent],
        already: usize,
    ) {
        for (offset, copy) in copies.iter().enumerate() {
            pasteboard.copy(content(copy.clone()));
            let want = already + offset + 1;
            let items = wait_list(registry, |items| items.len() == want);
            assert_eq!(items.len(), want, "copy {offset} not recorded");
        }
    }

    /// A different 1 × 2 PNG header.
    fn service_png2() -> Vec<u8> {
        let mut png = service_png();
        png[16..24].copy_from_slice(&[0, 0, 0, 1, 0, 0, 0, 2]);
        png
    }

    /// A 2 × 1 PNG header, enough for the size to be read.
    fn service_png() -> Vec<u8> {
        let mut png = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR".to_vec();
        png.extend(2u32.to_be_bytes());
        png.extend(1u32.to_be_bytes());
        png.extend([8, 6, 0, 0, 0]);
        png
    }

    fn settings_from(text: &str) -> toolcrab_core::Settings {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = test_dir(&format!("cfg-{n}"));
        let path = tmp.join("config.toml");
        std::fs::write(&path, text).unwrap();
        toolcrab_core::Settings::load(&path).unwrap()
    }

    #[test]
    fn clipboard_settings_default_hotkey() {
        let settings = settings_from("theme = \"dark\"\n");
        assert_eq!(
            settings.section::<ClipboardSettings>("clipboard").unwrap(),
            ClipboardSettings {
                hotkey: toolcrab_ui::i18n::words().clipboard_hotkey.into(),
                paste_on_select: true,
                passwords: None,
                detect_passwords: None,
                password_auto_delete: None,
                password_signal: true,
                privacy: false,
                apps: BTreeMap::new(),
            }
        );
        assert_eq!(
            settings.section::<SelectionSettings>(SELECTION).unwrap(),
            SelectionSettings {
                quick_action: QuickAction::Nothing,
                read_only: true,
                fields: false,
                apps: None,
            }
        );
    }

    #[test]
    fn privacy_defaults_off_reads_an_explicit_value_and_rejects_another_type() {
        let section = |text: &str| {
            settings_from(text)
                .section::<ClipboardSettings>("clipboard")
                .map(|section| section.privacy)
        };
        assert!(!section("").unwrap(), "no section");
        assert!(
            !section("[clipboard]\nhotkey = \"\"\n").unwrap(),
            "missing key"
        );
        assert!(section("[clipboard]\nprivacy = true\n").unwrap());
        assert!(!section("[clipboard]\nprivacy = false\n").unwrap());
        for wrong in ["\"true\"", "1", "[true]"] {
            assert!(
                section(&format!("[clipboard]\nprivacy = {wrong}\n")).is_err(),
                "{wrong}: the section falls back to its defaults, privacy off"
            );
        }
    }

    #[test]
    fn privacy_round_trips_through_the_file_and_keeps_the_other_keys() {
        let tmp = test_dir("rt-privacy");
        let path = tmp.join("config.toml");
        std::fs::write(&path, "[clipboard]\nhotkey = \"cmd+shift+v\"\nfuture = 1\n").unwrap();
        for on in [true, false, true] {
            let mut settings = toolcrab_core::Settings::load(&path).unwrap();
            settings.set_key("clipboard", "privacy", on);
            settings.save(&path).unwrap();
            let section = toolcrab_core::Settings::load(&path)
                .unwrap()
                .section::<ClipboardSettings>("clipboard")
                .unwrap();
            assert_eq!(section.privacy, on);
            assert_eq!(section.hotkey, "cmd+shift+v");
        }
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.contains("future = 1"), "{saved}");
        assert_eq!(saved.matches("privacy").count(), 1, "{saved}");
    }

    #[test]
    fn paste_on_select_defaults_on_and_reads_an_explicit_value() {
        let section = |text| {
            settings_from(text)
                .section::<ClipboardSettings>("clipboard")
                .map(|section| section.paste_on_select)
        };
        assert!(
            section("[clipboard]\nhotkey = \"\"\n").unwrap(),
            "missing key"
        );
        assert!(!section("[clipboard]\npaste_on_select = false\n").unwrap());
        assert!(section("[clipboard]\npaste_on_select = true\n").unwrap());
        assert!(
            section("[clipboard]\npaste_on_select = \"yes\"\n").is_err(),
            "not a bool"
        );
    }

    #[test]
    fn clipboard_settings_custom_and_empty_hotkey() {
        let custom = settings_from("[clipboard]\nhotkey = \"ctrl+opt+c\"\nfuture = 1\n");
        assert_eq!(
            custom
                .section::<ClipboardSettings>("clipboard")
                .unwrap()
                .hotkey,
            "ctrl+opt+c"
        );
        let empty = settings_from("[clipboard]\nhotkey = \"\"\n");
        assert_eq!(
            empty
                .section::<ClipboardSettings>("clipboard")
                .unwrap()
                .hotkey,
            ""
        );
        let no_key = settings_from("[clipboard]\n");
        assert_eq!(
            no_key
                .section::<ClipboardSettings>("clipboard")
                .unwrap()
                .hotkey,
            toolcrab_ui::i18n::words().clipboard_hotkey
        );
    }

    #[test]
    fn broken_clipboard_section_is_an_error() {
        let settings = settings_from("[clipboard]\nhotkey = 5\n");
        assert!(settings.section::<ClipboardSettings>("clipboard").is_err());
    }

    /// Loads `text`, saves it unchanged (as a theme change in the settings window would) and
    /// returns the hotkey read back plus the saved file.
    fn hotkey_after_round_trip(name: &str, text: &str) -> (String, String) {
        let tmp = test_dir(name);
        let path = tmp.join("config.toml");
        std::fs::write(&path, text).unwrap();
        let mut settings = toolcrab_core::Settings::load(&path).unwrap();
        settings.theme = toolcrab_core::ThemeMode::Dark;
        settings.save(&path).unwrap();
        let reloaded = toolcrab_core::Settings::load(&path).unwrap();
        let hotkey = reloaded
            .section::<ClipboardSettings>("clipboard")
            .unwrap()
            .hotkey;
        (hotkey, std::fs::read_to_string(&path).unwrap())
    }

    #[test]
    fn explicit_old_hotkey_survives_a_save() {
        let (hotkey, saved) =
            hotkey_after_round_trip("rt-explicit", "[clipboard]\nhotkey = \"cmd+shift+v\"\n");
        assert_eq!(hotkey, "cmd+shift+v");
        assert!(saved.contains("[clipboard]"), "{saved}");
    }

    #[test]
    fn missing_section_stays_missing_and_reads_the_new_default() {
        let (hotkey, saved) = hotkey_after_round_trip("rt-missing", "theme = \"light\"\n");
        assert_eq!(hotkey, toolcrab_ui::i18n::words().clipboard_hotkey);
        assert!(
            !saved.contains("[clipboard]"),
            "a default is not written: {saved}"
        );
    }

    fn rules_of(text: &str) -> Result<Vec<(String, AppRule)>> {
        let section = settings_from(text).section::<ClipboardSettings>("clipboard")?;
        Ok(section
            .app_rules()
            .into_iter()
            .map(|(app, rule)| (app.to_string(), rule))
            .collect())
    }

    /// The rules of `section` by `AppId` text.
    fn rules(section: &ClipboardSettings) -> Vec<(String, AppRule)> {
        section
            .app_rules()
            .into_iter()
            .map(|(app, rule)| (app.to_string(), rule))
            .collect()
    }

    type RuleChanges = Vec<(String, Option<AppRule>)>;

    fn never(app: &str) -> (String, AppRule) {
        (app.to_string(), AppRule::Never)
    }

    #[test]
    fn a_config_table_keeps_bare_bundle_ids_and_prefixed_other_kinds() {
        use toolcrab_platform::AppIdKind::{Desktop, Exe};
        let old =
            "[clipboard.apps]\n\"com.apple.Notes\" = \"never\"\n\"com.vault\" = \"passwords\"\n";
        let section = settings_from(old)
            .section::<ClipboardSettings>("clipboard")
            .unwrap();
        assert_eq!(
            section.app_rules().into_iter().collect::<Vec<_>>(),
            [
                (AppId::bundle("com.apple.Notes"), AppRule::Never),
                (AppId::bundle("com.vault"), AppRule::Passwords),
            ],
            "an old table reads the same apps"
        );
        let text =
            "[clipboard.apps]\n\"desktop:org.b\" = \"never\"\n\"exe:/usr/bin/c\" = \"passwords\"\n";
        assert_eq!(
            settings_from(text)
                .section::<ClipboardSettings>("clipboard")
                .unwrap()
                .app_rules()
                .into_iter()
                .collect::<Vec<_>>(),
            [
                (AppId::new(Desktop, "org.b"), AppRule::Never),
                (AppId::new(Exe, "/usr/bin/c"), AppRule::Passwords),
            ]
        );
        let tmp = test_dir("rt-app-kinds");
        let path = tmp.join("config.toml");
        std::fs::write(&path, old).unwrap();
        let mut settings = toolcrab_core::Settings::load(&path).unwrap();
        save_app_rule(
            &mut settings,
            &AppId::new(Desktop, "org.b"),
            Some(AppRule::Never),
        );
        save_app_rule(&mut settings, &AppId::bundle("com.vault"), None);
        settings.save(&path).unwrap();
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(
            saved.contains("\"com.apple.Notes\" = \"never\""),
            "bare: {saved}"
        );
        assert!(
            saved.contains("\"desktop:org.b\" = \"never\""),
            "prefixed: {saved}"
        );
        assert!(!saved.contains("com.vault"), "{saved}");
    }

    #[test]
    fn a_rule_for_a_bundle_id_that_looks_like_another_kind_still_applies_after_a_restart() {
        use toolcrab_platform::AppIdKind::Desktop;
        let tmp = test_dir("rt-app-escape");
        let path = tmp.join("config.toml");
        let source = AppId::bundle("desktop:x");
        let mut settings = toolcrab_core::Settings::load(&path).unwrap();
        save_app_rule(&mut settings, &source, Some(AppRule::Never));
        settings.save(&path).unwrap();
        let rules = toolcrab_core::Settings::load(&path)
            .unwrap()
            .section::<ClipboardSettings>("clipboard")
            .unwrap()
            .app_rules();
        assert_eq!(
            service::apps::strictest_rule(&rules, &[Some(&source)]),
            Some(AppRule::Never)
        );
        assert_eq!(
            service::apps::strictest_rule(&rules, &[Some(&AppId::new(Desktop, "x"))]),
            None,
            "not the desktop app"
        );
    }

    #[test]
    fn app_rules_from_the_config_empty_one_and_many() {
        assert_eq!(rules_of("").unwrap(), []);
        assert_eq!(rules_of("[clipboard]\n").unwrap(), []);
        assert_eq!(rules_of("[clipboard.apps]\n").unwrap(), []);
        assert_eq!(
            rules_of("[clipboard.apps]\n\"com.a\" = \"never\"\n").unwrap(),
            [never("com.a")]
        );
        let many: String = (0..30)
            .map(|i| format!("\"com.app{i:02}\" = \"never\"\n"))
            .collect();
        let rules = rules_of(&format!(
            "[clipboard]\nhotkey = \"\"\n[clipboard.apps]\n{many}"
        ))
        .unwrap();
        assert_eq!(rules.len(), 30);
        assert_eq!(rules[0], never("com.app00"));
        assert_eq!(rules[29], never("com.app29"));
    }

    #[test]
    fn unknown_rule_words_are_ignored_and_odd_ids_are_kept() {
        let text = "[clipboard.apps]\n\"com.a\" = \"later\"\n\"com.b\" = \"Never\"\n\
                    \"com.c\" = \"never\"\n\"a b/c\\\\d.ü€\" = \"never\"\n\"\" = \"never\"\n";
        assert_eq!(
            rules_of(text).unwrap(),
            [never(""), never("a b/c\\d.ü€"), never("com.c")]
        );
        let section = settings_from(text)
            .section::<ClipboardSettings>("clipboard")
            .unwrap();
        assert_eq!(section.apps["com.a"], "later", "kept for a newer version");
        assert!(section.paste_on_select, "other keys keep their defaults");
    }

    #[test]
    fn a_wrong_type_in_the_rules_makes_the_section_invalid_like_any_other_key() {
        for text in [
            "[clipboard.apps]\n\"com.a\" = 1\n",
            "[clipboard.apps]\n\"com.a\" = [\"never\"]\n",
            "[clipboard]\napps = \"never\"\n",
            "[clipboard]\napps = [\"com.a\"]\n",
        ] {
            assert!(rules_of(text).is_err(), "{text}");
        }
    }

    #[test]
    fn rules_round_trip_through_the_file_after_add_and_remove() {
        let tmp = test_dir("rt-apps");
        let path = tmp.join("config.toml");
        std::fs::write(
            &path,
            "[clipboard]\nhotkey = \"cmd+shift+v\"\nfuture = 1\n[clipboard.apps]\n\"com.new\" = \"later\"\n",
        )
        .unwrap();
        let mut settings = toolcrab_core::Settings::load(&path).unwrap();
        save_app_rule(&mut settings, &AppId::from("com.a"), Some(AppRule::Never));
        save_app_rule(
            &mut settings,
            &AppId::from("com.b.\"quoted\" id"),
            Some(AppRule::Never),
        );
        settings.save(&path).unwrap();
        let reloaded = toolcrab_core::Settings::load(&path).unwrap();
        let section = reloaded.section::<ClipboardSettings>("clipboard").unwrap();
        assert_eq!(
            rules(&section),
            [never("com.a"), never("com.b.\"quoted\" id")]
        );
        assert_eq!(section.hotkey, "cmd+shift+v");
        assert_eq!(section.apps["com.new"], "later", "an unknown word survives");

        let mut settings = reloaded;
        save_app_rule(&mut settings, &AppId::from("com.a"), None);
        save_app_rule(&mut settings, &AppId::from("com.never-there"), None);
        settings.save(&path).unwrap();
        let saved = std::fs::read_to_string(&path).unwrap();
        let section = toolcrab_core::Settings::load(&path)
            .unwrap()
            .section::<ClipboardSettings>("clipboard")
            .unwrap();
        assert_eq!(rules(&section), [never("com.b.\"quoted\" id")]);
        assert!(saved.contains("future = 1"), "{saved}");
        assert!(!saved.contains("com.a"), "{saved}");
    }

    fn this_os_presets() -> BTreeMap<String, String> {
        select_copy::presets(&toolcrab_ui::i18n::words())
    }

    /// The `[selection.apps]` rules of `section` as config text.
    fn select_words(section: &SelectionSettings) -> BTreeMap<String, String> {
        section
            .select_app_rules()
            .into_iter()
            .map(|(app, rule)| (app.to_string(), rule.as_config().to_string()))
            .collect()
    }

    #[test]
    fn selection_switches_default_read_explicit_values_and_reject_other_types() {
        let section = |text: &str| settings_from(text).section::<SelectionSettings>(SELECTION);
        let defaults = section("").unwrap().select_switches();
        assert_eq!(
            defaults,
            SelectSwitches {
                on: false,
                read_only: true,
                fields_everywhere: false
            }
        );
        let set =
            section("[selection]\nquick_action = \"copy\"\nread_only = false\nfields = true\n")
                .unwrap();
        assert_eq!(
            set.select_switches(),
            SelectSwitches {
                on: true,
                read_only: false,
                fields_everywhere: true
            }
        );
        assert_eq!(set.apps, None, "other keys keep their defaults");
        for key in ["quick_action", "read_only", "fields"] {
            for wrong in ["\"true\"", "1", "[true]"] {
                assert!(
                    section(&format!("[selection]\n{key} = {wrong}\n")).is_err(),
                    "{key} = {wrong}"
                );
            }
        }
    }

    #[test]
    fn selection_switches_round_trip_through_the_file() {
        let tmp = test_dir("rt-select-switches");
        let path = tmp.join("config.toml");
        std::fs::write(
            &path,
            "[selection]\nfuture = 1\n[clipboard]\nhotkey = \"cmd+shift+v\"\n",
        )
        .unwrap();
        for (on, read_only, fields) in [(true, false, true), (false, true, false)] {
            let mut settings = toolcrab_core::Settings::load(&path).unwrap();
            let action = if on { "copy" } else { "nothing" };
            settings.set_key(SELECTION, "quick_action", action);
            settings.set_key(SELECTION, "read_only", read_only);
            settings.set_key(SELECTION, "fields", fields);
            settings.save(&path).unwrap();
            let loaded = toolcrab_core::Settings::load(&path).unwrap();
            let section = loaded.section::<SelectionSettings>(SELECTION).unwrap();
            let clipboard = loaded.section::<ClipboardSettings>("clipboard").unwrap();
            assert_eq!(
                section.select_switches(),
                SelectSwitches {
                    on,
                    read_only,
                    fields_everywhere: fields
                }
            );
            assert_eq!(clipboard.hotkey, "cmd+shift+v");
        }
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.contains("future = 1"), "{saved}");
    }

    #[test]
    fn each_quick_action_word_round_trips_and_only_copy_turns_the_copier_on() {
        assert_eq!(
            QuickAction::ALL.map(QuickAction::as_config),
            ["nothing", "copy", "read_aloud"]
        );
        for action in QuickAction::ALL {
            let word = action.as_config();
            let text = format!("[selection]\nquick_action = \"{word}\"\n");
            let section = settings_from(&text)
                .section::<SelectionSettings>(SELECTION)
                .unwrap();
            assert_eq!(section.quick_action, action, "{word}");
            let mut settings = toolcrab_core::Settings::default();
            settings.set_key(SELECTION, "quick_action", word);
            assert_eq!(
                settings.section::<SelectionSettings>(SELECTION).unwrap(),
                section,
                "{word}"
            );
            assert_eq!(
                section.select_switches().on,
                action == QuickAction::Copy,
                "{word}"
            );
        }
        assert!(
            settings_from("[selection]\nquick_action = \"readaloud\"\n")
                .section::<SelectionSettings>(SELECTION)
                .is_err()
        );
    }

    #[test]
    fn an_absent_selection_apps_table_reads_as_this_os_presets_and_a_present_one_as_itself() {
        let section = |text: &str| {
            settings_from(text)
                .section::<SelectionSettings>(SELECTION)
                .unwrap()
        };
        let absent = section("[selection]\nfields = true\n");
        assert_eq!(absent.apps, None);
        assert_eq!(select_words(&absent), this_os_presets());
        assert!(!this_os_presets().is_empty());
        let empty = section("[selection.apps]\n");
        assert_eq!(empty.apps, Some(BTreeMap::new()));
        assert!(empty.select_app_rules().is_empty(), "no presets added");
        let text = "[selection.apps]\n\"com.a\" = \"off\"\n\"com.b\" = \"everywhere\"\n\
                    \"com.c\" = \"sometimes\"\n\"com.d\" = \"Off\"\n";
        let mixed = section(text);
        assert_eq!(
            select_words(&mixed),
            BTreeMap::from([
                ("com.a".to_string(), "off".to_string()),
                ("com.b".to_string(), "everywhere".to_string()),
            ])
        );
        assert_eq!(
            mixed.apps.as_ref().unwrap()["com.c"],
            "sometimes",
            "kept for a newer version"
        );
        assert!(
            settings_from("[selection.apps]\n\"com.a\" = 1\n")
                .section::<SelectionSettings>(SELECTION)
                .is_err()
        );
    }

    #[test]
    fn the_first_change_writes_the_presets_and_a_removed_preset_stays_removed() {
        let tmp = test_dir("rt-select-apps");
        let path = tmp.join("config.toml");
        std::fs::write(&path, "[selection]\nfuture = 1\n").unwrap();
        let reload = || {
            toolcrab_core::Settings::load(&path)
                .unwrap()
                .section::<SelectionSettings>(SELECTION)
                .unwrap()
        };
        let presets = this_os_presets();
        let (first, _) = presets.first_key_value().unwrap();
        let first = AppId::parse(first);

        let mut settings = toolcrab_core::Settings::load(&path).unwrap();
        save_select_app(&mut settings, &first, None);
        settings.save(&path).unwrap();
        let mut want = presets.clone();
        want.remove(&first.to_string());
        let section = reload();
        assert_eq!(section.apps.as_ref(), Some(&want), "written out");
        assert_eq!(select_words(&section), want, "the preset stays removed");

        let editor = AppId::bundle("com.example.Editor");
        let mut settings = toolcrab_core::Settings::load(&path).unwrap();
        save_select_app(&mut settings, &editor, Some(SelectAppRule::Off));
        save_select_app(&mut settings, &first, Some(SelectAppRule::Off));
        settings.save(&path).unwrap();
        want.insert(editor.to_string(), "off".into());
        want.insert(first.to_string(), "off".into());
        assert_eq!(
            select_words(&reload()),
            want,
            "later changes touch one entry"
        );

        let mut settings = toolcrab_core::Settings::load(&path).unwrap();
        for app in want.keys() {
            save_select_app(&mut settings, &AppId::parse(app), None);
        }
        settings.save(&path).unwrap();
        let section = reload();
        assert_eq!(section.apps, Some(BTreeMap::new()), "an empty table");
        assert!(
            section.select_app_rules().is_empty(),
            "the presets do not come back"
        );
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.contains("future = 1"), "{saved}");
    }

    #[test]
    fn a_first_change_to_a_new_app_keeps_every_preset_and_unknown_words_survive() {
        let tmp = test_dir("rt-select-new");
        let path = tmp.join("config.toml");
        let mut settings = toolcrab_core::Settings::load(&path).unwrap();
        let editor = AppId::bundle("com.example.Editor");
        save_select_app(&mut settings, &editor, Some(SelectAppRule::Everywhere));
        settings.save(&path).unwrap();
        let mut want = this_os_presets();
        want.insert(editor.to_string(), "everywhere".into());
        let section = toolcrab_core::Settings::load(&path)
            .unwrap()
            .section::<SelectionSettings>(SELECTION)
            .unwrap();
        assert_eq!(section.apps, Some(want));

        let path = tmp.join("present.toml");
        std::fs::write(&path, "[selection.apps]\n\"com.new\" = \"later\"\n").unwrap();
        let mut settings = toolcrab_core::Settings::load(&path).unwrap();
        save_select_app(&mut settings, &editor, Some(SelectAppRule::Off));
        settings.save(&path).unwrap();
        let section = toolcrab_core::Settings::load(&path)
            .unwrap()
            .section::<SelectionSettings>(SELECTION)
            .unwrap();
        assert_eq!(
            section.apps,
            Some(BTreeMap::from([
                ("com.example.Editor".to_string(), "off".to_string()),
                ("com.new".to_string(), "later".to_string()),
            ])),
            "a present table gets no presets"
        );
    }

    #[test]
    fn select_app_commands_change_the_rules_and_report_them() {
        let (mut registry, _pasteboard, _dir, handle) = setup("feat-select-app", true);
        type Changes = Vec<(String, Option<SelectAppRule>)>;
        let seen: Arc<std::sync::Mutex<Changes>> = Arc::default();
        let sink = seen.clone();
        handle.on_select_app_change(move |app, rule| {
            sink.lock().unwrap().push((app.to_string(), rule))
        });
        let terminal = AppId::bundle("com.example.Term");
        handle.set_select_app_rules(SelectAppRules::from([(
            terminal.clone(),
            SelectAppRule::Everywhere,
        )]));
        let select = |registry: &mut Registry, app: &str, rule: &str| {
            run(registry, SELECT_APP, json!({ "app": app, "rule": rule }))
        };
        assert_eq!(
            select(&mut registry, " com.example.Editor ", "off").unwrap(),
            json!({ "app": "com.example.Editor", "rule": "off" })
        );
        assert_eq!(
            select(&mut registry, "com.example.Term", "remove").unwrap(),
            json!({ "app": "com.example.Term", "rule": "remove" })
        );
        assert_eq!(
            select(&mut registry, "com.example.Term", "remove").unwrap(),
            json!({ "app": "com.example.Term", "rule": "remove" }),
            "removing again answers the same"
        );
        select(&mut registry, "com.example.Editor", "off").unwrap();
        assert_eq!(
            handle.select_app_rules(),
            SelectAppRules::from([(AppId::bundle("com.example.Editor"), SelectAppRule::Off)])
        );
        assert_eq!(
            *seen.lock().unwrap(),
            [
                ("com.example.Editor".to_string(), Some(SelectAppRule::Off)),
                ("com.example.Term".to_string(), None),
            ],
            "only real changes are reported"
        );
        let error = select(&mut registry, " ", "off").unwrap_err();
        assert_eq!(error.code, ErrorCode::Failed);
        let error = select(&mut registry, "x", "never").unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidArgs);
    }

    #[test]
    fn app_rule_commands_change_the_rules_report_them_and_skip_copies() {
        let (mut registry, pasteboard, _dir, handle) = setup("feat-app-rule", true);
        let seen: Arc<std::sync::Mutex<RuleChanges>> = Arc::default();
        let sink = seen.clone();
        handle.on_app_rule_change(move |app, rule| {
            sink.lock().unwrap().push((app.to_string(), rule))
        });
        assert_eq!(run(&mut registry, APPS, json!({})).unwrap(), json!([]));
        assert_eq!(
            run(
                &mut registry,
                APP_RULE,
                json!({ "app": "com.banned", "rule": "never" })
            )
            .unwrap(),
            json!({ "app": "com.banned", "rule": "never" })
        );
        assert_eq!(
            run(&mut registry, APPS, json!({})).unwrap(),
            json!([{ "app": "com.banned", "rule": "never" }])
        );
        pasteboard.copy(crate::test_support::text_from("skipped", "com.banned"));
        assert!(pasteboard.wait_poll(), "the banned copy dealt with");
        pasteboard.copy(crate::test_support::text_from("kept", "com.ok"));
        assert_eq!(
            previews(&wait_list(&mut registry, |items| !items.is_empty())),
            ["kept"]
        );
        assert_eq!(
            run(
                &mut registry,
                APP_RULE,
                json!({ "app": "com.banned", "rule": "save" })
            )
            .unwrap(),
            json!({ "app": "com.banned", "rule": "save" })
        );
        assert_eq!(handle.app_rules(), AppRules::new());
        assert_eq!(
            *seen.lock().unwrap(),
            [
                ("com.banned".to_string(), Some(AppRule::Never)),
                ("com.banned".to_string(), None)
            ]
        );
        let error = run(
            &mut registry,
            APP_RULE,
            json!({ "app": " ", "rule": "never" }),
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::Failed);
        let error = run(
            &mut registry,
            APP_RULE,
            json!({ "app": "x", "rule": "sometimes" }),
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidArgs);
    }

    #[test]
    fn default_hotkey_parses_to_ctrl_opt_cmd_v() {
        let hotkey = toolcrab_platform::Hotkey::parse(&ClipboardSettings::default().hotkey)
            .unwrap()
            .unwrap();
        let m = hotkey.modifiers;
        assert_eq!(
            (m.command, m.option, m.control, m.shift),
            (true, true, true, false)
        );
        assert_eq!(hotkey.key, toolcrab_platform::Key::Letter('v'));
    }

    #[test]
    fn the_password_mode_reads_its_word_and_migrates_the_earlier_keys() {
        use PasswordMode::{Expire, Mark, Off, Skip};
        let mode = |text: &str| {
            settings_from(text)
                .section::<ClipboardSettings>("clipboard")
                .map(|section| section.password_mode())
        };
        let s = |body: &str| format!("[clipboard]\n{body}\n");
        for (body, want) in [
            ("", Skip),
            ("passwords = \"skip\"", Skip),
            ("passwords = \"expire\"", Expire),
            ("passwords = \"mark\"", Mark),
            ("passwords = \"off\"", Off),
            ("passwords = \"later\"", Skip),
            ("passwords = \"Off\"", Skip),
            ("passwords = \"\"", Skip),
            ("detect_passwords = false", Off),
            ("detect_passwords = true", Skip),
            ("password_auto_delete = false", Mark),
            ("password_auto_delete = true", Skip),
            (
                "detect_passwords = false\npassword_auto_delete = false",
                Off,
            ),
            (
                "detect_passwords = true\npassword_auto_delete = false",
                Mark,
            ),
            ("detect_passwords = true\npassword_auto_delete = true", Skip),
            ("passwords = \"expire\"\ndetect_passwords = false", Expire),
            ("passwords = \"skip\"\npassword_auto_delete = false", Skip),
            ("passwords = \"garbage\"\ndetect_passwords = false", Skip),
            ("detect_passwords = 1", Skip),
            (
                "detect_passwords = \"no\"\npassword_auto_delete = false",
                Mark,
            ),
            ("password_auto_delete = [false]", Skip),
        ] {
            assert_eq!(mode(&s(body)).unwrap(), want, "{body:?}");
        }
        assert!(mode("[clipboard]\npasswords = 1\n").is_err());
        let signal = |body: &str| {
            settings_from(&s(body))
                .section::<ClipboardSettings>("clipboard")
                .map(|section| section.secret_settings())
        };
        assert_eq!(signal("").unwrap(), SecretSettings::default());
        assert_eq!(
            SecretSettings::default(),
            SecretSettings {
                mode: Skip,
                signal: true
            }
        );
        assert_eq!(
            signal("password_signal = false\npasswords = \"mark\"").unwrap(),
            SecretSettings {
                mode: Mark,
                signal: false
            }
        );
        assert!(signal("password_signal = \"no\"").is_err());
    }

    #[test]
    fn every_mode_round_trips_and_only_saved_marks_signal_attention() {
        for mode in PasswordMode::ALL {
            assert_eq!(PasswordMode::parse(mode.as_config()), Some(mode));
            for signal in [false, true] {
                let settings = SecretSettings { mode, signal };
                assert_eq!(
                    settings.signals_attention(),
                    signal && matches!(mode, PasswordMode::Expire | PasswordMode::Mark),
                    "{settings:?}"
                );
            }
        }
    }

    #[test]
    fn after_a_config_that_failed_to_load_privacy_is_on_until_the_user_sets_it() {
        let fallback = toolcrab_core::Settings::default();
        let private = |settings: ClipboardSettings, loaded, raw: &toolcrab_core::Settings| {
            settings.private_unless_chosen(loaded, raw).privacy
        };
        assert!(
            private(ClipboardSettings::default(), false, &fallback),
            "the defaults after a failed load"
        );
        assert!(
            !private(ClipboardSettings::default(), true, &fallback),
            "a file without the key, or a first launch"
        );
        let on = ClipboardSettings {
            privacy: true,
            ..ClipboardSettings::default()
        };
        assert!(private(on.clone(), true, &fallback), "a file that says on");
        let mut off = fallback.clone();
        off.set_key("clipboard", "privacy", false);
        assert!(
            !private(ClipboardSettings::default(), false, &off),
            "turned off since"
        );
        let mut turned_on = fallback.clone();
        turned_on.set_key("clipboard", "privacy", true);
        assert!(private(on, false, &turned_on), "turned on since");
        let mut other = fallback.clone();
        other.set_key("clipboard", "paste_on_select", false);
        assert!(
            private(ClipboardSettings::default(), false, &other),
            "another [clipboard] key set since"
        );
    }

    #[test]
    fn the_earlier_keys_are_never_written() {
        let section =
            settings_from("[clipboard]\ndetect_passwords = false\npassword_auto_delete = false\n")
                .section::<ClipboardSettings>("clipboard")
                .unwrap();
        let written = serde_json::to_string(&section).unwrap();
        assert!(!written.contains("detect_passwords"), "{written}");
        assert!(!written.contains("password_auto_delete"), "{written}");
        assert!(
            !written.contains("\"passwords\""),
            "absent stays absent: {written}"
        );
    }

    #[test]
    fn no_command_answer_carries_a_likely_password_without_reveal() {
        let (mut registry, pasteboard, _dir, handle) = setup("feat-secret-answers", true);
        handle.set_secret_settings(SecretSettings {
            mode: PasswordMode::Mark,
            signal: true,
        });
        let password = "vQ8nRt2LmX4pK7sB";
        copy_all(
            &mut registry,
            &pasteboard,
            &[text(password), text("plain words")],
        );
        let items = wait_list(&mut registry, |items| items.len() == 2);
        assert_eq!(items[1]["secret"], "likely");
        assert!(items[0].get("secret").is_none(), "plain text is not marked");
        let id = items[1]["id"].as_str().unwrap().to_string();
        let mut answers = Vec::new();
        for (name, args) in [
            (commands::LIST, json!({})),
            (commands::LIST, json!({ "query": "vQ8n" })),
            (commands::LIST, json!({ "type": "text", "limit": 1000 })),
            (commands::GET, json!({ "entry": "2" })),
            (commands::GET, json!({ "entry": id })),
            (commands::GET, json!({ "entry": id, "reveal": false })),
            (commands::COPY, json!({ "entry": id })),
            (commands::COPY, json!({ "entry": id, "plain": true })),
            (commands::PIN, json!({ "entry": id })),
            (commands::UNPIN, json!({ "entry": id })),
            (commands::APPS, json!({})),
        ] {
            answers.push(run(&mut registry, name, args).unwrap());
        }
        answers.push(run(&mut registry, commands::DELETE, json!({ "entry": id })).unwrap());
        answers.push(run(&mut registry, commands::CLEAR, json!({ "all": true })).unwrap());
        for answer in &answers {
            assert!(!answer.to_string().contains(password), "{answer}");
        }
        assert_eq!(answers[3]["text"], commands::MASK);
        assert_eq!(
            answers[0][0]["preview"], "plain words",
            "unmarked text stays plain"
        );
    }

    #[test]
    fn a_likely_password_is_masked_in_list_and_copied_back_for_real() {
        let (mut registry, pasteboard, _dir, handle) = setup("feat-secret", true);
        handle.set_secret_settings(SecretSettings {
            mode: PasswordMode::Expire,
            signal: true,
        });
        let password = "vQ8nRt2LmX4pK7sB";
        copy_all(&mut registry, &pasteboard, &[text(password), text("other")]);
        let items = wait_list(&mut registry, |items| items.len() == 2);
        assert_eq!(items[1]["preview"], commands::MASK);
        assert_eq!(items[1]["secret"], "likely");
        let id = items[1]["id"].as_str().unwrap().to_string();
        assert_eq!(
            run(&mut registry, commands::GET, json!({ "entry": "2" })).unwrap()["text"],
            commands::MASK
        );
        assert_eq!(
            run(
                &mut registry,
                commands::GET,
                json!({ "entry": id, "reveal": true })
            )
            .unwrap()["text"],
            password
        );
        run(&mut registry, commands::COPY, json!({ "entry": "2" })).unwrap();
        assert_eq!(
            pasteboard.writes(),
            [(text(password), true)],
            "the real text, marked concealed for other clipboard managers"
        );
        assert_eq!(pasteboard.current(), PasteboardRead::Concealed);
        let items = wait_list(&mut registry, |items| items[0]["id"] == id.as_str());
        assert_eq!(
            previews(&items),
            [commands::MASK, "other"],
            "moved to the top although the write reads back concealed"
        );
        assert_eq!(
            items[0]["secret"], "likely",
            "still marked after the copy back"
        );
        run(&mut registry, commands::COPY, json!({ "entry": "2" })).unwrap();
        assert_eq!(pasteboard.writes()[1], (text("other"), false), "not marked");
        wait_list(&mut registry, |items| items[0]["preview"] == "other");
        assert!(handle.keep_secret(&id).unwrap());
        let items = wait_list(&mut registry, |items| items[1]["secret"] == "kept");
        assert_eq!(items[1]["preview"], password);
        run(&mut registry, commands::COPY, json!({ "entry": id })).unwrap();
        assert_eq!(
            pasteboard.writes()[2],
            (text(password), false),
            "a kept entry is a normal one"
        );
        let items = wait_list(&mut registry, |items| items[0]["id"] == id.as_str());
        assert_eq!(items[0]["secret"], "kept");
    }
}
