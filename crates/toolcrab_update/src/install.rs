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
    /// The AppImage file this program runs from, if any (`toolcrab_platform::own_appimage`).
    pub appimage: Option<PathBuf>,
    /// The Windows installer's uninstaller (`unins000.exe`) is in the executable's folder.
    pub uninstaller_beside_exe: bool,
    /// What a probe found about the running macOS app bundle; `None` where none was made.
    pub bundle: Option<BundleFacts>,
}

/// What a probe found about the running macOS app bundle, once per run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BundleFacts {
    /// macOS runs it from a hidden read-only copy (App Translocation).
    pub translocated: bool,
    /// Its volume is mounted read-only, as a disk image is.
    pub read_only_volume: bool,
    /// The user can create files in its folder without an administrator.
    pub folder_writable: bool,
    /// It carries our Developer ID signature (`bundle::REQUIREMENT`).
    pub signed_by_us: bool,
}

impl BundleFacts {
    /// Toolcrab may swap this bundle for a new one itself.
    pub fn updates_in_place(&self) -> bool {
        !self.translocated && !self.read_only_volume && self.folder_writable && self.signed_by_us
    }
}

/// An app bundle on macOS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacApp {
    /// The `….app` folder.
    pub bundle: PathBuf,
    /// Toolcrab swaps the bundle itself (`BundleFacts::updates_in_place`).
    pub in_place: bool,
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
    MacApp(MacApp),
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
            Install::MacApp(MacApp {
                bundle: facts
                    .exe
                    .ancestors()
                    .nth(3)
                    .unwrap_or(&facts.exe)
                    .to_path_buf(),
                in_place: facts.bundle.is_some_and(|bundle| bundle.updates_in_place()),
            })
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
        (Install::MacApp(_), Arch::Arm64) => "macos-arm64.zip",
        (Install::MacApp(_), Arch::X64) | (Install::Unmanaged, _) => return None,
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
    /// Download the zip `file`, check it against `sums`, unpack it beside the app bundle
    /// `target`, check the new bundle's signature and swap it in.
    ReplaceBundle {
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
    /// The macOS app runs where Toolcrab cannot replace it: a read-only place, a folder the
    /// user cannot write, or a copy without our signature.
    AppLocation,
}

