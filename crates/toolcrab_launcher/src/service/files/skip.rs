//! What a walk through a chosen folder does not enter. The decision needs only what the listing of
//! the folder above tells, so that it falls before the folder itself is read: reading it could
//! start a download or bring up a system dialog.

use std::fs::Metadata;
use std::path::{Path, PathBuf};

use super::kind::extension;

/// The system whose rules hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Mac,
    Linux,
    Windows,
}

impl Os {
    pub const HERE: Self = if cfg!(target_os = "macos") {
        Self::Mac
    } else if cfg!(target_os = "windows") {
        Self::Windows
    } else {
        Self::Linux
    };
}

/// Why an item is not entered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SkipRule {
    /// A file or folder whose name starts with a dot, such as `.git`, or that the system marks as
    /// hidden.
    Hidden,
    /// A symbolic link or a Windows junction.
    Link,
    /// A folder `node_modules`.
    NodeModules,
    /// A folder `target` next to a `Cargo.toml`.
    CargoTarget,
    /// The folder `Library` in the user's home folder.
    HomeLibrary,
    /// The folder `snap` in the user's home folder.
    HomeSnap,
    /// The folder `/System/Volumes`, through which the disk of `/` is reached a second time.
    SystemVolumes,
    /// A folder with an extension of [`MACOS_MEDIA_LIBRARIES`].
    MediaLibrary,
    /// A folder with an extension of [`MACOS_PACKAGES`].
    Package,
    /// A folder whose content is still in the cloud.
    NotDownloaded,
}

impl SkipRule {
    /// The rules of `os`, in a fixed order, for a list the user can read.
    pub fn all(os: Os) -> &'static [Self] {
        match os {
            Os::Mac => &[
                Self::Hidden,
                Self::Link,
                Self::NodeModules,
                Self::CargoTarget,
                Self::HomeLibrary,
                Self::SystemVolumes,
                Self::MediaLibrary,
                Self::Package,
                Self::NotDownloaded,
            ],
            Os::Linux => &[
                Self::Hidden,
                Self::Link,
                Self::NodeModules,
                Self::CargoTarget,
                Self::HomeSnap,
            ],
            Os::Windows => &[
                Self::Hidden,
                Self::Link,
                Self::NodeModules,
                Self::CargoTarget,
                Self::NotDownloaded,
            ],
        }
    }

    /// Whether the item itself is an entry of the index; without it nothing of it is.
    pub fn keeps_entry(self) -> bool {
        match self {
            Self::Link | Self::MediaLibrary | Self::Package | Self::NotDownloaded => true,
            Self::Hidden
            | Self::NodeModules
            | Self::CargoTarget
            | Self::HomeLibrary
            | Self::HomeSnap
            | Self::SystemVolumes => false,
        }
    }

    /// Whether the item is a macOS package: a folder that is shown and opened like one file.
    pub fn is_package(self) -> bool {
        matches!(self, Self::MediaLibrary | Self::Package)
    }
}

/// Packages that hold the user's photos, music and films.
pub const MACOS_MEDIA_LIBRARIES: &[&str] = &[
    "aplibrary",
    "imovielibrary",
    "migratedaplibrary",
    "migratedphotolibrary",
    "musiclibrary",
    "photolibrary",
    "photoslibrary",
    "theater",
    "tvlibrary",
    "videoslibrary",
];

