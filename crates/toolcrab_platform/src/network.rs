//! Whether a folder is on another computer, and which mounts can go away. The rules for Linux and
//! Windows are plain Rust, tested on every OS.

use std::path::{Path, PathBuf};

/// Whether `real`, a path as [`std::fs::canonicalize`] gives it, is on a network disk; false when
/// that cannot be told. Lists nothing. Can block for as long as a share does not answer: never
/// call it on the UI thread.
pub fn is_network_folder(real: &Path) -> bool {
    #[cfg(target_os = "macos")]
    return crate::macos::is_network_folder(real);

    #[cfg(target_os = "linux")]
    return std::fs::read("/proc/self/mountinfo")
        .is_ok_and(|mounts| linux_network_folder(&String::from_utf8_lossy(&mounts), real));

    #[cfg(target_os = "windows")]
    return windows_network_folder(&real.to_string_lossy());

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = real;
        false
    }
}

/// The real paths of the mount points whose disk can stop answering: network and FUSE mounts and
/// the triggers of autofs. Comes from the system's mount table: does not block and touches none of
/// the disks. Empty when the table cannot be read, and always on Windows, where a volume mounted in
/// a folder is a link.
pub fn mounts_that_can_go_away() -> Vec<PathBuf> {
    #[cfg(target_os = "macos")]
    return last_at_each_place(crate::macos::mounts());

    #[cfg(target_os = "linux")]
    return std::fs::read("/proc/self/mountinfo")
        .map(|mounts| linux_mounts_that_can_go_away(&String::from_utf8_lossy(&mounts)))
        .unwrap_or_default();

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    Vec::new()
}

/// The types of a mount in `/proc/self/mountinfo` that reach another computer.
const LINUX_NETWORK_TYPES: &[&str] = &[
    "9p",
    "afs",
    "ceph",
    "cifs",
    "fuse.davfs",
    "fuse.glusterfs",
    "fuse.gvfsd-fuse",
    "fuse.rclone",
    "fuse.sshfs",
    "ncpfs",
    "nfs",
    "nfs4",
    "smb3",
    "smbfs",
];

/// [`is_network_folder`] for the text of `/proc/self/mountinfo`: the type of the innermost mount
/// that holds `real`, of the last one when several are at one place.
pub fn linux_network_folder(mountinfo: &str, real: &Path) -> bool {
    let real = real.to_string_lossy();
    let real = Path::new(real.as_ref());
    mountinfo
        .lines()
        .filter_map(linux_mount)
        .filter(|(point, _)| real.starts_with(point))
        .map(|(point, kind)| (point.components().count(), kind))
        .max_by_key(|(depth, _)| *depth)
        .is_some_and(|(_, kind)| LINUX_NETWORK_TYPES.contains(&kind))
}

/// [`mounts_that_can_go_away`] for the text of `/proc/self/mountinfo`. `fuseblk` is not among
/// them: it is a local disk with NTFS or exFAT.
pub fn linux_mounts_that_can_go_away(mountinfo: &str) -> Vec<PathBuf> {
    last_at_each_place(
        mountinfo
            .lines()
            .filter_map(linux_mount)
            .map(|(point, kind)| {
                let goes_away = LINUX_NETWORK_TYPES.contains(&kind)
                    || matches!(kind, "autofs" | "fuse")
                    || kind.starts_with("fuse.");
                (point, goes_away)
            }),
    )
}

/// The mount points marked with true. Of several mounts at one place the last one decides, because
/// it covers the others.
fn last_at_each_place(mounts: impl IntoIterator<Item = (PathBuf, bool)>) -> Vec<PathBuf> {
    let mut marked = Vec::new();
    for (point, is_marked) in mounts {
        marked.retain(|other| *other != point);
        if is_marked {
            marked.push(point);
        }
    }
    marked
}

/// The mount point and the type in a line of `/proc/self/mountinfo`.
fn linux_mount(line: &str) -> Option<(PathBuf, &str)> {
    let (mount, source) = line.split_once(" - ")?;
    let point = unescaped(mount.split(' ').nth(4)?);
    Some((point.into(), source.split(' ').next()?))
}

/// A mount point without the octal escapes the kernel writes for the four characters that would
/// break the line. The backslash comes last, so that it starts no new escape.
fn unescaped(point: &str) -> String {
    point
        .replace("\\040", " ")
        .replace("\\011", "\t")
        .replace("\\012", "\n")
        .replace("\\134", "\\")
}

