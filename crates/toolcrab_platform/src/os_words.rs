//! The words the UI uses for the OS's own things: its name, its file manager, settings app,
//! terminal, tray area, the computer itself, the modifier keys of a shortcut, the processes
//! its session needs, how its hotkeys are set and where its tray icon is kept visible. A word that
//! depends on the language is the key of its text in the UI's locale files (`os.*`).

/// The OS's words; every `&str` but `name`, `texts`, `key_join`, the `*_hotkey`s, the
/// `hotkey_*`s and the `*_hint`s is a locale key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OsWords {
    /// The OS's name, never translated: `macOS`.
    pub name: &'static str,
    /// The last part of the key of a text written once for macOS (`macos`) and once for every
    /// other OS (`others`), for texts whose words change their grammar.
    pub texts: &'static str,
    /// The computer: Mac, computer, PC.
    pub computer: &'static str,
    /// Where the tray icon sits: menu bar, top bar, system tray.
    pub tray: &'static str,
    /// The file manager: Finder, Files, File Explorer.
    pub file_manager: &'static str,
    /// The system settings app.
    pub settings_app: &'static str,
    /// The terminal app.
    pub terminal: &'static str,
    /// The primary modifier of a shortcut (gpui's `cmd` on macOS, `ctrl` elsewhere): ⌘, Ctrl.
    pub command: &'static str,
    /// The `alt` modifier: ⌥, Alt.
    pub option: &'static str,
    /// The `ctrl` modifier: ⌃, Ctrl.
    pub control: &'static str,
    /// The `shift` modifier: ⇧, Shift.
    pub shift: &'static str,
    /// What joins a modifier to the next key in a shortcut: nothing in `⌘P`, `+` in `Ctrl+P`.
    pub key_join: &'static str,
    /// The processes of this user that the session needs (stopping one ends the session or its
    /// sound); never stopped from Toolcrab. Process names, not locale keys.
    pub session_critical: &'static [&'static str],
    /// What the CLI and MCP say after "refused the audio tap (…); ", never translated.
    pub audio_capture_hint: &'static str,
    /// What the CLI and MCP say when the media keys need a permission, never translated.
    pub media_keys_hint: &'static str,
    /// The `signal` the CLI and MCP name for a polite stop, then a forced one; never translated.
    pub stop_signals: [&'static str; 2],
    /// What the CLI and MCP say before "<name> (pid <pid>)." for a polite stop, then a forced
    /// one; never translated.
    pub stop_sent: [&'static str; 2],
    /// The default of `[general] hotkey`, which opens the app (`Hotkey::parse` text; empty for
    /// none): where the desktop assigns keys it is only proposed once, so a default costs
    /// nothing; on macOS any combination may clash with another app's.
    pub open_hotkey: &'static str,
    /// The default of `[clipboard] hotkey` (`Hotkey::parse` text). On Windows Ctrl+Alt is AltGr
    /// and many Win combinations belong to the shell, so it takes Ctrl+Alt+Shift there.
    pub clipboard_hotkey: &'static str,
    /// Whether the desktop, not the config file, decides the hotkeys' keys and lets the user
    /// change them in its own settings (the Linux shortcuts portal).
    pub desktop_assigns_hotkeys: bool,
    /// How a hotkey text writes the command modifier (`Hotkey::text`): `cmd`, `super`, `win`.
    pub hotkey_command: &'static str,
    /// How a hotkey text writes the option modifier: `opt`, `alt`.
    pub hotkey_option: &'static str,
    /// The combinations the Settings offer per hotkey owner (`"open"`, `"island"`, a feature
    /// id), in `Hotkey::text` form; none where the desktop assigns the keys.
    pub hotkey_suggestions: &'static [(&'static str, &'static [&'static str])],
    /// Whether the keyboard's F1–F12 are media keys by default, so a bare function key arrives
    /// only with Fn held unless the user changed the system setting (macOS).
    pub function_keys_need_fn: bool,
    /// The system settings page (a URL for `open_url`) where the user keeps the tray icon from
    /// being hidden; `None` where the tray shows every app's icon.
    pub tray_icon_settings: Option<&'static str>,
    /// Whether `crate::headset_call_mode` can tell a Bluetooth headset in its call mode, so
    /// the Settings say that a dictation does not lower other apps then.
    pub headset_call_mode: bool,
}

