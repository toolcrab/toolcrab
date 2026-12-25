//! An agent's command that shows the launcher chooses no folders for the file search; the user's
//! next opening does.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{Value, json};
use toolcrab_core::testing::TempDir;
use toolcrab_core::{Caller, Command};
use toolcrab_launcher::LauncherFeature;
use toolcrab_launcher::service::files::roots::{Look, Plan, Root};
use toolcrab_launcher::service::files::search::FileSearch;
use toolcrab_launcher::service::files::service::{Disk, Files, RealDisk};
use toolcrab_launcher::service::files::walk::{BeforeListing, Walk};
use toolcrab_launcher::ui::LauncherModel;
use toolcrab_launcher::ui::contract::LauncherUi;
use toolcrab_platform::{Capability, UserFolders};

use super::*;
use crate::{main_window, ui_commands};

/// Another tool, one that needs no capability: the commands know a tool only where the system
/// offers what it needs.
const EVERYWHERE: &str = "timer";

/// The real disk, which counts how often it is asked for a folder.
struct CountedDisk(Arc<AtomicUsize>);

impl Disk for CountedDisk {
    fn now(&self) -> SystemTime {
        RealDisk.now()
    }

    fn look(&self, chosen: &Path) -> Look {
        self.0.fetch_add(1, Ordering::SeqCst);
        RealDisk.look(chosen)
    }

    fn plan(&self, chosen: &[(PathBuf, Look)]) -> Plan {
        RealDisk.plan(chosen)
    }

    fn is_gone(&self, file: &Path, root: &Path, device: Option<u64>) -> bool {
        RealDisk.is_gone(file, root, device)
    }

    fn guarded(&self) -> Vec<PathBuf> {
        Vec::new()
    }

    fn is_refused(&self, folder: &Path) -> bool {
        RealDisk.is_refused(folder)
    }

    fn walk(&self, root: &Root, room: usize, before_listing: BeforeListing) -> io::Result<Walk> {
        RealDisk.walk(root, room, before_listing)
    }
}

struct Fresh {
    looks: Arc<AtomicUsize>,
    files: Arc<Files>,
    dir: TempDir,
}

impl Drop for Fresh {
    fn drop(&mut self) {
        self.files.stop();
    }
}

impl Fresh {
    /// `app_with_strip` with a config that says nothing of files, the app's own storing, and three
    /// folders of a temporary directory offered in place of the user's; `EVERYWHERE` runs too.
    fn new(name: &str, cx: &mut TestAppContext) -> Self {
        cx.executor().allow_parking();
        app_with_strip(true, cx);
        cx.update(|cx| {
            let registry = &mut cx.global_mut::<Features>().0;
            registry.register(Box::new(Idle(EVERYWHERE)));
            assert!(registry.sync(&|_| true).is_empty());
            let uis = &mut cx.global_mut::<UiRegistry>().0;
            uis.push(Rc::new(OtherTool(EVERYWHERE)));
        });
        // The offer of the real folders, which `install` made, is done.
        cx.run_until_parked();
        let dir = TempDir::new(name);
        let folder = |name: &str| {
            let folder = dir.path().join(name);
            std::fs::create_dir(&folder).unwrap();
            Some(folder)
        };
        let folders = UserFolders {
            desktop: folder("Desktop"),
            documents: folder("Documents"),
            downloads: folder("Downloads"),
        };
        let looks = Arc::new(AtomicUsize::new(0));
        let files = Arc::new(Files::new(Box::new(CountedDisk(looks.clone()))));
        files.start();
        cx.update(|cx| {
            let feature = LauncherFeature::with_system(Box::new(NoApps));
            let launcher = feature.launcher_handle();
            let search = Arc::new(FileSearch::new(launcher.clone(), files.clone()));
            let model = LauncherModel::with_files(launcher, files.clone(), search, cx);
            model.update(cx, |model, _| model.offer_folders(&folders));
            cx.set_global(LauncherUi(model));
            crate::settings::store_for_test(cx, Settings::default());
            let host = cx.global_mut::<Host>();
            host.store = crate::settings_window::store;
            host.is_running = |cx, id| cx.global::<Features>().0.is_running(id);
            main_window::init(cx);
        });
        Self { looks, files, dir }
    }

    #[track_caller]
    fn assert_nothing_chosen(&self, what: &str, cx: &mut TestAppContext) {
        cx.run_until_parked();
        cx.update(|cx| {
            let settings = crate::settings::get(cx);
            for key in ["folders", "files"] {
                assert!(!settings.has_key(ID, key), "{what}: {key}");
            }
        });
        assert_eq!(self.looks.load(Ordering::SeqCst), 0, "{what}");
        assert!(self.files.folders().is_empty(), "{what}");
    }

    #[track_caller]
    fn assert_chosen(&self, what: &str, cx: &mut TestAppContext) {
        cx.run_until_parked();
        let stored = cx.update(|cx| host::section::<toolcrab_launcher::LauncherSettings>(cx, ID));
        let names = ["Desktop", "Documents", "Downloads"];
        let folders = names.map(|name| self.dir.path().join(name)).to_vec();
        assert_eq!(stored.folders, Some(folders), "{what}");
        assert!(stored.files, "{what}");
    }
}

fn run(name: &str, args: Value, caller: Caller, cx: &mut TestAppContext) {
    let command = Command {
        name: name.into(),
        args,
    };
    let result = cx.update(|cx| crate::settings_commands::dispatch(command, caller, cx));
    result.unwrap_or_else(|error| panic!("{name}: {}", error.message));
    cx.run_until_parked();
}

