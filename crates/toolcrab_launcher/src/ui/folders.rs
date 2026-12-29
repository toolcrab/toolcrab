//! The folders row of the settings page: one line per chosen folder, in the order of the
//! setting, with its state, a Stop button while it is read for the first time and a remove
//! button; under them Add folder, Refresh for all and what is not searched.

use std::path::{Path, PathBuf};

use gpui::prelude::*;
use gpui::{AnyElement, App, Div, PathPromptOptions, SharedString, Window, div};
use gpui_component::button::Button;
use gpui_component::setting::RenderOptions;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Disableable, Sizable, h_flex, v_flex};
use serde_json::json;
use toolcrab_ui::clicks::OnFirstClick;
use toolcrab_ui::{Lucide, host, i18n, icon_button, key, t, tn};

use super::card::{is_undecided, name, turn_on};
use super::contract::LauncherUi;
use super::{logic, refused};
use crate::service::files::MAX_ENTRIES;
use crate::service::files::roots::FolderState;
use crate::service::files::service::FolderStatus;
use crate::service::files::skip::{Os, SkipRule};
use crate::{ID, LauncherSettings};

/// `number` with its digits in groups of three.
fn grouped(number: usize) -> String {
    let digits = number.to_string();
    let mut text = String::new();
    for (place, digit) in digits.chars().enumerate() {
        if place > 0 && (digits.len() - place).is_multiple_of(3) {
            text.push('\u{202f}');
        }
        text.push(digit);
    }
    text
}

/// What the user reads under a folder's path: one line, then one for each of what is missing
/// and what is still searched. A refused folder inside one of `guarded` goes by the name of that one.
fn state_text(status: &FolderStatus, guarded: &[PathBuf]) -> String {
    let (entries, number) = (status.entries as u64, grouped(status.entries));
    let state = match &status.state {
        FolderState::Waiting => t!("settings.launcher.folder.waiting"),
        FolderState::Reading => {
            tn!("settings.launcher.folder.reading", entries, number = number)
        }
        FolderState::Ready => tn!("settings.launcher.folder.ready", entries, number = number),
        FolderState::Stopped => t!("settings.launcher.folder.stopped"),
        FolderState::PrivacyRefused => {
            let itself = std::slice::from_ref(&status.chosen);
            match logic::named_as_guarded(itself, guarded) {
                named if named == itself => t!("settings.launcher.folder.privacy_refused"),
                named => {
                    let locale = i18n::locale();
                    refused::sentence(&refused::names(&named, &locale), &locale)
                }
            }
        }
        FolderState::NoRights => t!("settings.launcher.folder.no_rights"),
        FolderState::NotConnected => t!("settings.launcher.folder.not_connected"),
        FolderState::NotAnswering => t!("settings.launcher.folder.not_answering"),
        FolderState::NotAFolder => t!("settings.launcher.folder.not_a_folder"),
        FolderState::NotDownloaded => t!("settings.launcher.folder.not_downloaded"),
        FolderState::SameAs(other) => {
            t!("settings.launcher.folder.same_as", path = other.display())
        }
        FolderState::Inside(other) => {
            t!("settings.launcher.folder.inside", path = other.display())
        }
    };
    let mut lines = vec![state];
    if !status.refused.is_empty() {
        let names = refused::names(&status.refused, &i18n::locale());
        lines.push(t!(
            "settings.launcher.folder.privacy_refused_inside",
            names = names
        ));
    }
    if matches!(status.state, FolderState::Waiting | FolderState::Reading) {
        return lines.join("\n");
    }
    if status.state != FolderState::Ready && status.entries > 0 {
        lines.push(t!("settings.launcher.folder.kept"));
    }
    if status.cut {
        let limit = grouped(MAX_ENTRIES);
        lines.push(t!("settings.launcher.folder.cut", limit = limit));
    }
    lines.join("\n")
}

/// Whether the folder has been read, so that a reading of it is not its first; `before` is the
/// answer for its last state. While [`FolderState::Reading`], [`FolderStatus::entries`] does not
/// tell. An empty folder stays read while it is read again, but one whose files are gone from the
/// index is read anew.
pub(super) fn was_read(before: bool, status: &FolderStatus) -> bool {
    match status.state {
        FolderState::Ready => true,
        FolderState::Reading => before && status.is_in_index,
        FolderState::Waiting if before && status.is_in_index => true,
        _ => status.entries > 0,
    }
}

fn chosen(cx: &App) -> Vec<PathBuf> {
    let settings = host::section::<LauncherSettings>(cx, ID);
    settings.folders.unwrap_or_default()
}

/// Takes `path` out of the setting. Compared as text: a `Path` equals one with a `/` at its end,
/// which is another entry of the setting.
fn remove(path: &Path, cx: &mut App) {
    let mut left = chosen(cx);
    left.retain(|other| other.as_os_str() != path.as_os_str());
    host::store("launcher.folders", json!(left), cx);
}

/// Takes `folders` out of the setting in every spelling, as the file search counts `/a` and `/a/` as
/// one folder. Not to be called in an update of a view: the host may look at any section.
pub(super) fn remove_all(folders: &[PathBuf], cx: &mut App) {
    let mut left = chosen(cx);
    let count = left.len();
    left.retain(|other| !folders.contains(other));
    if left.len() < count {
        host::store("launcher.folders", json!(left), cx);
    }
}

/// `old` with each of `picked` that is not in it yet; `None` when there is none. A path with a `/`
/// at its end is the same folder here. One that the setting cannot hold is left out: a relative
/// one makes it refuse the whole list, and one that is not Unicode has no JSON.
pub(super) fn with_added(old: &[PathBuf], picked: Vec<PathBuf>) -> Option<Vec<PathBuf>> {
    let mut list = old.to_vec();
    for path in picked {
        if path.is_absolute() && path.to_str().is_some() && !list.contains(&path) {
            list.push(path);
        }
    }
    (list.len() > old.len()).then_some(list)
}

/// Opens the system's folder window and adds what the user picks there.
fn pick(cx: &mut App) {
    let answer = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: true,
        prompt: Some(t!("settings.launcher.picker_add").into()),
    });
    cx.spawn(async move |cx| {
        let answer = answer.await.unwrap_or_else(|gone| Err(gone.into()));
        cx.update(|cx| take_answer(answer, cx));
    })
    .detach();
}

/// The user's own folders that an opening of the launcher would choose.
fn offered(cx: &App) -> Vec<PathBuf> {
    let ui = cx.try_global::<LauncherUi>();
    ui.map(|ui| ui.0.read(cx).offered.clone())
        .unwrap_or_default()
}

