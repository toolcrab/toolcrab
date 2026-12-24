//! Whether opening a file could run something: a program, a script, an installer, or a shortcut
//! that may lead to one. Such a file is better shown in its folder than opened. The rules of all
//! three OSes go by the name and are plain Rust, tested on every OS. A type they do not know runs
//! only with the execute bit. On macOS the item itself is looked at too: a name alone does not
//! tell what macOS will do with it.

use std::ffi::OsStr;
use std::io;
use std::path::Path;

/// Runs, or is run by a commonly installed program (Wine for the Windows types), on every OS; also
/// Office files that can hold macros.
const ANYWHERE: &[&str] = &[
    "bash", "bat", "cmd", "com", "cpl", "csh", "docm", "dotm", "exe", "fish", "hta", "jar", "jnlp",
    "ksh", "lnk", "msi", "msp", "pif", "pl", "potm", "ppa", "ppam", "ppsm", "pptm", "ps1", "py",
    "pyc", "pyw", "pyz", "pyzw", "rb", "reg", "scr", "sh", "sldm", "tcl", "url", "vbe", "vbs",
    "wsf", "xla", "xlam", "xll", "xlsb", "xlsm", "xltm", "zsh",
];

/// macOS packages that hold a program or that the system installs; some exist as a file too.
const MACOS_PACKAGES: &[&str] = &[
    "action",
    "app",
    "appex",
    "bundle",
    "component",
    "kext",
    "mpkg",
    "osax",
    "pkg",
    "plugin",
    "prefpane",
    "qlgenerator",
    "saver",
    "scptd",
    "service",
    "systemextension",
    "wdgt",
    "workflow",
    "xpc",
];

/// macOS files that run, install something or lead elsewhere.
const MACOS_FILES: &[&str] = &[
    "afploc",
    "applescript",
    "class",
    "command",
    "configprofile",
    "fileloc",
    "ftploc",
    "inetloc",
    "ipa",
    "mailloc",
    "mobileconfig",
    "newsloc",
    "provisionprofile",
    "scpt",
    "shortcut",
    "term",
    "terminal",
    "tool",
    "vncloc",
    "webloc",
    "wflow",
];

const LINUX: &[&str] = &[
    "apk",
    "appimage",
    "bin",
    "deb",
    "desktop",
    "elf",
    "flatpak",
    "flatpakref",
    "flatpakrepo",
    "out",
    "rpm",
    "run",
    "snap",
];

const WINDOWS: &[&str] = &[
    "a3x",
    "accdb",
    "accde",
    "accdr",
    "ahk",
    "appinstaller",
    "application",
    "appref-ms",
    "appx",
    "appxbundle",
    "au3",
    "chm",
    "diagcab",
    "diagcfg",
    "diagpkg",
    "gadget",
    "hlp",
    "inf",
    "ins",
    "isp",
    "job",
    "js",
    "jse",
    "library-ms",
    "mdb",
    "mde",
    "msc",
    "msh",
    "msix",
    "msixbundle",
    "mst",
    "msu",
    "ppkg",
    "ps1xml",
    "ps2",
    "ps2xml",
    "psc1",
    "psc2",
    "psd1",
    "psm1",
    "rdp",
    "scf",
    "sct",
    "search-ms",
    "searchconnector-ms",
    "settingcontent-ms",
    "shb",
    "shs",
    "vb",
    "website",
    "wsb",
    "wsc",
    "wsh",
    "xbap",
];

/// Types whose execute bit means nothing: some disks (exFAT, network shares) set it on every file.
#[rustfmt::skip]
const DOCUMENTS: &[&str] = &[
    // Text and data
    "cfg", "conf", "css", "csv", "htm", "html", "ini", "json", "log", "markdown", "md", "rtf",
    "srt", "tex", "toml", "tsv", "txt", "vcf", "ics", "xml", "yaml", "yml",
    // Source code that no OS here runs when it is opened
    "c", "cc", "cpp", "cs", "go", "h", "hpp", "java", "js", "jsx", "kt", "rs", "sql", "swift",
    "ts", "tsx",
    // Office and books
    "doc", "docx", "epub", "key", "mobi", "numbers", "odp", "ods", "odt", "pages", "pdf", "ppt",
    "pptx", "ps", "xls", "xlsx",
    // Pictures and design
    "ai", "arw", "avif", "bmp", "cr2", "cr3", "dng", "eps", "fig", "gif", "heic", "heif", "ico",
    "jpeg", "jpg", "jxl", "nef", "orf", "png", "psd", "raf", "raw", "rw2", "sketch", "svg", "tif",
    "tiff", "webp", "xcf",
    // Sound and video
    "aac", "aif", "aiff", "avi", "flac", "m4a", "m4v", "mid", "mkv", "mov", "mp3", "mp4", "mpeg",
    "mpg", "mts", "oga", "ogg", "ogv", "opus", "wav", "webm", "wma", "wmv",
    // Archives, disk images and fonts
    "7z", "bz2", "dmg", "gz", "iso", "otf", "rar", "tar", "tgz", "ttf", "woff", "woff2", "xz",
    "zip", "zst",
];

