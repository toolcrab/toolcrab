//! The launcher's [`FeatureUi`]: its section, its hotkey, the button that opens its window, the
//! attention item of an app or a file that did not open or an action that failed, and its settings
//! page.

use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::*;
use gpui::{AnyView, App, Context, Entity, Global, Subscription, Window};
use toolcrab_core::Settings;
use toolcrab_platform::Capability;
use toolcrab_ui::attention::{Item, Target, Tone};
use toolcrab_ui::clicks::OnFirstClick;
use toolcrab_ui::feature::{FeatureUi, HasUi, OnChange, QuickSpec, SectionContext, SectionSpec};
use toolcrab_ui::settings_page::{Control, Group, PageSpec, Row, Text};
use toolcrab_ui::{
    Lucide, Presentation, QuickItem, QuickShape, Section, ShowSection, host, hotkeys, key, t,
};

use super::logic::Layout;
use super::{Failure, LauncherModel, LauncherSection, Ran, folders};
use crate::service::files::search::FileSearch;
use crate::service::files::service::Files;
use crate::service::launcher::Launcher;
use crate::{ID, LauncherFeature, LauncherSettings};

/// The launcher as a GPUI entity, for the sections and attention.
pub struct LauncherUi(pub Entity<LauncherModel>);

impl Global for LauncherUi {}

/// The quick item that opens the launcher window. Not `launcher.open`: that command opens an app.
const QUICK_ID: &str = "launcher.window";

/// The tooltip of a button that opens the launcher window, with the launcher's hotkey as it
/// works now.
pub fn window_tooltip(cx: &App) -> String {
    tooltip(
        hotkeys::working_key(cx, ID),
        toolcrab_platform::capabilities().offers(Some(Capability::GlobalHotkeys)),
    )
}

/// `can_set`: this system can have a hotkey, so the text may send the user to its setting.
fn tooltip(key: Option<String>, can_set: bool) -> String {
    match key {
        Some(key) => t!("launcher.window.tooltip", key = key),
        None if can_set => t!("launcher.window.tooltip_no_hotkey"),
        None => t!("launcher.window.title"),
    }
}

struct QuickWindow;

impl Render for QuickWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        toolcrab_ui::quick_toggle(
            "quick-launcher-window",
            Lucide::Search,
            false,
            false,
            window_tooltip(cx),
        )
        .debug_selector(|| "quick-launcher-window".into())
        .on_first_click(|_, _, cx| host::open_launcher(cx))
    }
}

/// The launcher's UI, over the feature's shared state.
pub struct LauncherFeatureUi {
    launcher: Arc<Launcher>,
    files: Arc<Files>,
    file_search: Arc<FileSearch>,
}

/// Gives the file search the saved settings.
fn apply_folders(cx: &mut App) {
    let settings = host::section::<LauncherSettings>(cx, ID);
    if let Some(ui) = cx.try_global::<LauncherUi>() {
        let files = ui.0.read(cx).files.clone();
        settings.apply(&files);
    }
}

/// [`apply_folders`] after a change of the switch, which chooses the offered folders when it is
/// turned on before the user chose any.
fn apply_files(cx: &mut App) {
    if let Some(ui) = cx.try_global::<LauncherUi>() {
        let model = ui.0.clone();
        super::card::take_offered(&model, cx);
    }
    apply_folders(cx);
}

impl HasUi for LauncherFeature {
    fn ui(&self) -> Rc<dyn FeatureUi> {
        Rc::new(LauncherFeatureUi {
            launcher: self.launcher_handle(),
            files: self.files_handle(),
            file_search: self.file_search_handle(),
        })
    }
}

fn model(cx: &App) -> &Entity<LauncherModel> {
    &cx.global::<LauncherUi>().0
}

/// For when a window without the launcher's section became active: reads again the folders that the
/// system refused, or refused one below, as the section does itself. Nothing when none is refused
/// and none is in its first reading, or the feature has no model.
pub fn refresh_refused_folders(cx: &App) {
    if let Some(ui) = cx.try_global::<LauncherUi>() {
        ui.0.read(cx).refresh_refused_folders();
    }
}

/// Whether the system may be asking the user about a folder of the file search now
/// ([`Files::may_be_asking`], not the model's copy, which comes later). False when the feature has
/// no model.
pub fn may_be_asking(cx: &App) -> bool {
    let ui = cx.try_global::<LauncherUi>();
    ui.is_some_and(|ui| ui.0.read(cx).files.may_be_asking())
}

