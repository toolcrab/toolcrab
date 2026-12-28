//! The plain parts of listing and starting Windows apps: which entries of the Start menu's
//! folder are apps, which `AppId`s name an entry, what a refused activation means and the
//! alpha of an entry's icon. Plain Rust, so it builds and is tested on every OS; `app_list`
//! does the shell calls.

use crate::{AppId, AppIdKind, AppListing};

/// File types that a shortcut to a document (a manual, a readme) or to a saved web link has.
const DOCUMENTS: [&str; 9] = [
    "chm", "hlp", "htm", "html", "pdf", "rtf", "txt", "url", "website",
];

/// What the shell says about one entry of the Start menu's folder.
pub struct Entry {
    pub name: String,
    pub parsing_name: String,
    /// What its shortcut points to: a path or a URL; `None` for a packaged app.
    pub target: Option<String>,
    /// Whether `target` is a folder.
    pub is_folder: bool,
}

/// The listing of `entry`: `None` when it is no app the user starts (a web link, a document, a
/// folder, an Inno Setup uninstaller) or has no parsing name.
///
/// Decision record: `docs/adr/0002-app-identity.md`.
pub fn listing(entry: Entry) -> Option<AppListing> {
    let id = AppId::new(AppIdKind::Aumid, entry.parsing_name);
    let kept = !entry.is_folder
        && [Some(entry_name(&id)?), entry.target.as_deref()]
            .into_iter()
            .flatten()
            .all(|place| !is_link(place) && !is_extra_file(place));
    kept.then(|| AppListing {
        id,
        name: entry.name,
        keywords: Vec::new(),
    })
}

/// The root (`C:\`) of the drive the path `target` is on; `None` for a share, a URL and a shell id.
pub fn drive(target: &str) -> Option<&str> {
    let root = target.get(..3)?;
    matches!(root.as_bytes(), [letter, b':', b'\\'] if letter.is_ascii_alphabetic()).then_some(root)
}

/// The parsing name of the Start menu entry `app` names; `None` for another kind of id and for
/// a value that would name the folder itself (blank) or be cut short (with a NUL).
pub fn entry_name(app: &AppId) -> Option<&str> {
    let value = app.value.as_str();
    (app.kind == AppIdKind::Aumid && !value.trim().is_empty() && !value.contains('\0'))
        .then_some(value)
}

fn is_link(place: &str) -> bool {
    ["http:", "https:"].iter().any(|scheme| {
        place
            .get(..scheme.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(scheme))
    })
}

/// Whether `place` is the path of a document or of an uninstaller. The parsing name of a
/// shortcut without an AppUserModelID of its own is its target's path, whose first folder may
/// be a known folder's GUID.
fn is_extra_file(place: &str) -> bool {
    let Some((_, file)) = place.rsplit_once('\\') else {
        return false;
    };
    let file = file.to_lowercase();
    file.rsplit_once('.').is_some_and(|(stem, extension)| {
        DOCUMENTS.contains(&extension) || (extension == "exe" && is_inno_uninstaller(stem))
    })
}

/// Inno Setup names its uninstallers `unins000.exe`, `unins001.exe` and so on.
fn is_inno_uninstaller(stem: &str) -> bool {
    stem.strip_prefix("unins")
        .is_some_and(|number| number.len() == 3 && number.bytes().all(|byte| byte.is_ascii_digit()))
}

/// `E_APPLICATION_ACTIVATION_TIMED_OUT`: the app did not start in the time Windows allows.
const ACTIVATION_TIMED_OUT: i32 = 0x8027_025A_u32 as i32;

/// Whether the shell is asked to start an app after its activation failed with `code` (an
/// `HRESULT`). Not after a time-out, when the app may still be starting and would start twice.
pub fn shell_starts_after(code: i32) -> bool {
    code != ACTIVATION_TIMED_OUT
}

