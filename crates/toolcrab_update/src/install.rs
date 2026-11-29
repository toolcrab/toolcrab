//! How this copy of Toolcrab was installed, the release file that fits it and what an update
//! does with that file. Pure: the facts about the running program come in as values.

use std::path::{Path, PathBuf};

use crate::release::{Asset, Release};
use crate::version::Version;

/// The checksum list every release carries.
pub const SUMS_NAME: &str = "SHA256SUMS";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    MacOs,
    Windows,
    Linux,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arch {
    X64,
    Arm64,
}

/// What the running program knows about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramFacts {
    pub os: Os,
    /// Built without `--release` (`cfg!(debug_assertions)`).
    pub debug_build: bool,
    /// Started by `cargo run` (cargo set `CARGO` in the environment).
    pub cargo_run: bool,
    /// The running executable.
    pub exe: PathBuf,
    /// `$APPIMAGE`: the AppImage file this program runs from, if any.
    pub appimage: Option<PathBuf>,
    /// The Windows installer's uninstaller (`unins000.exe`) is in the executable's folder.
    pub uninstaller_beside_exe: bool,
}

/// How this copy was installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Install {
    /// By our Windows installer, per user.
    WindowsInstaller,
    /// An AppImage file, at this path.
    AppImage(PathBuf),
    /// Our `.deb` package (`/usr/bin/toolcrab`).
    Deb,
    /// An app bundle on macOS (`….app/Contents/MacOS/`).
    MacApp,
    /// A development or source build, or a copy placed by hand: never offered an update.
    Unmanaged,
}

/// Tells how the program described by `facts` was installed.
pub fn kind(facts: &ProgramFacts) -> Install {
    if facts.debug_build || facts.cargo_run || parts(&facts.exe).any(|part| part == "target") {
        return Install::Unmanaged;
    }
    let folders: Vec<&str> = parts(&facts.exe).collect();
    let folders = &folders[..folders.len().saturating_sub(1)];
    match facts.os {
        Os::Windows if facts.uninstaller_beside_exe => Install::WindowsInstaller,
        Os::Linux => match &facts.appimage {
            Some(path) => Install::AppImage(path.clone()),
            None if folders == ["", "usr", "bin"] => Install::Deb,
            None => Install::Unmanaged,
        },
        Os::MacOs if matches!(folders, [.., app, "Contents", "MacOS"] if app.ends_with(".app")) => {
            Install::MacApp
        }
        _ => Install::Unmanaged,
    }
}

/// The parts of a path split at `/` and `\`, whatever the OS running this code: a leading
/// separator gives an empty first part.
fn parts(path: &Path) -> impl Iterator<Item = &str> {
    path.to_str().unwrap_or_default().split(['/', '\\'])
}

/// The name of the release file for this install at `version` on `arch`; none for an
/// unmanaged copy or an architecture without a build (macOS on x64).
pub fn asset_name(install: &Install, version: &Version, arch: Arch) -> Option<String> {
    let name = match (install, arch) {
        (Install::WindowsInstaller, Arch::X64) => "windows-x64-setup.exe",
        (Install::WindowsInstaller, Arch::Arm64) => "windows-arm64-setup.exe",
        (Install::AppImage(_), Arch::X64) => "linux-x86_64.AppImage",
        (Install::AppImage(_), Arch::Arm64) => "linux-aarch64.AppImage",
        (Install::Deb, Arch::X64) => "linux-amd64.deb",
        (Install::Deb, Arch::Arm64) => "linux-arm64.deb",
        (Install::MacApp, Arch::Arm64) => "macos-arm64.zip",
        (Install::MacApp, Arch::X64) | (Install::Unmanaged, _) => return None,
    };
    Some(format!("Toolcrab-{version}-{name}"))
}

/// What an update to a release does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    /// Download `installer`, check it against `sums`, run it and quit.
    RunInstaller { installer: Asset, sums: Asset },
    /// Download `file`, check it against `sums` and put it in place of `target`.
    ReplaceFile {
        target: PathBuf,
        file: Asset,
        sums: Asset,
    },
    /// Only show the release page.
    OpenPage { url: String, reason: PageReason },
}

/// Why an update only opens the release page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageReason {
    /// This kind of install is updated by the user (a package, the macOS app, an unmanaged
    /// copy).
    Manual,
    /// The release has no file for this install and architecture.
    NoAsset,
    /// The release has no `SHA256SUMS`, so a download cannot be checked.
    NoSums,
    /// The AppImage's folder cannot be written.
    NotWritable,
}

