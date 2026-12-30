//! The Linux side of finding the installed app after it left its path: the Trash folders, the
//! mounts, and a bounded search by inode, because Linux cannot ask for the path of an inode.
//!
//! Decision record: `docs/adr/0139-removal-watcher-asks-never-acts-alone.md`.

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use super::selection::percent_decode;

#[cfg(target_os = "linux")]
pub(crate) use system::Linux;

/// One line of `mountinfo`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Mount {
    /// `major:minor`, the same for every mount of one file system.
    device: String,
    point: PathBuf,
    /// The block device, or a name that the file system chose.
    source: PathBuf,
}

/// The mounts in the text of `/proc/<pid>/mountinfo`, in its order. A damaged line is left out.
fn parse_mounts(text: &[u8]) -> Vec<Mount> {
    let mount = |line: &[u8]| {
        let fields: Vec<&[u8]> = line.split(|&byte| byte == b' ').collect();
        let dash = 6 + fields.get(6..)?.iter().position(|field| *field == b"-")?;
        Some(Mount {
            device: String::from_utf8(fields[2].to_vec()).ok()?,
            point: unescape(fields[4]),
            source: unescape(fields.get(dash + 2)?),
        })
    };
    text.split(|&byte| byte == b'\n')
        .filter_map(mount)
        .collect()
}

/// A path of `mountinfo` with the kernel's `\ooo` escapes read.
fn unescape(mut text: &[u8]) -> PathBuf {
    let mut path = Vec::with_capacity(text.len());
    while let Some((&byte, rest)) = text.split_first() {
        let escaped = (byte == b'\\')
            .then(|| std::str::from_utf8(rest.get(..3)?).ok())
            .flatten()
            .and_then(|octal| u8::from_str_radix(octal, 8).ok());
        path.push(escaped.unwrap_or(byte));
        text = if escaped.is_some() { &rest[3..] } else { rest };
    }
    OsString::from_vec(path).into()
}

/// The mount that `path` is on: the deepest one, and of several at one point the last.
fn mount_of<'a>(mounts: &'a [Mount], path: &Path) -> Option<&'a Mount> {
    mounts
        .iter()
        .filter(|mount| path.starts_with(&mount.point))
        .max_by_key(|mount| mount.point.components().count())
}

/// A Trash folder, with `files` and `info` in it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Trash {
    folder: PathBuf,
    /// Where the relative paths in its records start.
    top: PathBuf,
}

impl Trash {
    fn holds(&self, path: &Path) -> bool {
        path.starts_with(self.folder.join("files"))
    }

    /// Where `app` is in this Trash if the item of the record file `name` is the app or a folder
    /// that held it.
    fn place_of(&self, app: &Path, name: &OsStr, record: &[u8]) -> Option<PathBuf> {
        let name = Path::new(name);
        if name.extension()? != "trashinfo" {
            return None;
        }
        let inner = app
            .strip_prefix(self.top.join(original_path(record)?))
            .ok()?;
        let item = self.folder.join("files").join(name.file_stem()?);
        Some(item.components().chain(inner.components()).collect())
    }
}

/// The Trash folders that a file on the file system of `path` can be moved to without a copy: the
/// one at `home_trash`, and those of the user `uid` at `top` and at each mount of that file system.
fn trash_folders(
    home_trash: &Path,
    mounts: &[Mount],
    path: &Path,
    top: &Path,
    uid: u32,
) -> Vec<Trash> {
    let device = mount_of(mounts, path).map(|mount| &mount.device);
    let mut tops = vec![top];
    for mount in mounts {
        if Some(&mount.device) == device && !tops.contains(&mount.point.as_path()) {
            tops.push(&mount.point);
        }
    }
    let home = Trash {
        folder: home_trash.to_path_buf(),
        top: home_trash.to_path_buf(),
    };
    let at_top = |top: &Path| {
        [format!(".Trash/{uid}"), format!(".Trash-{uid}")].map(|folder| Trash {
            folder: top.join(folder),
            top: top.to_path_buf(),
        })
    };
    std::iter::once(home)
        .chain(tops.into_iter().flat_map(at_top))
        .collect()
}

/// The `Path` of a `.trashinfo` file: absolute, or relative to the top of the Trash's volume.
/// `None` when it is missing or damaged.
fn original_path(record: &[u8]) -> Option<PathBuf> {
    let path = std::str::from_utf8(record)
        .ok()?
        .lines()
        .skip_while(|line| *line != "[Trash Info]")
        .skip(1)
        .take_while(|line| !line.starts_with('['))
        .find_map(|line| line.strip_prefix("Path="))?;
    let path = percent_decode(path)?;
    (!path.is_empty() && !path.contains(&0)).then(|| OsString::from_vec(path).into())
}

