//! The plain parts of naming a Windows app from its executable: the `AppId` of an exe path,
//! which processes count as an app, the name shown when the exe's version resource has none,
//! the version resource's keys and the alpha of an icon drawn with a mask. Plain Rust, so it
//! builds and is tested on every OS; `apps` does the Win32 calls.

use crate::{AppId, AppIdKind};

/// The host of a packaged (Store) app's window frame; the app runs in a child window's process.
pub const FRAME_HOST: &str = "applicationframehost.exe";

/// Processes that hold a window or the clipboard for another app or for the system (the broker
/// of packaged apps, the clipboard history service, the emoji and clipboard-history panel,
/// the remote-desktop clipboard), so they never name an app.
pub const BROKERS: [&str; 4] = [
    "runtimebroker.exe",
    "svchost.exe",
    "textinputhost.exe",
    "rdpclip.exe",
];

/// The language and code page tried when the version resource lists none: US English, Unicode.
pub const DEFAULT_TRANSLATION: (u16, u16) = (0x0409, 0x04B0);

/// What the process of a window or of the clipboard's owner says about the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// The process is the app.
    App,
    /// [`FRAME_HOST`]: the app is the process of one of the window's children.
    FrameHost,
    /// Toolcrab itself, a broker, or no process at all.
    NotAnApp,
}

/// The role of process `pid` running `exe` (its full path); `own` is Toolcrab's pid. Pid 0
/// is no process (a window that is gone).
pub fn role(pid: u32, exe: &str, own: u32) -> Role {
    let Some(name) = file_name(exe).map(str::to_lowercase) else {
        return Role::NotAnApp;
    };
    if pid == 0 || pid == own || BROKERS.contains(&name.as_str()) {
        Role::NotAnApp
    } else if name == FRAME_HOST {
        Role::FrameHost
    } else {
        Role::App
    }
}

/// The app among the processes of a frame's child windows (pid and role, in window order): the
/// first that is an app, past the frame host, brokers and Toolcrab.
pub fn hosted_app(children: &[(u32, Role)]) -> Option<u32> {
    children
        .iter()
        .find(|(_, role)| *role == Role::App)
        .map(|(pid, _)| *pid)
}

/// The `AppId` of the exe at `path`: the Win32 form of the path (no `\\?\` prefix, backslashes,
/// no trailing separator) lower-cased, since Windows paths ignore case and one app must give
/// one id. `None` without a file name.
pub fn app_id(path: &str) -> Option<AppId> {
    let path = path.replace('/', "\\");
    let path = match path.strip_prefix(r"\\?\") {
        Some(rest)
            if rest
                .get(..4)
                .is_some_and(|unc| unc.eq_ignore_ascii_case(r"UNC\")) =>
        {
            format!(r"\\{}", &rest[4..])
        }
        Some(rest) => rest.to_string(),
        None => path,
    };
    let path = path.trim_end_matches('\\');
    file_name(path)?;
    Some(AppId::new(AppIdKind::Exe, path.to_lowercase()))
}

/// The name an app is shown with: the version resource's description less a trailing `.exe`,
/// else the exe's file name without its extension (`C:\Program Files\Foo\foo.exe` is `foo`);
/// `None` when both are empty.
pub fn display_name(description: Option<&str>, exe: &str) -> Option<String> {
    // Some descriptions are just the file name (the Store Notepad's is "Notepad.exe").
    let description = description
        .map(|text| strip_exe(text.trim()).trim_end())
        .filter(|text| !text.is_empty());
    if let Some(description) = description {
        return Some(description.to_string());
    }
    let name = file_name(exe)?;
    let stem = match name.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem,
        _ => name,
    };
    Some(stem.to_string())
}

/// `text` without a trailing `.exe` in any case.
pub fn strip_exe(text: &str) -> &str {
    text.len()
        .checked_sub(4)
        .and_then(|at| Some((text.get(..at)?, text.get(at..)?)))
        .filter(|(_, suffix)| suffix.eq_ignore_ascii_case(".exe"))
        .map_or(text, |(rest, _)| rest)
}

/// The text of a version-resource string up to its first NUL: some resource compilers count
/// the value in bytes, so the units run on into the next entry.
pub fn text_until_nul(units: &[u16]) -> String {
    let end = units
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end])
}

