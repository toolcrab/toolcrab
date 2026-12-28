//! The installed apps, found by scanning the application folders (macOS has no public call that
//! lists them), and starting one through `NSWorkspace`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use block2::RcBlock;
use objc2::rc::autoreleasepool;
use objc2_app_kit::{NSRunningApplication, NSWorkspace, NSWorkspaceOpenConfiguration};
use objc2_foundation::{NSBundle, NSError, NSFileManager, NSString};

use super::icon::app_url;
use crate::{AppId, AppListing};

const ROOTS: [&str; 5] = [
    "/Applications",
    "/System/Applications",
    "/System/Applications/Utilities",
    "/System/Library/CoreServices/Applications",
    "/System/Cryptexes/App/System/Applications",
];

/// Not found through [`ROOTS`]: its folder also holds many helper apps, so it is no root.
const FINDER: &str = "/System/Library/CoreServices/Finder.app";

/// How long a start may take before it goes on unwatched.
const WAIT: Duration = Duration::from_secs(10);

/// The apps of the application folders, then Finder: one per bundle id, because the id is all
/// that names an app here. Of several copies (Xcode and a beta of it) only the one macOS opens
/// for the id is listed; the others cannot be opened from the list.
pub(crate) fn installed_apps() -> Vec<AppListing> {
    let mut roots: Vec<PathBuf> = ROOTS.iter().map(PathBuf::from).collect();
    if let Some(home) = std::env::var_os("HOME") {
        roots.push(Path::new(&home).join("Applications"));
    }
    listings(&roots, &[PathBuf::from(FINDER)], |bundle_id| {
        autoreleasepool(|_| Some(app_url(bundle_id)?.path()?.to_string().into()))
    })
}

/// The apps in `roots`, then the bundles `extra`; one that does not exist is skipped. An id
/// found more than once is listed once, where it was first met, as the copy `opened` gives (the
/// path of the app that a bundle id opens).
fn listings(
    roots: &[PathBuf],
    extra: &[PathBuf],
    opened: impl Fn(&str) -> Option<PathBuf>,
) -> Vec<AppListing> {
    let mut places = HashMap::new();
    let mut apps: Vec<Vec<(PathBuf, AppListing)>> = Vec::new();
    for bundle in bundles_in(roots).into_iter().chain(extra.iter().cloned()) {
        let Some(app) = listing(&bundle) else {
            continue;
        };
        let place = *places.entry(app.id.clone()).or_insert(apps.len());
        if place == apps.len() {
            apps.push(Vec::new());
        }
        apps[place].push((bundle, app));
    }
    apps.into_iter()
        .map(|mut copies| {
            let mut chosen = 0;
            if let [(_, app), _, ..] = &copies[..] {
                let preferred = opened(&app.id.value).map(real_path);
                let paths: Vec<PathBuf> = copies
                    .iter()
                    .map(|(path, _)| real_path(path.clone()))
                    .collect();
                chosen = copy_to_list(&paths, preferred.as_deref());
            }
            copies.swap_remove(chosen).1
        })
        .collect()
}

/// Which of the copies of one app at `candidates` to list: the one at `preferred`, the path
/// macOS opens, else the first.
fn copy_to_list(candidates: &[PathBuf], preferred: Option<&Path>) -> usize {
    candidates
        .iter()
        .position(|path| Some(path.as_path()) == preferred)
        .unwrap_or(0)
}

/// `path` with its links resolved, or as it is when that fails.
fn real_path(path: PathBuf) -> PathBuf {
    path.canonicalize().unwrap_or(path)
}

/// The `.app` folders in each of `roots` and in its plain sub-folders, one level down. Per root
/// its own bundles come first, each group by path. Hidden entries and what is inside a bundle
/// are left out; a folder that cannot be read counts as empty.
fn bundles_in(roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for root in roots {
        let (bundles, folders): (Vec<_>, Vec<_>) =
            folders_in(root).into_iter().partition(|path| is_app(path));
        found.extend(bundles);
        for folder in folders {
            found.extend(folders_in(&folder).into_iter().filter(|path| is_app(path)));
        }
    }
    found
}