/// The processes macOS needs for the session.
const MACOS_SESSION_CRITICAL: &[&str] = &[
    "loginwindow",
    "WindowServer",
    "Finder",
    "Dock",
    "SystemUIServer",
    "launchd",
    "kernel_task",
];

/// The processes a Linux desktop session needs: the shells and compositors of GNOME and KDE,
/// the X servers, the sound server, the message bus and the user's service manager.
const LINUX_SESSION_CRITICAL: &[&str] = &[
    "gnome-shell",
    "gnome-session-binary",
    "mutter",
    "kwin_wayland",
    "kwin_x11",
    "plasmashell",
    "ksmserver",
    "Xwayland",
    "Xorg",
    "pipewire",
    "pipewire-pulse",
    "wireplumber",
    "pulseaudio",
    "dbus-daemon",
    "dbus-broker",
    "systemd",
    "gdm-wayland-session",
    "sddm",
];

/// The processes a Windows session needs: the shell, its host and text input, the desktop
/// compositor, the font driver host, the service hosts, and the logon and security processes
/// (another user's, listed in case they show as ours). Names as Toolhelp gives them; the
/// backend spells a name that matches one in any case as it is here.
const WINDOWS_SESSION_CRITICAL: &[&str] = &[
    "explorer.exe",
    "sihost.exe",
    "ctfmon.exe",
    "dwm.exe",
    "fontdrvhost.exe",
    "svchost.exe",
    "winlogon.exe",
    "logonui.exe",
    "csrss.exe",
    "lsass.exe",
    "services.exe",
    "smss.exe",
    "wininit.exe",
];

pub const MACOS: OsWords = OsWords {
    name: "macOS",
    texts: "macos",
    computer: "os.computer.mac",
    tray: "os.tray.menu_bar",
    file_manager: "os.file_manager.finder",
    settings_app: "os.settings_app.system_settings",
    terminal: "os.terminal.terminal",
    command: "os.keys.mac.command",
    option: "os.keys.mac.option",
    control: "os.keys.mac.control",
    shift: "os.keys.mac.shift",
    key_join: "",
    session_critical: MACOS_SESSION_CRITICAL,
    audio_capture_hint: "the audio capture permission is probably missing: allow Toolcrab in \
                         System Settings > Privacy & Security > Screen & System Audio Recording",
    media_keys_hint: "allow Toolcrab in System Settings > Privacy & Security > Accessibility to \
                      use the media buttons",
    open_hotkey: "",
    clipboard_hotkey: "ctrl+opt+cmd+v",
    desktop_assigns_hotkeys: false,
    hotkey_command: "cmd",
    hotkey_option: "opt",
    hotkey_suggestions: &[
        ("open", &["ctrl+opt+cmd+t"]),
        ("island", &["ctrl+opt+cmd+i"]),
        ("clipboard", &["ctrl+opt+cmd+v"]),
        (
            "dictation",
            &[
                "f5",
                "ctrl+ctrl",
                "opt+opt",
                "right_cmd+right_cmd",
                "ctrl+opt+cmd+d",
                "ctrl+opt+cmd+space",
                "ctrl+opt+d",
            ],
        ),
    ],
    function_keys_need_fn: true,
    tray_icon_settings: None,
    headset_call_mode: true,
    stop_signals: ["SIGTERM", "SIGKILL"],
    stop_sent: ["Sent SIGTERM to", "Sent SIGKILL to"],
};

