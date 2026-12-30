//! The one place that names the features: each is registered here with its UI
//! ([`toolcrab_ui::feature::FeatureUi`]), then started, synced with `[features]` and given the
//! app's side ([`Host`]).

use std::sync::Arc;

use gpui::{App, Global};
use serde_json::Value;
use toolcrab_clipboard::KeptCheck;
use toolcrab_core::duck::Ducking;
use toolcrab_core::fault::{Cause, Fault};
use toolcrab_core::notice::Notifier;
use toolcrab_core::selection::{PressEngine, SelectionHub};
use toolcrab_core::{Command, CommandError, Feature, FeatureInfo, Registry};
use toolcrab_dictation::DictationFeature;
use toolcrab_dictation_service::DictationService;
use toolcrab_engine_kit::{Budget, WallClock};
use toolcrab_fetch::UreqHttp;
use toolcrab_fetch::set::HttpFetch;
use toolcrab_platform::Capability;
use toolcrab_read_aloud::ReadAloudFeature;
use toolcrab_read_aloud_service::ReadAloudService;
use toolcrab_speech::arbiter::Arbiter;
use toolcrab_text::TextFeature;
use toolcrab_text_service::holder::Holder;
use toolcrab_text_service::service::{Parts, TextService};
use toolcrab_ui::feature::{HasUi, UiRegistry};
use toolcrab_ui::host::Host;
use toolcrab_ui::i18n::{locale, text_in};
use toolcrab_ui::{Presentation, key, t};

use crate::settings_window::SettingsPage;
use crate::{island, launcher_window, main_window, pill, popover, settings};

/// Features registered without a UI of their own: the island is the app's own surface
/// (`island.rs`, its page in `settings_window`).
#[cfg(test)]
const HEADLESS: [&str; 1] = [toolcrab_island::ID];

/// Values a fresh install starts with where a feature's fixed default does not fit this machine:
/// the speech model suggested for it. A saved file never gets them.
pub fn fresh_defaults(settings: &mut toolcrab_core::Settings) {
    if let Some(model) = toolcrab_dictation::fresh_model(toolcrab_platform::machine_facts().memory)
    {
        settings.set_key(toolcrab_dictation::ID, "model", model);
    }
}

/// Writes into `settings` each value that applies in place of a default the user never chose
/// after a config file that failed to load, for keys they have not set since; saving them then
/// keeps those values once the file loads.
pub fn fill_unchosen(settings: &mut toolcrab_core::Settings) {
    toolcrab_dictation::DictationSettings::fill_unchosen(settings);
    toolcrab_color::ColorSettings::fill_unchosen(settings);
    toolcrab_timer::TimerSettings::fill_unchosen(settings);
    toolcrab_audio::AudioSettings::fill_unchosen(settings);
    toolcrab_clipboard::ClipboardSettings::fill_unchosen(settings);
    toolcrab_ui::capture::fill_unchosen(settings);
    crate::login_item::fill_unchosen(settings);
}

/// Every feature of the app, constructed but not started (constructing one is cheap), with the UI
/// of each.
pub struct AppFeatures {
    pub features: Vec<Box<dyn Feature>>,
    pub uis: UiRegistry,
    /// Where the features post closed-island notices and activities.
    pub notifier: Notifier,
    /// The app's selections and press engine, the ones copy on select has, and whether the
    /// clipboard history keeps what the clipboard holds, for the pill.
    pub selection: (SelectionHub, PressEngine, KeptCheck),
}

impl AppFeatures {
    fn add<F: Feature + HasUi + 'static>(&mut self, feature: F) {
        self.uis.0.push(feature.ui());
        self.features.push(Box::new(feature));
    }

    fn add_headless<F: Feature + 'static>(&mut self, feature: F) {
        self.features.push(Box::new(feature));
    }
}

/// The bytes the app's models may take together on a machine with `memory` bytes: half of it,
/// leaving the rest to the system and the other apps; no limit while the memory is unknown (or
/// reported as 0).
fn memory_budget(memory: Option<u64>) -> u64 {
    memory
        .filter(|bytes| *bytes > 0)
        .map_or(u64::MAX, |bytes| bytes / 2)
}

