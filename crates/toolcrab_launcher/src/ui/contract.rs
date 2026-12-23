//! The launcher's `FeatureUi`: its section, its hotkey, the attention item of an app that did
//! not open or an action that failed, and its settings page.

use std::rc::Rc;
use std::sync::Arc;

use gpui::{App, Entity, Global, Subscription, Window};
use toolcrab_core::Settings;
use toolcrab_platform::Capability;
use toolcrab_ui::attention::{Item, Target, Tone};
use toolcrab_ui::feature::{FeatureUi, HasUi, OnChange, SectionContext, SectionSpec};
use toolcrab_ui::settings_page::{Control, Group, PageSpec, Row, Text};
use toolcrab_ui::{Lucide, Presentation, Section, host, key, t};

use super::logic::Layout;
use super::{Failure, LauncherModel, folders};
use crate::service::SourceId;
use crate::service::files::search::FileSearch;
use crate::service::files::service::Files;
use crate::service::launcher::Launcher;
use crate::{ID, LauncherFeature, LauncherSettings};

/// The launcher as a GPUI entity, for the sections and attention.
pub struct LauncherUi(pub Entity<LauncherModel>);

impl Global for LauncherUi {}

/// The launcher's UI, over the feature's shared state.
pub struct LauncherFeatureUi {
    launcher: Arc<Launcher>,
    files: Arc<Files>,
    file_search: Arc<FileSearch>,
}

/// Gives the file search the saved settings (at start and after every change).
fn apply_folders(cx: &mut App) {
    let settings = host::section::<LauncherSettings>(cx, ID);
    if let Some(ui) = cx.try_global::<LauncherUi>() {
        let files = ui.0.read(cx).files.clone();
        settings.apply(&files);
    }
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

/// The height the section wants in the launcher window (`Presentation::Centre`) before its view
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

/// The launcher's item while the last app or action the user ran from it failed: its source and
/// title; the number brings a dismissed item back at the next failure.
pub fn failed_items(failed: Option<(SourceId, &str, u64)>) -> Vec<Item> {
    let Some((source, title, number)) = failed else {
        return Vec::new();
    };
    let (id, text) = match source {
        SourceId::Apps => (
            "launcher.open_failed",
            t!("attention.launcher.open_failed", file = title),
        ),
        SourceId::Actions => (
            "launcher.action_failed",
            t!("attention.launcher.action_failed", file = title),
        ),
    };
    vec![Item {
        source: ID,
        id,
        count: None,
        file: Some(title.to_string()),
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
                .map(|failure| (failure.source, failure.title.as_str(), failure.number)),
        )
    }

    fn observe_attention(&self, on_change: OnChange, cx: &mut App) -> Option<Subscription> {
        let model = model(cx).clone();
        // The model also changes with every icon that came.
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
            "files" | "folders" => Some(apply_folders),
            _ => None,
        }
    }
}

/// The `[launcher]` settings: the hotkey, where Toolcrab can have global ones, and the file
/// search with its folders.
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
            ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_is_one_dismissible_error_that_comes_back_when_it_happens_again() {
        assert!(failed_items(None).is_empty());
        let first = &failed_items(Some((SourceId::Apps, "Zed", 1)))[0];
        let again = &failed_items(Some((SourceId::Apps, "Zed", 2)))[0];
        assert_eq!((first.tone, first.dismissible), (Tone::Error, true));
        assert_eq!(first.text, "Zed could not be opened");
        assert_eq!(first.key(), again.key());
        assert_ne!(first.state(), again.state());
        let action = &failed_items(Some((SourceId::Actions, "Next track", 3)))[0];
        assert_eq!(action.text, "“Next track” did not work");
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
        // The file search works on threads of its own.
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
        assert!(settings.eq([Some("launcher.files"), Some("launcher.folders")]));
    }
}