/// Closes every window that a command may have opened.
fn close_all(cx: &mut TestAppContext) {
    cx.update(|cx| {
        close(cx);
        popover::close(cx);
        main_window::close(cx);
    });
    cx.run_until_parked();
}

/// Whether `popover.open` is a command here: not on a Linux session without a tray.
fn has_popover_command() -> bool {
    toolcrab_platform::capabilities().offers(Some(Capability::Tray))
}

/// The commands that show the launcher where nothing is open and it was the section shown last.
fn openings() -> Vec<(&'static str, Value)> {
    let mut openings = vec![
        (ui_commands::LAUNCHER_WINDOW_OPEN, json!({})),
        (ui_commands::WINDOW_OPEN, json!({ "tool": ID })),
        (ui_commands::WINDOW_OPEN, json!({})),
        (ui_commands::POPOVER_OPEN, json!({ "section": ID })),
        (ui_commands::POPOVER_OPEN, json!({})),
    ];
    openings.retain(|(name, _)| *name != ui_commands::POPOVER_OPEN || has_popover_command());
    openings
}

/// Makes the launcher the section that the main window and the popover showed last, by an agent.
fn show_last(cx: &mut TestAppContext) {
    run(
        ui_commands::WINDOW_OPEN,
        json!({ "tool": ID }),
        Caller::Mcp,
        cx,
    );
    close_all(cx);
    if !has_popover_command() {
        return;
    }
    run(
        ui_commands::POPOVER_OPEN,
        json!({ "section": ID }),
        Caller::Mcp,
        cx,
    );
    close_all(cx);
}

#[gpui::test]
fn an_agent_that_opens_the_launcher_chooses_nothing_and_the_users_hotkey_does(
    cx: &mut TestAppContext,
) {
    for (i, (name, args)) in openings().into_iter().enumerate() {
        let fresh = Fresh::new(&format!("opener-agent-{i}"), cx);
        show_last(cx);
        let what = format!("{name} {args}");
        run(name, args, Caller::Mcp, cx);
        fresh.assert_nothing_chosen(&what, cx);
        close_all(cx);
        press_hotkey(cx);
        fresh.assert_chosen(&what, cx);
        close_all(cx);
    }
}

#[gpui::test]
fn the_same_command_of_the_user_chooses_the_folders(cx: &mut TestAppContext) {
    for (i, (name, args)) in openings().into_iter().enumerate() {
        let fresh = Fresh::new(&format!("opener-user-{i}"), cx);
        show_last(cx);
        let what = format!("{name} {args}");
        fresh.assert_nothing_chosen(&what, cx);
        run(name, args, Caller::Cli, cx);
        fresh.assert_chosen(&what, cx);
        close_all(cx);
    }
}

#[gpui::test]
fn a_window_that_an_agent_left_on_the_launcher_chooses_when_the_user_asks_for_it(
    cx: &mut TestAppContext,
) {
    for (i, (name, args)) in openings().into_iter().enumerate() {
        let fresh = Fresh::new(&format!("opener-left-{i}"), cx);
        show_last(cx);
        let what = format!("{name} {args}");
        run(name, args.clone(), Caller::Mcp, cx);
        fresh.assert_nothing_chosen(&what, cx);
        run(name, args, Caller::Cli, cx);
        fresh.assert_chosen(&what, cx);
        close_all(cx);
    }
}

#[gpui::test]
fn an_agent_on_another_tool_does_not_hold_back_the_users_click(cx: &mut TestAppContext) {
    let fresh = Fresh::new("opener-other-window", cx);
    run(
        ui_commands::WINDOW_OPEN,
        json!({ "tool": EVERYWHERE }),
        Caller::Mcp,
        cx,
    );
    cx.update(|cx| main_window::show_tool(ID, cx));
    fresh.assert_chosen("the main window", cx);
    close_all(cx);
    if !has_popover_command() {
        return;
    }

    let fresh = Fresh::new("opener-other-popover", cx);
    run(
        ui_commands::POPOVER_OPEN,
        json!({ "section": EVERYWHERE }),
        Caller::Mcp,
        cx,
    );
    cx.update(|cx| popover::toggle_app(None, Some(ID), cx));
    fresh.assert_chosen("the popover", cx);
}

#[gpui::test]
fn an_agent_that_brings_the_launcher_into_an_open_window_chooses_nothing(cx: &mut TestAppContext) {
    let fresh = Fresh::new("opener-into-open", cx);
    cx.update(|cx| main_window::show_tool(EVERYWHERE, cx));
    run(
        ui_commands::WINDOW_OPEN,
        json!({ "tool": ID }),
        Caller::Mcp,
        cx,
    );
    fresh.assert_nothing_chosen("the main window", cx);
    close_all(cx);

    cx.update(|cx| popover::toggle_app(None, Some(EVERYWHERE), cx));
    fresh.assert_nothing_chosen("another tab", cx);
    // The popover goes to its first tab when the shown one stops.
    let off = json!({ "key": format!("features.{EVERYWHERE}"), "value": false });
    run("settings.set", off, Caller::Mcp, cx);
    assert_eq!(cx.update(|cx| popover::shown_section(cx)), Some(ID));
    fresh.assert_nothing_chosen("the popover", cx);
}
