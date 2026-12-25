//! Which of the chosen folders to walk, in which order, and what to tell the user about the
//! others. No folder is listed here, so macOS shows no privacy dialog. The one listing outside of a
//! walk is `Disk::is_refused`, for folders about which macOS has the user's answer already.

use std::fs::Metadata;
use std::io;
use std::path::{Path, PathBuf};

use super::skip::{Facts, Os, SkipRules};

/// What the user is told about one chosen folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderState {
    /// It will be read; its turn has not come.
    Waiting,
    Reading,
    Ready,
    /// The user stopped its first reading: none of its files are known.
    Stopped,
    /// The user or a policy refused the access in the privacy settings of macOS.
    PrivacyRefused,
    /// The rights of the folder do not let this user read it.
    NoRights,
    /// Missing: deleted, or on a disk that is not connected.
    NotConnected,
    NotAnswering,
    NotAFolder,
    /// Its content is still in the cloud.
    NotDownloaded,
    /// The same folder as this one, chosen earlier.
    SameAs(PathBuf),
    /// Read together with this chosen folder, which holds it.
    Inside(PathBuf),
}

impl FolderState {
    /// The system does not let the folder be listed.
    pub(super) fn is_refusal(&self) -> bool {
        matches!(self, Self::PrivacyRefused | Self::NoRights)
    }

    /// The state of a chosen folder that could not be looked at or listed.
    pub fn of_error(error: &io::Error) -> Self {
        Self::of_error_on(Os::HERE, error)
    }

    pub(super) fn of_error_on(os: Os, error: &io::Error) -> Self {
        const EPERM: i32 = 1;
        if os == Os::Mac && error.raw_os_error() == Some(EPERM) {
            return Self::PrivacyRefused;
        }
        if is_not_downloaded_on(os, error) {
            return Self::NotDownloaded;
        }
        match error.kind() {
            io::ErrorKind::PermissionDenied => Self::NoRights,
            io::ErrorKind::NotADirectory => Self::NotAFolder,
            _ => Self::NotConnected,
        }
    }
}

/// Whether a look at an item failed as the listing of a folder is still in the cloud: the answer of
/// macOS on a thread that must not download.
pub fn is_not_downloaded(error: &io::Error) -> bool {
    is_not_downloaded_on(Os::HERE, error)
}

fn is_not_downloaded_on(os: Os, error: &io::Error) -> bool {
    const EDEADLK: i32 = 11;
    // An error with a text of its own has the kind alone.
    let is_deadlock =
        error.raw_os_error() == Some(EDEADLK) || error.kind() == io::ErrorKind::Deadlock;
    os == Os::Mac && is_deadlock
}

/// Whether the connection to the disk broke, so that the item may well be readable later. Only the
/// errors known to mean this: a damaged folder (`EIO`) stays unreadable for ever.
pub fn is_connection_lost(error: &io::Error) -> bool {
    is_connection_lost_on(Os::HERE, error)
}

fn is_connection_lost_on(os: Os, error: &io::Error) -> bool {
    use io::ErrorKind::*;

    // The codes without a kind of their own, or with `NotFound`: ENXIO, ENODEV and EHOSTDOWN;
    // ERROR_BAD_NETPATH, DEV_NOT_EXIST, UNEXP_NET_ERR, NETNAME_DELETED and BAD_NET_NAME.
    let codes: &[i32] = match os {
        Os::Mac => &[6, 19, 64],
        Os::Linux => &[6, 19, 112],
        Os::Windows => &[53, 55, 59, 64, 67],
    };
    error
        .raw_os_error()
        .is_some_and(|code| codes.contains(&code))
        || matches!(
            error.kind(),
            TimedOut
                | NotConnected
                | HostUnreachable
                | NetworkUnreachable
                | NetworkDown
                | StaleNetworkFileHandle
                | ConnectionReset
                | ConnectionAborted
        )
}