/// Takes the answer of the folder window; `None` when the user closed it. A first list also gets
/// the folders that an opening would have chosen, as it takes that choice away. The search is
/// turned on unless `launcher.files` is in the config.
///
/// Decision record: `docs/adr/0048-launcher-no-paths-in-log.md`.
fn take_answer(answer: anyhow::Result<Option<Vec<PathBuf>>>, cx: &mut App) {
    if answer.is_err() {
        log::warn!("the system could not open the window to choose a folder");
    }
    if let Some(ui) = cx.try_global::<LauncherUi>() {
        let model = ui.0.clone();
        model.update(cx, |model, cx| model.set_picker_failed(answer.is_err(), cx));
    }
    let picked = answer.ok().flatten().unwrap_or_default();
    let Some(picked) = with_added(&[], picked) else {
        return;
    };
    let is_absent = |key| !host::config_unread(cx) && !host::settings(cx).has_key(ID, key);
    let (is_first, is_new_search) = (is_absent("folders"), is_absent("files"));
    let mut added = if is_first { offered(cx) } else { Vec::new() };
    added.extend(picked);
    if let Some(list) = with_added(&chosen(cx), added) {
        host::store("launcher.folders", json!(list), cx);
    }
    if is_new_search {
        turn_on(cx);
    }
}

/// Names the folders that the first opening of the launcher will choose; `None` when it will choose
/// none.
fn upcoming(cx: &App) -> Option<String> {
    if !is_undecided(cx) {
        return None;
    }
    let folders = offered(cx);
    (!folders.is_empty()).then(|| upcoming_text(&folders, &i18n::locale()))
}

fn upcoming_text(folders: &[PathBuf], locale: &str) -> String {
    let names: Vec<String> = folders.iter().map(|folder| name(folder)).collect();
    let names = names.join(", ");
    i18n::text_in(
        locale,
        key!("settings.launcher.upcoming_folders"),
        &[("names", &names)],
    )
}

/// What stands in place of the folders while none is chosen.
fn no_folders(text: String, cx: &App) -> Div {
    div()
        .w_full()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(text)
}

fn skip_text(rule: SkipRule) -> String {
    match rule {
        SkipRule::Hidden => t!("settings.launcher.skip.hidden"),
        SkipRule::Link => t!("settings.launcher.skip.link"),
        SkipRule::NodeModules => t!("settings.launcher.skip.node_modules"),
        SkipRule::CargoTarget => t!("settings.launcher.skip.cargo_target"),
        SkipRule::HomeLibrary => t!("settings.launcher.skip.home_library"),
        SkipRule::HomeSnap => t!("settings.launcher.skip.home_snap"),
        SkipRule::SystemVolumes => t!("settings.launcher.skip.system_volumes"),
        SkipRule::MediaLibrary => t!("settings.launcher.skip.media_library"),
        SkipRule::Package => t!("settings.launcher.skip.package"),
        SkipRule::NotDownloaded => t!("settings.launcher.skip.not_downloaded"),
    }
}

/// What the search leaves out on `os`: the rules of the walk, then the mounts it does not enter.
fn skipped_text(os: Os) -> String {
    let rules: Vec<String> = SkipRule::all(os).iter().copied().map(skip_text).collect();
    let rules = t!("settings.launcher.skipped", rules = rules.join(" · "));
    format!("{rules}\n{}", t!("settings.launcher.skipped_mounts"))
}

fn picker_failed_text() -> String {
    let text = t!("settings.launcher.picker_failed");
    if cfg!(target_os = "linux") {
        format!("{text} {}", t!("settings.launcher.picker_portal"))
    } else {
        text
    }
}

fn note(text: String, cx: &App) -> Div {
    div()
        .w_full()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(text)
}

/// Folder `i` of the setting; `status` is `None` while it is not searched.
///
/// Decision record: `docs/adr/0040-launcher-double-click.md`.
fn line(
    i: usize,
    path: PathBuf,
    status: Option<&FolderStatus>,
    stops: bool,
    guarded: &[PathBuf],
    cx: &App,
) -> AnyElement {
    let has_refused = status.is_some_and(|status| {
        status.state == FolderState::PrivacyRefused || !status.refused.is_empty()
    });
    let label = SharedString::from(path.display().to_string());
    let full = label.clone();
    let stopped = path.clone();
    let stop_id = SharedString::from(format!("launcher-folder-stop-{label}"));
    let remove_id = SharedString::from(format!("launcher-folder-remove-{label}"));
    h_flex()
        .w_full()
        .gap_2()
        .items_center()
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .id(("launcher-folder", i))
                        .w_full()
                        .truncate()
                        .text_sm()
                        .tooltip(move |window, cx| {
                            Tooltip::new(toolcrab_ui::tooltip::text(full.clone())).build(window, cx)
                        })
                        .child(label),
                )
                .children(status.map(|status| note(state_text(status, guarded), cx)))
                .when(has_refused, |text| {
                    let selector = format!("launcher-folder-access-{i}");
                    let button = refused::access_button(("launcher-folder-access", i), cx)
                        .debug_selector(|| selector)
                        .small()
                        .on_first_click(|_, _, cx| super::contract::open_folder_access(cx));
                    text.child(h_flex().pt_1().child(button))
                }),
        )
        .when(stops, |line| {
            line.child(
                Button::new(stop_id)
                    .debug_selector(move || format!("launcher-folder-stop-{i}"))
                    .small()
                    .flex_none()
                    .label(t!("settings.launcher.stop"))
                    .on_first_click(move |_, _, cx| {
                        if let Some(ui) = cx.try_global::<LauncherUi>() {
                            ui.0.read(cx).stop_reading(&stopped);
                        }
                    }),
            )
        })
        .child(
            icon_button(remove_id, Lucide::X, t!("settings.launcher.remove_folder"))
                .debug_selector(move || format!("launcher-folder-remove-{i}"))
                .flex_none()
                .on_first_click(move |_, _, cx| remove(&path, cx)),
        )
        .into_any_element()
}

