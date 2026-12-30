use std::fs;
use std::path::{Path, PathBuf};

use toolcrab_core::testing::TempDir;
use toolcrab_platform::{AppDirs, macos_dirs, windows_dirs, xdg_dirs};

use super::data::{Folder, OwnData, own_data};
use super::quit::{Here, Outside};

fn mac(root: &Path) -> AppDirs {
    macos_dirs(root)
}

fn linux(root: &Path) -> AppDirs {
    linux_with(root, None)
}

fn linux_with(root: &Path, runtime: Option<&Path>) -> AppDirs {
    let text = |path: &Path| path.to_str().unwrap().to_owned();
    xdg_dirs(|name| match name {
        "HOME" => Some(text(root)),
        "XDG_RUNTIME_DIR" => runtime.map(text),
        _ => None,
    })
    .unwrap()
}

fn windows(root: &Path) -> AppDirs {
    windows_dirs(|name| {
        let folder = match name {
            "APPDATA" => "Roaming",
            "LOCALAPPDATA" => "Local",
            _ => return None,
        };
        Some(root.join(folder).to_str().unwrap().to_owned())
    })
    .unwrap()
}

/// Makes every folder of `dirs`, with the models (10 bytes) and the updates (3 bytes).
fn fill(dirs: &AppDirs) {
    for dir in dirs.all() {
        fs::create_dir_all(dir).unwrap();
    }
    let models = dirs.data.join("models");
    fs::create_dir_all(models.join("voice/voices")).unwrap();
    fs::write(models.join("speech.bin"), "1234").unwrap();
    fs::write(models.join("voice/voices/one.rvq"), "123456").unwrap();
    fs::create_dir_all(dirs.cache.join("updates")).unwrap();
    fs::write(dirs.cache.join("updates/new.zip"), "123").unwrap();
}

fn plain(path: impl Into<PathBuf>, bytes: Option<u64>) -> Folder {
    Folder {
        path: path.into(),
        is_link: false,
        bytes,
    }
}

fn downloads(dirs: &AppDirs) -> [Folder; 2] {
    [
        plain(dirs.data.join("models"), Some(10)),
        plain(dirs.cache.join("updates"), Some(3)),
    ]
}

#[test]
fn on_macos_the_one_folder_is_told_once() {
    let root = TempDir::new("own-data-mac");
    let dirs = mac(root.path());
    fill(&dirs);
    let found = own_data(&dirs).unwrap();
    let folder = root.join("Library/Application Support/toolcrab");
    assert_eq!(found.own, [plain(folder, None)]);
    assert_eq!(found.downloads, downloads(&dirs));
}

#[test]
fn on_linux_the_four_folders_are_told_and_the_runtime_folder_is_not() {
    let root = TempDir::new("own-data-linux");
    let run = root.join("run");
    for dirs in [linux(root.path()), linux_with(root.path(), Some(&run))] {
        fill(&dirs);
        let found = own_data(&dirs).unwrap();
        let own = [".config", ".local/share", ".local/state", ".cache"]
            .map(|dir| plain(root.join(dir).join("toolcrab"), None));
        assert_eq!(found.own, own);
        assert_eq!(found.downloads, downloads(&dirs));
    }
    assert!(run.join("toolcrab").exists());
}

#[test]
fn on_windows_the_state_and_the_cache_in_the_data_folder_are_not_told_again() {
    let root = TempDir::new("own-data-windows");
    let dirs = windows(root.path());
    fill(&dirs);
    let found = own_data(&dirs).unwrap();
    let own = ["Roaming", "Local"].map(|dir| plain(root.join(dir).join("toolcrab"), None));
    assert_eq!(found.own, own);
    assert_eq!(found.downloads, downloads(&dirs));
}