/// The number of the disk that holds the item of `metadata`. Always `None` on Windows, where a
/// change of the disk under a folder is not noticed.
pub fn device(metadata: &Metadata) -> Option<u64> {
    #[cfg(unix)]
    return Some(std::os::unix::fs::MetadataExt::dev(metadata));

    #[cfg(not(unix))]
    {
        let _ = metadata;
        None
    }
}

/// What one look at a chosen folder told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Look {
    Folder {
        /// The path without links and in the letter case of the disk, for comparing only.
        real: PathBuf,
        /// The path to walk: the chosen one, or its target when it is a link itself.
        path: PathBuf,
        network: bool,
    },
    /// Not to be walked. A caller that got no answer from [`look`] in time puts
    /// [`FolderState::NotAnswering`] here.
    Unusable(FolderState),
}

/// Looks at the chosen folder without listing it. Blocks for as long as the disk does not answer,
/// for ever on a dead share: call it for each folder on a thread of its own, never on the UI
/// thread and never waiting without a limit. On that thread call
/// `toolcrab_platform::forbid_downloads_on_this_thread` first.
pub fn look(chosen: &Path) -> Look {
    look_at(chosen).unwrap_or_else(|error| Look::Unusable(FolderState::of_error(&error)))
}

fn look_at(chosen: &Path) -> io::Result<Look> {
    if !chosen.is_absolute() {
        return Ok(Look::Unusable(FolderState::NotConnected));
    }
    // From the top: looking at an item in a folder that is not downloaded would download that
    // folder's listing.
    let mut to_chosen: Vec<_> = chosen.ancestors().collect();
    to_chosen.reverse();
    for folder in to_chosen {
        if std::fs::metadata(folder)
            .is_ok_and(|metadata| toolcrab_platform::is_cloud_only_by_path(&metadata))
        {
            return Ok(Look::Unusable(FolderState::NotDownloaded));
        }
    }
    if !std::fs::metadata(chosen)?.is_dir() {
        return Ok(Look::Unusable(FolderState::NotAFolder));
    }
    // Some Windows disks (RAM disks) cannot tell the real path.
    let real = std::fs::canonicalize(chosen).unwrap_or_else(|_| chosen.to_path_buf());
    let path = if std::fs::symlink_metadata(chosen)?.is_symlink() {
        without_verbatim(&real)
    } else {
        chosen.to_path_buf()
    };
    Ok(Look::Folder {
        network: toolcrab_platform::is_network_folder(&real),
        real,
        path,
    })
}

/// A canonical Windows path without its `\\?\`, which the shell does not take; any other path as
/// it is.
fn without_verbatim(real: &Path) -> PathBuf {
    let Some(verbatim) = real.to_str().and_then(|path| path.strip_prefix(r"\\?\")) else {
        return real.to_path_buf();
    };
    match verbatim.strip_prefix(r"UNC\") {
        Some(share) => format!(r"\\{share}").into(),
        None => verbatim.into(),
    }
}

/// A folder to walk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Root {
    /// As the user chose it.
    pub chosen: PathBuf,
    /// Where the walk starts; never a link.
    pub path: PathBuf,
    pub network: bool,
    pub skip: SkipRules,
}

/// Those of `mounts` strictly below the folder `real`, spelled as a walk that starts at `path`
/// spells them. `mounts` and `real` are real paths, `path` leads to the same folder.
pub fn mounts_below(mounts: &[PathBuf], real: &Path, path: &Path) -> Vec<PathBuf> {
    mounts
        .iter()
        .filter_map(|mount| mount.strip_prefix(real).ok())
        .filter(|below| *below != Path::new(""))
        .map(|below| path.join(below))
        .collect()
}

/// The answer to all chosen folders together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// One for each chosen folder, in the given order; `Waiting` for those in `roots`.
    pub states: Vec<FolderState>,
    /// To walk one after another: local ones first, else in the given order.
    pub roots: Vec<Root>,
}

/// Decides from the looks at the chosen folders. A folder inside another one is walked on its own
/// only if the walk of the outer one would not come to it, as for a cloud folder in `~/Library`.
/// `home` is the user's home folder. Looks at `home` and at the folders between two chosen ones,
/// so it must not run on the UI thread either; lists nothing.
pub fn plan(chosen: &[(PathBuf, Look)], home: Option<&Path>) -> Plan {
    plan_around(&toolcrab_platform::mounts_that_can_go_away(), chosen, home)
}