/// Whether [`may_be_asking`] became false last because the user did not answer in time
/// ([`Files::question_ended_by_age`]). False when the feature has no model.
pub fn question_ended_by_age(cx: &App) -> bool {
    let ui = cx.try_global::<LauncherUi>();
    ui.is_some_and(|ui| ui.0.read(cx).files.question_ended_by_age())
}

/// For when a panel that shows `view` closes although the user did not close it: during the first
/// reading of a folder that the system may ask about, when its question may be the cause, the text
/// typed there comes back at the next opening. Nothing when `view` is not the launcher's section.
pub fn keep_search_of(view: &AnyView, cx: &mut App) {
    let Ok(section) = view.clone().downcast::<LauncherSection>() else {
        return;
    };
    section.update(cx, |section, cx| {
        if !section.query.is_empty() && section.model.read(cx).may_have_asked() {
            section.keep_search(cx);
        }
    });
}

/// The folders of the file search that the system refuses, by the names the launcher's notice gives
/// them; `None` when none is refused, the search or the module is off, or the feature has no model.
pub fn refused_folder_names(cx: &App) -> Option<String> {
    let names = cx.try_global::<LauncherUi>()?.0.read(cx).refused_names(cx);
    (!names.is_empty()).then_some(names)
}

/// Opens the system's settings where the user allows Toolcrab to read the folders of
/// [`refused_folder_names`]. Nothing when the feature has no model.
pub fn open_folder_access(cx: &App) {
    if let Some(ui) = cx.try_global::<LauncherUi>() {
        ui.0.read(cx).open_folder_access();
    }
}

/// The height the section wants in the launcher window ([`Presentation::Centre`]) before its view
/// exists.
pub fn centre_height(cx: &App) -> f32 {
    first_height(Presentation::Centre, cx)
}

fn first_height(presentation: Presentation, cx: &App) -> f32 {
    let width = host::expected_width(cx, presentation, None);
    model(cx)
        .read(cx)
        .first_height(Layout::of(presentation), width, cx)
}

/// The launcher's item while what the user ran last from it failed: what it was and its title; the
/// number brings a dismissed item back at the next failure. Only the text drawn for the user names
/// a file: `attention.list`, which agents read, makes its own from the id and [`Item::file`].
pub fn failed_items(failed: Option<(Ran, &str, u64)>) -> Vec<Item> {
    let Some((ran, title, number)) = failed else {
        return Vec::new();
    };
    let (id, text) = match ran {
        Ran::App => (
            "launcher.open_failed",
            t!("attention.launcher.open_failed", file = title),
        ),
        Ran::Action => (
            "launcher.action_failed",
            t!("attention.launcher.action_failed", file = title),
        ),
        Ran::File => (
            // The key `attention.list` makes the text without a name from.
            key!("attention.launcher.file_failed").trim_start_matches("attention."),
            t!("attention.launcher.open_failed", file = title),
        ),
    };
    vec![Item {
        source: ID,
        id,
        count: None,
        file: (ran != Ran::File).then(|| title.to_string()),
        agent: None,
        tone: Tone::Error,
        text,
        target: Target::Tool(ID),
        activity: None,
        action: None,
        dismissible: true,
        version: Some(number.to_string()),
    }]
}