#[test]
fn a_folder_inside_one_that_comes_later_is_told_once() {
    let root = TempDir::new("own-data-nested");
    let dirs = AppDirs {
        config: root.join("data/config"),
        data: root.join("data"),
        state: root.join("data"),
        cache: root.join("database"),
        runtime: None,
    };
    fill(&dirs);
    let own = ["data", "database"].map(|dir| plain(root.join(dir), None));
    assert_eq!(own_data(&dirs).unwrap().own, own);
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn what_a_delete_takes_has_a_size_only_when_each_part_has_one() {
    let link = Folder {
        is_link: true,
        ..plain("/l", None)
    };
    for (downloads, wanted) in [
        (vec![], None),
        (
            vec![plain("/m", Some(10)), plain("/u", Some(3))],
            Some(Some(13)),
        ),
        (vec![plain("/m", Some(10)), plain("/u", None)], Some(None)),
        (vec![link.clone(), plain("/u", Some(3))], Some(Some(3))),
        (vec![link], None),
        (vec![plain("/m", Some(0))], None),
    ] {
        let name = format!("{downloads:?}");
        let data = OwnData {
            own: Vec::new(),
            downloads,
        };
        assert_eq!(data.to_delete().map(|found| found.bytes), wanted, "{name}");
    }
}

#[test]
fn only_the_downloads_that_exist_are_told() {
    for (name, layout) in [
        ("mac", mac as fn(&Path) -> AppDirs),
        ("linux", linux),
        ("windows", windows),
    ] {
        let root = TempDir::new(&format!("own-data-some-{name}"));
        let dirs = layout(root.path());
        fill(&dirs);
        let [models, updates] = downloads(&dirs);
        fs::remove_dir_all(&updates.path).unwrap();
        let one = own_data(&dirs).unwrap();
        fs::remove_dir_all(&models.path).unwrap();
        assert_eq!(one.downloads, [models]);

        let none = own_data(&dirs).unwrap();
        assert_eq!(none.downloads, []);
        assert!(!none.own.is_empty(), "{name}");

        fs::create_dir(&updates.path).unwrap();
        let empty = plain(updates.path, Some(0));
        assert_eq!(own_data(&dirs).unwrap().downloads, [empty]);
    }
}

#[test]
fn folders_that_do_not_exist_and_files_in_their_place_are_not_told() {
    let root = TempDir::new("own-data-missing");
    let dirs = linux(root.path());
    assert_eq!(own_data(&dirs).unwrap(), OwnData::default());

    fs::create_dir_all(&dirs.data).unwrap();
    fs::write(dirs.data.join("models"), "a file").unwrap();
    let found = own_data(&dirs).unwrap();
    assert_eq!(found.own, [plain(&dirs.data, None)]);
    assert_eq!(found.downloads, []);
}

#[test]
fn a_path_that_is_not_absolute_is_refused() {
    let error = own_data(&mac(Path::new(""))).unwrap_err().to_string();
    assert!(
        error.ends_with("toolcrab is not an absolute path"),
        "{error}"
    );

    let root = TempDir::new("own-data-relative");
    let mut dirs = linux(root.path());
    fill(&dirs);
    dirs.cache = "cache/toolcrab".into();
    assert!(own_data(&dirs).is_err());
}

#[test]
fn a_test_build_never_looks_at_the_real_folders() {
    let root = TempDir::new("own-data-here");
    let here = Here {
        endpoint: toolcrab_ipc::Endpoint::UnixPath(root.join("t.sock")),
    };
    assert_eq!(here.own_data().unwrap(), OwnData::default());
}

#[cfg(unix)]
mod unix {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;

    fn link(path: impl Into<PathBuf>) -> Folder {
        Folder {
            path: path.into(),
            is_link: true,
            bytes: None,
        }
    }

    /// A folder outside of Toolcrab's, with 100 bytes in `models` and in `updates`.
    fn elsewhere(root: &TempDir) -> PathBuf {
        let folder = root.join("elsewhere");
        for name in ["models", "updates"] {
            fs::create_dir_all(folder.join(name)).unwrap();
            fs::write(folder.join(name).join("big"), [0; 100]).unwrap();
        }
        folder
    }

    #[test]
    fn a_link_to_a_folder_is_told_as_a_link_and_its_target_is_not_counted() {
        let root = TempDir::new("own-data-root-link");
        let dirs = linux(root.path());
        fill(&dirs);
        let target = elsewhere(&root);
        let [models, updates] = downloads(&dirs).map(|folder| folder.path);
        for (path, name) in [(&models, "models"), (&updates, "updates")] {
            fs::remove_dir_all(path).unwrap();
            symlink(target.join(name), path).unwrap();
        }
        let links = [link(models), link(updates)];
        assert_eq!(own_data(&dirs).unwrap().downloads, links);

        fs::remove_dir_all(target).unwrap();
        let left = own_data(&dirs).unwrap().downloads;
        assert_eq!(left, links, "a link that leads nowhere");
    }

    #[test]
    fn a_link_inside_counts_nothing() {
        let root = TempDir::new("own-data-inner-link");
        let dirs = mac(root.path());
        fill(&dirs);
        let target = elsewhere(&root);
        let models = dirs.data.join("models");
        symlink(target.join("models"), models.join("voice/folder")).unwrap();
        symlink(target.join("models/big"), models.join("file")).unwrap();
        symlink(&models, models.join("voice/circle")).unwrap();
        assert_eq!(own_data(&dirs).unwrap().downloads, downloads(&dirs));
    }

    #[test]
    fn what_is_in_a_linked_folder_of_toolcrab_is_told_as_a_link() {
        let root = TempDir::new("own-data-parent-link");
        let target = elsewhere(&root);
        let dirs = windows(root.path());
        fs::create_dir_all(dirs.data.parent().unwrap()).unwrap();
        symlink(&target, &dirs.data).unwrap();
        fs::create_dir_all(dirs.cache.join("updates")).unwrap();
        let found = own_data(&dirs).unwrap();
        assert_eq!(found.own, [link(&dirs.data)]);
        let inside = [dirs.data.join("models"), dirs.cache.join("updates")].map(link);
        assert_eq!(found.downloads, inside);
    }

    #[test]
    fn a_link_above_the_folders_of_toolcrab_makes_them_no_links() {
        let root = TempDir::new("own-data-home-link");
        fs::create_dir(root.join("real")).unwrap();
        symlink(root.join("real"), root.join("home")).unwrap();
        let dirs = mac(&root.join("home"));
        fill(&dirs);
        let found = own_data(&dirs).unwrap();
        assert_eq!(found.own, [plain(&dirs.data, None)]);
        assert_eq!(found.downloads, downloads(&dirs));
    }

    #[test]
    fn an_unreadable_part_makes_the_size_unknown() {
        let root = TempDir::new("own-data-unreadable");
        let dirs = mac(root.path());
        fill(&dirs);
        let locked = dirs.data.join("models/voice");
        let set = |mode| fs::set_permissions(&locked, fs::Permissions::from_mode(mode)).unwrap();
        set(0o000);
        let found = own_data(&dirs);
        set(0o700);
        let [models, updates] = downloads(&dirs);
        let models = plain(models.path, None);
        assert_eq!(found.unwrap().downloads, [models, updates]);
    }
}