/// Whether opening `path` on this OS could run something. A link is judged by its own name and
/// by what it leads to. An error when `path` is gone or a link leads nowhere. It blocks on a slow
/// disk.
///
/// Reads metadata only and downloads nothing. On macOS that is the item's `stat`, its Finder flags
/// and the presence of its own "open with" (`getxattr`), for a folder also the `stat` of `Contents`
/// and `Contents/PkgInfo`, and last macOS's own answer (`NSURLIsApplicationKey`), never asked for a
/// cloud-only item. The one content read is macOS's own, of the few bytes of `PkgInfo` in a local
/// document package (`.band`). What macOS does not tell counts as running.
pub fn file_runs(path: &Path) -> io::Result<bool> {
    let own = std::fs::symlink_metadata(path)?;
    if !own.is_symlink() {
        return Ok(runs_here(path, &own) || item_runs(path, &own));
    }
    let target = std::fs::canonicalize(path)?;
    let metadata = std::fs::metadata(&target)?;
    Ok(
        runs_here(path, &metadata)
            || runs_here(&target, &metadata)
            || item_runs(&target, &metadata),
    )
}

/// Whether the item, not a link, runs for a reason its name does not show.
fn item_runs(path: &Path, metadata: &std::fs::Metadata) -> bool {
    #[cfg(target_os = "macos")]
    return crate::macos::item_runs(
        path,
        metadata.is_dir(),
        has_execute_bit(metadata),
        crate::is_cloud_only_by_path(metadata),
    );

    #[cfg(not(target_os = "macos"))]
    {
        let _ = (path, metadata);
        false
    }
}

fn runs_here(path: &Path, metadata: &std::fs::Metadata) -> bool {
    let name = path.file_name().unwrap_or_default();
    let folder = metadata.is_dir();
    if cfg!(target_os = "windows") {
        windows_file_runs(name, folder)
    } else if cfg!(target_os = "macos") {
        macos_file_runs(name, folder, has_execute_bit(metadata))
    } else {
        linux_file_runs(name, folder, has_execute_bit(metadata))
    }
}