#[cfg(target_os = "linux")]
mod system {
    use std::fs;
    use std::io::{self, ErrorKind};
    use std::os::unix::fs::{DirEntryExt, MetadataExt};

    use anyhow::{Context, Result};

    use super::*;
    use crate::removal_watch::reader::{self, FileId, SavedVolume, System, first_found};
    use crate::removal_watch::{Lookup, Presence};

    const BY_UUID: &str = "/dev/disk/by-uuid";

    /// How many levels of folders under the home folder are searched for a moved app.
    const HOME_DEPTH: usize = 3;

    pub(crate) struct Linux {
        pub home: PathBuf,
        /// The Trash in the user's data folder.
        pub trash: PathBuf,
    }

    impl Linux {
        /// The folders of this user by the environment `env`.
        pub fn new(env: impl Fn(&str) -> Option<String>) -> Result<Self> {
            Ok(Linux {
                home: crate::dirs::absolute(&env, "HOME").context("HOME is not set")?,
                trash: crate::linux::desktop_entry::data_home(&env)?.join("Trash"),
            })
        }

        /// The Trash folders for a file that is or was at `path`.
        fn trashes(&self, path: &Path) -> io::Result<Vec<Trash>> {
            let near = path
                .ancestors()
                .find_map(|path| fs::canonicalize(path).ok())
                .ok_or(ErrorKind::NotFound)?;
            Ok(trash_folders(
                &self.trash,
                &mounts()?,
                &near,
                &mount_point(&near)?,
                crate::unix::current_uid(),
            ))
        }

        fn search_trashes(&self, id: FileId, app: &Path) -> Lookup<PathBuf> {
            let Ok(trashes) = self.trashes(app) else {
                return Lookup::Unreadable;
            };
            first_found(trashes.iter().flat_map(|trash| {
                let searches: [Box<dyn Fn() -> Lookup<PathBuf>>; 2] = [
                    Box::new(|| search(&trash.folder.join("files"), 1, id, &[])),
                    Box::new(|| search_records(trash, id, app)),
                ];
                searches.map(|search| search())
            }))
        }

        fn search_home(&self, id: FileId) -> Lookup<PathBuf> {
            let (Ok(home), Ok(mounts)) = (fs::canonicalize(&self.home), mounts()) else {
                return Lookup::Unreadable;
            };
            search(&home, HOME_DEPTH, id, &mounts)
        }
    }

    impl System for Linux {
        fn presence(&self, path: &Path) -> Presence {
            reader::presence(path)
        }

        fn file_id(&self, path: &Path) -> Lookup<FileId> {
            reader::file_id(path)
        }

        fn volume_of(&self, path: &Path) -> Result<SavedVolume> {
            let mount_point = mount_point(path).context("cannot read the volume of the app")?;
            let uuid = volume_uuid(&mount_point)?;
            Ok(SavedVolume { mount_point, uuid })
        }

        fn device(&self, volume: &SavedVolume) -> Lookup<u64> {
            reader::device_now(volume, mount_point, volume_uuid)
        }

        fn bookmark(&self, _: &Path) -> Result<Option<Vec<u8>>> {
            Ok(None)
        }

        fn resolve(&self, _: &[u8]) -> Lookup<PathBuf> {
            Lookup::Nothing
        }

        fn path_of(&self, id: FileId, app: &Path) -> Lookup<PathBuf> {
            let beside = || match app.parent() {
                Some(folder) => search(folder, 1, id, &[]),
                None => Lookup::Nothing,
            };
            let searches: [&dyn Fn() -> Lookup<PathBuf>; 3] =
                [&|| self.search_trashes(id, app), &beside, &|| {
                    self.search_home(id)
                }];
            first_found(searches.into_iter().map(|search| search()))
        }

        fn in_trash(&self, path: &Path) -> Option<bool> {
            let trashes = self.trashes(path).ok()?;
            Some(trashes.iter().any(|trash| trash.holds(path)))
        }

        fn file_in(&self, folder: &Path, wanted: &dyn Fn(&OsStr) -> bool) -> Lookup<PathBuf> {
            reader::file_in(folder, wanted)
        }
    }

    fn mounts() -> io::Result<Vec<Mount>> {
        Ok(parse_mounts(&fs::read("/proc/self/mountinfo")?))
    }