impl FeatureUi for LauncherFeatureUi {
    fn id(&self) -> &'static str {
        ID
    }

    fn init(&self, cx: &mut App) {
        super::init(cx);
    }

    fn hotkey(&self, cx: &App) -> Option<String> {
        Some(host::section::<LauncherSettings>(cx, ID).hotkey)
    }

    fn install(&self, cx: &mut App) {
        let (files, search) = (self.files.clone(), self.file_search.clone());
        let model = LauncherModel::with_files(self.launcher.clone(), files, search, cx);
        let folders = toolcrab_platform::user_folders();
        super::card::offer_existing(&model, folders, cx);
        cx.set_global(LauncherUi(model));
        apply_folders(cx);
    }

    fn section(&self) -> Option<SectionSpec> {
        Some(SectionSpec {
            title_key: key!("launcher.section.title"),
            icon: Lucide::LayoutGrid,
            shows_clipboard: false,
        })
    }

    fn hotkey_opens(&self) -> Presentation {
        Presentation::Centre
    }

    fn first_height(&self, cx: &App) -> f32 {
        first_height(Presentation::Popover, cx)
    }

    fn build_section(
        &self,
        at: &SectionContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Section> {
        let model = model(cx).clone();
        Some(super::section(
            model,
            at.close.clone(),
            at.presentation,
            window,
            cx,
        ))
    }

    fn quick_items(&self) -> Vec<QuickSpec> {
        vec![QuickSpec {
            id: QUICK_ID,
            title_key: key!("launcher.window.title"),
            rank: 5,
            default: true,
            actions: &["launcher_window.open"],
            needs: None,
            automatic_only: false,
        }]
    }

    fn build_quick(&self, ids: &[&str], _: &ShowSection, cx: &mut App) -> Vec<QuickItem> {
        if !ids.contains(&QUICK_ID) {
            return Vec::new();
        }
        vec![QuickItem {
            id: QUICK_ID,
            title_key: key!("launcher.window.title"),
            view: cx.new(|_| QuickWindow).into(),
            shape: QuickShape::TOGGLE,
        }]
    }

    fn attention_rank(&self) -> u32 {
        27
    }

    fn attention(&self, cx: &App) -> Vec<Item> {
        if !host::is_running(cx, ID) {
            return Vec::new();
        }
        let failed = &model(cx).read(cx).failed;
        failed_items(
            failed
                .as_ref()
                .map(|failure| (failure.ran, failure.title.as_str(), failure.number)),
        )
    }

    fn observe_attention(&self, on_change: OnChange, cx: &mut App) -> Option<Subscription> {
        let model = model(cx).clone();
        let mut told: Option<Failure> = model.read(cx).failed.clone();
        Some(cx.observe(&model, move |model, cx| {
            let failed = &model.read(cx).failed;
            if *failed != told {
                told = failed.clone();
                on_change(cx);
            }
        }))
    }

    fn settings(&self) -> Vec<toolcrab_core::setting::SettingSpec> {
        crate::settings()
    }

    fn settings_page(&self) -> Option<PageSpec> {
        Some(PageSpec {
            id: ID,
            label_key: key!("settings.pages.launcher"),
            icon: Lucide::LayoutGrid,
            rank: 37,
            groups: Rc::new(|settings, _| page_groups(settings)),
        })
    }

    fn live(&self, key: &str) -> Option<fn(&mut App)> {
        match key {
            "hotkey" => Some(toolcrab_ui::hotkeys::rebind),
            "files" => Some(apply_files),
            "folders" => Some(apply_folders),
            "recent" => Some(|_| {}),
            _ => None,
        }
    }
}