/// The plan for updating `install` on `arch` to `release`. `folder_writable`: the AppImage's
/// folder can be written (read only for an AppImage).
pub fn plan(install: &Install, release: &Release, arch: Arch, folder_writable: bool) -> Plan {
    let page = |reason| Plan::OpenPage {
        url: release.page_url.clone(),
        reason,
    };
    match install {
        Install::WindowsInstaller | Install::AppImage(_) => {}
        Install::MacApp(app) if app.in_place => {}
        Install::MacApp(_) => return page(PageReason::AppLocation),
        Install::Deb | Install::Unmanaged => return page(PageReason::Manual),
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
        Install::MacApp(app) => Plan::ReplaceBundle {
            target: app.bundle.clone(),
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
            bundle: None,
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
        assert_eq!(
            kind(&facts(Os::MacOs, MAC_EXE)),
            mac_app("/Applications/Toolcrab.app", false)
        );
        let home_app = "/Users/me/Applications/Toolcrab Beta.app/Contents/MacOS/toolcrab";
        assert_eq!(
            kind(&facts(Os::MacOs, home_app)),
            mac_app("/Users/me/Applications/Toolcrab Beta.app", false)
        );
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
            mac_app("/Applications/targets/Toolcrab.app", false),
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
                mac_app("/Applications/Toolcrab.app", true),
                Arch::Arm64,
                Some("Toolcrab-0.2.0-beta.3-macos-arm64.zip"),
            ),
            (
                mac_app("/Applications/Toolcrab.app", false),
                Arch::Arm64,
                Some("Toolcrab-0.2.0-beta.3-macos-arm64.zip"),
            ),
            (mac_app("/Applications/Toolcrab.app", true), Arch::X64, None),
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
    fn packages_open_the_page() {
        for install in [Install::Deb, Install::Unmanaged] {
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
    fn a_mac_app_that_updates_in_place_swaps_its_bundle() {
        let app = mac_app("/Applications/Toolcrab.app", true);
        for writable in [false, true] {
            assert_eq!(
                plan(&app, &release(&FULL), Arch::Arm64, writable),
                Plan::ReplaceBundle {
                    target: "/Applications/Toolcrab.app".into(),
                    file: asset("Toolcrab-1.1.0-macos-arm64.zip"),
                    sums: asset("SHA256SUMS"),
                },
                "the folder was probed with the bundle"
            );
        }
        assert_eq!(
            plan(&app, &release(&FULL), Arch::X64, true),
            page(PageReason::NoAsset),
            "no Intel build"
        );
        assert_eq!(
            plan(&app, &release(&FULL[1..]), Arch::Arm64, true),
            page(PageReason::NoSums)
        );
    }

    #[test]
    fn a_mac_app_that_cannot_be_replaced_opens_the_page() {
        let app = mac_app("/Users/me/Downloads/Toolcrab.app", false);
        for arch in [Arch::X64, Arch::Arm64] {
            assert_eq!(
                plan(&app, &release(&FULL), arch, true),
                page(PageReason::AppLocation)
            );
        }
    }

    fn mac_app(bundle: &str, in_place: bool) -> Install {
        Install::MacApp(MacApp {
            bundle: bundle.into(),
            in_place,
        })
    }

    fn bundle(f: impl FnOnce(&mut BundleFacts)) -> Option<BundleFacts> {
        let mut facts = BundleFacts {
            translocated: false,
            read_only_volume: false,
            folder_writable: true,
            signed_by_us: true,
        };
        f(&mut facts);
        Some(facts)
    }

    #[test]
    fn a_mac_app_updates_in_place_only_when_every_fact_allows_it() {
        let in_applications = facts(Os::MacOs, MAC_EXE);
        let with = |probe: Option<BundleFacts>| {
            kind(&ProgramFacts {
                bundle: probe,
                ..in_applications.clone()
            })
        };
        assert_eq!(
            with(bundle(|_| {})),
            mac_app("/Applications/Toolcrab.app", true),
            "writable, signed, on a normal volume"
        );
        let refused: [(&str, Option<BundleFacts>); 6] = [
            ("not probed", None),
            ("translocated", bundle(|f| f.translocated = true)),
            ("on a disk image", bundle(|f| f.read_only_volume = true)),
            ("folder not writable", bundle(|f| f.folder_writable = false)),
            ("not our signature", bundle(|f| f.signed_by_us = false)),
            ("nothing allows it", Some(BundleFacts::default())),
        ];
        for (why, probe) in refused {
            assert_eq!(
                with(probe),
                mac_app("/Applications/Toolcrab.app", false),
                "{why}"
            );
        }
    }

    #[test]
    fn a_dev_bundle_never_updates_in_place_whatever_the_probe() {
        let dev = ProgramFacts {
            debug_build: true,
            bundle: bundle(|_| {}),
            ..facts(Os::MacOs, MAC_EXE)
        };
        assert_eq!(kind(&dev), Install::Unmanaged);
        let built_here = ProgramFacts {
            bundle: bundle(|_| {}),
            ..facts(
                Os::MacOs,
                "/Users/me/src/toolcrab/target/release/Toolcrab.app/Contents/MacOS/toolcrab",
            )
        };
        assert_eq!(kind(&built_here), Install::Unmanaged);
    }

    #[test]
    fn the_bundle_probe_counts_only_on_macos() {
        for (os, exe) in [(Os::Linux, "/usr/bin/toolcrab"), (Os::Windows, WINDOWS_EXE)] {
            let probed = ProgramFacts {
                bundle: bundle(|_| {}),
                ..facts(os, exe)
            };
            assert!(!matches!(kind(&probed), Install::MacApp(_)), "{os:?}");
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
