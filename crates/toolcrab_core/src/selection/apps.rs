//! What selection features may ask about the app a selection comes from: whether it is
//! Toolcrab itself, or one of the browsers, terminals and editors most selections come from.
//! Each caller decides what follows. Pure functions.

use toolcrab_platform::{AppId, AppIdKind};

/// Browsers, terminals and editors by macOS bundle id: most of what people select comes from
/// them. Matched without regard to case.
const PROTECTED_APPS: &[&str] = &[
    "com.apple.Safari",
    "com.apple.SafariTechnologyPreview",
    "com.google.Chrome",
    "com.google.Chrome.beta",
    "com.google.Chrome.dev",
    "com.google.Chrome.canary",
    "org.mozilla.firefox",
    "org.mozilla.firefoxdeveloperedition",
    "org.mozilla.nightly",
    "company.thebrowser.Browser",
    "com.microsoft.edgemac",
    "com.brave.Browser",
    "com.operasoftware.Opera",
    "com.vivaldi.Vivaldi",
    "com.apple.Terminal",
    "com.googlecode.iterm2",
    "com.mitchellh.ghostty",
    "dev.warp.Warp-Stable",
    "net.kovidgoyal.kitty",
    "org.alacritty",
    "com.github.wez.wezterm",
    "com.apple.TextEdit",
    "com.microsoft.VSCode",
    "com.apple.dt.Xcode",
    "dev.zed.Zed",
    "dev.zed.Zed-Preview",
    "com.sublimetext.4",
    "com.sublimetext.3",
    "com.panic.Nova",
];

/// Every app whose bundle id starts with one of these (with something after it) is protected.
const PROTECTED_PREFIXES: &[&str] = &["com.jetbrains."];

/// The same kinds of apps on Linux, by desktop entry id (the `.desktop` file name without it):
/// distribution packages, Flatpak and Snap.
const PROTECTED_DESKTOP_IDS: &[&str] = &[
    "firefox",
    "firefox-esr",
    "firefox_firefox",
    "org.mozilla.firefox",
    "google-chrome",
    "google-chrome-beta",
    "google-chrome-unstable",
    "com.google.Chrome",
    "chromium",
    "chromium-browser",
    "chromium_chromium",
    "org.chromium.Chromium",
    "brave-browser",
    "com.brave.Browser",
    "microsoft-edge",
    "com.microsoft.Edge",
    "vivaldi-stable",
    "opera",
    "org.gnome.Epiphany",
    "org.gnome.Terminal",
    "org.gnome.Console",
    "org.gnome.Ptyxis",
    "app.devsuite.Ptyxis",
    "org.kde.konsole",
    "xfce4-terminal",
    "com.gexperts.Tilix",
    "terminator",
    "kitty",
    "Alacritty",
    "org.wezfurlong.wezterm",
    "com.mitchellh.ghostty",
    "foot",
    "code",
    "code-url-handler",
    "code_code",
    "com.visualstudio.code",
    "dev.zed.Zed",
    "dev.zed.Zed-Preview",
    "org.gnome.TextEditor",
    "org.gnome.gedit",
    "org.kde.kate",
    "org.kde.kwrite",
    "sublime_text",
];

/// Desktop ids of JetBrains IDEs: the Toolbox's `jetbrains-idea`, Flatpak's `com.jetbrains.…`.
const PROTECTED_DESKTOP_PREFIXES: &[&str] = &["jetbrains-", "com.jetbrains."];

/// The same kinds of apps on Windows, by the file name of their program.
const PROTECTED_EXE_NAMES: &[&str] = &[
    "chrome.exe",
    "msedge.exe",
    "firefox.exe",
    "brave.exe",
    "opera.exe",
    "vivaldi.exe",
    "WindowsTerminal.exe",
    "powershell.exe",
    "pwsh.exe",
    "cmd.exe",
    "conhost.exe",
    "wezterm-gui.exe",
    "alacritty.exe",
    "Code.exe",
    "Code - Insiders.exe",
    "zed.exe",
    "notepad.exe",
    "notepad++.exe",
    "sublime_text.exe",
    "devenv.exe",
    "idea64.exe",
    "pycharm64.exe",
    "webstorm64.exe",
    "clion64.exe",
    "goland64.exe",
    "rustrover64.exe",
    "rider64.exe",
    "phpstorm64.exe",
    "datagrip64.exe",
];

/// Whether `app` is a browser, terminal or editor: true for an app in its kind's list or under
/// its prefixes, by the exact id (of an exe, its file name), without regard to case: a helper
/// such as `com.google.Chrome.helper` is not the browser. No AUMID is protected: no platform
/// names an app by one.
pub fn is_protected(app: &AppId) -> bool {
    let (apps, prefixes, id): (&[&str], &[&str], &str) = match app.kind {
        AppIdKind::Bundle => (PROTECTED_APPS, PROTECTED_PREFIXES, &app.value),
        AppIdKind::Desktop => (
            PROTECTED_DESKTOP_IDS,
            PROTECTED_DESKTOP_PREFIXES,
            &app.value,
        ),
        AppIdKind::Exe => (
            PROTECTED_EXE_NAMES,
            &[],
            app.value.rsplit(['/', '\\']).next().unwrap_or_default(),
        ),
        AppIdKind::Aumid => return false,
    };
    apps.iter().any(|app| app.eq_ignore_ascii_case(id))
        || prefixes.iter().any(|prefix| {
            id.len() > prefix.len()
                && id.is_char_boundary(prefix.len())
                && id[..prefix.len()].eq_ignore_ascii_case(prefix)
        })
}