/// The `[launcher]` settings: the hotkey, where Toolcrab can have global ones, and the file
/// search with its folders and the files to continue with.
fn page_groups(settings: &Settings) -> Vec<Group> {
    let current = host::read_section::<LauncherSettings>(settings, ID)
        .0
        .hotkey;
    let shown = if current.trim().is_empty() {
        t!("settings.hotkeys.none")
    } else {
        current.clone()
    };
    vec![
        Group::new().row(
            Row::new(
                Text::SettingLabel("launcher.hotkey"),
                toolcrab_ui::hotkeys::field(ID, shown, current),
            )
            .description(toolcrab_ui::hotkeys::description(key!(
                "settings.launcher.hotkey_description"
            )))
            .needs(Some(Capability::GlobalHotkeys)),
        ),
        Group::new()
            .title(Text::Key(key!("launcher.section.files")))
            .row(
                Row::new(
                    Text::SettingLabel("launcher.files"),
                    Control::switch("launcher.files", |cx| {
                        host::section::<LauncherSettings>(cx, ID).files
                    }),
                )
                .description(Text::SettingDescription("launcher.files")),
            )
            .row(
                Row::new(
                    Text::SettingLabel("launcher.folders"),
                    Control::custom("launcher_folders", folders::render),
                )
                .description(Text::Key(key!("settings.launcher.folders_description")))
                .vertical(),
            )
            .row(
                Row::new(
                    Text::SettingLabel("launcher.recent"),
                    Control::switch("launcher.recent", |cx| {
                        host::section::<LauncherSettings>(cx, ID).recent
                    }),
                )
                .description(Text::SettingDescription("launcher.recent")),
            ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn the_button_names_the_hotkey_as_it_is_bound_now(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let unbound = window_tooltip(cx);
            for text in ["ctrl+opt+cmd+a", "cmd+shift+y"] {
                toolcrab_ui::testing::bind_hotkey(ID, text, cx);
                let key = hotkeys::shown_text(text).unwrap();
                assert_eq!(window_tooltip(cx), format!("Open the launcher ({key})"));
            }
            hotkeys::unregister(cx);
            assert_eq!(window_tooltip(cx), unbound);
        });
        assert_eq!(
            tooltip(None, true),
            "Open the launcher. Set a hotkey in Settings"
        );
        assert_eq!(tooltip(None, false), "Open the launcher");
    }

    #[gpui::test]
    fn the_quick_button_takes_the_first_click_of_a_row(cx: &mut gpui::TestAppContext) {
        #[derive(Default)]
        struct Opened(usize);
        impl Global for Opened {}

        cx.update(|cx| {
            gpui_component::init(cx);
            cx.set_global(host::Host {
                open_launcher: |cx| cx.default_global::<Opened>().0 += 1,
                ..toolcrab_ui::testing::quiet_host()
            });
        });
        let (_, cx) = cx.add_window_view(|_, _| QuickWindow);
        cx.run_until_parked();
        let button = cx.debug_bounds("quick-launcher-window").unwrap();
        for (click_count, opened) in [(2, 0), (3, 0), (1, 1), (2, 1), (3, 1), (1, 2)] {
            let position = button.center();
            cx.simulate_event(gpui::MouseDownEvent {
                position,
                click_count,
                ..Default::default()
            });
            cx.simulate_event(gpui::MouseUpEvent {
                position,
                click_count,
                ..Default::default()
            });
            let now = cx.update(|_, cx| cx.default_global::<Opened>().0);
            assert_eq!(now, opened, "{click_count}");
        }
    }

    #[test]
    fn a_failure_is_one_dismissible_error_that_comes_back_when_it_happens_again() {
        assert!(failed_items(None).is_empty());
        let first = &failed_items(Some((Ran::App, "Zed", 1)))[0];
        let again = &failed_items(Some((Ran::App, "Zed", 2)))[0];
        assert_eq!((first.tone, first.dismissible), (Tone::Error, true));
        assert_eq!(first.text, "Zed could not be opened");
        assert_eq!(first.key(), again.key());
        assert_ne!(first.state(), again.state());
        let action = &failed_items(Some((Ran::Action, "Next track", 3)))[0];
        assert_eq!(action.text, "“Next track” did not work");
        let file = &failed_items(Some((Ran::File, "Taxes.pdf", 4)))[0];
        assert_eq!(file.text, "Taxes.pdf could not be opened");
        assert_eq!((file.id, &file.file), ("launcher.file_failed", &None));
    }

    #[test]
    fn every_setting_applies_live() {
        let ui = LauncherFeature::default().ui();
        for spec in ui.settings() {
            assert!(ui.live(spec.key).is_some(), "{}", spec.key);
        }
        for key in ["", "Hotkey", "hotkeys", "folder"] {
            assert!(ui.live(key).is_none(), "{key}");
        }
    }

    #[gpui::test]
    fn the_folders_reach_the_file_search_at_start_and_live(cx: &mut gpui::TestAppContext) {
        use toolcrab_ui::testing::TestSettings;
        cx.executor().allow_parking();
        let feature = LauncherFeature::default();
        let (ui, files) = (feature.ui(), feature.files_handle());
        let folder = std::path::PathBuf::from("/toolcrab no such folder, 1");
        cx.update(|cx| {
            let mut settings = Settings::default();
            settings.set_key(ID, "files", true);
            settings.set_key(ID, "folders", vec![folder.to_str().unwrap().to_string()]);
            cx.set_global(TestSettings(settings));
            cx.set_global(folders::tests::storing_host());
            ui.install(cx);
        });
        files.start();
        assert_eq!(files.folders()[0].chosen, folder);
        for on in [false, true] {
            cx.update(|cx| {
                let groups = page_groups(host::settings(cx));
                let mut rows = groups.into_iter().flat_map(|group| group.rows);
                let row = rows.find(|row| row.setting() == Some("launcher.files"));
                let Control::Switch {
                    setting,
                    read,
                    write,
                } = row.unwrap().control
                else {
                    panic!("not a switch");
                };
                host::store(setting, write(on, cx), cx);
                assert_eq!(read(cx), on);
            });
            assert_eq!(files.folders().len(), usize::from(on));
        }
        cx.update(|cx| host::store("launcher.folders", serde_json::json!([]), cx));
        assert!(files.folders().is_empty());
        files.stop();
    }

    #[gpui::test]
    fn the_switch_chooses_the_offered_folders_once_and_its_off_stays(
        cx: &mut gpui::TestAppContext,
    ) {
        use toolcrab_platform::UserFolders;
        use toolcrab_ui::testing::TestSettings;
        cx.executor().allow_parking();
        let root = std::env::temp_dir().join("toolcrab no such home");
        let known = UserFolders {
            desktop: Some(root.join("Desktop")),
            documents: None,
            downloads: Some(root.join("Downloads")),
        };
        let offered = Some(vec![root.join("Desktop"), root.join("Downloads")]);
        let offer = |folders: &UserFolders, cx: &mut App| {
            let model = model(cx).clone();
            model.update(cx, |model, _| model.offer_folders(folders));
        };
        let open = |cx: &mut App| {
            let model = model(cx).clone();
            crate::ui::card::take_offered(&model, cx);
        };
        let turn = |on: bool, cx: &mut App| {
            host::store("launcher.files", serde_json::json!(on), cx);
        };
        let now = |cx: &App| {
            let settings = host::section::<LauncherSettings>(cx, ID);
            (settings.files, settings.folders)
        };
        cx.update(|cx| {
            let mut on = Settings::default();
            on.set_key(ID, "files", true);
            cx.set_global(TestSettings(on));
            cx.set_global(folders::tests::storing_host());
            LauncherFeature::default().ui().install(cx);
            offer(&known, cx);
            assert_eq!(now(cx), (true, None), "a start stores nothing");

            cx.set_global(TestSettings(Settings::default()));
            turn(true, cx);
            assert_eq!(now(cx), (true, offered.clone()));
            turn(false, cx);
            open(cx);
            assert_eq!(now(cx), (false, offered.clone()));

            cx.set_global(TestSettings(Settings::default()));
            offer(&UserFolders::default(), cx);
            turn(true, cx);
            assert_eq!(now(cx), (true, None));
            turn(false, cx);
            offer(&known, cx);
            open(cx);
            assert_eq!(now(cx), (false, None), "switched off by the user");

            cx.set_global(TestSettings(Settings::default()));
            cx.global_mut::<host::Host>().config_unread = |_| true;
            turn(true, cx);
            assert_eq!(now(cx), (true, None), "the config is not known");
            turn(false, cx);
            cx.global_mut::<host::Host>().config_unread = |_| false;
            turn(true, cx);
            assert_eq!(now(cx), (true, offered.clone()));
        });
    }

    #[gpui::test]
    fn the_page_switches_the_files_to_continue_with(cx: &mut gpui::TestAppContext) {
        use toolcrab_ui::testing::TestSettings;
        cx.update(|cx| {
            cx.set_global(TestSettings(Settings::default()));
            cx.set_global(folders::tests::storing_host());
            let mut rows = (page_groups(host::settings(cx)).into_iter()).flat_map(|g| g.rows);
            let row = rows.find(|row| row.setting() == Some("launcher.recent"));
            let row = row.expect("the page has the switch");
            assert_eq!(
                row.description,
                Some(Text::SettingDescription("launcher.recent"))
            );
            let Control::Switch {
                setting,
                read,
                write,
            } = row.control
            else {
                panic!("not a switch");
            };
            assert!(read(cx), "on by default");
            for on in [false, true] {
                host::store(setting, write(on, cx), cx);
                assert_eq!(read(cx), on);
                assert_eq!(host::section::<LauncherSettings>(cx, ID).recent, on);
            }
        });
    }

    #[test]
    fn the_files_to_continue_with_are_explained_in_every_language() {
        use toolcrab_ui::i18n::{LANGUAGES, messages};
        let texts = |language: &str| {
            let messages = messages(language);
            ["label", "description"].map(|part| {
                let key = format!("settings.specs.launcher.recent.{part}");
                let text = messages.get(&key).cloned().unwrap_or_default();
                assert!(!text.is_empty(), "{key} in {language}");
                text
            })
        };
        let english = texts("en");
        for language in LANGUAGES.iter().filter(|language| language.code != "en") {
            let own = texts(language.code);
            assert!(own[0] != english[0] && own[1] != english[1], "{own:?}");
            assert!(own[1].contains('5'), "{}", own[1]);
        }
    }

    #[test]
    fn the_hotkey_row_goes_where_there_are_no_global_hotkeys() {
        use toolcrab_platform::{Capabilities, Support};
        use toolcrab_ui::settings_page::offered;
        let groups = || page_groups(&Settings::default());
        let count = offered(groups(), &Capabilities::ALL).len();
        let without = Capabilities::ALL.with(Capability::GlobalHotkeys, Support::Absent);
        let left = offered(groups(), &without);
        assert_eq!(left.len(), count - 1);
        let settings = left.iter().flat_map(|group| &group.rows).map(Row::setting);
        assert!(settings.eq(["launcher.files", "launcher.folders", "launcher.recent"].map(Some)));
    }
}