/// [`plan`] for these mount points, which no walk enters from outside.
fn plan_around(mounts: &[PathBuf], chosen: &[(PathBuf, Look)], home: Option<&Path>) -> Plan {
    let refused: Vec<PathBuf> = chosen
        .iter()
        .filter_map(|(_, look)| match look {
            Look::Folder { real, path, .. } => Some(mounts_below(mounts, real, path)),
            Look::Unusable(_) => None,
        })
        .flatten()
        .collect();
    let home = home.and_then(|home| std::fs::canonicalize(home).ok());
    plan_with(Os::HERE, chosen, home.as_deref(), |rules, folder| {
        // First, because a look at a mount that does not answer would block for ever.
        let is_refused = refused.iter().any(|mount| mount == folder);
        !is_refused
            && std::fs::symlink_metadata(folder).is_ok_and(|metadata| {
                let facts = Facts {
                    cloud_only: toolcrab_platform::is_cloud_only_by_path(&metadata),
                    ..Facts::listed(folder, &metadata)
                };
                rules.rule(&facts).is_none()
            })
    })
}

/// [`plan`] without the disk: `home` is a real path and `enters` tells whether a walk with these
/// rules enters the folder.
fn plan_with(
    os: Os,
    chosen: &[(PathBuf, Look)],
    home: Option<&Path>,
    enters: impl Fn(&SkipRules, &Path) -> bool,
) -> Plan {
    let mut states = Vec::new();
    // The usable folders, each once: its place in `chosen`, its real path and the root.
    let mut usable: Vec<(usize, &Path, Root)> = Vec::new();
    for (index, (chosen, look)) in chosen.iter().enumerate() {
        states.push(match look {
            Look::Unusable(state) => state.clone(),
            Look::Folder {
                real,
                path,
                network,
            } => match usable.iter().find(|(_, other, _)| other == real) {
                Some((_, _, first)) => FolderState::SameAs(first.chosen.clone()),
                None => {
                    let home = home
                        .and_then(|home| home.strip_prefix(real).ok())
                        .map(|below| path.join(below));
                    let root = Root {
                        chosen: chosen.clone(),
                        path: path.clone(),
                        network: *network,
                        skip: SkipRules::new(os, home),
                    };
                    usable.push((index, real, root));
                    FolderState::Waiting
                }
            },
        });
    }

    // Outer folders first, so that an inner one is told the outermost that reaches it.
    let mut outer_first: Vec<_> = usable.iter().collect();
    outer_first.sort_by_key(|(_, real, _)| real.components().count());
    for (index, real, _) in &usable {
        let outer = outer_first.iter().find(|(_, outer, root)| {
            real.strip_prefix(outer).is_ok_and(|below| {
                let mut folder = root.path.clone();
                below != Path::new("")
                    && below.components().all(|name| {
                        folder.push(name);
                        enters(&root.skip, &folder)
                    })
            })
        });
        if let Some((_, _, outer)) = outer {
            states[*index] = FolderState::Inside(outer.chosen.clone());
        }
    }

    let mut roots: Vec<Root> = usable
        .into_iter()
        .filter(|(index, _, _)| states[*index] == FolderState::Waiting)
        .map(|(_, _, root)| root)
        .collect();
    roots.sort_by_key(|root| root.network);
    Plan { states, roots }
}

#[cfg(test)]
mod tests {
    use toolcrab_core::testing::TempDir;

    use super::*;

    fn at(real: &str) -> (PathBuf, Look) {
        linked(real, real)
    }

    /// Chosen by a path that is not the real one.
    fn linked(chosen: &str, real: &str) -> (PathBuf, Look) {
        let look = Look::Folder {
            real: real.into(),
            path: chosen.into(),
            network: real.starts_with("/net"),
        };
        (chosen.into(), look)
    }