pub const LINUX: OsWords = OsWords {
    name: "Linux",
    texts: "others",
    computer: "os.computer.computer",
    tray: "os.tray.top_bar",
    file_manager: "os.file_manager.files",
    settings_app: "os.settings_app.settings",
    terminal: "os.terminal.terminal",
    command: "os.keys.pc.ctrl",
    option: "os.keys.pc.alt",
    control: "os.keys.pc.ctrl",
    shift: "os.keys.pc.shift",
    key_join: "+",
    session_critical: LINUX_SESSION_CRITICAL,
    audio_capture_hint: "the audio capture permission is probably missing",
    media_keys_hint: "allow Toolcrab to send key events to use the media buttons",
    open_hotkey: "super+shift+t",
    clipboard_hotkey: "ctrl+opt+cmd+v",
    desktop_assigns_hotkeys: true,
    hotkey_command: "super",
    hotkey_option: "alt",
    hotkey_suggestions: &[],
    function_keys_need_fn: false,
    tray_icon_settings: None,
    headset_call_mode: true,
    stop_signals: ["SIGTERM", "SIGKILL"],
    stop_sent: ["Sent SIGTERM to", "Sent SIGKILL to"],
};

pub const WINDOWS: OsWords = OsWords {
    name: "Windows",
    computer: "os.computer.pc",
    tray: "os.tray.system_tray",
    file_manager: "os.file_manager.explorer",
    session_critical: WINDOWS_SESSION_CRITICAL,
    open_hotkey: "",
    clipboard_hotkey: "ctrl+alt+shift+v",
    desktop_assigns_hotkeys: false,
    hotkey_command: "win",
    hotkey_suggestions: &[
        ("open", &["ctrl+alt+shift+t"]),
        ("island", &["ctrl+alt+shift+i"]),
        ("clipboard", &["ctrl+alt+shift+v"]),
        // Not Alt twice: a lone Alt tap opens the menu bar.
        (
            "dictation",
            &["ctrl+ctrl", "ctrl+alt+shift+d", "ctrl+alt+shift+space"],
        ),
    ],
    tray_icon_settings: Some("ms-settings:taskbar"),
    headset_call_mode: false,
    stop_signals: ["WM_CLOSE", "TerminateProcess"],
    stop_sent: ["Asked to close", "Force stopped"],
    ..LINUX
};