/// The plan for updating `install` on `arch` to `release`. `folder_writable`: the AppImage's
/// folder can be written (read only for an AppImage).
pub fn plan(install: &Install, release: &Release, arch: Arch, folder_writable: bool) -> Plan {
    let page = |reason| Plan::OpenPage {
        url: release.page_url.clone(),
        reason,
    };
    if !matches!(install, Install::WindowsInstaller | Install::AppImage(_)) {
        return page(PageReason::Manual);
    }
    let Some(file) = asset_name(install, &release.version, arch).and_then(|n| release.asset(&n))
    else {
        return page(PageReason::NoAsset);
    };
    let Some(sums) = release.asset(SUMS_NAME) else {
        return page(PageReason::NoSums);
    };
    let (file, sums) = (file.clone(), sums.clone());
    match install {
        Install::AppImage(_) if !folder_writable => page(PageReason::NotWritable),
        Install::AppImage(target) => Plan::ReplaceFile {
            target: target.clone(),
            file,
            sums,
        },
        _ => Plan::RunInstaller {
            installer: file,
            sums,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_OS: [Os; 3] = [Os::MacOs, Os::Windows, Os::Linux];

    fn facts(os: Os, exe: &str) -> ProgramFacts {
        ProgramFacts {
            os,
            debug_build: false,
            cargo_run: false,
            exe: PathBuf::from(exe),
            appimage: None,
            uninstaller_beside_exe: false,
        }
    }

    const WINDOWS_EXE: &str = r"C:\Users\me\AppData\Local\Programs\Toolcrab\toolcrab.exe";
    const MAC_EXE: &str = "/Applications/Toolcrab.app/Contents/MacOS/toolcrab";
    const APPIMAGE_EXE: &str = "/tmp/.mount_ToolcrXyz/usr/bin/toolcrab";

    fn windows_installed() -> ProgramFacts {
        ProgramFacts {
            uninstaller_beside_exe: true,
            ..facts(Os::Windows, WINDOWS_EXE)
        }
    }

    fn appimage() -> ProgramFacts {
        ProgramFacts {
            appimage: Some("/home/me/Apps/Toolcrab.AppImage".into()),
            ..facts(Os::Linux, APPIMAGE_EXE)
        }
    }

    #[test]
    fn each_install_on_its_own_os() {
        assert_eq!(kind(&windows_installed()), Install::WindowsInstaller);
        assert_eq!(
            kind(&appimage()),
            Install::AppImage("/home/me/Apps/Toolcrab.AppImage".into())
        );
        assert_eq!(kind(&facts(Os::Linux, "/usr/bin/toolcrab")), Install::Deb);
        assert_eq!(kind(&facts(Os::MacOs, MAC_EXE)), Install::MacApp);
        let home_app = "/Users/me/Applications/Toolcrab Beta.app/Contents/MacOS/toolcrab";
        assert_eq!(kind(&facts(Os::MacOs, home_app)), Install::MacApp);
    }

    #[test]
    fn dev_builds_are_unmanaged_on_every_os() {
        let managed = [
            windows_installed(),
            appimage(),
            facts(Os::Linux, "/usr/bin/toolcrab"),
            facts(Os::MacOs, MAC_EXE),
        ];
        for base in managed {
            assert_ne!(kind(&base), Install::Unmanaged);
            let debug = ProgramFacts {
                debug_build: true,
                ..base.clone()
            };
            assert_eq!(kind(&debug), Install::Unmanaged, "{debug:?}");
            let cargo = ProgramFacts {
                cargo_run: true,
                ..base.clone()
            };
            assert_eq!(kind(&cargo), Install::Unmanaged, "{cargo:?}");
        }
    }

    #[test]
    fn an_exe_in_a_target_folder_is_unmanaged() {
        let in_target = [
            (Os::Windows, r"C:\src\toolcrab\target\release\toolcrab.exe"),
            (Os::Linux, "/home/me/src/toolcrab/target/release/toolcrab"),
            (
                Os::MacOs,
                "/Users/me/src/toolcrab/target/release/bundle/Toolcrab.app/Contents/MacOS/toolcrab",
            ),
        ];
        for (os, exe) in in_target {
            let facts = ProgramFacts {
                uninstaller_beside_exe: true,
                appimage: (os == Os::Linux).then(|| "/x/Toolcrab.AppImage".into()),
                ..facts(os, exe)
            };
            assert_eq!(kind(&facts), Install::Unmanaged, "{exe}");
        }
        let similar = facts(
            Os::MacOs,
            "/Applications/targets/Toolcrab.app/Contents/MacOS/toolcrab",
        );
        assert_eq!(
            kind(&similar),
            Install::MacApp,
            "only a folder named exactly `target`"
        );
    }

    #[test]
    fn windows_without_our_uninstaller_is_unmanaged() {
        assert_eq!(kind(&facts(Os::Windows, WINDOWS_EXE)), Install::Unmanaged);
        assert_eq!(
            kind(&facts(Os::Windows, r"D:\portable\toolcrab.exe")),
            Install::Unmanaged
        );
    }

    #[test]
    fn linux_outside_usr_bin_and_not_an_appimage_is_unmanaged() {
        for exe in [
            "/usr/local/bin/toolcrab",
            "/home/me/.cargo/bin/toolcrab",
            "/usr/bin/sub/toolcrab",
            "/opt/usr/bin/toolcrab",
            "usr/bin/toolcrab",
            "/usr/bin",
            "",
        ] {
            assert_eq!(kind(&facts(Os::Linux, exe)), Install::Unmanaged, "{exe:?}");
        }
    }

    #[test]
    fn mac_outside_an_app_bundle_is_unmanaged() {
        for exe in [
            "/usr/local/bin/toolcrab",
            "/Applications/Toolcrab/Contents/MacOS/toolcrab",
            "/Applications/Toolcrab.app/Contents/toolcrab",
            "/Applications/Toolcrab.app/toolcrab",
            "/Contents/MacOS/toolcrab",
        ] {
            assert_eq!(kind(&facts(Os::MacOs, exe)), Install::Unmanaged, "{exe}");
        }
    }

    #[test]
    fn facts_of_another_os_do_not_count() {
        let not_windows = ProgramFacts {
            uninstaller_beside_exe: true,
            ..facts(Os::MacOs, "/x/toolcrab")
        };
        assert_eq!(kind(&not_windows), Install::Unmanaged);
        let not_linux = ProgramFacts {
            os: Os::Windows,
            ..appimage()
        };
        assert_eq!(kind(&not_linux), Install::Unmanaged);
        let not_linux = ProgramFacts {
            os: Os::MacOs,
            ..appimage()
        };
        assert_eq!(kind(&not_linux), Install::Unmanaged);
        assert_eq!(
            kind(&facts(Os::Windows, "/usr/bin/toolcrab")),
            Install::Unmanaged
        );
        assert_eq!(kind(&facts(Os::Linux, MAC_EXE)), Install::Unmanaged);
        assert_eq!(kind(&facts(Os::Windows, MAC_EXE)), Install::Unmanaged);
    }

    #[test]
    fn an_appimage_wins_over_usr_bin() {
        let facts = ProgramFacts {
            appimage: Some("/a/T.AppImage".into()),
            ..facts(Os::Linux, "/usr/bin/toolcrab")
        };
        assert_eq!(kind(&facts), Install::AppImage("/a/T.AppImage".into()));
    }

    #[test]
    fn a_plain_exe_is_unmanaged_on_every_os() {
        for os in ALL_OS {
            assert_eq!(kind(&facts(os, "toolcrab")), Install::Unmanaged, "{os:?}");
        }
    }

    fn v(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    #[test]
    fn asset_names() {
        let version = v("0.2.0-beta.3");
        let appimage = Install::AppImage("/a".into());
        let cases = [
            (
                Install::WindowsInstaller,
                Arch::X64,
                Some("Toolcrab-0.2.0-beta.3-windows-x64-setup.exe"),
            ),
            (
                Install::WindowsInstaller,
                Arch::Arm64,
                Some("Toolcrab-0.2.0-beta.3-windows-arm64-setup.exe"),
            ),
            (
                appimage.clone(),
                Arch::X64,
                Some("Toolcrab-0.2.0-beta.3-linux-x86_64.AppImage"),
            ),
            (
                appimage,
                Arch::Arm64,
                Some("Toolcrab-0.2.0-beta.3-linux-aarch64.AppImage"),
            ),
            (
                Install::Deb,
                Arch::X64,
                Some("Toolcrab-0.2.0-beta.3-linux-amd64.deb"),
            ),
            (
                Install::Deb,
                Arch::Arm64,
                Some("Toolcrab-0.2.0-beta.3-linux-arm64.deb"),
            ),
            (
                Install::MacApp,
                Arch::Arm64,
                Some("Toolcrab-0.2.0-beta.3-macos-arm64.zip"),
            ),
            (Install::MacApp, Arch::X64, None),
            (Install::Unmanaged, Arch::X64, None),
            (Install::Unmanaged, Arch::Arm64, None),
        ];
        for (install, arch, name) in cases {
            assert_eq!(
                asset_name(&install, &version, arch).as_deref(),
                name,
                "{install:?} {arch:?}"
            );
        }
    }

    #[test]
    fn asset_names_drop_build_metadata() {
        assert_eq!(
            asset_name(&Install::Deb, &v("v1.0.0+abc"), Arch::X64).as_deref(),
            Some("Toolcrab-1.0.0-linux-amd64.deb")
        );
    }

    fn asset(name: &str) -> Asset {
        Asset {
            name: name.into(),
            size: 10,
            url: format!("https://x/{name}"),
        }
    }

    fn release(names: &[&str]) -> Release {
        Release {
            version: v("1.1.0"),
            tag: "v1.1.0".into(),
            page_url: "https://x/page".into(),
            notes: String::new(),
            published_at: None,
            assets: names.iter().map(|n| asset(n)).collect(),
        }
    }

    const FULL: [&str; 8] = [
        "SHA256SUMS",
        "Toolcrab-1.1.0-windows-x64-setup.exe",
        "Toolcrab-1.1.0-windows-arm64-setup.exe",
        "Toolcrab-1.1.0-linux-x86_64.AppImage",
        "Toolcrab-1.1.0-linux-aarch64.AppImage",
        "Toolcrab-1.1.0-linux-amd64.deb",
        "Toolcrab-1.1.0-linux-arm64.deb",
        "Toolcrab-1.1.0-macos-arm64.zip",
    ];

    fn page(reason: PageReason) -> Plan {
        Plan::OpenPage {
            url: "https://x/page".into(),
            reason,
        }
    }

    #[test]
    fn windows_runs_the_installer_for_its_arch() {
        let release = release(&FULL);
        for (arch, name) in [
            (Arch::X64, "Toolcrab-1.1.0-windows-x64-setup.exe"),
            (Arch::Arm64, "Toolcrab-1.1.0-windows-arm64-setup.exe"),
        ] {
            assert_eq!(
                plan(&Install::WindowsInstaller, &release, arch, false),
                Plan::RunInstaller {
                    installer: asset(name),
                    sums: asset("SHA256SUMS")
                }
            );
        }
    }

    #[test]
    fn an_appimage_replaces_its_file_when_the_folder_is_writable() {
        let install = Install::AppImage("/home/me/Apps/Toolcrab.AppImage".into());
        assert_eq!(
            plan(&install, &release(&FULL), Arch::Arm64, true),
            Plan::ReplaceFile {
                target: "/home/me/Apps/Toolcrab.AppImage".into(),
                file: asset("Toolcrab-1.1.0-linux-aarch64.AppImage"),
                sums: asset("SHA256SUMS"),
            }
        );
        assert_eq!(
            plan(&install, &release(&FULL), Arch::X64, false),
            page(PageReason::NotWritable)
        );
    }

    #[test]
    fn packages_and_the_mac_app_open_the_page() {
        for install in [Install::Deb, Install::MacApp, Install::Unmanaged] {
            for arch in [Arch::X64, Arch::Arm64] {
                for writable in [false, true] {
                    assert_eq!(
                        plan(&install, &release(&FULL), arch, writable),
                        page(PageReason::Manual),
                        "{install:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_missing_file_for_this_arch_opens_the_page() {
        let only_x64 = release(&[
            "SHA256SUMS",
            "Toolcrab-1.1.0-windows-x64-setup.exe",
            "Toolcrab-1.1.0-linux-x86_64.AppImage",
        ]);
        assert_eq!(
            plan(&Install::WindowsInstaller, &only_x64, Arch::Arm64, true),
            page(PageReason::NoAsset)
        );
        let appimage = Install::AppImage("/a".into());
        assert_eq!(
            plan(&appimage, &only_x64, Arch::Arm64, true),
            page(PageReason::NoAsset)
        );
        assert_eq!(
            plan(&appimage, &release(&[]), Arch::X64, true),
            page(PageReason::NoAsset)
        );
        let other_version = release(&["SHA256SUMS", "Toolcrab-1.0.0-windows-x64-setup.exe"]);
        assert_eq!(
            plan(&Install::WindowsInstaller, &other_version, Arch::X64, true),
            page(PageReason::NoAsset)
        );
    }

    #[test]
    fn a_release_without_sums_opens_the_page() {
        let no_sums = release(&FULL[1..]);
        assert_eq!(
            plan(&Install::WindowsInstaller, &no_sums, Arch::X64, true),
            page(PageReason::NoSums)
        );
        let appimage = Install::AppImage("/a".into());
        assert_eq!(
            plan(&appimage, &no_sums, Arch::X64, false),
            page(PageReason::NoSums),
            "checked before the folder"
        );
    }
}