    /// The top of the volume that `path` is on: its mount point, or the folder below it where the
    /// device number changes, as at a btrfs subvolume.
    fn mount_point(path: &Path) -> io::Result<PathBuf> {
        let path = fs::canonicalize(path)?;
        let mounts = mounts()?;
        let mount = mount_of(&mounts, &path).ok_or(ErrorKind::InvalidData)?;
        let folder = match path.parent() {
            Some(parent) if !path.is_dir() => parent,
            _ => &path,
        };
        let device = fs::metadata(folder)?.dev();
        let mut top = folder;
        while let Some(parent) = top.parent() {
            if top == mount.point || fs::metadata(parent)?.dev() != device {
                break;
            }
            top = parent;
        }
        Ok(top.to_path_buf())
    }

    /// The UUID of the file system that `path` is on; `None` when it has none.
    fn volume_uuid(path: &Path) -> Result<Option<String>> {
        let mounts = mounts()?;
        let source = mount_of(&mounts, path).map(|mount| mount.source.as_path());
        let Some(source) = source.filter(|source| source.starts_with("/dev")) else {
            return Ok(None);
        };
        let (source, links) = match (fs::canonicalize(source), fs::read_dir(BY_UUID)) {
            (Ok(source), Ok(links)) => (source, links),
            (Err(error), _) | (_, Err(error)) if error.kind() == ErrorKind::NotFound => {
                return Ok(None);
            }
            (Err(error), _) | (_, Err(error)) => return Err(error.into()),
        };
        for link in links {
            let link = link?;
            if fs::canonicalize(link.path()).is_ok_and(|device| device == source) {
                return Ok(Some(link.file_name().to_string_lossy().into_owned()));
            }
        }
        Ok(None)
    }