    /// Plans with the rules that need only the path; the home folder is `/home/a`.
    fn planned(os: Os, chosen: &[(PathBuf, Look)]) -> (Vec<FolderState>, Vec<PathBuf>) {
        let plan = plan_with(os, chosen, Some(Path::new("/home/a")), |rules, path| {
            let facts = Facts {
                path,
                is_folder: true,
                is_link: false,
                marked_hidden: false,
                cloud_only: false,
            };
            rules.rule(&facts).is_none()
        });
        let paths = plan.roots.into_iter().map(|root| root.path).collect();
        (plan.states, paths)
    }

    fn inside(outer: &str) -> FolderState {
        FolderState::Inside(outer.into())
    }

    const WAITING: FolderState = FolderState::Waiting;

    #[test]
    fn local_folders_come_first_in_the_given_order() {
        for os in [Os::Mac, Os::Linux, Os::Windows] {
            let (states, paths) = planned(os, &[at("/net/x"), at("/b"), at("/net/a"), at("/a")]);
            assert_eq!(states, vec![WAITING; 4]);
            assert_eq!(paths, ["/b", "/a", "/net/x", "/net/a"].map(PathBuf::from));
        }
        assert_eq!(planned(Os::Mac, &[]), (vec![], vec![]));
    }

    #[test]
    fn unusable_and_repeated_folders_keep_a_state_and_are_not_walked() {
        let missing = |path: &str| {
            let look = Look::Unusable(FolderState::NotConnected);
            (PathBuf::from(path), look)
        };
        let (states, paths) = planned(
            Os::Mac,
            &[
                missing("/gone"),
                linked("/link", "/a"),
                at("/a"),
                linked("/A", "/a"),
                missing("/a/gone"),
            ],
        );
        let same = FolderState::SameAs("/link".into());
        assert_eq!(
            states,
            [
                FolderState::NotConnected,
                WAITING,
                same.clone(),
                same,
                FolderState::NotConnected
            ]
        );
        assert_eq!(paths, [PathBuf::from("/link")]);
    }

    #[test]
    fn an_inner_folder_is_read_with_the_outermost_one() {
        let (states, paths) = planned(
            Os::Linux,
            &[at("/d/b/c"), at("/d/b"), at("/d"), at("/dd"), at("/net/d")],
        );
        assert_eq!(
            states,
            [inside("/d"), inside("/d"), WAITING, WAITING, WAITING]
        );
        assert_eq!(paths, ["/d", "/dd", "/net/d"].map(PathBuf::from));
    }

    #[test]
    fn an_inner_folder_the_outer_walk_does_not_enter_is_walked_itself() {
        let cloud = "/home/a/Library/CloudStorage/Drive";
        let chosen = [
            at("/home/a"),
            at(cloud),
            at("/home/a/.config/x"),
            at("/home/a/x/Notes.rtfd"),
            at("/home/a/snap/x"),
            at("/home/a/x"),
        ];
        let home = inside("/home/a");
        let (states, _) = planned(Os::Mac, &chosen);
        assert_eq!(
            states,
            [
                WAITING,
                WAITING,
                WAITING,
                WAITING,
                home.clone(),
                home.clone()
            ]
        );
        let (states, _) = planned(Os::Linux, &chosen);
        assert_eq!(
            states,
            [
                WAITING,
                home.clone(),
                WAITING,
                home.clone(),
                WAITING,
                home.clone()
            ]
        );
    }

    #[test]
    fn the_library_is_known_however_the_home_folder_was_chosen() {
        for chosen in [at("/home/a"), linked("/link", "/home/a"), at("/home")] {
            let library = chosen.0.join(if chosen.0 == Path::new("/home") {
                "a/Library"
            } else {
                "Library"
            });
            let plan = plan_with(Os::Mac, &[chosen], Some(Path::new("/home/a")), |_, _| true);
            let facts = Facts {
                path: &library,
                is_folder: true,
                is_link: false,
                marked_hidden: false,
                cloud_only: false,
            };
            assert_eq!(
                plan.roots[0].skip.rule(&facts),
                Some(super::super::skip::SkipRule::HomeLibrary),
                "{library:?}"
            );
        }
    }

