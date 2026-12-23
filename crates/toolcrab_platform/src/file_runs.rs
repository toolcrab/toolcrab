//! Whether opening a file could run something: a program, a script, an installer, or a shortcut
//! that may lead to one. Such a file is better shown in its folder than opened. The rules of all
//! three OSes are plain Rust, tested on every OS. A type they do not know runs only with the
//! execute bit.

use std::ffi::OsStr;
use std::io;
use std::path::Path;

/// Runs, or is run by a commonly installed program, on every OS.
const ANYWHERE: &[&str] = &[
    "bash", "bat", "cmd", "csh", "exe", "fish", "jar", "jnlp", "ksh", "msi", "pl", "ps1", "py",
    "pyc", "pyw", "pyz", "pyzw", "rb", "sh", "tcl", "url", "zsh",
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
    "applescript",
    "command",
    "configprofile",
    "fileloc",
    "inetloc",
    "ipa",
    "mobileconfig",
    "scpt",
    "shortcut",
    "terminal",
    "tool",
    "webloc",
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
    "ahk",
    "application",
    "appinstaller",
    "appref-ms",
    "appx",
    "appxbundle",
    "chm",
    "com",
    "cpl",
    "diagcab",
    "diagcfg",
    "diagpkg",
    "gadget",
    "hlp",
    "hta",
    "inf",
    "ins",
    "isp",
    "job",
    "js",
    "jse",
    "library-ms",
    "lnk",
    "msc",
    "msh",
    "msix",
    "msixbundle",
    "msp",
    "mst",
    "msu",
    "pif",
    "ppkg",
    "ps1xml",
    "ps2",
    "psc1",
    "psd1",
    "psm1",
    "rdp",
    "reg",
    "scf",
    "scr",
    "sct",
    "search-ms",
    "settingcontent-ms",
    "shb",
    "shs",
    "vb",
    "vbe",
    "vbs",
    "website",
    "wsb",
    "wsc",
    "wsf",
    "wsh",
    "xbap",
    "xll",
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
/// by what it leads to. Reads metadata only, never the content; an error when `path` is gone or
/// a link leads nowhere. It blocks on a slow disk.
pub fn file_runs(path: &Path) -> io::Result<bool> {
    let own = std::fs::symlink_metadata(path)?;
    if !own.is_symlink() {
        return Ok(runs_here(path, &own));
    }
    let target = std::fs::canonicalize(path)?;
    let metadata = std::fs::metadata(&target)?;
    Ok(runs_here(path, &metadata) || runs_here(&target, &metadata))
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

/// The macOS rule for the item `name`. A folder runs only as a package of a kind that holds a
/// program; a document package (`.rtfd`) and a plain folder do not.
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
fn extension(name: &OsStr) -> String {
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
    fn a_folder_runs_only_as_a_macos_package_with_a_program() {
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
}