/// The other folders the Finder shows as one file: programs and documents. Types whose extension
/// is an everyday word (`template`, `help`, `trace`) are missing, so that no folder of the user's
/// own is taken for a package.
pub const MACOS_PACKAGES: &[&str] = &[
    "abbu",
    "action",
    "app",
    "appex",
    "backupbundle",
    "band",
    "bundle",
    "component",
    "dext",
    "doccarchive",
    "docset",
    "download",
    "dsym",
    "dvdmedia",
    "epub",
    "fcpbundle",
    "fcpproj",
    "fcpxmld",
    "gputrace",
    "graffle",
    "iba",
    "icbu",
    "itlp",
    "kext",
    "key",
    "kth",
    "logarchive",
    "logicx",
    "lrdata",
    "mdimporter",
    "mlmodelc",
    "mlpackage",
    "movpkg",
    "mpkg",
    "nib",
    "nmbtemplate",
    "numbers",
    "osax",
    "pages",
    "pkg",
    "pkpass",
    "playground",
    "playgroundbook",
    "plugin",
    "prefpane",
    "pvm",
    "pvt",
    "pxd",
    "qlgenerator",
    "rtfd",
    "saver",
    "scptd",
    "scriv",
    "service",
    "sparsebundle",
    "storyboardc",
    "swiftpm",
    "systemextension",
    "textbundle",
    "utm",
    "vmwarevm",
    "wdgt",
    "workflow",
    "xcappdata",
    "xcarchive",
    "xcdatamodel",
    "xcdatamodeld",
    "xcmappingmodel",
    "xcodeproj",
    "xcplugin",
    "xcresult",
    "xctest",
    "xcworkspace",
    "xpc",
];

/// What the listing of its folder tells about an item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Facts<'a> {
    pub path: &'a Path,
    /// False for a link to a folder.
    pub is_folder: bool,
    pub is_link: bool,
    /// The system's hidden flag, not the dot name.
    pub marked_hidden: bool,
    pub cloud_only: bool,
}

impl<'a> Facts<'a> {
    /// `metadata` is that of the item itself, not of a link's target, and comes from the folder's
    /// listing (`DirEntry::metadata`).
    pub fn listed(path: &'a Path, metadata: &Metadata) -> Self {
        Self {
            path,
            is_folder: metadata.is_dir(),
            is_link: metadata.is_symlink(),
            marked_hidden: toolcrab_platform::is_marked_hidden(metadata),
            cloud_only: toolcrab_platform::is_cloud_only(metadata),
        }
    }
}

/// The rules for the walk of one chosen folder. The chosen folder itself is not subject to them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkipRules {
    os: Os,
    home: Option<PathBuf>,
}

impl SkipRules {
    /// `home` is the user's home folder, spelled as the walk will spell it; `None` when the walk
    /// does not come by it.
    pub fn new(os: Os, home: Option<PathBuf>) -> Self {
        Self { os, home }
    }

    /// The rule that keeps the walk out of the item, `None` for a file to list and a folder to
    /// list and enter. The one thing it may look at on the disk is a `Cargo.toml` next to a folder
    /// `target`. That downloads nothing: the walk is in the folder that holds both, so that folder
    /// is already here, and the file is neither opened nor followed if it is a link.
    pub fn rule(&self, facts: &Facts) -> Option<SkipRule> {
        self.rule_with(facts, |cargo_toml| {
            std::fs::symlink_metadata(cargo_toml).is_ok_and(|metadata| !metadata.is_dir())
        })
    }

    fn rule_with(&self, facts: &Facts, exists: impl FnOnce(&Path) -> bool) -> Option<SkipRule> {
        let name = facts.path.file_name()?;
        if facts.marked_hidden || name.as_encoded_bytes().starts_with(b".") {
            return Some(SkipRule::Hidden);
        }
        if facts.is_link {
            return Some(SkipRule::Link);
        }
        if !facts.is_folder {
            return None;
        }
        if name == "node_modules" {
            return Some(SkipRule::NodeModules);
        }
        if self.os == Os::Mac && facts.path == Path::new("/System/Volumes") {
            return Some(SkipRule::SystemVolumes);
        }
        let in_home = self.home.is_some() && facts.path.parent() == self.home.as_deref();
        if in_home && self.os == Os::Mac && name == "Library" {
            return Some(SkipRule::HomeLibrary);
        }
        if in_home && self.os == Os::Linux && name == "snap" {
            return Some(SkipRule::HomeSnap);
        }
        if self.os == Os::Mac
            && let Some(extension) = extension(facts.path)
        {
            if MACOS_MEDIA_LIBRARIES.contains(&extension.as_str()) {
                return Some(SkipRule::MediaLibrary);
            }
            if MACOS_PACKAGES.contains(&extension.as_str()) {
                return Some(SkipRule::Package);
            }
        }
        if facts.cloud_only {
            return Some(SkipRule::NotDownloaded);
        }
        (name == "target" && exists(&facts.path.with_file_name("Cargo.toml")))
            .then_some(SkipRule::CargoTarget)
    }
}