    #[test]
    fn an_error_tells_why() {
        let of = |os, code| FolderState::of_error_on(os, &io::Error::from_raw_os_error(code));
        assert_eq!(of(Os::Mac, 1), FolderState::PrivacyRefused);
        assert_eq!(of(Os::Mac, 11), FolderState::NotDownloaded);
        #[cfg(unix)]
        {
            assert_eq!(of(Os::Mac, 13), FolderState::NoRights);
            assert_eq!(of(Os::Linux, 1), FolderState::NoRights);
            assert_eq!(of(Os::Linux, 13), FolderState::NoRights);
            assert_eq!(of(Os::Linux, 5), FolderState::NotConnected);
        }
        for (kind, state) in [
            (io::ErrorKind::PermissionDenied, FolderState::NoRights),
            (io::ErrorKind::NotFound, FolderState::NotConnected),
            (io::ErrorKind::NotADirectory, FolderState::NotAFolder),
            (io::ErrorKind::TimedOut, FolderState::NotConnected),
        ] {
            assert_eq!(FolderState::of_error(&kind.into()), state, "{kind:?}");
        }
    }

    #[test]
    fn only_macos_tells_of_a_folder_in_the_cloud_with_an_error() {
        let code = |code| io::Error::from_raw_os_error(code);
        for (os, expected) in [(Os::Mac, true), (Os::Linux, false), (Os::Windows, false)] {
            assert_eq!(is_not_downloaded_on(os, &code(11)), expected, "{os:?}");
            let kind = io::ErrorKind::Deadlock.into();
            assert_eq!(is_not_downloaded_on(os, &kind), expected, "{os:?}");
            for other in [1, 2, 5, 13] {
                assert!(!is_not_downloaded_on(os, &code(other)), "{os:?} {other}");
            }
        }
    }

    #[test]
    fn only_a_lost_connection_counts_as_one() {
        use io::ErrorKind::*;

        for kind in [
            TimedOut,
            NotConnected,
            HostUnreachable,
            NetworkUnreachable,
            NetworkDown,
            StaleNetworkFileHandle,
            ConnectionReset,
            ConnectionAborted,
        ] {
            assert!(is_connection_lost(&kind.into()), "{kind:?}");
        }
        for kind in [
            NotFound,
            PermissionDenied,
            NotADirectory,
            InvalidInput,
            InvalidFilename,
            Other,
        ] {
            assert!(!is_connection_lost(&kind.into()), "{kind:?}");
        }

        let lost = |os, code| is_connection_lost_on(os, &io::Error::from_raw_os_error(code));
        for (os, codes) in [
            (Os::Mac, &[6, 19, 64][..]),
            (Os::Linux, &[6, 19, 112]),
            (Os::Windows, &[53, 55, 59, 64, 67]),
        ] {
            for code in codes {
                assert!(lost(os, *code), "{os:?} {code}");
            }
        }
        // The kind of a code is that of the system the test runs on.
        #[cfg(target_os = "macos")]
        for (code, expected) in [(60, true), (70, true), (57, true), (5, false), (2, false)] {
            assert_eq!(lost(Os::Mac, code), expected, "{code}");
        }
        #[cfg(target_os = "linux")]
        for (code, expected) in [
            (110, true),
            (116, true),
            (107, true),
            (5, false),
            (64, false),
        ] {
            assert_eq!(lost(Os::Linux, code), expected, "{code}");
        }
        #[cfg(target_os = "windows")]
        for (code, expected) in [
            (121, true),
            (1231, true),
            (1232, true),
            (2, false),
            (6, false),
        ] {
            assert_eq!(lost(Os::Windows, code), expected, "{code}");
        }
    }

    #[test]
    fn a_windows_path_loses_its_verbatim_start() {
        for (real, path) in [
            (r"\\?\C:\Users\a", r"C:\Users\a"),
            (r"\\?\UNC\nas\data\a", r"\\nas\data\a"),
            (r"C:\Users\a", r"C:\Users\a"),
            ("/home/a", "/home/a"),
        ] {
            assert_eq!(without_verbatim(Path::new(real)), Path::new(path));
        }
    }