/// The app's one text model service, its model counted in `budget`. Cheap: its parts are made at
/// its [`TextService::start`].
fn text_service(budget: Arc<Budget>) -> TextService {
    TextService::new(Box::new(move || {
        let budget = budget.clone();
        let models = toolcrab_platform::app_dirs()
            .map_err(std::io::Error::other)?
            .data
            .join("models");
        toolcrab_platform::keep_out_of_backups(&models);
        Ok(Parts {
            models,
            fetch: Arc::new(HttpFetch(UreqHttp::new())),
            memory: toolcrab_platform::machine_facts().memory,
            holder: Box::new(move || {
                Ok(Holder::start_sharing(
                    toolcrab_llm::llama::Llama,
                    Arc::new(WallClock),
                    &budget,
                )?)
            }),
        })
    }))
}

/// The app's one dictation over `text`, its microphone and replay taking turns through `arbiter`.
/// Cheap: its parts are made at its [`DictationService::start`].
fn dictation_service(
    notifier: Notifier,
    ducking: Ducking,
    arbiter: Arbiter,
    text: TextService,
) -> DictationService {
    DictationService::new(
        text,
        Box::new(move |text| {
            toolcrab_dictation_service::system_deps(
                notifier.clone(),
                ducking.clone(),
                arbiter.clone(),
                text,
            )
        }),
    )
}

/// The app's one Read aloud, its voice model counted in `budget`, its speech taking turns through
/// `arbiter`. Cheap: its parts are made at its [`ReadAloudService::start`].
fn read_aloud_service(budget: Arc<Budget>, arbiter: Arbiter, ducking: Ducking) -> ReadAloudService {
    ReadAloudService::new(Box::new(move |keep, hooks| {
        toolcrab_read_aloud_service::start_system(
            budget.clone(),
            arbiter.clone(),
            ducking.clone(),
            keep,
            hooks,
        )
    }))
}

/// The app's services, each built once; what uses one holds a clone. The module named after a
/// service starts and stops it, so with that module off it does nothing for anyone.
struct Services {
    text: TextService,
    dictation: DictationService,
    read_aloud: ReadAloudService,
}

impl Services {
    /// Over one memory budget and one arbiter: no voice sounds over a recording or another voice.
    fn new(notifier: Notifier, ducking: Ducking) -> Self {
        let arbiter = Arbiter::default();
        let budget = Arc::new(Budget::new(memory_budget(
            toolcrab_platform::machine_facts().memory,
        )));
        let text = text_service(budget.clone());
        Self {
            dictation: dictation_service(notifier, ducking.clone(), arbiter.clone(), text.clone()),
            read_aloud: read_aloud_service(budget, arbiter, ducking),
            text,
        }
    }

    /// The modules that run the services.
    fn modules(&self) -> (TextFeature, DictationFeature, ReadAloudFeature) {
        (
            TextFeature::new(self.text.clone()),
            DictationFeature::new(self.dictation.clone()),
            ReadAloudFeature::new(self.read_aloud.clone()),
        )
    }
}

/// The clipboard feature on the app's one hub of selections and one press engine, and clones
/// of both for the pill, so the two press through the same marks, with the clipboard's
/// [`KeptCheck`].
fn clipboard_on_selections(
    notifier: &Notifier,
) -> (
    toolcrab_clipboard::ClipboardFeature,
    (SelectionHub, PressEngine, KeptCheck),
) {
    let hub = SelectionHub::new(toolcrab_platform::system_selection);
    let engine = PressEngine::default();
    let clipboard = toolcrab_clipboard::ClipboardFeature::default()
        .with_notifier(notifier.clone())
        .with_selection(hub.clone(), engine.clone());
    let kept = clipboard.kept_check();
    (clipboard, (hub, engine, kept))
}

pub fn all_features() -> AppFeatures {
    let notifier = Notifier::default();
    let ducking = Ducking::default();
    let (clipboard, selection) = clipboard_on_selections(&notifier);
    let mut app = AppFeatures {
        features: Vec::new(),
        uis: UiRegistry::default(),
        notifier: notifier.clone(),
        selection,
    };
    app.add(clipboard);
    app.add(toolcrab_launcher::LauncherFeature::default());
    app.add(
        toolcrab_audio::AudioFeature::default()
            .with_notifier(notifier.clone())
            .with_ducking(ducking.clone()),
    );
    app.add_headless(toolcrab_island::IslandFeature::new(notifier.clone()));
    app.add(toolcrab_awake::AwakeFeature::default().with_notifier(notifier.clone()));
    app.add(toolcrab_color::ColorFeature::default().with_notifier(notifier.clone()));
    app.add(toolcrab_monitor::MonitorFeature::default());
    app.add(toolcrab_processes::ProcessesFeature::default());
    app.add(toolcrab_homebrew::HomebrewFeature::default());
    let (text, dictation, read_aloud) = Services::new(notifier.clone(), ducking).modules();
    app.add(text);
    app.add(dictation);
    app.add(read_aloud);
    app.add(crate::agent_hub::AgentHubFeature);
    app.add(toolcrab_timer::TimerFeature::default().with_notifier(notifier));
    app.add(toolcrab_media::MediaFeature::default());
    app
}

