//! The words the UI uses for the OS's own things: its name, its file manager, settings app,
//! terminal, tray area, the computer itself, and the modifier keys of a shortcut. A word that
//! depends on the language is the key of its text in the UI's locale files (`os.*`).

/// The OS's words; every `&str` but `name`, `texts` and `key_join` is a locale key.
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
}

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
};

pub const WINDOWS: OsWords = OsWords {
    name: "Windows",
    computer: "os.computer.pc",
    tray: "os.tray.system_tray",
    file_manager: "os.file_manager.explorer",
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
        let current = os_words();
        assert_eq!(current.name == "macOS", cfg!(target_os = "macos"));
        assert_eq!(current.texts == "macos", cfg!(target_os = "macos"));
    }
}
