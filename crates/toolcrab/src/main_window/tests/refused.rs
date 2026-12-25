//! A return to the window reads again the folders of the file search that the system refuses, and
//! the General page names them meanwhile.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use gpui::{TestAppContext, VisualTestContext};
use toolcrab_core::testing::TempDir;
use toolcrab_core::{Registry, Settings};
use toolcrab_launcher::service::files::roots::{FolderState, Look, Plan, Root};
use toolcrab_launcher::service::files::search::FileSearch;
use toolcrab_launcher::service::files::service::{Disk, Files, RealDisk};
use toolcrab_launcher::service::files::walk::{BeforeListing, Walk};
use toolcrab_launcher::ui::LauncherModel;
use toolcrab_launcher::ui::contract::LauncherUi;
use toolcrab_launcher::{ID, LauncherFeature};
use toolcrab_ui::feature::HasUi;
use toolcrab_ui::host::Host;
use toolcrab_ui::testing::quiet_host;

use super::*;
use crate::features::Features;

/// The most a test waits for what must happen; only one that fails waits this long.
const PATIENCE: Duration = Duration::from_secs(60);

/// The real disk, whose folders the system refuses while `refuses`.
#[derive(Default)]
struct Guarded {
    refuses: AtomicBool,
    looks: AtomicUsize,
}

struct GuardedDisk(Arc<Guarded>);

impl Disk for GuardedDisk {
    fn now(&self) -> SystemTime {
        RealDisk.now()
    }

    fn look(&self, chosen: &Path) -> Look {
        self.0.looks.fetch_add(1, Ordering::SeqCst);
        match self.0.refuses.load(Ordering::SeqCst) {
            true => Look::Unusable(FolderState::PrivacyRefused),
            false => RealDisk.look(chosen),
        }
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

struct Rig {
    disk: Arc<Guarded>,
    files: Arc<Files>,
    _dir: TempDir,
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.files.stop();
    }
}

impl Rig {
    /// An app whose only feature is the launcher, with one chosen folder, which is refused, and its
    /// main window on `request`.
    fn open(name: &str, request: Request, cx: &mut TestAppContext) -> (Self, VisualTestContext) {
        cx.executor().allow_parking();
        let dir = TempDir::new(name);
        let disk = Arc::new(Guarded::default());
        disk.refuses.store(true, Ordering::SeqCst);
        let files = Arc::new(Files::new(Box::new(GuardedDisk(disk.clone()))));
        files.start();
        cx.update(|cx| {
            gpui_component::init(cx);
            let mut settings = Settings::default();
            settings.set_key(ID, "files", true);
            let folder = dir.path().to_str().unwrap().to_string();
            settings.set_key(ID, "folders", vec![folder]);
            crate::settings::store_for_test(cx, settings);
            cx.set_global(Host {
                settings: crate::settings::get,
                is_running: |_, id| id == ID,
                expected_width: crate::features::expected_width,
                ..quiet_host()
            });
            cx.set_global(Features(Registry::default()));
            let feature = LauncherFeature::default();
            let ui = feature.ui();
            ui.init(cx);
            cx.set_global(UiRegistry(vec![ui]));
            let launcher = feature.launcher_handle();
            let search = Arc::new(FileSearch::new(launcher.clone(), files.clone()));
            let model = LauncherModel::with_files(launcher, files.clone(), search, cx);
            cx.set_global(LauncherUi(model));
            files.set_folders(true, vec![dir.path().to_path_buf()]);
            popover::init(cx);
            init(cx);
            show(request, cx);
        });
        let window = cx.windows()[0];
        let mut window = VisualTestContext::from_window(window, cx);
        window.update(|window, _| window.activate_window());
        let rig = Self {
            disk,
            files,
            _dir: dir,
        };
        rig.wait_state(FolderState::PrivacyRefused, &mut window);
        (rig, window)
    }

    /// Waits until the model knows the folder as `expected`.
    #[track_caller]
    fn wait_state(&self, expected: FolderState, cx: &mut VisualTestContext) {
        let deadline = Instant::now() + PATIENCE;
        loop {
            cx.executor().advance_clock(toolcrab_ui::follow::UPDATE_GAP);
            cx.run_until_parked();
            let state = cx.read(|cx| {
                let folders = cx.global::<LauncherUi>().0.read(cx).folders();
                folders.first().map(|status| status.state.clone())
            });
            if state.as_ref() == Some(&expected) {
                return;
            }
            assert!(Instant::now() < deadline, "{state:?} is not {expected:?}");
            thread::sleep(Duration::from_millis(2));
        }
    }