/// The last part of `path` that names a file: `None` when there is none or it is a drive.
fn file_name(path: &str) -> Option<&str> {
    path.rsplit(['\\', '/'])
        .find(|part| !part.is_empty())
        .filter(|part| !part.ends_with(':'))
}

/// The first (language, code page) of a version resource's `\VarFileInfo\Translation` block.
pub fn first_translation(block: &[u8]) -> Option<(u16, u16)> {
    let word = |at: usize| Some(u16::from_le_bytes(block.get(at..at + 2)?.try_into().ok()?));
    Some((word(0)?, word(2)?))
}

/// The version resource key of the description in `translation`.
pub fn description_key((language, code_page): (u16, u16)) -> String {
    format!(r"\StringFileInfo\{language:04X}{code_page:04X}\FileDescription")
}

/// Gives a 32-bit BGRA icon drawn without alpha (every alpha 0) the alpha of its AND `mask`,
/// read as 32-bit BGRA too (black shows, white is clear); an icon with alpha keeps it. A mask
/// of another size makes every pixel show.
pub fn fill_alpha(color: &mut [u8], mask: &[u8]) {
    if color.as_chunks::<4>().0.iter().any(|pixel| pixel[3] != 0) {
        return;
    }
    let sized = mask.len() == color.len();
    for (index, pixel) in color.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let clear = sized && mask[index * 4] != 0;
        pixel[3] = if clear { 0 } else { 255 };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWN: u32 = 4242;

    #[test]
    fn an_app_is_any_process_but_ours_the_brokers_and_none() {
        for (pid, exe, want) in [
            (10, r"C:\Program Files\Foo\foo.exe", Role::App),
            (10, r"C:\Windows\explorer.exe", Role::App),
            (10, r"C:\Windows\System32\svchost.exe", Role::NotAnApp),
            (10, r"C:\WINDOWS\system32\SVCHOST.EXE", Role::NotAnApp),
            (10, r"C:\Windows\System32\RuntimeBroker.exe", Role::NotAnApp),
            (
                10,
                r"C:\Windows\SystemApps\X\TextInputHost.exe",
                Role::NotAnApp,
            ),
            (10, r"C:\Windows\System32\rdpclip.exe", Role::NotAnApp),
            (
                10,
                r"C:\Windows\System32\ApplicationFrameHost.exe",
                Role::FrameHost,
            ),
            (
                10,
                r"C:\Windows\System32\applicationframehost.EXE",
                Role::FrameHost,
            ),
            (10, r"C:\Program Files\svchost.exe.bak", Role::App),
            (10, r"C:\Program Files\my svchost.exe", Role::App),
            (
                OWN,
                r"C:\Program Files\Toolcrab\toolcrab.exe",
                Role::NotAnApp,
            ),
            (OWN, r"C:\Program Files\Foo\foo.exe", Role::NotAnApp),
            (0, r"C:\Program Files\Foo\foo.exe", Role::NotAnApp),
            (10, "", Role::NotAnApp),
            (10, r"C:\", Role::NotAnApp),
            (1, "foo.exe", Role::App),
            (u32::MAX, r"C:\a.exe", Role::App),
        ] {
            assert_eq!(role(pid, exe, OWN), want, "{pid} {exe}");
        }
    }

    #[test]
    fn an_exe_path_gives_one_lower_case_id_in_the_win32_form() {
        let exe = |value: &str| Some(AppId::new(AppIdKind::Exe, value));
        for (path, want) in [
            (
                r"C:\Program Files\Foo\foo.exe",
                exe(r"c:\program files\foo\foo.exe"),
            ),
            (
                r"C:\PROGRAM FILES\FOO\Foo.EXE",
                exe(r"c:\program files\foo\foo.exe"),
            ),
            (
                "C:/Program Files/Foo/foo.exe",
                exe(r"c:\program files\foo\foo.exe"),
            ),
            (
                r"\\?\C:\Program Files\Foo\foo.exe",
                exe(r"c:\program files\foo\foo.exe"),
            ),
            (
                r"\\?\UNC\Server\Share\app.exe",
                exe(r"\\server\share\app.exe"),
            ),
            (
                r"\\?\unc\server\share\app.exe",
                exe(r"\\server\share\app.exe"),
            ),
            (r"\\Server\Share\App.exe", exe(r"\\server\share\app.exe")),
            (r"C:\Tools\app\", exe(r"c:\tools\app")),
            (r"C:\Tools\app\\", exe(r"c:\tools\app")),
            (r"C:\Tools\no-extension", exe(r"c:\tools\no-extension")),
            (r"C:\Tools\a.b.c.exe", exe(r"c:\tools\a.b.c.exe")),
            (
                r"C:\Programme\Äpfel\Ölig.exe",
                exe(r"c:\programme\äpfel\ölig.exe"),
            ),
            ("foo.exe", exe("foo.exe")),
            (r"\\?\Äb\c.exe", exe(r"äb\c.exe")),
            ("", None),
            (r"\", None),
            (r"C:\", None),
            ("C:", None),
            (r"\\?\", None),
        ] {
            assert_eq!(app_id(path), want, "{path:?}");
        }
        assert_eq!(
            app_id(r"C:\Program Files\Foo\foo.exe"),
            app_id(r"c:\program files\FOO\FOO.exe"),
            "the same app, whatever the case"
        );
        assert_ne!(
            app_id(r"C:\Program Files\Foo\foo.exe"),
            app_id(r"D:\Program Files\Foo\foo.exe")
        );
    }

    #[test]
    fn the_description_names_the_app_else_the_file_name_without_extension() {
        let exe = r"C:\Program Files\Foo\foo.exe";
        for (description, path, want) in [
            (Some("Foo Editor"), exe, Some("Foo Editor")),
            (Some("  Foo Editor \t"), exe, Some("Foo Editor")),
            (Some(""), exe, Some("foo")),
            (Some(" \n "), exe, Some("foo")),
            (None, exe, Some("foo")),
            (None, r"C:\Program Files\My App\My App.exe", Some("My App")),
            (None, r"C:\Tools\Mixed.Case.EXE", Some("Mixed.Case")),
            (None, r"C:\Tools\no-extension", Some("no-extension")),
            (None, r"C:\Tools\.hidden", Some(".hidden")),
            (None, r"C:\Tools\trailing.", Some("trailing")),
            (None, r"C:\Tools\app\", Some("app")),
            (None, r"\\server\share\tool.exe", Some("tool")),
            (None, "C:/Tools/slash.exe", Some("slash")),
            (None, "", None),
            (None, r"C:\", None),
            (Some(""), "", None),
            (Some("Named"), "", Some("Named")),
            (Some("Notepad.exe"), exe, Some("Notepad")),
            (Some("FOO.EXE"), exe, Some("FOO")),
            (Some(".exe"), exe, Some("foo")),
            (Some(" .Exe "), exe, Some("foo")),
            (Some("My.exe Tool"), exe, Some("My.exe Tool")),
            (Some("Notepad"), exe, Some("Notepad")),
            (Some("exe"), exe, Some("exe")),
            (Some("Äpfel.exe"), exe, Some("Äpfel")),
            (Some("✓.exe"), exe, Some("✓")),
        ] {
            assert_eq!(
                display_name(description, path).as_deref(),
                want,
                "{description:?} {path:?}"
            );
        }
    }

    #[test]
    fn a_resource_string_ends_at_its_first_nul() {
        let exe = r"C:\Program Files\Foo\foo.exe";
        let units = |text: &str| text.encode_utf16().collect::<Vec<u16>>();
        for (text, want, shown) in [
            ("Foo Editor\0CompanyName\0Acme", "Foo Editor", "Foo Editor"),
            ("Foo Editor\0", "Foo Editor", "Foo Editor"),
            ("Foo Editor", "Foo Editor", "Foo Editor"),
            ("Äpfel ✓", "Äpfel ✓", "Äpfel ✓"),
            ("\0Foo Editor", "", "foo"),
            ("  \0Foo", "  ", "foo"),
            ("\0", "", "foo"),
            ("\0\0\0", "", "foo"),
            ("", "", "foo"),
        ] {
            let cut = text_until_nul(&units(text));
            assert_eq!(cut, want, "{text:?}");
            assert_eq!(
                display_name(Some(&cut), exe).as_deref(),
                Some(shown),
                "{text:?}"
            );
        }
    }

    #[test]
    fn a_frame_hosts_its_first_child_that_is_an_app() {
        use Role::{App, FrameHost, NotAnApp};
        for (children, want) in [
            (&[(7, NotAnApp), (8, App)][..], Some(8)),
            (
                &[(5, FrameHost), (7, NotAnApp), (8, App), (9, App)],
                Some(8),
            ),
            (&[(8, App), (9, App)], Some(8)),
            (&[(OWN, NotAnApp), (8, App)], Some(8)),
            (&[(0, NotAnApp), (8, App)], Some(8)),
            (&[(7, NotAnApp), (9, NotAnApp)], None),
            (&[(5, FrameHost)], None),
            (&[], None),
        ] {
            assert_eq!(hosted_app(children), want, "{children:?}");
        }
        let children: Vec<(u32, Role)> = [
            (OWN, r"C:\Program Files\Toolcrab\toolcrab.exe"),
            (7, r"C:\Windows\System32\RuntimeBroker.exe"),
            (8, r"C:\Program Files\WindowsApps\Calc\calc.exe"),
        ]
        .into_iter()
        .map(|(pid, exe)| (pid, role(pid, exe, OWN)))
        .collect();
        assert_eq!(hosted_app(&children), Some(8), "own pid and a broker first");
    }

    #[test]
    fn the_first_translation_is_two_little_endian_words() {
        assert_eq!(
            first_translation(&[0x09, 0x04, 0xB0, 0x04]),
            Some((0x0409, 0x04B0))
        );
        assert_eq!(
            first_translation(&[0x07, 0x04, 0xE4, 0x04, 0x09, 0x04, 0xB0, 0x04]),
            Some((0x0407, 0x04E4)),
            "the first of several"
        );
        assert_eq!(first_translation(&[0xFF; 4]), Some((0xFFFF, 0xFFFF)));
        for short in [&[][..], &[0x09], &[0x09, 0x04, 0xB0]] {
            assert_eq!(first_translation(short), None, "{short:?}");
        }
    }

    #[test]
    fn the_description_key_names_language_and_code_page_in_hex() {
        assert_eq!(
            description_key(DEFAULT_TRANSLATION),
            r"\StringFileInfo\040904B0\FileDescription"
        );
        assert_eq!(
            description_key((0x0007, 0x0000)),
            r"\StringFileInfo\00070000\FileDescription",
            "padded"
        );
        assert_eq!(
            description_key((0xFFFF, 0xABCD)),
            r"\StringFileInfo\FFFFABCD\FileDescription"
        );
    }

    #[test]
    fn an_icon_without_alpha_takes_it_from_the_mask() {
        let black = [0, 0, 0, 0];
        let white = [255, 255, 255, 0];
        let mut color = [[9, 8, 7, 0], [1, 2, 3, 0], [4, 5, 6, 0]].concat();
        fill_alpha(&mut color, &[black, white, black].concat());
        assert_eq!(
            color,
            [[9, 8, 7, 255], [1, 2, 3, 0], [4, 5, 6, 255]].concat()
        );
    }

    #[test]
    fn an_icon_with_alpha_keeps_it_even_with_one_pixel_of_alpha() {
        let original = [[9, 8, 7, 0], [1, 2, 3, 1], [4, 5, 6, 0]].concat();
        let mut color = original.clone();
        fill_alpha(&mut color, &[[255, 255, 255, 0]; 3].concat());
        assert_eq!(color, original);
    }

    #[test]
    fn a_mask_of_another_size_shows_every_pixel() {
        for mask in [vec![], vec![255; 4], vec![255; 16]] {
            let mut color = vec![0u8; 12];
            fill_alpha(&mut color, &mask);
            assert_eq!(color, [[0, 0, 0, 255]; 3].concat(), "{} bytes", mask.len());
        }
        let mut empty: Vec<u8> = Vec::new();
        fill_alpha(&mut empty, &[]);
        assert!(empty.is_empty());
    }
}