/// The words of the OS Toolcrab was built for (Linux's on any other Unix).
pub fn os_words() -> OsWords {
    if cfg!(target_os = "macos") {
        MACOS
    } else if cfg!(target_os = "windows") {
        WINDOWS
    } else {
        LINUX
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_desktop_that_assigns_the_keys_gets_a_default_open_hotkey() {
        let assigns = [LINUX, MACOS, WINDOWS].map(|os| os.desktop_assigns_hotkeys);
        assert_eq!(
            assigns,
            [true, false, false],
            "Windows does not inherit Linux's"
        );
        assert_eq!(MACOS.open_hotkey, "");
        assert_eq!(WINDOWS.open_hotkey, "", "not inherited from Linux");
        let open = crate::Hotkey::parse(LINUX.open_hotkey).unwrap().unwrap();
        assert!(open.modifiers.command && open.modifiers.shift);
        assert!(!open.modifiers.option && !open.modifiers.control);
        assert_eq!(open.key, crate::Key::Letter('t'));
        assert_eq!(
            crate::linux::shortcuts::preferred_trigger(&open).as_deref(),
            Some("SHIFT+LOGO+t"),
            "Super is the portal's LOGO"
        );
    }

    #[test]
    fn the_clipboard_hotkey_avoids_altgr_and_the_win_key_only_on_windows() {
        let parsed = [MACOS, LINUX, WINDOWS]
            .map(|os| crate::Hotkey::parse(os.clipboard_hotkey).unwrap().unwrap());
        for hotkey in parsed {
            assert_eq!(
                hotkey.key,
                crate::Key::Letter('v'),
                "the same letter everywhere"
            );
        }
        let [mac, linux, windows] = parsed.map(|hotkey| hotkey.modifiers);
        let ctrl_opt_cmd = crate::Modifiers {
            command: true,
            shift: false,
            option: true,
            control: true,
        };
        assert_eq!(mac, ctrl_opt_cmd);
        assert_eq!(linux, ctrl_opt_cmd, "the portal only proposes it");
        assert_eq!(
            windows,
            crate::Modifiers {
                command: false,
                shift: true,
                option: true,
                control: true,
            },
            "Ctrl+Alt+Shift: no Win key, and Shift keeps it apart from AltGr"
        );
    }

    #[test]
    fn each_suggestion_is_a_valid_hotkey_in_its_os_form_and_belongs_to_one_owner() {
        for os in [MACOS, LINUX, WINDOWS] {
            let mut seen = Vec::new();
            for (owner, texts) in os.hotkey_suggestions {
                assert!(!texts.is_empty(), "{owner} on {}", os.name);
                for text in *texts {
                    let hotkey = crate::Hotkey::parse(text).unwrap().unwrap();
                    assert_eq!(hotkey.text(&os), *text, "written as recorded");
                    assert!(!seen.contains(&hotkey), "{text} offered twice");
                    seen.push(hotkey);
                }
            }
            let owners: Vec<_> = os
                .hotkey_suggestions
                .iter()
                .map(|(owner, _)| *owner)
                .collect();
            if os.desktop_assigns_hotkeys {
                assert!(owners.is_empty(), "the desktop picks the keys");
            } else {
                assert_eq!(owners, ["open", "island", "clipboard", "dictation"]);
                let clipboard = os.hotkey_suggestions[2].1;
                assert_eq!(clipboard, [os.clipboard_hotkey], "its default");
            }
        }
        for (owner, texts) in WINDOWS.hotkey_suggestions {
            for text in *texts {
                assert!(
                    !text.starts_with("ctrl+alt+") || text.starts_with("ctrl+alt+shift+"),
                    "{owner}: {text} is AltGr on Windows"
                );
            }
        }
        let macos: &[(&str, &[&str])] = &[
            ("open", &["ctrl+opt+cmd+t"]),
            ("island", &["ctrl+opt+cmd+i"]),
            ("clipboard", &["ctrl+opt+cmd+v"]),
            (
                "dictation",
                &[
                    "f5",
                    "ctrl+ctrl",
                    "opt+opt",
                    "right_cmd+right_cmd",
                    "ctrl+opt+cmd+d",
                    "ctrl+opt+cmd+space",
                    "ctrl+opt+d",
                ],
            ),
        ];
        assert_eq!(
            MACOS.hotkey_suggestions, macos,
            "f5 first: the microphone key; Option twice after Control twice, Claude takes it"
        );
        let windows: &[(&str, &[&str])] = &[
            ("open", &["ctrl+alt+shift+t"]),
            ("island", &["ctrl+alt+shift+i"]),
            ("clipboard", &["ctrl+alt+shift+v"]),
            (
                "dictation",
                &["ctrl+ctrl", "ctrl+alt+shift+d", "ctrl+alt+shift+space"],
            ),
        ];
        assert_eq!(WINDOWS.hotkey_suggestions, windows);
        let alt_twice = crate::Hotkey::parse("alt+alt").unwrap();
        assert!(
            WINDOWS
                .hotkey_suggestions
                .iter()
                .flat_map(|(_, texts)| texts.iter())
                .all(|text| crate::Hotkey::parse(text).unwrap() != alt_twice),
            "a lone Alt tap opens the menu bar"
        );
        let bare = crate::Hotkey::parse("f5").unwrap().unwrap();
        assert_eq!(bare.modifiers, crate::Modifiers::default());
        assert_eq!(bare.key, crate::Key::Function(5));
        assert_eq!((MACOS.hotkey_command, MACOS.hotkey_option), ("cmd", "opt"));
        assert_eq!(
            (WINDOWS.hotkey_command, WINDOWS.hotkey_option),
            ("win", "alt")
        );
        assert_eq!(
            (LINUX.hotkey_command, LINUX.hotkey_option),
            ("super", "alt")
        );
    }

    #[test]
    fn a_stop_names_signals_only_where_signals_exist() {
        for unix in [MACOS, LINUX] {
            assert_eq!(unix.stop_signals, ["SIGTERM", "SIGKILL"]);
            assert_eq!(unix.stop_sent, ["Sent SIGTERM to", "Sent SIGKILL to"]);
        }
        assert_eq!(WINDOWS.stop_signals, ["WM_CLOSE", "TerminateProcess"]);
        assert_eq!(WINDOWS.stop_sent, ["Asked to close", "Force stopped"]);
        assert!(WINDOWS.stop_sent.iter().all(|sent| !sent.contains("SIG")));
    }

    #[test]
    fn each_os_has_its_own_words_and_only_macos_writes_glyphs_without_a_join() {
        assert_eq!(MACOS.key_join, "");
        for other in [LINUX, WINDOWS] {
            assert_eq!(other.texts, "others");
            assert_eq!(other.key_join, "+");
            assert_eq!(other.command, other.control, "Ctrl is the primary modifier");
            assert_ne!(other.option, MACOS.option);
        }
        assert_ne!(LINUX.file_manager, WINDOWS.file_manager);
        assert_ne!(LINUX.computer, WINDOWS.computer);
        assert_ne!(MACOS.command, MACOS.control);
        assert!(MACOS.session_critical.contains(&"WindowServer"));
        assert!(LINUX.session_critical.contains(&"gnome-shell"));
        assert!(WINDOWS.session_critical.contains(&"explorer.exe"));
        assert!(
            !WINDOWS.session_critical.contains(&"systemd"),
            "not inherited from Linux"
        );
        assert_eq!(
            MACOS.audio_capture_hint,
            "the audio capture permission is probably missing: allow Toolcrab in System Settings > \
             Privacy & Security > Screen & System Audio Recording"
        );
        assert_eq!(
            MACOS.media_keys_hint,
            "allow Toolcrab in System Settings > Privacy & Security > Accessibility to use the \
             media buttons"
        );
        for other in [LINUX, WINDOWS] {
            assert!(!other.audio_capture_hint.contains("System Settings"));
            assert!(!other.media_keys_hint.contains("System Settings"));
        }
        let current = os_words();
        assert_eq!(current.name == "macOS", cfg!(target_os = "macos"));
        assert_eq!(current.texts == "macos", cfg!(target_os = "macos"));
    }

    #[test]
    fn only_windows_sends_the_user_to_keep_the_tray_icon_visible() {
        assert_eq!(MACOS.tray_icon_settings, None);
        assert_eq!(LINUX.tray_icon_settings, None);
        assert_eq!(WINDOWS.tray_icon_settings, Some("ms-settings:taskbar"));
        assert_eq!(
            os_words().tray_icon_settings.is_some(),
            cfg!(target_os = "windows")
        );
    }

    #[test]
    fn session_critical_lists_are_pinned_in_full() {
        assert_eq!(
            MACOS.session_critical,
            [
                "loginwindow",
                "WindowServer",
                "Finder",
                "Dock",
                "SystemUIServer",
                "launchd",
                "kernel_task",
            ]
        );
        assert_eq!(
            LINUX.session_critical,
            [
                "gnome-shell",
                "gnome-session-binary",
                "mutter",
                "kwin_wayland",
                "kwin_x11",
                "plasmashell",
                "ksmserver",
                "Xwayland",
                "Xorg",
                "pipewire",
                "pipewire-pulse",
                "wireplumber",
                "pulseaudio",
                "dbus-daemon",
                "dbus-broker",
                "systemd",
                "gdm-wayland-session",
                "sddm",
            ]
        );
        assert_eq!(
            WINDOWS.session_critical,
            [
                "explorer.exe",
                "sihost.exe",
                "ctfmon.exe",
                "dwm.exe",
                "fontdrvhost.exe",
                "svchost.exe",
                "winlogon.exe",
                "logonui.exe",
                "csrss.exe",
                "lsass.exe",
                "services.exe",
                "smss.exe",
                "wininit.exe",
            ]
        );
        for name in WINDOWS.session_critical {
            assert_eq!(*name, name.to_lowercase(), "lower case");
            assert!(name.ends_with(".exe"), "with the extension Toolhelp gives");
        }
    }
}
