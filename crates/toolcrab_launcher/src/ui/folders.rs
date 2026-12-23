//! The folders row of the settings page: one line per chosen folder, in the order of the
//! setting, with its state, a Stop button while it is read for the first time and a remove
//! button; under them Refresh for all.

use std::path::{Path, PathBuf};

use gpui::prelude::*;
use gpui::{AnyElement, App, SharedString, Window, div};
use gpui_component::button::Button;
use gpui_component::setting::RenderOptions;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Disableable, Sizable, h_flex, v_flex};
use serde_json::json;
use toolcrab_ui::{Lucide, host, icon_button, t, tn};

use super::contract::LauncherUi;
use crate::service::files::MAX_ENTRIES;
use crate::service::files::roots::FolderState;
use crate::service::files::service::FolderStatus;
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
/// and what is still searched.
fn state_text(status: &FolderStatus) -> String {
    let (entries, number) = (status.entries as u64, grouped(status.entries));
    let state = match &status.state {
        FolderState::Waiting => return t!("settings.launcher.folder.waiting"),
        FolderState::Reading => {
            return tn!("settings.launcher.folder.reading", entries, number = number);
        }
        FolderState::Ready => tn!("settings.launcher.folder.ready", entries, number = number),
        FolderState::Stopped => t!("settings.launcher.folder.stopped"),
        FolderState::PrivacyRefused => t!("settings.launcher.folder.privacy_refused"),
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
/// answer for its last state. While `Reading`, `entries` does not tell.
pub(super) fn was_read(before: bool, status: &FolderStatus) -> bool {
    match status.state {
        FolderState::Ready => true,
        FolderState::Reading => before,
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

/// Folder `i` of the setting; `state` is `None` while it is not searched.
fn line(i: usize, path: PathBuf, state: Option<String>, stops: bool, cx: &App) -> AnyElement {
    let label = SharedString::from(path.display().to_string());
    let full = label.clone();
    let stopped = path.clone();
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
                .children(state.map(|state| {
                    div()
                        .w_full()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(state)
                })),
        )
        .when(stops, |line| {
            line.child(
                Button::new(("launcher-folder-stop", i))
                    .debug_selector(move || format!("launcher-folder-stop-{i}"))
                    .small()
                    .flex_none()
                    .label(t!("settings.launcher.stop"))
                    .on_click(move |_, _, cx| {
                        if let Some(ui) = cx.try_global::<LauncherUi>() {
                            ui.0.read(cx).stop_reading(&stopped);
                        }
                    }),
            )
        })
        .child(
            icon_button(
                ("launcher-folder-remove", i),
                Lucide::X,
                t!("settings.launcher.remove_folder"),
            )
            .debug_selector(move || format!("launcher-folder-remove-{i}"))
            .flex_none()
            .on_click(move |_, _, cx| remove(&path, cx)),
        )
        .into_any_element()
}

/// The row's control. It reads the model, so a changed state draws it again.
pub(super) fn render(_: &RenderOptions, _: &mut Window, cx: &mut App) -> AnyElement {
    let folders = chosen(cx);
    if folders.is_empty() {
        return div()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(t!("settings.launcher.no_folders"))
            .into_any_element();
    }
    let model = cx.try_global::<LauncherUi>().map(|ui| ui.0.read(cx));
    let known = model.map_or(&[][..], |model| model.folders());
    let is_searched = !known.is_empty();
    let lines: Vec<AnyElement> = folders
        .into_iter()
        .enumerate()
        .map(|(i, path)| {
            let state = known.iter().find(|status| status.chosen == path);
            let stops = model.is_some_and(|model| model.is_first_reading(&path));
            line(i, path, state.map(state_text), stops, cx)
        })
        .collect();
    v_flex()
        .w_full()
        .gap_2()
        .children(lines)
        .child(
            h_flex().child(
                Button::new("launcher-folders-refresh")
                    .debug_selector(|| "launcher-folders-refresh".into())
                    .small()
                    .label(t!("settings.launcher.refresh"))
                    .disabled(!is_searched)
                    .on_click(|_, _, cx| {
                        if let Some(ui) = cx.try_global::<LauncherUi>() {
                            ui.0.read(cx).refresh_folders();
                        }
                    }),
            ),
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

    use gpui::{Context, Modifiers, TestAppContext, VisualTestContext};
    use serde_json::Value;
    use toolcrab_core::testing::TempDir;
    use toolcrab_core::{Settings, setting};
    use toolcrab_ui::feature::HasUi;
    use toolcrab_ui::follow::UPDATE_GAP;
    use toolcrab_ui::host::Host;
    use toolcrab_ui::testing::{TestSettings, quiet_host};

    use super::*;
    use crate::LauncherFeature;
    use crate::service::files::service::Files;
    use crate::service::files::service::tests::FakeDisk;
    use crate::ui::LauncherModel;

    /// Stores into `TestSettings` and applies at once, as the app's host does.
    pub(in crate::ui) fn storing_host() -> Host {
        fn store(name: &str, value: Value, cx: &mut App) {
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
        }
    }

    #[test]
    fn every_state_has_a_text_of_its_own() {
        use FolderState::*;
        let text = |state, entries, cut| state_text(&status(state, entries, cut));
        let refused = "macOS does not let Toolcrab read this folder. Allow it in System Settings → \
                       Privacy & Security → Files & Folders, then choose Refresh.";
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
                "Still in the cloud: download this folder first, then choose Refresh.",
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
        let read = |before, state, entries| was_read(before, &status(state, entries, false));
        assert!(read(false, Ready, 0), "an empty folder");
        assert!(!read(false, Reading, 9), "the count of the first reading");
        assert!(read(true, Reading, 0));
        assert!(!read(false, Waiting, 0) && read(false, Waiting, 9));
        assert!(!read(true, Waiting, 0), "its files are gone");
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
            // The service works on threads of its own.
            cx.executor().allow_parking();
            let (disk, dir) = (FakeDisk::default(), TempDir::new(name));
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
                let launcher = LauncherFeature::default().launcher_handle();
                let model = LauncherModel::with_files(launcher, files.clone(), cx);
                let count = woken.clone();
                cx.observe(&model, move |_, _| count.set(count.get() + 1))
                    .detach();
                cx.set_global(LauncherUi(model));
            });
            let (_, window) = cx.add_window_view(|_, _| Page);
            let rig = Self {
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
        let deadline = Instant::now() + Duration::from_secs(5);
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

    use FolderState::{NotConnected, Reading, Ready, Stopped};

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
        // Neither the page nor a setting that is applied took the service's one callback.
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
        // `a`, then `a b`, then the first, then the one with a slash.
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
}