/// [`is_network_folder`] for a canonical Windows path: there a mapped drive letter is already
/// replaced by its `\\server\share`.
pub fn windows_network_folder(real: &str) -> bool {
    match real.strip_prefix(r"\\?\") {
        Some(verbatim) => verbatim
            .get(..4)
            .is_some_and(|start| start.eq_ignore_ascii_case(r"UNC\")),
        None => real.starts_with(r"\\") && !real.starts_with(r"\\.\"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_takes_the_innermost_and_last_mount() {
        let mounts = "22 1 8:1 / / rw,relatime shared:1 - ext4 /dev/sda1 rw\n\
                      40 22 0:35 / /mnt/nas rw shared:2 - nfs4 nas:/data rw\n\
                      41 40 8:2 / /mnt/nas/disk rw - ext4 /dev/sdb1 rw\n\
                      42 22 0:36 / /mnt/my\\040share rw shared:3 master:1 - cifs //nas/a rw\n\
                      43 22 0:37 / /auto rw - autofs systemd-1 rw\n\
                      44 43 0:38 / /auto rw - nfs nas:/auto rw\n\
                      45 22 8:3 / /media/usb rw - fuseblk /dev/sdc1 rw\n\
                      46 22 0:39 / /home/a/remote rw - fuse.sshfs a@host: rw\n\
                      broken line\n";
        for (path, network) in [
            ("/", false),
            ("/home/a", false),
            ("/home/a/remote/x", true),
            ("/mnt", false),
            ("/mnt/nas", true),
            ("/mnt/nas/a/b", true),
            ("/mnt/nasty", false),
            ("/mnt/nas/disk/a", false),
            ("/mnt/my share/a", true),
            ("/auto/a", true),
            ("/media/usb", false),
        ] {
            assert_eq!(
                linux_network_folder(mounts, Path::new(path)),
                network,
                "{path}"
            );
        }
        assert!(!linux_network_folder("", Path::new("/mnt/nas")));
    }

    #[test]
    fn linux_lists_the_mounts_that_can_go_away() {
        let mounts = "22 1 8:1 / / rw,relatime shared:1 - ext4 /dev/sda1 rw\n\
                      23 22 0:30 / /tmp rw - tmpfs tmpfs rw\n\
                      40 22 0:35 / /mnt/nas rw shared:2 - nfs4 nas:/data rw\n\
                      41 40 8:2 / /mnt/nas/disk rw - ext4 /dev/sdb1 rw\n\
                      42 22 0:36 / /mnt/my\\040share rw shared:3 master:1 - cifs //nas/a rw\n\
                      43 22 0:37 / /auto rw - autofs systemd-1 rw\n\
                      45 22 8:3 / /media/usb rw - fuseblk /dev/sdc1 rw\n\
                      46 22 0:39 / /home/a/remote rw - fuse.sshfs a@host: rw\n\
                      47 22 0:40 / /home/a/plain rw - fuse thing rw\n\
                      48 22 0:41 / /home/a/new rw - fuse.x thing rw\n\
                      49 22 0:42 / /twice/local rw - autofs systemd-1 rw\n\
                      50 49 8:4 / /twice/local rw - ext4 /dev/sdd1 rw\n\
                      51 22 8:5 / /twice/share rw - ext4 /dev/sde1 rw\n\
                      52 51 0:43 / /twice/share rw - nfs nas:/b rw\n\
                      broken line\n";
        let expected = [
            "/mnt/nas",
            "/mnt/my share",
            "/auto",
            "/home/a/remote",
            "/home/a/plain",
            "/home/a/new",
            "/twice/share",
        ];
        assert_eq!(
            linux_mounts_that_can_go_away(mounts),
            expected.map(PathBuf::from)
        );
        assert!(linux_mounts_that_can_go_away("").is_empty());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_system_disks_of_a_mac_do_not_go_away() {
        let system = ["/", "/System/Volumes/Data"].map(PathBuf::from);
        let all = crate::macos::mounts();
        let listed = mounts_that_can_go_away();
        for point in system {
            assert!(all.contains(&(point.clone(), false)), "{point:?}");
            assert!(!listed.contains(&point), "{point:?}");
        }
    }

    #[test]
    fn an_escaped_backslash_starts_no_new_escape() {
        assert_eq!(unescaped(r"/a\040b\011c"), "/a b\tc");
        assert_eq!(unescaped(r"/a\134040"), r"/a\040");
    }

    #[test]
    fn windows_tells_a_share_by_its_path() {
        for (path, network) in [
            (r"\\?\UNC\nas\data\a", true),
            (r"\\nas\data", true),
            (r"\\?\C:\Users\a", false),
            (r"C:\Users\a", false),
            (r"\\.\PhysicalDrive0", false),
            (r"\\?\UNCLE", false),
            (r"\\?\ж", false),
            ("", false),
        ] {
            assert_eq!(windows_network_folder(path), network, "{path}");
        }
    }

    #[test]
    fn a_missing_folder_is_not_on_the_network() {
        assert!(!is_network_folder(Path::new("relative/missing")));
    }
}