#[cfg(test)]
mod tests {
    use toolcrab_core::testing::TempDir;

    use super::*;

    const ALL: [Os; 3] = [Os::Mac, Os::Linux, Os::Windows];

    fn folder(path: &str) -> Facts<'_> {
        Facts {
            path: Path::new(path),
            is_folder: true,
            is_link: false,
            marked_hidden: false,
            cloud_only: false,
        }
    }

    fn file(path: &str) -> Facts<'_> {
        Facts {
            is_folder: false,
            ..folder(path)
        }
    }

    /// The rule for `facts` in the home folder `/home/a`; any look at the disk fails the test.
    fn rule(os: Os, facts: Facts) -> Option<SkipRule> {
        SkipRules::new(os, Some("/home/a".into()))
            .rule_with(&facts, |path| panic!("looked at {}", path.display()))
    }

    #[test]
    fn the_same_on_every_system() {
        let hidden = |facts| Facts {
            marked_hidden: true,
            ..facts
        };
        let link = |facts| Facts {
            is_link: true,
            ..facts
        };
        for os in ALL {
            for (facts, expected) in [
                (folder("/home/a/Documents"), None),
                (file("/home/a/a.txt"), None),
                (folder("/home/a/.git"), Some(SkipRule::Hidden)),
                (file("/home/a/.profile"), Some(SkipRule::Hidden)),
                (hidden(folder("/home/a/AppData")), Some(SkipRule::Hidden)),
                (hidden(file("/home/a/desktop.ini")), Some(SkipRule::Hidden)),
                (link(file("/home/a/link")), Some(SkipRule::Link)),
                (link(file("/home/a/.link")), Some(SkipRule::Hidden)),
                (
                    folder("/home/a/x/node_modules"),
                    Some(SkipRule::NodeModules),
                ),
                (folder("/home/a/x/node_modules2"), None),
                (file("/home/a/x/node_modules"), None),
                (file("/home/a/x/target"), None),
                (folder("/home/a/x/targets"), None),
                (folder("/"), None),
            ] {
                assert_eq!(rule(os, facts), expected, "{os:?} {facts:?}");
            }
        }
    }

    #[test]
    fn some_rules_belong_to_one_system() {
        for (facts, mac, linux) in [
            (folder("/home/a/Library"), Some(SkipRule::HomeLibrary), None),
            (folder("/home/a/x/Library"), None, None),
            (folder("/home/a/snap"), None, Some(SkipRule::HomeSnap)),
            (folder("/home/a/x/snap"), None, None),
            (
                folder("/home/a/Pictures/All.PhotosLibrary"),
                Some(SkipRule::MediaLibrary),
                None,
            ),
            (folder("/home/a/Notes.rtfd"), Some(SkipRule::Package), None),
            (folder("/home/a/Tool.app"), Some(SkipRule::Package), None),
            (file("/home/a/Notes.pages"), None, None),
            (folder("/home/a/site.template"), None, None),
            (folder("/home/a/app"), None, None),
            (folder("/System"), None, None),
            (
                folder("/System/Volumes"),
                Some(SkipRule::SystemVolumes),
                None,
            ),
            (file("/System/Volumes"), None, None),
            (folder("/Volumes"), None, None),
            (folder("/home/a/Volumes"), None, None),
            (folder("/home/a/System/Volumes"), None, None),
            (folder("/System/Volumes/Data"), None, None),
        ] {
            assert_eq!(rule(Os::Mac, facts), mac, "{facts:?}");
            assert_eq!(rule(Os::Linux, facts), linux, "{facts:?}");
            assert_eq!(rule(Os::Windows, facts), None, "{facts:?}");
        }
        let no_home = SkipRules::new(Os::Mac, None);
        assert_eq!(no_home.rule(&folder("/home/a/Library")), None);
        assert_eq!(no_home.rule(&folder("Library")), None);
    }

    #[test]
    fn a_cloud_only_folder_is_not_entered_and_nothing_is_looked_at_for_it() {
        let cloud = |facts| Facts {
            cloud_only: true,
            ..facts
        };
        for os in ALL {
            for (facts, expected) in [
                (folder("/home/a/Old"), Some(SkipRule::NotDownloaded)),
                (folder("/home/a/target"), Some(SkipRule::NotDownloaded)),
                (file("/home/a/film.mov"), None),
            ] {
                assert_eq!(rule(os, cloud(facts)), expected, "{os:?} {facts:?}");
            }
        }
    }

    #[test]
    fn target_is_skipped_only_next_to_a_cargo_toml() {
        for os in ALL {
            let rules = SkipRules::new(os, None);
            for (exists, expected) in [(true, Some(SkipRule::CargoTarget)), (false, None)] {
                let found = rules.rule_with(&folder("/x/target"), |path| {
                    assert_eq!(path, Path::new("/x/Cargo.toml"));
                    exists
                });
                assert_eq!(found, expected);
            }
        }
    }

    #[test]
    fn every_rule_is_listed_for_its_systems() {
        assert_eq!(SkipRule::all(Os::Mac).len(), 9);
        assert!(!SkipRule::all(Os::Mac).contains(&SkipRule::HomeSnap));
        for os in [Os::Linux, Os::Windows] {
            assert!(!SkipRule::all(os).iter().any(|rule| rule.is_package()));
            assert!(!SkipRule::all(os).contains(&SkipRule::HomeLibrary));
            assert!(!SkipRule::all(os).contains(&SkipRule::SystemVolumes));
        }
    }

    #[test]
    fn the_package_lists_are_sorted_and_apart() {
        for list in [MACOS_MEDIA_LIBRARIES, MACOS_PACKAGES] {
            assert!(list.iter().all(|item| *item == item.to_ascii_lowercase()));
            assert!(list.is_sorted());
        }
        assert!(
            !MACOS_PACKAGES
                .iter()
                .any(|item| MACOS_MEDIA_LIBRARIES.contains(item))
        );
    }

    #[test]
    fn a_real_listing_gives_the_facts() {
        let dir = TempDir::new("launcher-skip");
        for folder in [
            "docs",
            ".git",
            "Notes.rtfd",
            "rust/target",
            "plain/target",
            "odd/target",
            "odd/Cargo.toml",
        ] {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
        }
        std::fs::write(dir.join("rust/Cargo.toml"), "").unwrap();
        std::fs::write(dir.join("a.txt"), "").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.join("docs"), dir.join("link")).unwrap();

        let rules = SkipRules::new(Os::Mac, None);
        let mut found = Vec::new();
        for folder in ["", "rust", "plain", "odd"] {
            for entry in std::fs::read_dir(dir.join(folder)).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                if let Some(rule) = rules.rule(&Facts::listed(&path, &entry.metadata().unwrap())) {
                    let path = path.strip_prefix(&dir).unwrap();
                    found.push((path.to_str().unwrap().replace('\\', "/"), rule));
                }
            }
        }
        found.sort_by(|a, b| a.0.cmp(&b.0));
        let expected = [
            (".git", SkipRule::Hidden),
            ("Notes.rtfd", SkipRule::Package),
            #[cfg(unix)]
            ("link", SkipRule::Link),
            ("rust/target", SkipRule::CargoTarget),
        ];
        assert_eq!(found, expected.map(|(path, rule)| (path.to_owned(), rule)));
    }
}