/// The row's control. It reads the model, so a changed state draws it again.
pub(super) fn render(_: &RenderOptions, _: &mut Window, cx: &mut App) -> AnyElement {
    let folders = chosen(cx);
    let is_empty = folders.is_empty();
    let model = cx.try_global::<LauncherUi>().map(|ui| ui.0.read(cx));
    let is_searched = model.is_some_and(|model| !model.folders().is_empty());
    let picker_failed = model.is_some_and(|model| model.picker_failed);
    let guarded = model.map(|model| model.files.guarded()).unwrap_or_default();
    let lines: Vec<AnyElement> = folders
        .into_iter()
        .enumerate()
        .map(|(i, path)| {
            let status = model.and_then(|model| model.shown_folder(&path));
            let is_refused =
                (status.as_ref()).is_some_and(|status| status.state == FolderState::PrivacyRefused);
            let stops = !is_refused && model.is_some_and(|model| model.is_first_reading(&path));
            line(i, path, status.as_ref(), stops, &guarded, cx)
        })
        .collect();
    v_flex()
        .w_full()
        .gap_2()
        .when(is_empty, |control| {
            control.child(match upcoming(cx) {
                Some(text) => {
                    no_folders(text, cx).debug_selector(|| "launcher-folders-upcoming".into())
                }
                None => no_folders(t!("settings.launcher.no_folders"), cx),
            })
        })
        .children(lines)
        .child(
            h_flex()
                .gap_2()
                .child(
                    Button::new("launcher-folders-add")
                        .debug_selector(|| "launcher-folders-add".into())
                        .small()
                        .label(t!("settings.launcher.add_folder"))
                        .on_first_click(|_, _, cx| pick(cx)),
                )
                .when(!is_empty, |buttons| {
                    buttons.child(
                        Button::new("launcher-folders-refresh")
                            .debug_selector(|| "launcher-folders-refresh".into())
                            .small()
                            .label(t!("settings.launcher.refresh"))
                            .disabled(!is_searched)
                            .on_first_click(|_, _, cx| {
                                if let Some(ui) = cx.try_global::<LauncherUi>() {
                                    ui.0.clone().update(cx, |model, _| model.refresh_folders());
                                }
                            }),
                    )
                }),
        )
        .when(picker_failed, |control| {
            control.child(
                note(picker_failed_text(), cx)
                    .debug_selector(|| "launcher-folders-picker-failed".into()),
            )
        })
        .child(
            note(skipped_text(Os::HERE), cx).debug_selector(|| "launcher-folders-skipped".into()),
        )
        .into_any_element()
}

#[cfg(test)]
pub(super) mod tests {
    use std::cell::Cell;
    use std::rc::Rc;
    use std::sync::Arc;
    use std::thread;
    use std::time::{Duration, Instant};

    use gpui::{
        Context, Global, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, TestAppContext,
        VisualTestContext,
    };
    use serde_json::Value;
    use toolcrab_core::testing::TempDir;
    use toolcrab_core::{Settings, setting};
    use toolcrab_platform::UserFolders;
    use toolcrab_ui::feature::HasUi;
    use toolcrab_ui::follow::UPDATE_GAP;
    use toolcrab_ui::host::Host;
    use toolcrab_ui::testing::{TestSettings, quiet_host};

    use super::*;
    use crate::LauncherFeature;
    use crate::service::files::search::FileSearch;
    use crate::service::files::service::Files;
    use crate::service::files::service::tests::FakeDisk;
    use crate::service::launcher::Launcher;
    use crate::service::launcher::tests::{FakeSystem, PATIENCE, wait_for};
    use crate::ui::LauncherModel;

    /// How often `storing_host` stored.
    #[derive(Default)]
    struct Stores(usize);

    impl Global for Stores {}

    /// Stores into `TestSettings` and applies at once, as the app's host does.
    pub(in crate::ui) fn storing_host() -> Host {
        fn store(name: &str, value: Value, cx: &mut App) {
            cx.default_global::<Stores>().0 += 1;
            let specs = crate::settings();
            let spec = specs.iter().find(|spec| spec.name() == name).unwrap();
            let settings = &mut cx.global_mut::<TestSettings>().0;
            setting::put(settings, spec, &value).unwrap();
            LauncherFeature::default().ui().live(spec.key).unwrap()(cx);
        }
        Host {
            store,
            ..quiet_host()
        }
    }

    fn status(state: FolderState, entries: usize, cut: bool) -> FolderStatus {
        FolderStatus {
            chosen: "/chosen".into(),
            state,
            entries,
            cut,
            added: 0,
            is_in_index: false,
            is_still_refused: false,
            refused: Vec::new(),
        }
    }

    #[test]
    fn every_state_has_a_text_of_its_own() {
        use FolderState::*;
        let text = |state, entries, cut| state_text(&status(state, entries, cut), &[]);
        let refused = "macOS blocks access to this folder. Press the button, find Toolcrab in the \
                       list and allow it.";
        let gone = "Not found: it was deleted, or its disk is not connected.";
        for (state, expected) in [
            (Waiting, "Waiting to be read"),
            (Reading, "Reading: 0 items so far"),
            (Ready, "Ready: 0 items"),
            (
                Stopped,
                "Stopped: nothing in this folder is searched. Refresh reads it.",
            ),
            (PrivacyRefused, refused),
            (NoRights, "You do not have the rights to read this folder."),
            (NotConnected, gone),
            (
                NotAnswering,
                "Not answering: the disk or the network may be slow.",
            ),
            (NotAFolder, "This is not a folder."),
            (
                NotDownloaded,
                "Still in the cloud: download this folder first; it is read again when you open \
                 the launcher.",
            ),
            (SameAs("/a, b".into()), "The same folder as /a, b"),
            (Inside("/Мої".into()), "Searched as a part of /Мої"),
        ] {
            assert_eq!(text(state, 0, false), expected);
        }
        assert_eq!(text(Reading, 1, false), "Reading: 1 item so far");
        assert_eq!(
            text(Reading, 12_345, true),
            "Reading: 12\u{202f}345 items so far"
        );
        assert_eq!(text(Waiting, 7, true), "Waiting to be read");
        assert_eq!(text(Ready, 1, false), "Ready: 1 item");
        let cut = "Some files are missing: all folders together have more than \
                   1\u{202f}000\u{202f}000 items.";
        let kept = "The files from the last reading are still searched.";
        assert_eq!(text(Ready, 999, true), format!("Ready: 999 items\n{cut}"));
        assert_eq!(text(NotConnected, 3, false), format!("{gone}\n{kept}"));
        assert_eq!(
            text(NotConnected, 3, true),
            format!("{gone}\n{kept}\n{cut}")
        );
    }

    #[test]
    fn a_folder_counts_as_read_once_it_was_ready_or_has_files() {
        use FolderState::*;
        let read_in = |before, state, entries, is_in_index| {
            let status = status(state, entries, false);
            was_read(
                before,
                &FolderStatus {
                    is_in_index,
                    ..status
                },
            )
        };
        let read = |before, state, entries| read_in(before, state, entries, true);
        assert!(read(false, Ready, 0), "an empty folder");
        assert!(!read(false, Reading, 9), "the count of the first reading");
        assert!(read(true, Reading, 0));
        assert!(!read(false, Waiting, 0) && read(false, Waiting, 9));
        assert!(read(true, Waiting, 0), "an empty folder again");
        assert!(!read_in(true, Waiting, 0, false), "its files are gone");
        assert!(!read_in(true, Reading, 9, false), "chosen anew");
        assert!(!read(true, Stopped, 0) && read(false, NotConnected, 9));
    }