thread_local! {
    static UIS: UiRegistry = all_features().uis;
    static NEEDS: Vec<(&'static str, Option<Capability>)> = all_features()
        .features
        .iter()
        .map(|feature| (feature.id(), feature.needs()))
        .collect();
}

/// Every feature id with the capability it needs ([`Feature::needs`]), in registration order.
pub fn needs_by_feature() -> Vec<(&'static str, Option<Capability>)> {
    NEEDS.with(Clone::clone)
}

/// The capability feature `id` needs; `None` when it needs none or is no feature.
pub fn needs(id: &str) -> Option<Capability> {
    NEEDS.with(|needs| {
        needs
            .iter()
            .find(|(feature, _)| *feature == id)
            .and_then(|(_, capability)| *capability)
    })
}

/// The first capability that quick item, widget or tab `id` of `feature` needs (its feature's,
/// then its own: [`item_needs`]) and `capabilities` lacks; `None` when the session offers both.
pub fn lacking_need(
    feature: Option<&str>,
    id: &str,
    capabilities: &toolcrab_platform::Capabilities,
) -> Option<Capability> {
    [feature.and_then(needs), item_needs(id)]
        .into_iter()
        .flatten()
        .find(|need| !capabilities.offers(Some(*need)))
}

/// The capability quick item or widget `id` needs besides its feature's
/// ([`toolcrab_ui::feature::QuickSpec::needs`], [`toolcrab_ui::feature::WidgetSpec::needs`]);
/// `None` for any other id.
pub fn item_needs(id: &str) -> Option<Capability> {
    let uis = uis();
    let quick = uis.quick_items().into_iter().find(|item| item.id == id);
    match quick {
        Some(item) => item.needs,
        None => uis
            .widgets()
            .into_iter()
            .find(|(widget, _)| widget.name == id)
            .and_then(|(widget, _)| widget.needs),
    }
}

/// The features' UI declarations, for what is decided without a running app. The running app uses
/// its [`UiRegistry`] global.
pub fn uis() -> UiRegistry {
    UIS.with(UiRegistry::clone)
}

/// All features, kept for the app's lifetime so a settings change can re-sync them.
pub struct Features(pub Registry);

impl Global for Features {}

/// Gives the feature UIs the app's side.
pub(crate) fn install_host(cx: &mut App) {
    cx.set_global(Host {
        settings: settings::get,
        log_problems: settings::log_problems,
        update: |cx, change| settings::update(cx, |settings| change(settings)),
        store: crate::settings_window::store,
        dispatch,
        ask,
        is_running: |cx, id| cx.global::<Features>().0.is_running(id),
        show_tool: main_window::show_tool,
        show_settings: |page, cx| main_window::show_settings(SettingsPage(page), cx),
        open_launcher,
        main_window_active: main_window::is_active,
        leaves_panels: crate::panel_commands::leaves_panels,
        close_panels,
        config_path: settings::config_path,
        loaded_at_start: settings::loaded_at_start,
        config_unread: settings::config_unread,
        expected_width,
        rebind_hotkeys: crate::tray::rebind_hotkeys,
    });
}

/// A section's width before it is measured: the popover's or the launcher window's content width,
/// the island's inner width (of `island`, else its usual width), the main window's tool width.
pub(crate) fn expected_width(presentation: Presentation, island: Option<f32>) -> f32 {
    match presentation {
        Presentation::Popover => popover::CONTENT_WIDTH,
        Presentation::Island => toolcrab_island::ui::island_inner_width(
            island.unwrap_or(toolcrab_island::service::tuning::EXPANDED_WIDTH),
        ),
        Presentation::Window => main_window::TOOL_WIDTH,
        Presentation::Centre => launcher_window::CONTENT_WIDTH,
    }
}

/// Closes the popover, the island and the launcher window, so a screen sample (the colour loupe)
/// does not see them. Deferred: a window cannot be updated from its own event handler (a quick
/// item's click), so an immediate close of the surface that was clicked would do nothing.
pub fn close_panels(cx: &mut App) {
    cx.defer(|cx| {
        if popover::is_open(cx) {
            popover::close(cx);
        }
        island::collapse(cx);
        launcher_window::close(cx);
    });
}

/// Opens the launcher window from a click in a panel. Deferred, as in [`close_panels`]: the clicked
/// panel closes too.
pub(crate) fn open_launcher(cx: &mut App) {
    cx.defer(launcher_window::open);
}

/// Registers every feature, makes their UI, starts the enabled ones and stops them all when the
/// app quits.
///
/// Decision record: `docs/adr/0072-start-and-quit-order.md`.
pub fn start_features(cx: &mut App) {
    let AppFeatures {
        features,
        uis,
        notifier,
        selection: (hub, engine, kept),
    } = all_features();
    install_host(cx);
    cx.set_global(island::Notices(notifier));
    for ui in uis.iter() {
        ui.install(cx);
    }
    name_clipboard_agents(cx);
    cx.set_global(uis);
    let mut registry = Registry::default();
    for feature in features {
        registry.register(feature);
    }
    let settings = settings::get(cx);
    for (_, error) in registry.sync(&|id| settings.feature_enabled(id)) {
        log::error!("{error:#}");
    }
    cx.set_global(Features(registry));
    island::sync(cx);
    if starts_the_pill(&toolcrab_platform::capabilities()) {
        pill::start(
            hub,
            engine,
            Arc::new(move |prepared| kept.kept(prepared)),
            cx,
        );
    }
    cx.on_app_quit(|cx| {
        cx.global_mut::<Features>().0.sync(&|_| false);
        if cx.has_global::<pill::Pill>() {
            pill::set_on(false, cx);
        }
        toolcrab_platform::finish_selection_work(std::time::Duration::from_secs(1));
        if !toolcrab_read_aloud_service::finish_stops(std::time::Duration::from_secs(2)) {
            log::warn!("read aloud: the speech helper may outlive the app");
        }
        toolcrab_ui::paste::flush_pending(cx);
        if let Ok(pasteboard) = toolcrab_platform::system_pasteboard()
            && let Err(error) = pasteboard.release_put_back()
        {
            log::warn!("what a paste put back stays concealed: {error:#}");
        }
        crate::ipc::stop(cx);
        async {}
    })
    .detach();
}

/// Gives the clipboard history the display names of known agents for the bar of their deletes.
fn name_clipboard_agents(cx: &mut App) {
    use crate::agents::permission;
    let Some(ui) = cx.try_global::<toolcrab_clipboard::ui::contract::ClipboardUi>() else {
        return;
    };
    let model = ui.0.clone();
    model.update(cx, |model, cx| {
        model.set_agent_names(
            std::rc::Rc::new(|key: &str| {
                permission::known(Some(key)).map(|id| id.agent().name.to_string())
            }),
            cx,
        );
    });
}

/// Runs a command for the UI through the registry; true on success. Logs as [`ask`].
pub fn dispatch(command: Command, cx: &mut App) -> bool {
    ask(command, cx).is_ok()
}

/// Runs a command for the UI through the registry. An error is logged with the command's name,
/// unless its feature did ([`CommandError::is_logged`]); arguments refused as a warning without
/// their message, which may quote them.
///
/// Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.
fn ask(command: Command, cx: &mut App) -> Result<Value, CommandError> {
    let name = command.name.clone();
    let answer = cx.global_mut::<Features>().0.dispatch(command);
    match &answer {
        Ok(_) => {}
        Err(error) if error.code == toolcrab_core::ErrorCode::InvalidArgs => {
            log::warn!("{name} refused its arguments");
        }
        Err(error) if error.is_logged() => {}
        Err(error) => log::error!("{name}: {}", error.message),
    }
    answer
}

/// Turns a feature on or off (the Modules page, `settings.set features.<id>`): saves
/// `[features]`, re-syncs the registry, registers the hotkeys again when what runs changed and
/// redraws. When `id` fails to start it is saved as off and the fault says why; every failure is
/// logged here, those of other features the sync retried too.
///
/// Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.
pub fn set_feature_enabled(id: &str, enabled: bool, cx: &mut App) -> Result<(), Fault> {
    settings::update(cx, |settings| {
        settings.features.insert(id.to_string(), enabled);
    });
    let errors = resync(cx);
    let mut own = None;
    for (feature, error) in errors {
        log::error!("{error:#}");
        if feature == id {
            own = Some(Fault::of(&error));
        }
    }
    let result = match own {
        Some(fault) => {
            settings::update(cx, |settings| {
                settings.features.insert(id.to_string(), false);
            });
            Err(fault)
        }
        None => Ok(()),
    };
    island::sync(cx);
    crate::tray::update_mark(cx);
    cx.refresh_windows();
    result
}

/// Starts and stops the features as the settings and the capabilities now say, telling of
/// each change and registering the hotkeys again when what runs changed; the features that
/// failed to start, with why.
///
/// Decision record: `docs/adr/0058-hotkey-registration.md`.
fn resync(cx: &mut App) -> Vec<(&'static str, anyhow::Error)> {
    let settings = settings::get(cx).clone();
    let before = cx.global::<Features>().0.features();
    let errors = cx
        .global_mut::<Features>()
        .0
        .sync(&|feature| settings.feature_enabled(feature));
    let changes = running_changes(&before, &cx.global::<Features>().0.features());
    for &(feature, running) in &changes {
        crate::events::feature_changed(feature, running, cx);
    }
    if !changes.is_empty() {
        crate::tray::rebind_hotkeys(cx);
        crate::tray::update_menu(cx);
    }
    errors
}

/// Catches up with capabilities that changed while running: the turned-on features they now
/// allow start (or those they no longer allow stop).
pub fn capabilities_changed(cx: &mut App) {
    for (_, error) in resync(cx) {
        log::error!("{error:#}");
    }
    island::sync(cx);
    crate::tray::update_mark(cx);
}

/// The features whose running state differs from `before` in `after` (both
/// [`Registry::features`] of one registry), with the new state.
pub(crate) fn running_changes(
    before: &[FeatureInfo],
    after: &[FeatureInfo],
) -> Vec<(&'static str, bool)> {
    before
        .iter()
        .zip(after)
        .filter(|(was, now)| was.running != now.running)
        .map(|(_, now)| (now.id, now.running))
        .collect()
}

/// [`set_feature_enabled`], with an alert when the feature fails.
///
/// Decision record: `docs/adr/0056-deferred-window-updates.md`.
pub fn toggle_feature(id: &'static str, enabled: bool, cx: &mut App) {
    if let Err(fault) = set_feature_enabled(id, enabled, cx) {
        cx.defer(move |cx| {
            let detail = stays_off_in(&locale(), fault.cause);
            main_window::show_error(&t!("main_window.error.feature_start"), &detail, cx)
        });
    }
}

/// The alert's text in the language `locale` for a feature that did not start: why, and what to do.
///
/// Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.
fn stays_off_in(locale: &str, cause: Cause) -> String {
    let reason = toolcrab_ui::fault::reason_in(locale, cause);
    text_in(
        locale,
        key!("main_window.error.feature_stays_off"),
        &[("reason", &reason)],
    )
}

/// Whether the pill runs with `capabilities`: selections are read and the pointer is seen on
/// the whole screen; without it no end tells where the pointer was (X11), so it would watch and
/// read for nothing.
fn starts_the_pill(capabilities: &toolcrab_platform::Capabilities) -> bool {
    capabilities.offers(Some(Capability::SelectionCopy))
        && capabilities.offers(Some(Capability::GlobalPointer))
}

#[cfg(test)]
mod tests {
    use super::*;
    use toolcrab_core::Logged;
    use toolcrab_core::testing::{capture_logs, logged_here};
    use toolcrab_platform::AwakeGuard;

    #[test]
    fn the_pill_starts_where_selections_are_read_and_the_pointer_is_seen() {
        use toolcrab_platform::{Capabilities, Support};
        let all = Capabilities::ALL;
        assert!(starts_the_pill(&all));
        for lacking in [Capability::SelectionCopy, Capability::GlobalPointer] {
            assert!(
                !starts_the_pill(&all.with(lacking, Support::Absent)),
                "{lacking:?}"
            );
        }
        assert!(!starts_the_pill(&Capabilities::NONE));
    }

    #[test]
    fn the_alert_says_each_cause_in_each_language() {
        assert_eq!(
            stays_off_in("en", Cause::DiskFull),
            "It stays off: the disk is full. Free some space, then try again."
        );
        for language in toolcrab_ui::i18n::LANGUAGES {
            let code = language.code;
            let texts = Cause::ALL.map(|cause| stays_off_in(code, cause));
            for (n, (cause, text)) in Cause::ALL.into_iter().zip(&texts).enumerate() {
                let reason = toolcrab_ui::fault::reason_in(code, cause);
                assert!(text.ends_with(&reason), "{code}: {text}");
                assert!(text.len() > reason.len(), "{code}: {text}");
                assert!(!text.contains("%{"), "{code}: {text}");
                assert!(!text.contains("main_window"), "{code}: {text}");
                assert!(!texts[..n].contains(text), "{code}: {text} twice");
                assert!(
                    code == "en" || *text != stays_off_in("en", cause),
                    "{text} untranslated in {code}"
                );
            }
        }
    }

    /// The timer, whose start the system refuses.
    struct Refused;

    impl Feature for Refused {
        fn id(&self) -> &'static str {
            toolcrab_timer::ID
        }

        fn start(&mut self) -> anyhow::Result<()> {
            let error = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "raw detail");
            Err(anyhow::Error::from(error).context("cannot open the store"))
        }

        fn stop(&mut self) {}
    }

    #[gpui::test]
    fn a_feature_that_does_not_start_gives_its_cause_and_an_agent_the_detail(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_component::init(cx);
            settings::store_for_test(cx, toolcrab_core::Settings::default());
            let mut registry = Registry::default();
            registry.register(Box::new(Refused));
            cx.set_global(Features(registry));
            let chain = "feature `timer` failed to start: cannot open the store: raw detail";

            let fault = set_feature_enabled(toolcrab_timer::ID, true, cx).unwrap_err();
            assert_eq!(fault.cause, Cause::NoPermission);
            assert_eq!(fault.reason, chain);
            assert!(!settings::get(cx).feature_enabled(toolcrab_timer::ID));
            assert!(set_feature_enabled(toolcrab_timer::ID, false, cx).is_ok());

            let on = Value::Bool(true);
            let answer = crate::settings_commands::change_by_user("features.timer", on, cx);
            assert_eq!(
                answer.unwrap_err().message,
                format!("`features.timer` did not start and stays off: {chain}")
            );
        });
    }

    /// One command per way a feature can answer.
    struct Answers;

    impl Feature for Answers {
        fn id(&self) -> &'static str {
            "demo"
        }

        fn start(&mut self) -> anyhow::Result<()> {
            Ok(())
        }

        fn stop(&mut self) {}

        fn commands(&self) -> Vec<toolcrab_core::CommandSpec> {
            ["demo.good", "demo.quiet", "demo.logged"]
                .map(|name| {
                    let effect = toolcrab_core::Effect::Changes;
                    toolcrab_core::CommandSpec::without_params(name, "Demo", effect)
                })
                .into()
        }

        fn handle(&mut self, command: Command) -> anyhow::Result<Value> {
            let error = anyhow::anyhow!("raw").context("it failed");
            match command.name.as_str() {
                "demo.good" => Ok(Value::Null),
                "demo.quiet" => Err(error),
                _ => {
                    log::warn!("the demo failed: {error:#}");
                    Err(Logged::mark(error))
                }
            }
        }
    }

    /// The lines this thread logs while `run` runs.
    fn lines_of(run: impl FnOnce()) -> Vec<String> {
        capture_logs();
        let before = logged_here().len();
        run();
        logged_here().split_off(before)
    }

    #[gpui::test]
    fn a_failure_from_the_apps_buttons_leaves_one_line_whoever_logs_it(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            let mut registry = Registry::default();
            registry.register(Box::new(Answers));
            assert!(registry.sync(&|_| true).is_empty());
            cx.set_global(Features(registry));
            let none = Value::Object(Default::default());
            let extra = serde_json::json!({ "secret": 1 });
            for (name, args, lines) in [
                ("demo.good", &none, &[][..]),
                ("demo.quiet", &none, &["demo.quiet: it failed: raw"][..]),
                ("demo.logged", &none, &["the demo failed: it failed: raw"]),
                (
                    "demo.logged",
                    &extra,
                    &["demo.logged refused its arguments"],
                ),
                (
                    "demo.none",
                    &none,
                    &["demo.none: unknown command `demo.none`"],
                ),
            ] {
                let command = Command::new(name, args.clone());
                let logged = lines_of(|| {
                    assert_eq!(dispatch(command, cx), name == "demo.good");
                });
                assert_eq!(logged, lines, "{name} {args}");
            }
        });
    }

    #[derive(Clone, Copy, Debug)]
    enum Start {
        Good,
        /// The system says no, logged as [`toolcrab_platform::keep_awake`] does.
        Refused,
        /// A real process that has ended by the first look.
        EndsAtOnce,
    }

    struct Held(Option<toolcrab_platform::ChildGuard>);

    impl toolcrab_awake::service::Spawner for Start {
        fn spawn(&self) -> anyhow::Result<Box<dyn toolcrab_awake::service::Child>> {
            let guard = match self {
                Self::Good => None,
                Self::Refused => {
                    log::warn!("keep awake did not start: denied");
                    anyhow::bail!("denied");
                }
                Self::EndsAtOnce => {
                    let mut ended = std::process::Command::new(std::env::current_exe()?)
                        .arg("--help")
                        .stdout(std::process::Stdio::null())
                        .spawn()?;
                    ended.wait()?;
                    Some(toolcrab_platform::ChildGuard::new(ended))
                }
            };
            Ok(Box::new(Held(guard)))
        }
    }

    impl toolcrab_awake::service::Child for Held {
        fn has_exited(&mut self) -> bool {
            self.0.as_mut().is_some_and(AwakeGuard::has_ended)
        }

        fn stop(&mut self) {}
    }

    /// Keep awake under the id of no module of the app, so nobody asks the real session whether
    /// it offers keep awake: a Windows test build never does.
    struct AwakeAnywhere(toolcrab_awake::AwakeFeature);

    impl AwakeAnywhere {
        const ID: &str = "demo";
        const SET: &str = "demo.set";
    }

    impl Feature for AwakeAnywhere {
        fn id(&self) -> &'static str {
            Self::ID
        }

        fn start(&mut self) -> anyhow::Result<()> {
            self.0.start()
        }

        fn stop(&mut self) {
            self.0.stop();
        }

        fn commands(&self) -> Vec<toolcrab_core::CommandSpec> {
            let mut specs = self.0.commands();
            specs.retain(|spec| spec.name == toolcrab_awake::SET);
            for spec in &mut specs {
                spec.name = Self::SET.into();
            }
            specs
        }

        fn handle(&mut self, command: Command) -> anyhow::Result<Value> {
            self.0
                .handle(Command::new(toolcrab_awake::SET, command.args))
        }
    }

    #[gpui::test]
    fn keep_awake_refused_leaves_one_line_whoever_asked(cx: &mut gpui::TestAppContext) {
        type Ask = fn(Command, &mut App) -> bool;
        let askers: [(&str, Ask); 3] = [
            ("a button", dispatch),
            ("the terminal", |command, cx| {
                let caller = toolcrab_core::CallerId {
                    kind: toolcrab_core::Caller::Cli,
                    agent: None,
                };
                crate::agent_log::dispatch(command, caller, cx).is_ok()
            }),
            ("an agent", |command, cx| {
                let caller = toolcrab_core::CallerId {
                    kind: toolcrab_core::Caller::Mcp,
                    agent: toolcrab_core::AgentLabel::new("codex"),
                };
                crate::agent_log::dispatch(command, caller, cx).is_ok()
            }),
        ];
        for (start, line) in [
            (Start::Good, None),
            (Start::Refused, Some("keep awake did not start: denied")),
            (Start::EndsAtOnce, Some("keep awake ended by itself: ")),
        ] {
            for (who, asks) in askers {
                cx.update(|cx| {
                    gpui_component::init(cx);
                    let mut settings = toolcrab_core::Settings::default();
                    let allowed = Some(toolcrab_core::setting::AgentPermission::ALLOWED);
                    toolcrab_core::setting::set_agent_permission(&mut settings, "codex", allowed);
                    settings::store_for_test(cx, settings);
                    let mut registry = Registry::default();
                    let awake = toolcrab_awake::AwakeFeature::with_spawner(Box::new(start));
                    registry.register(Box::new(AwakeAnywhere(awake)));
                    assert!(registry.sync(&|_| true).is_empty());
                    assert!(registry.is_running(AwakeAnywhere::ID));
                    cx.set_global(Features(registry));
                    let on = serde_json::json!({ "on": true });
                    let command = Command::new(AwakeAnywhere::SET, on);
                    let logged = lines_of(|| {
                        assert_eq!(asks(command, cx), line.is_none(), "{start:?} by {who}");
                    });
                    assert_eq!(
                        logged.len(),
                        line.iter().len(),
                        "{start:?} by {who}: {logged:?}"
                    );
                    if let Some(line) = line {
                        assert!(logged[0].starts_with(line), "{who}: {logged:?}");
                    }
                });
            }
        }
    }

    #[test]
    fn the_models_get_half_the_memory_and_no_limit_when_it_is_unknown() {
        for (memory, want) in [
            (None, u64::MAX),
            (Some(0), u64::MAX),
            (Some(1), 0),
            (Some(2), 1),
            (Some(7), 3),
            (Some(8 << 30), 4 << 30),
            (Some((16 << 30) + 1), 8 << 30),
            (Some(u64::MAX - 1), u64::MAX / 2),
            (Some(u64::MAX), u64::MAX / 2),
        ] {
            assert_eq!(memory_budget(memory), want, "{memory:?}");
        }
    }

    #[test]
    fn a_fresh_install_starts_with_this_machines_model_and_keeps_every_other_key() {
        let mut settings = toolcrab_core::Settings::default();
        settings.set_key(toolcrab_dictation::ID, "hotkey", "F5");
        fresh_defaults(&mut settings);
        let section = settings.other.get(toolcrab_dictation::ID).unwrap();
        assert_eq!(section.get("hotkey").and_then(|v| v.as_str()), Some("F5"));
        let model = section.get("model").and_then(|v| v.as_str());
        let memory = toolcrab_platform::machine_facts().memory;
        assert_eq!(model, toolcrab_dictation::fresh_model(memory));
    }

    #[test]
    fn the_pill_and_copy_on_select_press_through_one_engines_marks() {
        let (clipboard, (_, engine, _)) = clipboard_on_selections(&Notifier::default());
        let clipboards = clipboard.press_engine().expect("copy on select is wired");
        assert!(Arc::ptr_eq(&clipboards.marks(), &engine.marks()));
        let other = PressEngine::default();
        assert!(
            !Arc::ptr_eq(&other.marks(), &engine.marks()),
            "the check can fail"
        );
    }

    #[test]
    fn every_user_of_a_service_holds_the_one_the_app_built() {
        let services = Services::new(Notifier::default(), Ducking::default());
        let (text, dictation, read_aloud) = services.modules();
        assert!(text.service().same(&services.text));
        assert!(dictation.service().text().same(&services.text));
        assert!(dictation.service().same(&services.dictation));
        assert!(read_aloud.service().same(&services.read_aloud));

        let other = Services::new(Notifier::default(), Ducking::default());
        assert!(!other.text.same(&services.text), "the checks can fail");
        assert!(!other.dictation.same(&services.dictation));
        assert!(!other.read_aloud.same(&services.read_aloud));
    }

    #[test]
    fn a_built_service_gives_nothing_before_its_module_starts_it() {
        let services = Services::new(Notifier::default(), Ducking::default());
        let _modules = services.modules();
        assert!(services.dictation.handle().is_none());
        assert!(services.read_aloud.model().is_none());
        let read = services.read_aloud.read_text("Words.".into(), Vec::new());
        assert_eq!(read, None);
    }

    #[test]
    fn every_feature_has_its_ui_unless_it_is_listed_as_headless() {
        let app = all_features();
        let features: Vec<&str> = app.features.iter().map(|feature| feature.id()).collect();
        let uis: Vec<&str> = app.uis.iter().map(|ui| ui.id()).collect();
        let with_ui: Vec<&str> = features
            .iter()
            .copied()
            .filter(|id| !HEADLESS.contains(id))
            .collect();
        assert_eq!(uis, with_ui, "one UI per feature, in registration order");
        for id in HEADLESS {
            assert!(features.contains(&id), "{id}: headless but not registered");
            assert!(!uis.contains(&id), "{id}: headless but has a UI");
        }
    }
}