/// Toolcrab's own ids (the release and the dev build), as each OS names it.
const OWN_APPS: [(AppIdKind, &str); 4] = [
    (AppIdKind::Bundle, "org.toolcrab.Toolcrab"),
    (AppIdKind::Bundle, "org.toolcrab.Toolcrab.dev"),
    (AppIdKind::Desktop, "org.toolcrab.Toolcrab"),
    (AppIdKind::Desktop, "org.toolcrab.Toolcrab.dev"),
];

/// Whether `app` is Toolcrab itself (`OWN_APPS`).
pub fn is_own_app(app: &AppId) -> bool {
    OWN_APPS
        .iter()
        .any(|(kind, id)| app.kind == *kind && app.value == *id)
}

/// Apps that show a panel of their own above a text selection.
const APPS_WITH_A_PANEL_ABOVE_SELECTION: [(AppIdKind, &str); 1] =
    [(AppIdKind::Bundle, "com.anthropic.claudefordesktop")];

/// Whether `app` shows a panel of its own above a text selection
/// (`APPS_WITH_A_PANEL_ABOVE_SELECTION`, exact kind and id).
pub fn shows_a_panel_above_selection(app: &AppId) -> bool {
    APPS_WITH_A_PANEL_ABOVE_SELECTION
        .iter()
        .any(|(kind, id)| app.kind == *kind && app.value == *id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(text: &str) -> AppId {
        AppId::parse(text)
    }

    #[test]
    fn each_protected_family_is_protected() {
        for app in [
            "com.apple.Safari",
            "com.google.Chrome",
            "org.mozilla.firefox",
            "company.thebrowser.Browser",
            "com.microsoft.edgemac",
            "com.brave.Browser",
            "com.operasoftware.Opera",
            "com.vivaldi.Vivaldi",
            "com.apple.Terminal",
            "com.googlecode.iterm2",
            "com.mitchellh.ghostty",
            "dev.warp.Warp-Stable",
            "net.kovidgoyal.kitty",
            "org.alacritty",
            "com.github.wez.wezterm",
            "com.apple.TextEdit",
            "com.microsoft.VSCode",
            "com.apple.dt.Xcode",
            "dev.zed.Zed",
            "com.sublimetext.4",
            "com.panic.Nova",
        ] {
            assert!(is_protected(&id(app)), "{app}");
        }
        assert!(PROTECTED_APPS.iter().all(|app| is_protected(&id(app))));
    }

    #[test]
    fn jetbrains_apps_are_protected_by_prefix_only_with_something_after_it() {
        for app in [
            "com.jetbrains.intellij",
            "com.jetbrains.rustrover",
            "com.jetbrains.x",
        ] {
            assert!(is_protected(&id(app)), "{app}");
        }
        for near in [
            "com.jetbrains",
            "com.jetbrains.",
            "com.jetbrainsx.idea",
            "jetbrains.idea",
        ] {
            assert!(!is_protected(&id(near)), "{near}");
        }
    }

    #[test]
    fn near_misses_are_not_protected_and_case_does_not_matter() {
        for near in [
            "com.google.Chrome.helper",
            "com.google.Chrom",
            "com.apple.Safari ",
            " com.apple.Safari",
            "com.apple.SafariX",
            "com.apple.Notes",
            "",
            "Safari",
        ] {
            assert!(!is_protected(&id(near)), "{near:?}");
        }
        assert!(is_protected(&id("com.apple.safari")));
        assert!(is_protected(&id("COM.GOOGLE.CHROME")));
        assert!(is_protected(&id("COM.JETBRAINS.goland")));
        assert!(
            !is_protected(&id("com.jetbräins.idea")),
            "not ASCII: no match, no panic"
        );
        assert!(
            !is_protected(&id("com.jetbrain€")),
            "a cut inside a character: no panic"
        );
        for kind in [AppIdKind::Desktop, AppIdKind::Aumid, AppIdKind::Exe] {
            assert!(
                !is_protected(&AppId::new(kind, "com.apple.Safari")),
                "{kind:?}: a bundle id is not another kind's id"
            );
        }
        for app in ["firefox", "jetbrains-idea", "chrome.exe"] {
            assert!(!is_protected(&id(app)), "{app}: not a bundle id");
        }
    }

    #[test]
    fn linux_browsers_terminals_and_editors_are_protected_by_desktop_id() {
        for app in [
            "desktop:firefox",
            "desktop:firefox_firefox",
            "desktop:org.mozilla.firefox",
            "desktop:google-chrome",
            "desktop:chromium",
            "desktop:brave-browser",
            "desktop:microsoft-edge",
            "desktop:org.gnome.Terminal",
            "desktop:org.gnome.Console",
            "desktop:org.gnome.Ptyxis",
            "desktop:org.kde.konsole",
            "desktop:kitty",
            "desktop:Alacritty",
            "desktop:alacritty",
            "desktop:org.wezfurlong.wezterm",
            "desktop:com.mitchellh.ghostty",
            "desktop:code",
            "desktop:code_code",
            "desktop:dev.zed.Zed",
            "desktop:org.gnome.TextEditor",
            "desktop:org.gnome.gedit",
            "desktop:jetbrains-idea",
            "desktop:com.jetbrains.IntelliJ-IDEA-Community",
        ] {
            assert!(is_protected(&id(app)), "{app}");
        }
        for app in PROTECTED_DESKTOP_IDS {
            assert!(is_protected(&AppId::new(AppIdKind::Desktop, *app)), "{app}");
        }
        for near in [
            "desktop:firefox.desktop",
            "desktop:firefox ",
            "desktop:firefo",
            "desktop:codex",
            "desktop:org.gnome.Nautilus",
            "desktop:jetbrains-",
            "desktop:jetbrains",
            "desktop:com.jetbrains.",
            "desktop:",
            "desktop:org.mozilla.firefox.helper",
        ] {
            assert!(!is_protected(&id(near)), "{near:?}");
        }
    }

    #[test]
    fn windows_browsers_terminals_and_editors_are_protected_by_program_file_name() {
        for app in [
            r"exe:c:\program files\google\chrome\application\chrome.exe",
            r"exe:c:\program files (x86)\microsoft\edge\application\msedge.exe",
            r"exe:c:\program files\mozilla firefox\firefox.exe",
            r"exe:c:\program files\windowsapps\microsoft.windowsterminal_1.21_x64__8wekyb3d8bbwe\windowsterminal.exe",
            r"exe:c:\windows\system32\windowspowershell\v1.0\powershell.exe",
            r"exe:c:\program files\powershell\7\pwsh.exe",
            r"exe:c:\windows\system32\cmd.exe",
            r"exe:c:\users\me\appdata\local\programs\microsoft vs code\code.exe",
            r"exe:c:\users\me\appdata\local\programs\microsoft vs code insiders\code - insiders.exe",
            r"exe:c:\windows\system32\notepad.exe",
            r"exe:c:\program files\jetbrains\rustrover\bin\rustrover64.exe",
            r"exe:C:\Windows\System32\CMD.EXE",
            "exe:cmd.exe",
        ] {
            assert!(is_protected(&id(app)), "{app}");
        }
        assert!(
            PROTECTED_EXE_NAMES
                .iter()
                .all(|name| is_protected(&AppId::new(AppIdKind::Exe, *name)))
        );
        for near in [
            r"exe:c:\windows\system32\cmd",
            r"exe:c:\cmd.exe\other.exe",
            r"exe:c:\tools\chrome.exe.bak",
            r"exe:c:\tools\mychrome.exe",
            r"exe:c:\program files\google\chrome\application\chrome_proxy.exe",
            "exe:/usr/bin/firefox",
            "exe:",
            "exe:\\",
            "aumid:Microsoft.WindowsTerminal_8wekyb3d8bbwe!App",
            "aumid:MSEdge",
            "aumid:chrome.exe",
        ] {
            assert!(!is_protected(&id(near)), "{near:?}");
        }
    }

    #[test]
    fn the_macos_list_is_unchanged() {
        assert_eq!(PROTECTED_APPS.len(), 29);
        assert_eq!(PROTECTED_PREFIXES, ["com.jetbrains."]);
    }

    #[test]
    fn only_toolcrabs_own_ids_are_its_own() {
        for own in [
            "org.toolcrab.Toolcrab",
            "org.toolcrab.Toolcrab.dev",
            "desktop:org.toolcrab.Toolcrab",
            "desktop:org.toolcrab.Toolcrab.dev",
        ] {
            assert!(is_own_app(&id(own)), "{own:?}");
        }
        for other in [
            "org.toolcrab",
            "org.toolcrab.Toolcrab.other",
            "org.toolcrab.toolcrab",
            "desktop:org.toolcrab.toolcrab",
            "desktop:org.toolcrab.Toolcrab.desktop",
            "desktop:",
            "aumid:org.toolcrab.Toolcrab",
            "exe:org.toolcrab.Toolcrab",
            "exe:/usr/bin/org.toolcrab.Toolcrab",
            " org.toolcrab.Toolcrab",
            "",
        ] {
            assert!(!is_own_app(&id(other)), "{other:?}");
        }
    }

    #[test]
    fn only_claude_desktop_shows_a_panel_above_a_selection() {
        assert!(shows_a_panel_above_selection(&id(
            "com.anthropic.claudefordesktop"
        )));
        for other in [
            "com.apple.TextEdit",
            "desktop:com.anthropic.claudefordesktop",
            "com.anthropic.claudefordesktop.helper",
            "com.anthropic.claudefordesktopx",
        ] {
            assert!(!shows_a_panel_above_selection(&id(other)), "{other:?}");
        }
    }
}