/// The visible folders directly in `folder` (links to folders too), by path.
fn folders_in(folder: &Path) -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| !entry.file_name().as_encoded_bytes().starts_with(b"."))
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    folders.sort();
    folders
}

fn is_app(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("app"))
}

/// `None` for a bundle without an id and for a path that does not exist.
fn listing(bundle: &Path) -> Option<AppListing> {
    let file_name = bundle.file_stem()?.to_str()?.to_string();
    autoreleasepool(|_| {
        let path = NSString::from_str(bundle.to_str()?);
        let id = NSBundle::bundleWithPath(&path)?
            .bundleIdentifier()?
            .to_string();
        let shown = NSFileManager::defaultManager()
            .displayNameAtPath(&path)
            .to_string();
        (!id.is_empty()).then(|| AppListing {
            id: AppId::bundle(id),
            name: without_extension(&shown).to_string(),
            keywords: vec![file_name],
        })
    })
}

/// The system keeps `.app` in a shown name when the user has Finder show all extensions.
fn without_extension(shown: &str) -> &str {
    shown.strip_suffix(".app").unwrap_or(shown)
}

/// Opens the app with `bundle_id`; a running one comes to the front.
pub(crate) fn launch_app(bundle_id: &str) -> Result<()> {
    let (sender, answer) = mpsc::channel::<Option<String>>();
    autoreleasepool(|_| {
        let url = app_url(bundle_id).with_context(|| format!("{bundle_id} is not installed"))?;
        let done = RcBlock::new(move |_: *mut NSRunningApplication, error: *mut NSError| {
            // SAFETY: when not null, AppKit passes a valid error for the duration of the handler.
            let error = unsafe { error.as_ref() };
            let _ = sender.send(error.map(|error| error.localizedDescription().to_string()));
        });
        NSWorkspace::sharedWorkspace().openApplicationAtURL_configuration_completionHandler(
            &url,
            &NSWorkspaceOpenConfiguration::configuration(),
            Some(&done),
        );
        anyhow::Ok(())
    })?;
    match answer.recv_timeout(WAIT) {
        Ok(None) => Ok(()),
        Ok(Some(reason)) => bail!("macOS did not open {bundle_id}: {reason}"),
        Err(RecvTimeoutError::Timeout) => {
            log::warn!("{bundle_id} is still starting after {WAIT:?}");
            Ok(())
        }
        Err(RecvTimeoutError::Disconnected) => bail!("macOS gave no answer about {bundle_id}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_list::tidy;

    /// A new empty folder, removed at the end of the test.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir()
                .join(format!("toolcrab-app-list-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn folder(&self, path: &str) -> PathBuf {
            let path = self.0.join(path);
            std::fs::create_dir_all(&path).unwrap();
            path
        }

        /// A bundle at `path` whose `Info.plist` holds `id`, or no id.
        fn bundle(&self, path: &str, id: Option<&str>) -> PathBuf {
            let bundle = self.folder(path);
            let id = id.map_or(String::new(), |id| {
                format!("<key>CFBundleIdentifier</key><string>{id}</string>")
            });
            std::fs::create_dir_all(bundle.join("Contents")).unwrap();
            std::fs::write(
                bundle.join("Contents/Info.plist"),
                format!(
                    "<?xml version=\"1.0\" encoding=\"UTF-8\"?><plist version=\"1.0\"><dict>\
                     <key>CFBundlePackageType</key><string>APPL</string>{id}</dict></plist>"
                ),
            )
            .unwrap();
            bundle
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn bundles_are_found_in_a_root_and_one_folder_down_and_never_deeper() {
        let root = Folder::new("walk");
        let zed = root.bundle("Zed.app", Some("z"));
        let mail = root.bundle("Mail.app", Some("m"));
        let nested = root.bundle("Extras/Tool.app", Some("t"));
        root.bundle("Extras/Deep/Hidden.app", Some("deep"));
        root.bundle("Mail.app/Contents/Helper.app", Some("helper"));
        root.bundle("Mail.app/Direct.app", Some("direct"));
        root.folder("Empty");
        root.folder("Not an app.application");
        assert_eq!(
            bundles_in(std::slice::from_ref(&root.0)),
            vec![mail, zed, nested],
            "the root's own first, then its folders'"
        );
    }

    #[test]
    fn files_and_hidden_entries_are_no_bundles_and_the_extension_ignores_case() {
        let root = Folder::new("kinds");
        std::fs::write(root.0.join("x.app"), "a file").unwrap();
        root.bundle(".Agent.app", Some("agent"));
        root.bundle(".hidden/Inside.app", Some("inside"));
        root.folder(".app");
        let upper = root.bundle("Upper.APP", Some("upper"));
        assert_eq!(bundles_in(std::slice::from_ref(&root.0)), vec![upper]);
    }

    #[test]
    fn a_linked_bundle_is_found_and_a_broken_link_is_not() {
        let root = Folder::new("links");
        let elsewhere = Folder::new("links-target");
        let target = elsewhere.bundle("Safari.app", Some("safari"));
        let link = root.0.join("Safari.app");
        std::os::unix::fs::symlink(target, &link).unwrap();
        std::os::unix::fs::symlink("/nowhere/Gone.app", root.0.join("Gone.app")).unwrap();
        assert_eq!(bundles_in(std::slice::from_ref(&root.0)), vec![link]);
    }

    #[test]
    fn missing_and_empty_roots_add_nothing_and_do_not_stop_the_scan() {
        let root = Folder::new("missing");
        let empty = root.folder("empty");
        let apps = root.folder("apps");
        let mail = root.bundle("apps/Mail.app", Some("m"));
        assert_eq!(bundles_in(&[]), Vec::<PathBuf>::new());
        assert_eq!(bundles_in(&[root.0.join("none"), empty, apps]), vec![mail]);
    }

    #[test]
    fn a_listing_has_the_id_and_the_name_and_a_bundle_without_an_id_has_none() {
        let root = Folder::new("ids");
        root.bundle("Good App.app", Some("org.toolcrab.test.good"));
        root.bundle("No Id.app", None);
        root.bundle("Blank Id.app", Some(""));
        root.folder("No Plist.app");
        assert_eq!(
            tidy(listings(std::slice::from_ref(&root.0), &[], |_| None)),
            vec![AppListing {
                id: AppId::bundle("org.toolcrab.test.good"),
                name: "Good App".into(),
                keywords: Vec::new(),
            }],
            "the file name is no keyword when it is the name"
        );
    }

    #[test]
    fn the_copy_to_list_is_the_preferred_one_else_the_first() {
        let paths = ["/a/X.app", "/b/X.app", "/b/X.app/y"].map(PathBuf::from);
        for (preferred, expected) in [
            (Some("/a/X.app"), 0),
            (Some("/b/X.app"), 1),
            (Some("/b/X.app/"), 1),
            (Some("/b"), 0),
            (Some("/c/X.app"), 0),
            (None, 0),
        ] {
            let chosen = copy_to_list(&paths, preferred.map(Path::new));
            assert_eq!(chosen, expected, "{preferred:?}");
        }
    }

    #[test]
    fn of_one_id_in_two_places_the_copy_macos_opens_is_listed_where_the_first_was() {
        let folder = Folder::new("twice");
        let roots = [folder.folder("b"), folder.folder("a")];
        folder.bundle("b/New.app", Some("org.toolcrab.test.twice"));
        folder.bundle("a/Old.app", Some("org.toolcrab.test.twice"));
        folder.bundle("a/Other.app", Some("org.toolcrab.test.other"));
        let link = folder.0.join("Link.app");
        std::os::unix::fs::symlink(folder.0.join("a/Old.app"), &link).unwrap();
        let names = |opened: Option<PathBuf>| -> Vec<String> {
            let apps = listings(&roots, &[], |id| {
                assert_eq!(id, "org.toolcrab.test.twice", "asked only for a repeat");
                opened.clone()
            });
            apps.into_iter().map(|app| app.name).collect()
        };
        assert_eq!(names(None), ["New", "Other"]);
        assert_eq!(names(Some(folder.0.join("b/New.app"))), ["New", "Other"]);
        assert_eq!(names(Some(folder.0.join("a/Old.app"))), ["Old", "Other"]);
        assert_eq!(names(Some(link)), ["Old", "Other"], "through a link");
        assert_eq!(names(Some(folder.0.join("c/Gone.app"))), ["New", "Other"]);
    }

    #[test]
    fn an_extra_bundle_comes_after_the_roots_and_one_that_does_not_exist_is_skipped() {
        let folder = Folder::new("extra");
        let root = folder.folder("root");
        folder.bundle("root/Zed.app", Some("org.toolcrab.test.zed"));
        let extra = [
            folder.0.join("other/Gone.app"),
            folder.bundle("other/Finder.app", Some("org.toolcrab.test.finder")),
        ];
        folder.bundle("other/Helper.app", Some("org.toolcrab.test.helper"));
        let names = |roots: &[PathBuf], extra: &[PathBuf]| -> Vec<String> {
            let apps = tidy(listings(roots, extra, |_| None));
            apps.into_iter().map(|app| app.name).collect()
        };
        let roots = [root];
        assert_eq!(names(&roots, &extra), ["Zed", "Finder"], "no neighbour");
        assert_eq!(names(&roots, &extra[..1]), ["Zed"]);
        assert!(names(&[], &extra[..1]).is_empty());
    }

    #[test]
    fn only_the_app_extension_is_cut_from_a_shown_name() {
        assert_eq!(without_extension("Safari"), "Safari");
        assert_eq!(without_extension("Safari.app"), "Safari");
        assert_eq!(without_extension("zoom.us"), "zoom.us");
        assert_eq!(without_extension("zoom.us.app"), "zoom.us");
        assert_eq!(without_extension(""), "");
    }

    #[test]
    fn an_app_that_is_not_installed_or_not_a_bundle_does_not_start() {
        for id in ["org.toolcrab.test.not-installed", ""] {
            let error = launch_app(id).unwrap_err();
            assert!(error.to_string().contains("is not installed"), "{error}");
        }
        for kind in [
            crate::AppIdKind::Desktop,
            crate::AppIdKind::Aumid,
            crate::AppIdKind::Exe,
        ] {
            let app = AppId::new(kind, "com.apple.finder");
            assert!(crate::launch_app(&app).is_err(), "{kind:?}");
        }
    }

    #[test]
    #[ignore = "starts System Events, which has no window and quits by itself"]
    fn an_installed_app_starts_and_starting_it_again_is_fine() {
        for _ in 0..2 {
            launch_app("com.apple.systemevents").unwrap();
        }
        let id = NSString::from_str("com.apple.systemevents");
        assert!(!NSRunningApplication::runningApplicationsWithBundleIdentifier(&id).is_empty());
    }

    #[test]
    #[ignore = "reads this Mac's application folders"]
    fn the_apps_of_this_mac_are_listed() {
        let started = std::time::Instant::now();
        let apps = crate::installed_apps().unwrap();
        println!("{} apps in {:?}", apps.len(), started.elapsed());
        for app in &apps {
            println!("{} | {} | {:?}", app.id, app.name, app.keywords);
        }
        for id in ["com.apple.finder", "com.apple.Safari"] {
            let found = apps.iter().any(|app| app.id.as_bundle() == Some(id));
            assert!(found, "{id}");
        }
    }
}