    fn looked(paths: &[PathBuf]) -> Vec<(PathBuf, Look)> {
        paths
            .iter()
            .map(|path| (path.clone(), look(path)))
            .collect()
    }

    #[test]
    fn real_folders_are_told_apart() {
        let dir = TempDir::new("launcher-roots");
        for folder in ["home/Library/Cloud", "home/docs", "home/.hidden"] {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
        }
        std::fs::write(dir.join("file"), "").unwrap();
        let home = dir.join("home");
        let chosen = looked(&[
            dir.join("missing"),
            dir.join("file"),
            "relative".into(),
            home.join("docs"),
            home.clone(),
            home.join("docs/../docs"),
            home.join(".hidden"),
        ]);
        let plan = plan(&chosen, Some(&home));
        assert_eq!(
            plan.states,
            [
                FolderState::NotConnected,
                FolderState::NotAFolder,
                FolderState::NotConnected,
                FolderState::Inside(home.clone()),
                WAITING,
                FolderState::SameAs(home.join("docs")),
                WAITING,
            ]
        );
        let paths: Vec<_> = plan.roots.into_iter().map(|root| root.path).collect();
        assert_eq!(paths, [home.clone(), home.join(".hidden")]);
    }

    #[test]
    fn an_inner_folder_beyond_a_mount_that_can_go_away_is_walked_itself() {
        let dir = TempDir::new("launcher-roots-mount");
        for folder in ["remote/sub", "plain/sub"] {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
        }
        let mount = std::fs::canonicalize(dir.join("remote")).unwrap();
        let chosen = |inner: &[&str]| {
            let inner = inner.iter().map(|folder| dir.join(folder));
            let all: Vec<_> = std::iter::once(dir.path().into()).chain(inner).collect();
            looked(&all)
        };
        let mounts = [mount];
        let states = |inner: &[&str]| plan_around(&mounts, &chosen(inner), None).states;
        let outer = FolderState::Inside(dir.path().into());
        assert_eq!(
            states(&["remote/sub", "plain/sub"]),
            [WAITING, WAITING, outer.clone()]
        );
        // A chosen mount point is read, with what is chosen in it.
        assert_eq!(
            states(&["remote", "remote/sub", "plain"]),
            [
                WAITING,
                WAITING,
                FolderState::Inside(dir.join("remote")),
                outer
            ]
        );
    }

    #[test]
    fn another_letter_case_is_the_same_folder_where_the_disk_says_so() {
        let dir = TempDir::new("launcher-roots-case");
        std::fs::create_dir_all(dir.join("Docs")).unwrap();
        let ignores_case = dir.join("dOCS").exists();
        let plan = plan(&looked(&[dir.join("Docs"), dir.join("dOCS")]), None);
        let expected = if ignores_case {
            FolderState::SameAs(dir.join("Docs"))
        } else {
            FolderState::NotConnected
        };
        assert_eq!(plan.states, [WAITING, expected]);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_the_folder_it_leads_to() {
        use std::os::unix::fs::symlink;

        let dir = TempDir::new("launcher-roots-link");
        std::fs::create_dir_all(dir.join("docs/sub")).unwrap();
        symlink(dir.join("docs"), dir.join("link")).unwrap();
        symlink(dir.join("nowhere"), dir.join("broken")).unwrap();
        let chosen = looked(&[
            dir.join("link"),
            dir.join("docs"),
            dir.join("link/sub"),
            dir.join("broken"),
        ]);
        let plan = plan(&chosen, None);
        assert_eq!(
            plan.states,
            [
                WAITING,
                FolderState::SameAs(dir.join("link")),
                FolderState::Inside(dir.join("link")),
                FolderState::NotConnected,
            ]
        );
        assert_eq!(plan.roots.len(), 1);
        assert_eq!(plan.roots[0].chosen, dir.join("link"));
        assert_eq!(
            plan.roots[0].path,
            std::fs::canonicalize(dir.join("docs")).unwrap()
        );
    }
}