    /// The control alone in a window.
    struct Page;

    impl Render for Page {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let control = render(&RenderOptions::new(), window, cx);
            div().size_full().child(control)
        }
    }

    struct Rig {
        system: FakeSystem,
        disk: FakeDisk,
        files: Arc<Files>,
        dir: TempDir,
        /// How often the model woke an observer.
        woken: Rc<Cell<usize>>,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            self.files.stop();
            self.disk.set(|world| world.stuck_walks.clear());
        }
    }

    impl Rig {
        /// The service runs, the search is off, and `folders` (made on the disk, one file in
        /// each) and `others` are chosen.
        fn open<'a>(
            name: &str,
            folders: &[&str],
            others: &[&str],
            cx: &'a mut TestAppContext,
        ) -> (Self, &'a mut VisualTestContext) {
            cx.executor().allow_parking();
            let (disk, dir) = (FakeDisk::default(), TempDir::new(name));
            let system = FakeSystem::default();
            let launcher = Arc::new(Launcher::new(Box::new(system.clone())));
            let files = Arc::new(Files::new(Box::new(disk.clone())));
            files.start();
            let mut paths: Vec<String> = Vec::new();
            for folder in folders {
                let path = dir.join(folder);
                std::fs::create_dir_all(&path).unwrap();
                std::fs::write(path.join("file"), "").unwrap();
                paths.push(path.to_str().unwrap().into());
            }
            paths.extend(others.iter().map(ToString::to_string));
            let woken = Rc::new(Cell::new(0));
            cx.update(|cx| {
                gpui_component::init(cx);
                let mut settings = Settings::default();
                settings.set_key(ID, "folders", paths);
                cx.set_global(TestSettings(settings));
                cx.set_global(storing_host());
                let search = FileSearch::new(launcher.clone(), files.clone());
                let model =
                    LauncherModel::with_files(launcher, files.clone(), Arc::new(search), cx);
                let count = woken.clone();
                cx.observe(&model, move |_, _| count.set(count.get() + 1))
                    .detach();
                cx.set_global(LauncherUi(model));
            });
            let (_, window) = cx.add_window_view(|_, _| Page);
            let rig = Self {
                system,
                disk,
                files,
                dir,
                woken,
            };
            (rig, window)
        }

        fn walks(&self) -> usize {
            self.disk.get(|world| world.walks.len())
        }
    }

    fn turn(on: bool, cx: &mut VisualTestContext) {
        cx.update(|_, cx| host::store("launcher.files", json!(on), cx));
    }

    fn states(cx: &mut VisualTestContext) -> Vec<FolderState> {
        cx.update(|_, cx| {
            let model = cx.global::<LauncherUi>().0.read(cx);
            let folders = model.folders().iter();
            folders.map(|status| status.state.clone()).collect()
        })
    }

    /// Waits until the model holds `expected`, and the page is drawn with it.
    #[track_caller]
    fn wait_states(expected: &[FolderState], cx: &mut VisualTestContext) {
        let deadline = Instant::now() + PATIENCE;
        loop {
            cx.executor().advance_clock(UPDATE_GAP);
            cx.run_until_parked();
            let now = states(cx);
            if now == expected {
                return;
            }
            assert!(Instant::now() < deadline, "{now:?} is not {expected:?}");
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn shows(selector: &'static str, cx: &mut VisualTestContext) -> bool {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        cx.debug_bounds(selector).is_some()
    }

    #[track_caller]
    fn click(selector: &'static str, cx: &mut VisualTestContext) {
        assert!(shows(selector, cx), "{selector}");
        let bounds = cx.debug_bounds(selector).unwrap();
        cx.simulate_click(bounds.center(), Modifiers::default());
    }

    /// The click `click_count` of a row.
    #[track_caller]
    fn click_number(selector: &'static str, click_count: usize, cx: &mut VisualTestContext) {
        assert!(shows(selector, cx), "{selector}");
        let position = cx.debug_bounds(selector).unwrap().center();
        cx.simulate_event(MouseDownEvent {
            position,
            button: MouseButton::Left,
            click_count,
            ..Default::default()
        });
        cx.simulate_event(MouseUpEvent {
            position,
            button: MouseButton::Left,
            click_count,
            ..Default::default()
        });
    }

    use FolderState::{NoRights, NotConnected, PrivacyRefused, Reading, Ready, Stopped};

    #[gpui::test]
    fn the_model_wakes_its_observers_when_a_folder_changes(cx: &mut TestAppContext) {
        let (rig, cx) = Rig::open("folders-wake", &["docs"], &[], cx);
        rig.disk.set(|world| world.stuck_walks = vec!["docs"]);
        turn(true, cx);
        wait_states(&[Reading], cx);
        let before = rig.woken.get();
        assert!(before > 0);
        rig.disk.set(|world| world.stuck_walks.clear());
        wait_states(&[Ready], cx);
        assert!(rig.woken.get() > before);
        turn(false, cx);
        wait_states(&[], cx);
        turn(true, cx);
        shows("launcher-folders-refresh", cx);
        wait_states(&[Ready], cx);
        let before = rig.woken.get();
        std::fs::remove_dir_all(rig.dir.join("docs")).unwrap();
        rig.files.refresh_now();
        wait_states(&[NotConnected], cx);
        assert!(rig.woken.get() > before);
    }

    #[gpui::test]
    fn only_a_folder_that_macos_refuses_has_the_button_to_the_settings(cx: &mut TestAppContext) {
        let (rig, cx) = Rig::open("folders-access", &["a", "b", "c"], &[], cx);
        rig.disk.set(|world| {
            world.unusable = vec![("a", NoRights), ("b", PrivacyRefused)];
        });
        turn(true, cx);
        wait_states(&[NoRights, PrivacyRefused, Ready], cx);
        assert!(shows("launcher-folder-access-1", cx));
        for other in ["launcher-folder-access-0", "launcher-folder-access-2"] {
            assert!(!shows(other, cx), "{other}");
        }
    }

    #[gpui::test]
    fn a_refused_folder_keeps_its_button_and_has_no_stop_while_it_is_read_again(
        cx: &mut TestAppContext,
    ) {
        let (rig, cx) = Rig::open("folders-access-again", &["a"], &[], cx);
        rig.disk
            .set(|world| world.unusable = vec![("a", PrivacyRefused)]);
        turn(true, cx);
        wait_states(&[PrivacyRefused], cx);
        rig.disk.set(|world| {
            world.unusable.clear();
            world.stuck_walks = vec!["a"];
        });
        rig.files.refresh();
        wait_states(&[Reading], cx);
        assert!(shows("launcher-folder-access-0", cx));
        assert!(!shows("launcher-folder-stop-0", cx));
        let told = cx.update(|_, cx| {
            let model = cx.global::<LauncherUi>().0.read(cx);
            state_text(&model.shown_folder(&rig.dir.join("a")).unwrap(), &[])
        });
        assert_eq!(told, state_text(&status(PrivacyRefused, 0, false), &[]));
        rig.disk.set(|world| world.stuck_walks.clear());
        wait_states(&[Ready], cx);
        assert!(!shows("launcher-folder-access-0", cx));
    }

    #[gpui::test]
    fn a_refused_folder_inside_a_guarded_one_is_told_by_the_name_of_that_one(
        cx: &mut TestAppContext,
    ) {
        let folders = ["Documents", "Documents/Work"];
        let (rig, cx) = Rig::open("folders-access-named", &folders, &[], cx);
        rig.disk.set(|world| {
            world.guarded = vec![rig.dir.join("Documents")];
            world.unusable = vec![("Documents", PrivacyRefused), ("Work", PrivacyRefused)];
        });
        turn(true, cx);
        wait_states(&[PrivacyRefused, PrivacyRefused], cx);
        let told = folders.map(|folder| {
            cx.update(|_, cx| {
                let model = cx.global::<LauncherUi>().0.read(cx);
                state_text(
                    &model.shown_folder(&rig.dir.join(folder)).unwrap(),
                    &model.files.guarded(),
                )
            })
        });
        let step = "find Toolcrab in the list and allow it.";
        assert_eq!(
            told[0],
            format!("macOS blocks access to this folder. Press the button, {step}")
        );
        assert_eq!(
            told[1],
            format!("macOS blocks access to: Documents. Press “Open System Settings”, {step}")
        );
    }

    #[test]
    fn the_refused_folders_below_follow_the_state_in_every_state() {
        use FolderState::Waiting;
        let below = "macOS blocks access inside it to: Desktop, Documents, Downloads and 1 more. \
                     Press the button, find Toolcrab in the list and allow it.";
        let names = ["Desktop", "Documents", "Downloads", "d"];
        for state in [Ready, Waiting, Reading, NotConnected] {
            let without = status(state, 3, true);
            let mut with = without.clone();
            with.refused = names.map(|name| Path::new("/chosen").join(name)).into();
            let text = state_text(&without, &[]);
            let (first, rest) = text.split_once('\n').unwrap_or((&text, ""));
            let expected = [first, below, rest].join("\n");
            assert_eq!(state_text(&with, &[]), expected.trim_end(), "{without:?}");
        }
    }

    #[gpui::test]
    fn a_folder_with_a_refused_one_below_names_it_and_has_the_button(cx: &mut TestAppContext) {
        const BELOW: &str = "inside it to: Desktop. ";
        let folders = ["home", "docs", "home/Desktop"];
        let (rig, cx) = Rig::open("folders-access-below", &folders, &[], cx);
        let (home, desktop) = (rig.dir.join("home"), rig.dir.join("home/Desktop"));
        rig.disk.set(|world| {
            world.guarded = vec![desktop.clone()];
            world.refused = vec![desktop.clone()];
        });
        turn(true, cx);
        let inside = FolderState::Inside(home.clone());
        let states = [Ready, Ready, inside.clone()];
        wait_states(&states, cx);
        let shown = |folder: &Path, cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let model = cx.global::<LauncherUi>().0.read(cx);
                model.shown_folder(folder).unwrap()
            })
        };
        assert!(state_text(&shown(&home, cx), &[]).contains(BELOW));
        assert!(!state_text(&shown(&rig.dir.join("docs"), cx), &[]).contains("macOS"));
        assert_eq!(
            shown(&desktop, cx).state,
            inside,
            "it is read with the other"
        );
        assert!(shows("launcher-folder-access-0", cx));
        for other in ["launcher-folder-access-1", "launcher-folder-access-2"] {
            assert!(!shows(other, cx), "{other}");
        }
        assert!(!shows("launcher-folder-stop-0", cx));

        rig.disk.set(|world| world.refused.clear());
        cx.update(|_, cx| crate::ui::contract::refresh_refused_folders(cx));
        let deadline = Instant::now() + PATIENCE;
        while !shown(&home, cx).refused.is_empty() {
            assert!(Instant::now() < deadline, "not read again");
            wait_states(&states, cx);
            thread::sleep(Duration::from_millis(2));
        }
        assert!(!shows("launcher-folder-access-0", cx));
    }

    #[gpui::test]
    fn a_first_reading_has_stop_although_the_folder_above_named_it_as_refused(
        cx: &mut TestAppContext,
    ) {
        let (rig, cx) = Rig::open("folders-access-first", &["home"], &[], cx);
        let desktop = rig.dir.join("home/Desktop");
        std::fs::create_dir_all(&desktop).unwrap();
        rig.disk.set(|world| {
            world.guarded = vec![desktop.clone()];
            world.refused = vec![desktop.clone()];
        });
        turn(true, cx);
        wait_states(&[Ready], cx);
        cx.update(|_, cx| {
            let model = cx.global::<LauncherUi>().0.read(cx);
            assert_eq!(model.refused, std::slice::from_ref(&desktop));
        });
        rig.disk.set(|world| {
            world.refused.clear();
            world.stuck_walks = vec!["Desktop"];
        });
        cx.update(|_, cx| host::store("launcher.folders", json!([desktop]), cx));
        wait_states(&[Reading], cx);
        cx.update(|_, cx| {
            let model = cx.global::<LauncherUi>().0.read(cx);
            assert_eq!(model.shown_folder(&desktop).unwrap().state, Reading);
            assert!(model.refused.is_empty());
        });
        assert!(shows("launcher-folder-stop-0", cx));
        assert!(!shows("launcher-folder-access-0", cx));
    }

    #[gpui::test]
    fn stop_is_there_for_the_first_reading_only_and_refresh_reads_again(cx: &mut TestAppContext) {
        const STOP: &str = "launcher-folder-stop-0";
        const REFRESH: &str = "launcher-folders-refresh";
        let (rig, cx) = Rig::open("folders-stop", &["docs"], &[], cx);
        assert!(!shows(STOP, cx));
        click(REFRESH, cx);
        assert_eq!((rig.walks(), states(cx).len()), (0, 0), "off");
        rig.disk.set(|world| world.stuck_walks = vec!["docs"]);
        turn(true, cx);
        wait_states(&[Reading], cx);
        assert!(cx.debug_bounds(STOP).is_some(), "drawn again by itself");
        click(STOP, cx);
        wait_states(&[Stopped], cx);
        assert!(!shows(STOP, cx));
        rig.disk.set(|world| world.stuck_walks.clear());
        click(REFRESH, cx);
        wait_states(&[Ready], cx);
        assert!(!shows(STOP, cx));
        rig.disk.set(|world| world.stuck_walks = vec!["docs"]);
        click(REFRESH, cx);
        wait_states(&[Reading], cx);
        assert!(!shows(STOP, cx), "not the first reading");
    }

    #[gpui::test]
    fn remove_takes_exactly_that_folder_out_of_the_setting(cx: &mut TestAppContext) {
        let windows = r"C:\Users\Олена\My files, old";
        let folders = ["Мої файли, 2026", "a b", "a"];
        let (rig, cx) = Rig::open("folders-remove", &folders, &[windows], cx);
        let path = |name: &str| rig.dir.join(name).to_str().unwrap().to_string();
        let slash = format!("{}/", path("a"));
        let mut left = vec![
            path("Мої файли, 2026"),
            path("a b"),
            path("a"),
            windows.to_string(),
            slash,
        ];
        cx.update(|_, cx| host::store("launcher.folders", json!(left), cx));
        turn(true, cx);
        wait_states(&[Ready, Ready, Ready, NotConnected], cx);
        for (at, known) in [(2, 4), (1, 3), (0, 2), (1, 1)] {
            let selector = [
                "launcher-folder-remove-0",
                "launcher-folder-remove-1",
                "launcher-folder-remove-2",
            ][at];
            click(selector, cx);
            left.remove(at);
            let stored = cx.update(|_, cx| chosen(cx));
            assert_eq!(json!(stored), json!(left));
            assert_eq!(rig.files.folders().len(), known, "{at}");
        }
        assert_eq!(left, [windows]);
        click("launcher-folder-remove-0", cx);
        assert!(rig.files.folders().is_empty());
        assert!(!shows("launcher-folders-refresh", cx));
    }

    #[gpui::test]
    fn a_double_click_on_remove_removes_one_folder(cx: &mut TestAppContext) {
        let (_rig, cx) = Rig::open("folders-double-click", &[], &["/first", "/second"], cx);
        assert!(shows("launcher-folder-remove-0", cx));
        let position = cx
            .debug_bounds("launcher-folder-remove-0")
            .unwrap()
            .center();
        for click_count in [1, 2] {
            cx.simulate_event(MouseDownEvent {
                position,
                button: MouseButton::Left,
                click_count,
                ..Default::default()
            });
            cx.simulate_event(MouseUpEvent {
                position,
                button: MouseButton::Left,
                click_count,
                ..Default::default()
            });
            assert!(shows("launcher-folder-remove-0", cx), "{click_count}");
            let place = cx.debug_bounds("launcher-folder-remove-0").unwrap();
            assert!(place.contains(&position));
            let left = cx.update(|_, cx| chosen(cx));
            assert_eq!(left, [PathBuf::from("/second")], "{click_count}");
        }
        click("launcher-folder-remove-0", cx);
        assert!(cx.update(|_, cx| chosen(cx)).is_empty());
    }

    #[gpui::test]
    fn stop_and_refresh_take_the_first_click_of_a_row(cx: &mut TestAppContext) {
        const STOP: &str = "launcher-folder-stop-0";
        const REFRESH: &str = "launcher-folders-refresh";
        let (rig, cx) = Rig::open("folders-row", &["docs"], &[], cx);
        rig.disk.set(|world| world.stuck_walks = vec!["docs"]);
        turn(true, cx);
        wait_states(&[Reading], cx);
        for click_count in [2, 3] {
            click_number(STOP, click_count, cx);
            assert_eq!(rig.files.folders()[0].state, Reading, "{click_count}");
        }
        click_number(STOP, 1, cx);
        wait_states(&[Stopped], cx);
        for click_count in [2, 3] {
            click_number(REFRESH, click_count, cx);
            assert_eq!(rig.files.folders()[0].state, Stopped, "{click_count}");
        }
        rig.disk.set(|world| world.stuck_walks.clear());
        click_number(REFRESH, 1, cx);
        wait_states(&[Ready], cx);
        let walks = rig.walks();
        click_number(REFRESH, 2, cx);
        assert_eq!(rig.files.folders()[0].state, Ready);
        assert_eq!(rig.walks(), walks);
    }

    #[gpui::test]
    fn the_way_to_the_access_takes_the_first_click_of_a_row(cx: &mut TestAppContext) {
        let (rig, cx) = Rig::open("folders-access-row", &["docs"], &[], cx);
        rig.disk
            .set(|world| world.unusable = [("docs", PrivacyRefused)].into());
        turn(true, cx);
        wait_states(&[PrivacyRefused], cx);
        let opened = || rig.system.get(|world| world.folder_access_opened);
        for click_count in [2, 3, 1, 2, 3] {
            click_number("launcher-folder-access-0", click_count, cx);
        }
        wait_for("the first click", || opened() > 0);
        assert_eq!(opened(), 1);
    }

    #[gpui::test]
    fn a_double_click_on_add_asks_for_one_folder_window(cx: &mut TestAppContext) {
        let (_rig, cx) = Rig::open("folders-add-row", &[], &[], cx);
        for click_count in [2, 3] {
            click_number(ADD, click_count, cx);
            assert!(!cx.did_prompt_for_paths(), "{click_count}");
        }
        click_number(ADD, 1, cx);
        click_number(ADD, 2, cx);
        cx.simulate_path_prompt_response(|_| None);
        cx.run_until_parked();
        assert!(!cx.did_prompt_for_paths(), "a second one");
    }

    #[gpui::test]
    fn a_press_on_one_folder_and_a_release_over_another_removes_none(cx: &mut TestAppContext) {
        let (_rig, cx) = Rig::open("folders-press", &[], &["/first", "/second"], cx);
        assert!(shows("launcher-folder-remove-0", cx));
        let position = cx
            .debug_bounds("launcher-folder-remove-0")
            .unwrap()
            .center();
        cx.simulate_event(MouseDownEvent {
            position,
            button: MouseButton::Left,
            click_count: 1,
            ..Default::default()
        });
        cx.update(|_, cx| remove(Path::new("/first"), cx));
        assert!(shows("launcher-folder-remove-0", cx));
        let place = cx.debug_bounds("launcher-folder-remove-0").unwrap();
        assert!(place.contains(&position), "the next folder's button");
        cx.simulate_event(MouseUpEvent {
            position,
            button: MouseButton::Left,
            click_count: 1,
            ..Default::default()
        });
        assert_eq!(cx.update(|_, cx| chosen(cx)), [PathBuf::from("/second")]);
        click("launcher-folder-remove-0", cx);
        assert!(cx.update(|_, cx| chosen(cx)).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn only_new_absolute_paths_are_added_as_given() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let paths = |list: &[&str]| list.iter().map(PathBuf::from).collect::<Vec<_>>();
        let text = |list: Vec<PathBuf>| json!(list).to_string();
        for (old, picked, expected) in [
            (&[][..], &["/a"][..], Some(&["/a"][..])),
            (
                &["/b"],
                &["/a", "/Мої, 1/"],
                Some(&["/b", "/a", "/Мої, 1/"]),
            ),
            (&["/a"], &["/a/b", "/A"], Some(&["/a", "/a/b", "/A"])),
            (&["/a"], &["/a"], None),
            (&["/a"], &["/a/"], None),
            (&["/a/"], &["/a", "/b"], Some(&["/a/", "/b"])),
            (&[], &["/a", "/a/", "/a"], Some(&["/a"])),
            (&["/a"], &["b", "./c", ""], None),
            (&[], &["b", "/c"], Some(&["/c"])),
            (&["/a", "/a/"], &["/b"], Some(&["/a", "/a/", "/b"])),
            (&["/a"], &[], None),
        ] {
            let list = with_added(&paths(old), paths(picked));
            let expected = expected.map(|list| text(paths(list)));
            assert_eq!(list.map(text), expected, "{old:?} and {picked:?}");
        }
        let no_unicode = PathBuf::from(OsStr::from_bytes(b"/a\xff"));
        assert_eq!(with_added(&[], vec![no_unicode]), None);
    }

    #[test]
    fn every_rule_of_the_walk_is_told_in_words() {
        for os in [Os::Mac, Os::Linux, Os::Windows] {
            let text = skipped_text(os);
            let (rules, mounts) = text.split_once('\n').unwrap();
            let told: Vec<&str> = rules.split_once(": ").unwrap().1.split(" · ").collect();
            assert_eq!(told.len(), SkipRule::all(os).len());
            for (rule, told) in SkipRule::all(os).iter().zip(&told) {
                assert_eq!(skip_text(*rule), *told);
                assert!(!told.contains("settings.launcher"), "{rule:?} has no text");
                assert_eq!(told.contains("inside"), rule.keeps_entry(), "{rule:?}");
            }
            let distinct: std::collections::HashSet<_> = told.iter().collect();
            assert_eq!(distinct.len(), told.len());
            assert_eq!(
                mounts,
                "A network disk, or a disk that another program provides, is not searched as a \
                 part of the folder it is in. Add it to the list to search it."
            );
        }
    }

    const ADD: &str = "launcher-folders-add";
    const FAILED: &str = "launcher-folders-picker-failed";

    fn stores(cx: &mut VisualTestContext) -> usize {
        cx.update(|_, cx| cx.default_global::<Stores>().0)
    }

    /// Clicks Add folder and answers the folder window with `picked`.
    #[track_caller]
    fn answer(picked: Option<Vec<PathBuf>>, cx: &mut VisualTestContext) {
        click(ADD, cx);
        cx.run_until_parked();
        assert!(cx.did_prompt_for_paths());
        cx.simulate_path_prompt_response(|options| {
            assert!(options.directories && options.multiple && !options.files);
            picked
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn add_stores_the_new_folders_and_turns_the_search_on_once(cx: &mut TestAppContext) {
        let (rig, cx) = Rig::open("folders-add", &[], &[], cx);
        assert!(shows("launcher-folders-skipped", cx));
        assert!(!shows("launcher-folders-refresh", cx));
        let (first, second) = (rig.dir.join("Мої файли, 1"), rig.dir.join("b"));
        answer(Some(vec![first.clone()]), cx);
        assert_eq!(cx.update(|_, cx| chosen(cx)), std::slice::from_ref(&first));
        assert!(shows("launcher-folder-remove-0", cx) && shows("launcher-folders-skipped", cx));
        answer(Some(vec![first.clone(), second.clone()]), cx);
        assert_eq!(
            cx.update(|_, cx| chosen(cx)),
            [first.clone(), second.clone()]
        );
        assert_eq!(stores(cx), 3, "the search was turned on once");
        answer(Some(vec![second.clone(), first]), cx);
        answer(None, cx);
        assert_eq!(stores(cx), 3, "nothing new");
        assert_eq!(rig.files.folders().len(), 2, "they are searched");

        click(ADD, cx);
        click("launcher-folder-remove-0", cx);
        let third = rig.dir.join("c");
        cx.simulate_path_prompt_response(|_| Some(vec![third.clone()]));
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| chosen(cx)), [second, third]);
    }

    #[gpui::test]
    fn a_folder_window_that_does_not_open_is_told_until_the_next_answer(cx: &mut TestAppContext) {
        let (rig, cx) = Rig::open("folders-picker", &[], &[], cx);
        let fail = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| take_answer(Err(anyhow::anyhow!("no portal")), cx));
            cx.run_until_parked();
        };
        assert!(!shows(FAILED, cx));
        fail(cx);
        assert!(cx.debug_bounds(FAILED).is_some(), "drawn again by itself");
        answer(None, cx);
        assert!(!shows(FAILED, cx));
        assert_eq!(stores(cx), 0);
        fail(cx);
        assert!(shows(FAILED, cx));
        answer(Some(vec![rig.dir.join("a")]), cx);
        assert!(!shows(FAILED, cx));
        assert_eq!(stores(cx), 2);
    }

    const UPCOMING: &str = "launcher-folders-upcoming";

    /// Makes `values` all that the config holds for the launcher and offers `names` in the rig's
    /// directory, each with a file in it.
    fn offered(rig: &Rig, values: &[(&str, Value)], names: &[&str], cx: &mut VisualTestContext) {
        let folder = |i: usize| names.get(i).map(|name| rig.dir.join(name));
        for i in 0..names.len() {
            let folder = folder(i).unwrap();
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("file"), "").unwrap();
        }
        let folders = UserFolders {
            desktop: folder(0),
            documents: folder(1),
            downloads: folder(2),
        };
        let mut settings = Settings::default();
        for (key, value) in values {
            let specs = crate::settings();
            let spec = specs.iter().find(|spec| spec.key == *key).unwrap();
            setting::put(&mut settings, spec, value).unwrap();
        }
        cx.update(|_, cx| {
            cx.set_global(TestSettings(settings));
            cx.set_global(Stores::default());
            let model = cx.global::<LauncherUi>().0.clone();
            model.update(cx, |model, _| model.offer_folders(&folders));
        });
    }

    /// `files` (`None` while it is not in the config) and `folders`.
    fn config(cx: &mut VisualTestContext) -> (Option<bool>, Vec<PathBuf>) {
        cx.update(|_, cx| {
            let files = host::section::<LauncherSettings>(cx, ID).files;
            let has_files = host::settings(cx).has_key(ID, "files");
            (has_files.then_some(files), chosen(cx))
        })
    }

    const OFFERED: [&str; 3] = ["Desktop", "Documents", "Downloads"];

    #[gpui::test]
    fn a_folder_added_before_the_first_opening_joins_the_offered_ones(cx: &mut TestAppContext) {
        let (rig, cx) = Rig::open("folders-add-first", &["mine"], &[], cx);
        let mine = rig.dir.join("mine");
        let three = OFFERED.map(|name| rig.dir.join(name)).to_vec();
        let four = [three.clone(), vec![mine.clone()]].concat();

        offered(&rig, &[], &OFFERED, cx);
        answer(None, cx);
        answer(Some(vec!["relative".into()]), cx);
        assert_eq!((stores(cx), config(cx)), (0, (None, vec![])));
        answer(Some(vec![mine.clone()]), cx);
        assert_eq!(config(cx), (Some(true), four.clone()));
        assert_eq!(stores(cx), 2);
        wait_states(&[Ready, Ready, Ready, Ready], cx);

        offered(&rig, &[], &OFFERED, cx);
        answer(Some(vec![three[1].clone()]), cx);
        assert_eq!(config(cx), (Some(true), three));

        offered(&rig, &[("files", json!(false))], &OFFERED, cx);
        answer(Some(vec![mine.clone()]), cx);
        assert_eq!(config(cx), (Some(false), four), "the user's own off");

        offered(&rig, &[], &OFFERED, cx);
        cx.update(|_, cx| cx.global_mut::<Host>().config_unread = |_| true);
        answer(Some(vec![mine.clone()]), cx);
        assert_eq!(
            config(cx),
            (None, vec![mine]),
            "nothing of the system's folders"
        );
    }

    #[gpui::test]
    fn a_folder_added_to_a_written_list_is_searched_unless_the_search_is_off(
        cx: &mut TestAppContext,
    ) {
        let (rig, cx) = Rig::open("folders-add-list", &["mine", "old"], &[], cx);
        let (mine, old) = (rig.dir.join("mine"), rig.dir.join("old"));
        for (files, list, after) in [
            (None, vec![], true),
            (None, vec![old.clone()], true),
            (None, vec![mine.clone()], true),
            (Some(true), vec![], true),
            (Some(false), vec![], false),
            (Some(false), vec![old], false),
        ] {
            let mut values = vec![("folders", json!(list))];
            values.extend(files.map(|files| ("files", json!(files))));
            offered(&rig, &values, &OFFERED, cx);
            answer(Some(vec![mine.clone()]), cx);
            let mut expected = list;
            if !expected.contains(&mine) {
                expected.push(mine.clone());
            }
            assert_eq!(config(cx), (Some(after), expected), "{values:?}");
        }
    }

    #[gpui::test]
    fn the_page_names_the_folders_of_the_first_opening_only_while_it_will_choose_them(
        cx: &mut TestAppContext,
    ) {
        let (rig, cx) = Rig::open("folders-upcoming", &[], &[], cx);
        let text = |cx: &mut VisualTestContext| cx.update(|_, cx| upcoming(cx));
        let line = "Added when you first open the launcher: Desktop, Documents, Downloads.";
        for values in [vec![], vec![("files", json!(true))]] {
            offered(&rig, &values, &OFFERED, cx);
            assert_eq!(text(cx).as_deref(), Some(line), "{values:?}");
            assert!(shows(UPCOMING, cx));
        }
        for values in [
            vec![("files", json!(false))],
            vec![("folders", json!([]))],
            vec![("folders", json!([rig.dir.join("a")]))],
        ] {
            offered(&rig, &values, &OFFERED, cx);
            assert_eq!(text(cx), None, "{values:?}");
            assert!(!shows(UPCOMING, cx), "{values:?}");
        }
        offered(&rig, &[], &[], cx);
        assert_eq!(text(cx), None, "nothing is offered");
        offered(&rig, &[], &OFFERED, cx);
        cx.update(|_, cx| cx.global_mut::<Host>().config_unread = |_| true);
        assert_eq!(text(cx), None, "an opening would choose nothing");
    }

    /// The line of `upcoming` in each language, in a page of `WIDTH`.
    struct Lines;

    const WIDTH: f32 = 320.0;

    impl Render for Lines {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let folders = OFFERED.map(PathBuf::from);
            let lines = i18n::available().into_iter().map(|locale| {
                let line = no_folders(upcoming_text(&folders, locale), cx);
                line.debug_selector(move || format!("upcoming-{locale}"))
            });
            v_flex().w(gpui::px(WIDTH)).children(lines)
        }
    }

    #[gpui::test]
    fn the_line_of_the_first_opening_fits_in_every_language(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let (_, cx) = cx.add_window_view(|_, _| Lines);
        cx.run_until_parked();
        let locales = i18n::available();
        assert_eq!(locales.len(), 12);
        let folders = OFFERED.map(PathBuf::from);
        let english = upcoming_text(&folders, "en");
        for locale in locales {
            let text = upcoming_text(&folders, locale);
            assert!(text.contains("Desktop, Documents, Downloads"), "{text}");
            assert!(locale == "en" || text != english, "{locale}");
            let (lines, widest) = cx.update(|window, _| {
                let (size, font) = (gpui::px(14.0), window.text_style().font());
                let words = text.split(' ');
                let widths =
                    words.map(|word| toolcrab_ui::line_width(word, font.clone(), size, window));
                let widest = widths.fold(0.0, f32::max);
                (
                    toolcrab_ui::wrapped_lines(&text, size, WIDTH, window),
                    widest,
                )
            });
            assert!(widest <= WIDTH, "{locale}: a word is {widest} wide");
            assert!((1..=4).contains(&lines), "{locale}: {lines} lines");
            let selector: &'static str = format!("upcoming-{locale}").leak();
            let place = cx.debug_bounds(selector).expect(selector);
            assert!(place.right() <= gpui::px(WIDTH), "{locale}: {place:?}");
            assert!(place.size.height > gpui::px(0.0), "{locale}");
        }
    }
}