#[cfg(unix)]
fn has_execute_bit(metadata: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn has_execute_bit(_: &std::fs::Metadata) -> bool {
    false
}

/// The macOS rule for the item `name`. A folder name runs only as a package of a kind that holds a
/// program; a document package (`.rtfd`) and a plain folder do not. `file_runs` also looks at the
/// item itself.
pub fn macos_file_runs(name: &OsStr, folder: bool, execute_bit: bool) -> bool {
    let extension = extension(name);
    if folder {
        return MACOS_PACKAGES.contains(&extension.as_str());
    }
    MACOS_PACKAGES.contains(&extension.as_str())
        || unix_file_runs(&extension, MACOS_FILES, execute_bit)
}

/// The Linux rule for the item `name`; a folder never runs.
pub fn linux_file_runs(name: &OsStr, folder: bool, execute_bit: bool) -> bool {
    !folder && unix_file_runs(&extension(name), LINUX, execute_bit)
}

/// The Windows rule for the item `name`; a folder never runs.
pub fn windows_file_runs(name: &OsStr, folder: bool) -> bool {
    // Win32 drops trailing dots and spaces, so `a.exe. ` opens `a.exe`.
    let name = name.to_string_lossy();
    let extension = extension(OsStr::new(name.trim_end_matches(['.', ' '])));
    !folder && listed(&extension, WINDOWS)
}

fn unix_file_runs(extension: &str, own: &[&str], execute_bit: bool) -> bool {
    listed(extension, own) || (execute_bit && !DOCUMENTS.contains(&extension))
}

fn listed(extension: &str, own: &[&str]) -> bool {
    ANYWHERE.contains(&extension) || own.contains(&extension)
}

/// What follows the last dot, in lower case; empty without a dot. Unlike `Path::extension`, a
/// name that is only an extension (`.exe`) has one, as the Windows shell sees it.
pub(crate) fn extension(name: &OsStr) -> String {
    name.to_string_lossy()
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn macos(name: &str, execute_bit: bool) -> bool {
        macos_file_runs(OsStr::new(name), false, execute_bit)
    }

    fn linux(name: &str, execute_bit: bool) -> bool {
        linux_file_runs(OsStr::new(name), false, execute_bit)
    }

    fn windows(name: &str) -> bool {
        windows_file_runs(OsStr::new(name), false)
    }

    #[test]
    fn only_the_last_extension_counts_in_any_case() {
        for name in [
            "Invoice.PDF.exe",
            "Invoice.pdf.EXE",
            "a.Exe",
            "cod\u{202e}fdp.exe",
            "Счёт.pdf.exe",
        ] {
            assert!(windows(name), "{name}");
            assert!(macos(name, false), "{name}");
            assert!(linux(name, false), "{name}");
        }
        for name in ["setup.exe.pdf", "exe", "my exe", "notes.exe.txt"] {
            assert!(!windows(name), "{name}");
            assert!(!macos(name, false), "{name}");
            assert!(!linux(name, false), "{name}");
        }
    }

    #[test]
    fn windows_programs_scripts_installers_and_shortcuts_run() {
        for name in [
            "a.com",
            "a.bat",
            "a.CMD",
            "a.ps1",
            "a.vbs",
            "a.js",
            "a.wsf",
            "a.hta",
            "a.msi",
            "a.msix",
            "a.appinstaller",
            "a.scr",
            "a.cpl",
            "a.reg",
            "Report.pdf.lnk",
            "site.url",
            ".exe",
            "a.exe.",
            "a.exe . ",
            "a.searchConnector-ms",
            "a.psc2",
            "a.ps2xml",
            "a.au3",
            "a.a3x",
            "a.accde",
            "a.mde",
            "a.accdb",
            "a.accdr",
            "a.mdb",
        ] {
            assert!(windows(name), "{name}");
        }
        for name in [
            "a.pdf", "a.docx", "a.jpg", "a.txt", "a.zip", "README", "a.", "", "a.xyz",
        ] {
            assert!(!windows(name), "{name}");
        }
    }

    #[test]
    fn macos_programs_scripts_installers_and_shortcuts_run_without_the_bit() {
        for name in [
            "a.command",
            "a.TOOL",
            "a.terminal",
            "a.sh",
            "a.py",
            "a.scpt",
            "a.pkg",
            "a.mobileconfig",
            "a.jar",
            "a.webloc",
            "a.fileloc",
            "a.term",
            "a.class",
            "a.ftploc",
            "a.afploc",
            "a.vncloc",
            "a.mailloc",
            "a.newsloc",
            "a.wflow",
            "a.provisionprofile",
        ] {
            assert!(macos(name, false), "{name}");
        }
        for name in ["a.pdf", "a.js", "a.dmg", "README", "a.xyz", "a.desktop"] {
            assert!(!macos(name, false), "{name}");
        }
    }

    #[test]
    fn linux_programs_scripts_installers_and_launchers_run_without_the_bit() {
        for name in [
            "a.AppImage",
            "a.run",
            "a.sh",
            "a.py",
            "a.desktop",
            "a.deb",
            "a.rpm",
            "a.flatpakref",
            "a.snap",
            "a.jar",
        ] {
            assert!(linux(name, false), "{name}");
        }
        for name in ["a.pdf", "a.js", "a.iso", "README", "a.xyz", "a.command"] {
            assert!(!linux(name, false), "{name}");
        }
    }

    #[test]
    fn office_files_with_macros_run_on_every_os() {
        for name in [
            "a.docm", "a.XLSM", "a.pptm", "a.dotm", "a.xltm", "a.potm", "a.ppsm", "a.ppam",
            "a.xlam", "a.sldm", "a.xll", "a.xlsb", "a.xla", "a.ppa",
        ] {
            assert!(windows(name), "{name}");
            assert!(macos(name, false), "{name}");
            assert!(linux(name, false), "{name}");
        }
    }

    #[test]
    fn windows_programs_and_shortcuts_that_wine_opens_run_on_every_os() {
        for name in [
            "Invoice.pdf.lnk",
            "Budget.xlsb",
            "a.com",
            "a.cpl",
            "a.hta",
            "a.msp",
            "a.pif",
            "a.reg",
            "a.scr",
            "a.vbe",
            "a.vbs",
            "a.wsf",
        ] {
            assert!(windows(name), "{name}");
            assert!(macos(name, false), "{name}");
            assert!(linux(name, false), "{name}");
        }
    }

    #[test]
    fn the_execute_bit_alone_does_not_make_a_document_run() {
        for name in [
            "photo.jpg",
            "IMG_1.HEIC",
            "report.pdf",
            "notes.txt",
            "a.docx",
            "film.mkv",
            "backup.tar.gz",
            "main.rs",
        ] {
            assert!(!macos(name, true), "{name}");
            assert!(!linux(name, true), "{name}");
        }
    }

    #[test]
    fn the_execute_bit_makes_a_name_that_tells_nothing_run() {
        for name in [
            "README",
            "kubectl",
            "kubectl-1.28",
            "tool.x86_64",
            "a.out",
            "a.",
        ] {
            assert!(macos(name, true), "{name}");
            assert!(linux(name, true), "{name}");
        }
    }

    #[test]
    fn a_folder_name_runs_only_as_a_macos_package_with_a_program() {
        let folder = |name: &str| macos_file_runs(OsStr::new(name), true, true);
        for name in [
            "Safari.app",
            "Photo.jpg.APP",
            "a.pkg",
            "a.prefPane",
            "a.workflow",
        ] {
            assert!(folder(name), "{name}");
        }
        for name in [
            "Documents",
            "a.rtfd",
            "a.photoslibrary",
            "a.xcodeproj",
            "a.sh",
            "a.command",
            "v1.2",
        ] {
            assert!(!folder(name), "{name}");
        }
        for name in ["Safari.app", "a.exe", "a.run", "Documents"] {
            assert!(!linux_file_runs(OsStr::new(name), true, true), "{name}");
            assert!(!windows_file_runs(OsStr::new(name), true), "{name}");
        }
    }

    #[test]
    fn the_extension_lists_are_lower_case_and_no_document_is_in_a_unix_run_list() {
        for extension in [
            ANYWHERE,
            MACOS_PACKAGES,
            MACOS_FILES,
            LINUX,
            WINDOWS,
            DOCUMENTS,
        ]
        .concat()
        {
            assert_eq!(extension, extension.to_ascii_lowercase());
        }
        for document in DOCUMENTS {
            assert!(!listed(document, MACOS_PACKAGES), "{document}");
            assert!(!listed(document, MACOS_FILES), "{document}");
            assert!(!listed(document, LINUX), "{document}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_judged_by_its_target_too() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let dir = std::env::temp_dir().join(format!("toolcrab-file-runs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let script = dir.join("script.sh");
        let tool = dir.join("tool");
        let photo = dir.join("photo.jpg");
        for file in [&script, &tool, &photo] {
            std::fs::write(file, "").unwrap();
            std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let link = |name: &str, target: &Path| {
            let link = dir.join(name);
            symlink(target, &link).unwrap();
            file_runs(&link)
        };
        assert!(file_runs(&script).unwrap());
        assert!(file_runs(&tool).unwrap());
        assert!(!file_runs(&photo).unwrap());
        assert!(!file_runs(&dir).unwrap());
        assert!(link("to-script.pdf", &script).unwrap());
        assert!(link("to-tool.pdf", &tool).unwrap());
        assert!(!link("to-photo.png", &photo).unwrap());
        assert!(!link("to-folder", &dir).unwrap());
        assert!(link("to-nothing.pdf", &dir.join("gone")).is_err());
        assert!(file_runs(&dir.join("gone")).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Real items and what macOS makes of them. No sample may be one that macOS itself is asked
    /// about and calls an application: asking registers it with LaunchServices.
    #[cfg(target_os = "macos")]
    mod on_macos {
        use std::ffi::CStr;
        use std::os::unix::fs::{PermissionsExt, symlink};

        use super::*;
        use crate::macos::set_attribute;
        use crate::owner_only::testing::test_dir;

        const FINDER_INFO: &CStr = c"com.apple.FinderInfo";
        const OPEN_WITH: &CStr = c"com.apple.LaunchServices.OpenWith";

        fn file(dir: &Path, name: &str, mode: u32) -> std::path::PathBuf {
            let path = dir.join(name);
            std::fs::write(&path, "x").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
            path
        }

        /// A folder macOS takes for an application when its name has an extension of no known
        /// type.
        fn application(dir: &Path, name: &str) -> std::path::PathBuf {
            let path = dir.join(name);
            std::fs::create_dir_all(path.join("Contents")).unwrap();
            std::fs::write(path.join("Contents/PkgInfo"), "APPL????").unwrap();
            path
        }

        #[test]
        fn a_finder_alias_runs_whatever_its_name() {
            let dir = test_dir("file-runs-alias");
            for name in ["Report.pdf", "notes.txt", "Projects"] {
                let alias = file(&dir, name, 0o644);
                assert!(!file_runs(&alias).unwrap(), "{name}");
                let mut info = [0; 32];
                info[8] = 0x80;
                set_attribute(&alias, FINDER_INFO, &info);
                assert!(file_runs(&alias).unwrap(), "{name}");
            }
        }

        #[test]
        fn a_file_of_the_old_application_type_runs() {
            let dir = test_dir("file-runs-type");
            let program = file(&dir, "a.xyz", 0o644);
            assert!(!file_runs(&program).unwrap());
            let mut info = [0; 32];
            info[..4].copy_from_slice(b"APPL");
            set_attribute(&program, FINDER_INFO, &info);
            assert!(file_runs(&program).unwrap());
        }

        #[test]
        fn a_folder_with_the_content_of_an_application_runs_without_the_name() {
            let dir = test_dir("file-runs-application");
            for name in ["Invoice.2024", "v1.2"] {
                let folder = application(&dir, name);
                assert!(file_runs(&folder).unwrap(), "{name}");
                let link = dir.join(format!("{name}.pdf"));
                symlink(&folder, &link).unwrap();
                assert!(file_runs(&link).unwrap(), "{name}");
            }
            let marked = application(&dir, "Invoice");
            let mut info = [0; 32];
            info[8] = 0x20;
            set_attribute(&marked, FINDER_INFO, &info);
            assert!(file_runs(&marked).unwrap());
        }

        #[test]
        fn a_plain_folder_and_a_document_package_do_not_run() {
            let dir = test_dir("file-runs-folder");
            for name in ["Documents", "v1.2", "Mr. Smith"] {
                std::fs::create_dir(dir.join(name)).unwrap();
                assert!(!file_runs(&dir.join(name)).unwrap(), "{name}");
            }
            std::fs::create_dir(dir.join("v1.3")).unwrap();
            std::fs::create_dir(dir.join("v1.3/Contents")).unwrap();
            assert!(!file_runs(&dir.join("v1.3")).unwrap());
            for (name, content) in [
                ("a.rtfd", "TXT.rtf"),
                ("a.pages", "Index.zip"),
                ("a.key", "Index.zip"),
                ("a.Numbers", "Index.zip"),
                ("a.band", "projectData"),
            ] {
                let package = dir.join(name);
                std::fs::create_dir(&package).unwrap();
                file(&package, content, 0o644);
                assert!(!file_runs(&package).unwrap(), "{name}");
            }
        }

        #[test]
        fn a_document_package_with_a_pkg_info_of_its_own_does_not_run() {
            let dir = test_dir("file-runs-band");
            let package = application(&dir, "a.band");
            std::fs::write(package.join("Contents/PkgInfo"), "BNDLband").unwrap();
            file(&package, "projectData", 0o644);
            assert!(!file_runs(&package).unwrap());
        }

        #[test]
        fn a_document_package_that_hides_its_pkg_info_runs() {
            let dir = test_dir("file-runs-hidden-pkg-info");
            let shown = application(&dir, "Invoice.2024");
            assert!(file_runs(&shown).unwrap());

            let contents = dir.join("a.band");
            std::fs::create_dir(&contents).unwrap();
            symlink(shown.join("Contents"), contents.join("Contents")).unwrap();
            assert!(file_runs(&contents).unwrap());

            let pkg_info = dir.join("a.rtfd");
            std::fs::create_dir_all(pkg_info.join("Contents")).unwrap();
            symlink(
                shown.join("Contents/PkgInfo"),
                pkg_info.join("Contents/PkgInfo"),
            )
            .unwrap();
            assert!(file_runs(&pkg_info).unwrap());

            let locked = application(&dir, "a.pages").join("Contents/PkgInfo");
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
            assert!(file_runs(&dir.join("a.pages")).unwrap());
        }

        #[test]
        fn an_executable_document_with_its_own_open_with_runs() {
            let dir = test_dir("file-runs-open-with");
            for name in ["a.txt", "a.pdf"] {
                let document = file(&dir, name, 0o755);
                assert!(!file_runs(&document).unwrap(), "{name}");
                set_attribute(&document, OPEN_WITH, b"x");
                assert!(file_runs(&document).unwrap(), "{name}");
            }
            let plain = file(&dir, "b.txt", 0o644);
            set_attribute(&plain, OPEN_WITH, b"x");
            assert!(!file_runs(&plain).unwrap());
        }
    }
}