    /// Waits until the file service has done all it was asked for: the first activation of the
    /// window asks for a look too, which may still be ahead when the state is known.
    #[track_caller]
    fn settle(&self, cx: &mut VisualTestContext) {
        cx.run_until_parked();
        let deadline = Instant::now() + PATIENCE;
        self.files.look_again();
        while self.files.seen().is_looking_again {
            assert!(Instant::now() < deadline, "the file service is not done");
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn looks(&self) -> usize {
        self.disk.looks.load(Ordering::SeqCst)
    }
}

fn leave_and_return(cx: &mut VisualTestContext) {
    cx.deactivate_window();
    cx.run_until_parked();
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
}

#[gpui::test]
fn settings_opened_straight_read_a_refused_folder_again(cx: &mut TestAppContext) {
    let page = Request::Settings(Some(SettingsPage(ID)));
    let (rig, mut cx) = Rig::open("main-window-refused", page, cx);
    assert!(cx.debug_bounds("launcher-folder-access-0").is_some());
    rig.disk.refuses.store(false, Ordering::SeqCst);
    leave_and_return(&mut cx);
    rig.wait_state(FolderState::Ready, &mut cx);
    assert!(cx.debug_bounds("launcher-folder-access-0").is_none());

    rig.settle(&mut cx);
    let looks = rig.looks();
    leave_and_return(&mut cx);
    thread::sleep(Duration::from_millis(50));
    assert_eq!(rig.looks(), looks, "nothing is refused, so nothing is read");
}

#[gpui::test]
fn the_general_page_names_a_refused_folder_until_it_is_allowed(cx: &mut TestAppContext) {
    let page = Request::Settings(Some(SettingsPage("general")));
    let (rig, mut cx) = Rig::open("main-window-refused-general", page, cx);
    // The group is the last one of a long page, and only what is in view is drawn.
    cx.simulate_resize(gpui::size(px(1000.0), px(3000.0)));
    cx.run_until_parked();
    for shown in ["permissions-folders", "permissions-folders-open"] {
        assert!(cx.debug_bounds(shown).is_some(), "{shown}");
    }
    assert!(cx.debug_bounds("permissions-none").is_none());

    rig.disk.refuses.store(false, Ordering::SeqCst);
    leave_and_return(&mut cx);
    rig.wait_state(FolderState::Ready, &mut cx);
    assert!(cx.debug_bounds("permissions-folders").is_none());
    let is_empty = cx.read(|cx| {
        let entries = crate::permissions::entries(cx);
        !entries.into_iter().any(|entry| entry.shown())
    });
    let none = cx.debug_bounds("permissions-none");
    assert_eq!(none.is_some(), is_empty, "as without the feature");

    // Refused again while the page is open.
    rig.disk.refuses.store(true, Ordering::SeqCst);
    rig.files.refresh_now();
    rig.wait_state(FolderState::PrivacyRefused, &mut cx);
    assert!(cx.debug_bounds("permissions-folders").is_some());
    assert!(cx.debug_bounds("permissions-none").is_none());
}

#[gpui::test]
fn the_section_kept_behind_the_settings_reads_a_refused_folder_again(cx: &mut TestAppContext) {
    let page = Request::Settings(Some(SettingsPage(ID)));
    let (rig, mut cx) = Rig::open("main-window-refused-once", page, cx);
    // As after a look at the Tools: Settings keep their views.
    let view = cx.read(|cx| cx.global::<OpenWindow>().1.upgrade().unwrap());
    cx.update(|window, cx| {
        let close: CloseSection = Rc::new(|_, _| {});
        let built = popover::build_sections(&[ID], Presentation::Window, close, None, window, cx);
        assert_eq!(built.len(), 1);
        view.update(cx, |view, _| view.tools.extend(built));
    });
    rig.settle(&mut cx);
    let looks = rig.looks();
    leave_and_return(&mut cx);
    let deadline = Instant::now() + PATIENCE;
    while rig.looks() == looks {
        assert!(Instant::now() < deadline, "not read again");
        thread::sleep(Duration::from_millis(2));
    }
    thread::sleep(Duration::from_millis(50));
    assert_eq!(rig.looks(), looks + 1);
}