/// Turns 32-bit BGRA `pixels` with premultiplied alpha into straight alpha. Pixels that cannot be
/// premultiplied (a colour above its alpha somewhere) stay as they are.
pub fn straighten_alpha(pixels: &mut [u8]) {
    let pixels = pixels.as_chunks_mut::<4>().0;
    if pixels
        .iter()
        .any(|[blue, green, red, alpha]| blue.max(green).max(red) > alpha)
    {
        return;
    }
    for [blue, green, red, alpha] in pixels {
        let alpha = u32::from(*alpha);
        if alpha == 0 {
            continue;
        }
        for colour in [blue, green, red] {
            *colour = ((u32::from(*colour) * 255 + alpha / 2) / alpha) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOT_REGISTERED_FOR_ACTIVATION: u32 = 0x8027_0254;

    fn entry(parsing_name: &str) -> Entry {
        Entry {
            name: "Name".into(),
            parsing_name: parsing_name.into(),
            target: None,
            is_folder: false,
        }
    }

    fn is_listed(parsing_name: &str) -> bool {
        listing(entry(parsing_name)).is_some()
    }

    fn is_listed_with_target(target: &str) -> bool {
        let entry = Entry {
            target: Some(target.into()),
            ..entry("Vendor.App")
        };
        listing(entry).is_some()
    }

    #[test]
    fn an_entry_keeps_its_name_and_its_parsing_name_as_the_aumid() {
        let id = "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App";
        assert_eq!(
            listing(Entry {
                name: "Калькулятор".into(),
                ..entry(id)
            }),
            Some(AppListing {
                id: AppId::new(AppIdKind::Aumid, id),
                name: "Калькулятор".into(),
                keywords: Vec::new(),
            })
        );
    }

    #[test]
    fn packaged_registered_and_path_entries_are_apps() {
        for entry in [
            "windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel",
            "Microsoft.Windows.Explorer",
            "Chrome",
            "Microsoft.AutoGenerated.{923DD477-5846-686B-A659-0FCCD73851A8}",
            r"{6D809377-6AF0-444B-8957-A3773F02200E}\7-Zip\7zFM.exe",
            r"{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\services.msc",
            r"D:\Программы\игра.exe",
            r"C:\Tools\run",
        ] {
            assert!(is_listed(entry), "{entry}");
        }
    }

    #[test]
    fn web_links_are_no_apps_and_a_name_that_only_starts_alike_is_one() {
        for entry in [
            "http://www.example.com/",
            "https://example.com/app.exe",
            "HTTPS://EXAMPLE.COM",
            "http:",
        ] {
            assert!(!is_listed(entry), "{entry}");
        }
        for entry in ["http", "httpie", "HttpToolkit.App", "org.https:x", "привет"] {
            assert!(is_listed(entry), "{entry}");
        }
    }

    #[test]
    fn documents_are_no_apps_only_as_paths() {
        for entry in [
            r"{6D809377-6AF0-444B-8957-A3773F02200E}\7-Zip\7-zip.chm",
            r"C:\App\README.TXT",
            r"C:\App\manual.pdf",
            r"C:\App\index.html",
            r"C:\App\.txt",
            r"C:\App\help.hlp",
            r"C:\App\license.rtf",
            r"C:\App\page.htm",
            r"C:\App\faq.url",
            r"C:\App\FAQ.URL",
            r"C:\App 6.1\a.b.c.Url",
            r"C:\App\pinned.website",
            r"\\server\share\faq.url",
        ] {
            assert!(!is_listed(entry), "{entry}");
        }
        for entry in [
            "Vendor.Viewer.Pdf",
            "notes.txt",
            r"C:\App\pdf",
            r"C:\App\pdf.exe",
            r"C:\App.txt\app.exe",
            r"C:\App\readme.txt.exe",
            "Vendor.url.App",
            "Vendor.App_8wekyb3d8bbwe!App.url.Main",
            r"C:\App.url\app",
            r"C:\App\url",
            r"C:\App\faq.url.exe",
            r"C:\App\faq.urls",
            r"C:\App\faq.",
        ] {
            assert!(is_listed(entry), "{entry}");
        }
    }

    #[test]
    fn the_target_tells_what_a_shortcut_with_an_id_of_its_own_is() {
        for target in [
            "https://example.com/faq",
            r"C:\App\faq.URL",
            r"C:\App\manual.pdf",
            r"C:\App\unins000.exe",
        ] {
            assert!(!is_listed_with_target(target), "{target}");
        }
        for target in [
            "",
            r"C:\Windows\system32\cmd.exe",
            r"C:\Windows\system32\compmgmt.msc",
            r"C:\Tools\run",
            "::{52205FD8-5DFB-447D-801A-D0B52F2E83E1}",
            "steam://rungameid/400",
        ] {
            assert!(is_listed_with_target(target), "{target}");
        }
    }

    #[test]
    fn a_folder_is_no_app_whatever_its_name() {
        for path in [r"C:\App\Examples", r"C:\App\folder.exe", r"D:\"] {
            for is_folder in [true, false] {
                let entry = Entry {
                    target: Some(path.into()),
                    is_folder,
                    ..entry(path)
                };
                assert_eq!(listing(entry).is_some(), !is_folder, "{path}");
            }
        }
    }

    #[test]
    fn only_a_path_with_a_drive_letter_has_a_drive() {
        assert_eq!(drive(r"C:\App\app.exe"), Some(r"C:\"));
        assert_eq!(drive(r"d:\"), Some(r"d:\"));
        for target in [
            "",
            "C:",
            "C:app.exe",
            "C:/app.exe",
            r"1:\app.exe",
            r"\\server\share\app",
            r"\\?\C:\app.exe",
            "https://example.com",
            "::{52205FD8-5DFB-447D-801A-D0B52F2E83E1}",
            "шлях",
        ] {
            assert_eq!(drive(target), None, "{target}");
        }
    }

    #[test]
    fn only_inno_setups_own_file_names_are_uninstallers() {
        for entry in [r"C:\App\unins000.exe", r"C:\App\UNINS012.EXE"] {
            assert!(!is_listed(entry), "{entry}");
        }
        for entry in [
            "unins000.exe",
            r"C:\App\unins.exe",
            r"C:\App\unins00.exe",
            r"C:\App\unins0000.exe",
            r"C:\App\unins00a.exe",
            r"C:\App\unins000.msc",
            r"C:\App\Uninstall Tool.exe",
            r"C:\unins000.exe\app.exe",
        ] {
            assert!(is_listed(entry), "{entry}");
        }
    }

    #[test]
    fn only_a_whole_aumid_names_an_entry() {
        let aumid = |value: &str| AppId::new(AppIdKind::Aumid, value);
        assert_eq!(entry_name(&aumid("Chrome")), Some("Chrome"));
        assert_eq!(entry_name(&aumid(" a b ")), Some(" a b "), "kept as is");
        for value in ["", "  ", "Chrome\0", "\0"] {
            assert_eq!(entry_name(&aumid(value)), None, "{value:?}");
            assert!(!is_listed(value), "{value:?}");
        }
        for kind in [AppIdKind::Bundle, AppIdKind::Desktop, AppIdKind::Exe] {
            assert_eq!(entry_name(&AppId::new(kind, "Chrome")), None, "{kind:?}");
        }
    }

    #[test]
    fn the_shell_starts_what_activation_refused_but_not_what_may_still_start() {
        for code in [
            NOT_REGISTERED_FOR_ACTIVATION,
            0x8027_025B,
            0x8007_0490,
            0x8007_0005,
            0x8000_4005,
        ] {
            assert!(shell_starts_after(code as i32), "{code:#x}");
        }
        assert!(!shell_starts_after(0x8027_025A_u32 as i32));
    }

    #[test]
    fn premultiplied_colours_get_their_full_value_back() {
        let mut pixels = vec![
            0, 0, 0, 0, // clear
            10, 20, 30, 255, // solid
            64, 128, 0, 128, // half
            1, 0, 1, 1, // the faintest
        ];
        straighten_alpha(&mut pixels);
        assert_eq!(
            pixels,
            [
                0, 0, 0, 0, 10, 20, 30, 255, 128, 255, 0, 128, 255, 0, 255, 1
            ]
        );
    }

    #[test]
    fn colours_above_their_alpha_were_never_premultiplied() {
        let straight = vec![200, 0, 0, 100, 50, 50, 50, 100];
        let mut pixels = straight.clone();
        straighten_alpha(&mut pixels);
        assert_eq!(pixels, straight);
        straighten_alpha(&mut []);
    }
}