    fn entries(folder: &Path) -> Lookup<fs::ReadDir> {
        match fs::read_dir(folder) {
            Ok(entries) => Lookup::Found(entries),
            Err(error)
                if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) =>
            {
                Lookup::Nothing
            }
            Err(_) => Lookup::Unreadable,
        }
    }

    /// Looks for the file `id` in `folder` and in the folders under it, `depth` levels in all,
    /// without following a link or entering one of `mounts`. A folder under `folder` that cannot
    /// be read is passed over.
    fn search(folder: &Path, depth: usize, id: FileId, mounts: &[Mount]) -> Lookup<PathBuf> {
        let entries = match entries(folder) {
            Lookup::Found(entries) => entries,
            Lookup::Nothing => return Lookup::Nothing,
            Lookup::Unreadable => return Lookup::Unreadable,
        };
        let mut folders = Vec::new();
        for entry in entries {
            let Ok(entry) = entry else {
                return Lookup::Unreadable;
            };
            let path = entry.path();
            if entry.ino() == id.inode && reader::file_id(&path) == Lookup::Found(id) {
                return Lookup::Found(path);
            }
            if depth > 1
                && entry.file_type().is_ok_and(|kind| kind.is_dir())
                && !mounts.iter().any(|mount| mount.point == path)
            {
                folders.push(path);
            }
        }
        folders
            .iter()
            .map(|folder| search(folder, depth - 1, id, mounts))
            .find(|found| matches!(found, Lookup::Found(_)))
            .unwrap_or(Lookup::Nothing)
    }

    /// Looks for the file `id` where the records of `trash` say that `app` went. This finds an app
    /// whose folder was thrown away.
    fn search_records(trash: &Trash, id: FileId, app: &Path) -> Lookup<PathBuf> {
        let records = match entries(&trash.folder.join("info")) {
            Lookup::Found(records) => records,
            Lookup::Nothing => return Lookup::Nothing,
            Lookup::Unreadable => return Lookup::Unreadable,
        };
        first_found(records.map(|record| {
            let Ok(record) = record else {
                return Lookup::Unreadable;
            };
            let bytes = match fs::read(record.path()) {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == ErrorKind::NotFound => return Lookup::Nothing,
                Err(_) => return Lookup::Unreadable,
            };
            match trash.place_of(app, &record.file_name(), &bytes) {
                Some(path) if reader::file_id(&path) == Lookup::Found(id) => Lookup::Found(path),
                _ => Lookup::Nothing,
            }
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mount(device: &str, point: &str, source: &str) -> Mount {
        Mount {
            device: device.into(),
            point: point.into(),
            source: source.into(),
        }
    }

    #[test]
    fn mounts_are_read_with_odd_names_and_any_number_of_optional_fields() {
        let text = b"46 1 253:2 / / rw,relatime shared:1 - ext4 /dev/vda2 rw\n\
            61 46 8:1 /sub /media/me/My\\040disk\\011a\\012b\\134040c rw - vfat /dev/sda1 rw\n\
            62 46 0:30 / /caf\xc3\xa9 rw shared:1 master:2 unbindable - tmpfs tmpfs rw\n\
            63 46 0:31 / /mnt/- rw - fuse.x - rw\n";
        let expected = [
            mount("253:2", "/", "/dev/vda2"),
            mount("8:1", "/media/me/My disk\ta\nb\\040c", "/dev/sda1"),
            mount("0:30", "/café", "tmpfs"),
            mount("0:31", "/mnt/-", "-"),
        ];
        assert_eq!(parse_mounts(text), expected);
    }

    #[test]
    fn a_damaged_mount_line_is_left_out() {
        for line in [
            "",
            " ",
            "46 1 253:2 / /",
            "46 1 253:2 / / rw",
            "46 1 253:2 / / rw shared:1",
            "46 1 253:2 / / rw - ext4",
        ] {
            let text = format!("{line}\n47 1 8:1 / /a rw - ext4 /dev/sda1 rw");
            let expected = [mount("8:1", "/a", "/dev/sda1")];
            assert_eq!(parse_mounts(text.as_bytes()), expected, "{line:?}");
        }
        assert_eq!(parse_mounts(b""), []);
    }

    #[test]
    fn a_broken_escape_stays_as_it_is() {
        for (text, path) in [
            ("/a\\", "/a\\"),
            ("/a\\04", "/a\\04"),
            ("/a\\09x", "/a\\09x"),
            ("/a\\777", "/a\\777"),
            ("/a\\040", "/a "),
            ("/\\040\\040b", "/  b"),
        ] {
            assert_eq!(unescape(text.as_bytes()), Path::new(path), "{text}");
        }
    }

    #[test]
    fn a_path_is_on_its_deepest_and_last_mount() {
        let mounts = [
            mount("1:1", "/", "root"),
            mount("1:2", "/media/me/disk", "old"),
            mount("1:3", "/media/me/disk", "new"),
            mount("1:4", "/media", "media"),
        ];
        for (path, source) in [
            ("/", "root"),
            ("/home/me/T.AppImage", "root"),
            ("/media/me/disk", "new"),
            ("/media/me/disk/a/T.AppImage", "new"),
            ("/media/me/disk2/T.AppImage", "media"),
            ("/media2", "root"),
        ] {
            let found = mount_of(&mounts, Path::new(path)).unwrap();
            assert_eq!(found.source, Path::new(source), "{path}");
        }
        assert_eq!(mount_of(&[], Path::new("/a")), None);
        let without_disk = [mounts[0].clone(), mounts[3].clone()];
        let found = mount_of(&without_disk, Path::new("/media/me/disk/a")).unwrap();
        assert_eq!(found.source, Path::new("media"), "the disk is gone");
    }

    fn folders(mounts: &[Mount], path: &str, top: &str) -> Vec<PathBuf> {
        trash_folders(
            Path::new("/home/me/.local/share/Trash"),
            mounts,
            Path::new(path),
            Path::new(top),
            1000,
        )
        .into_iter()
        .map(|trash| trash.folder)
        .collect()
    }

    #[test]
    fn the_trash_folders_are_those_of_the_file_system_of_the_path() {
        let mounts = [
            mount("1:1", "/", "root"),
            mount("1:2", "/media/me/disk", "disk"),
            mount("1:1", "/srv/bound", "root"),
            mount("1:3", "/net", "server:/x"),
        ];
        let paths = |names: &[&str]| names.iter().map(PathBuf::from).collect::<Vec<_>>();
        assert_eq!(
            folders(&mounts, "/home/me", "/"),
            paths(&[
                "/home/me/.local/share/Trash",
                "/.Trash/1000",
                "/.Trash-1000",
                "/srv/bound/.Trash/1000",
                "/srv/bound/.Trash-1000",
            ])
        );
        let disk = paths(&[
            "/home/me/.local/share/Trash",
            "/media/me/disk/.Trash/1000",
            "/media/me/disk/.Trash-1000",
        ]);
        assert_eq!(
            folders(&mounts, "/media/me/disk/apps", "/media/me/disk"),
            disk
        );
        let subvolume = folders(&mounts, "/media/me/disk/sub/a", "/media/me/disk/sub");
        assert_eq!(subvolume[1], Path::new("/media/me/disk/sub/.Trash/1000"));
        assert_eq!(subvolume[3..], disk[1..]);
        assert_eq!(folders(&[], "/a", "/").len(), 3, "without a mount table");
    }

    #[test]
    fn only_what_is_in_the_files_of_a_trash_is_in_it() {
        let trash = Trash {
            folder: "/d/.Trash-1000".into(),
            top: "/d".into(),
        };
        for (path, holds) in [
            ("/d/.Trash-1000/files/T.AppImage", true),
            ("/d/.Trash-1000/files/apps/T.AppImage", true),
            ("/d/.Trash-1000/info/T.AppImage", false),
            ("/d/.Trash-1000/files2/T.AppImage", false),
            ("/d/.Trash-1001/files/T.AppImage", false),
            ("/d/T.AppImage", false),
        ] {
            assert_eq!(trash.holds(Path::new(path)), holds, "{path}");
        }
    }

    #[test]
    fn the_original_path_of_a_record_is_decoded() {
        for (path, expected) in [
            ("/home/me/T.AppImage", "/home/me/T.AppImage"),
            (
                "/a/Tool%20crab%20%C3%A9.AppImage",
                "/a/Tool crab é.AppImage",
            ),
            ("/a/100%25%0Anew", "/a/100%\nnew"),
            ("/a/Tool crab é", "/a/Tool crab é"),
            ("apps/T.AppImage", "apps/T.AppImage"),
            ("/a=b", "/a=b"),
        ] {
            let record = format!("[Trash Info]\nPath={path}\nDeletionDate=2026-12-29T10:00:00\n");
            let found = original_path(record.as_bytes());
            assert_eq!(found, Some(expected.into()), "{path}");
        }
        let not_utf8 = original_path(b"[Trash Info]\nPath=/a/%FF").unwrap();
        assert_eq!(not_utf8.into_os_string().into_vec(), b"/a/\xff");
        let first = original_path(b"[Trash Info]\nDeletionDate=x\nPath=/a\nPath=/b\n");
        assert_eq!(first, Some("/a".into()));
    }

    #[test]
    fn a_record_without_a_usable_path_gives_none() {
        for record in [
            &b""[..],
            b"[Trash Info]\n",
            b"[Trash Info]\nDeletionDate=2026-12-29T10:00:00\n",
            b"[Trash Info]\nPath=\n",
            b"[Trash Info]\nPath=/a%2\n",
            b"[Trash Info]\nPath=/a%zz\n",
            b"[Trash Info]\nPath=/a%00b\n",
            b"[Trash Info]\npath=/a\n",
            b"[Trash Info]\n[Other]\nPath=/a\n",
            b"Path=/a\n",
            b"[Trash Info]\nPath=/\xff\n",
        ] {
            let name = String::from_utf8_lossy(record);
            assert_eq!(original_path(record), None, "{name:?}");
        }
    }

    #[test]
    fn a_record_gives_the_place_of_the_app_or_of_its_folder() {
        let trash = Trash {
            folder: "/d/.Trash-1000".into(),
            top: "/d".into(),
        };
        let place = |name: &str, path: &str| {
            let record = format!("[Trash Info]\nPath={path}\n");
            trash.place_of(
                Path::new("/d/my apps/T.AppImage"),
                OsStr::new(name),
                record.as_bytes(),
            )
        };
        let files = |path: &str| Some(PathBuf::from("/d/.Trash-1000/files").join(path));
        for (name, path, expected) in [
            (
                "T.AppImage.trashinfo",
                "my%20apps/T.AppImage",
                files("T.AppImage"),
            ),
            (
                "T.2.AppImage.trashinfo",
                "my%20apps/T.AppImage",
                files("T.2.AppImage"),
            ),
            (
                "T.AppImage.trashinfo",
                "/d/my%20apps/T.AppImage",
                files("T.AppImage"),
            ),
            (
                "my apps.trashinfo",
                "my%20apps",
                files("my apps/T.AppImage"),
            ),
            ("my.trashinfo", "my", None),
            ("U.AppImage.trashinfo", "my%20apps/U.AppImage", None),
            ("T.AppImage", "my%20apps/T.AppImage", None),
            (".trashinfo", "my%20apps/T.AppImage", None),
        ] {
            assert_eq!(
                place(name, path).map(PathBuf::into_os_string),
                expected.map(PathBuf::into_os_string),
                "{name} {path}"
            );
        }
    }
}
