//! [`AppId`]: which app, in the identity scheme of the OS that names it.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// The identity scheme of an [`AppId`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AppIdKind {
    /// macOS: the bundle id, e.g. `com.apple.Safari` (letters, digits, `-` and `.`, never `:`).
    Bundle,
    /// Linux: the desktop-file id without `.desktop`, or the Flatpak app id, e.g.
    /// `org.mozilla.firefox`.
    Desktop,
    /// Windows: the AppUserModelID of a packaged or registered app.
    Aumid,
    /// Windows (an app without an AUMID) or Linux (no desktop file): the executable's full path.
    Exe,
}

impl AppIdKind {
    const ALL: [Self; 4] = [Self::Bundle, Self::Desktop, Self::Aumid, Self::Exe];

    /// The text-form prefix; a `Bundle` is written with it only when its value starts with
    /// one of the prefixes.
    fn prefix(self) -> &'static str {
        match self {
            Self::Bundle => "bundle:",
            Self::Desktop => "desktop:",
            Self::Aumid => "aumid:",
            Self::Exe => "exe:",
        }
    }
}

/// An app as the OS identifies it. Its text form (`Display` / [`AppId::parse`], for config keys,
/// CLI output and stored JSON, where it is a string) is the bare value for a [`AppIdKind::Bundle`]
/// (so macOS text is the bundle id) and `desktop:<id>`, `aumid:<id>` or `exe:<path>` for the
/// others; a [`AppIdKind::Bundle`] whose value starts with one of these prefixes or `bundle:` is
/// `bundle:<value>`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AppId {
    pub kind: AppIdKind,
    pub value: String,
}

impl AppId {
    pub fn new(kind: AppIdKind, value: impl Into<String>) -> Self {
        Self {
            kind,
            value: value.into(),
        }
    }

    pub fn bundle(value: impl Into<String>) -> Self {
        Self::new(AppIdKind::Bundle, value)
    }

    /// Reads the text form: a known prefix picks its kind (the rest is the value, kept as is); any
    /// other text is a [`AppIdKind::Bundle`].
    pub fn parse(text: &str) -> Self {
        AppIdKind::ALL
            .into_iter()
            .find_map(|kind| Some(Self::new(kind, text.strip_prefix(kind.prefix())?)))
            .unwrap_or_else(|| Self::bundle(text))
    }

    /// The bundle id, for a [`AppIdKind::Bundle`].
    pub fn as_bundle(&self) -> Option<&str> {
        (self.kind == AppIdKind::Bundle).then_some(self.value.as_str())
    }

    /// For an [`AppIdKind::Exe`], its file name without a Windows `.exe` in any case: `Spotify` for
    /// `C:\App\Spotify.exe`, `mpv` for `/usr/bin/mpv`; `None` without a file name.
    pub fn exe_name(&self) -> Option<&str> {
        let name = self.value.rsplit(['/', '\\']).next()?;
        let name = crate::windows::app_names::strip_exe(name);
        (self.kind == AppIdKind::Exe && !name.is_empty()).then_some(name)
    }
}

impl fmt::Display for AppId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let bare = self.kind == AppIdKind::Bundle
            && !AppIdKind::ALL
                .iter()
                .any(|kind| self.value.starts_with(kind.prefix()));
        let prefix = if bare { "" } else { self.kind.prefix() };
        write!(f, "{prefix}{}", self.value)
    }
}

/// The text form, so a file of bundle ids reads as it did before [`AppId`].
impl Serialize for AppId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for AppId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self::parse(&String::deserialize(deserializer)?))
    }
}

/// [`AppId::parse`].
impl From<&str> for AppId {
    fn from(text: &str) -> Self {
        Self::parse(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use AppIdKind::*;

    #[test]
    fn a_bundle_id_is_its_bare_text_and_the_others_carry_their_prefix() {
        for (app, text) in [
            (AppId::bundle("com.apple.Safari"), "com.apple.Safari"),
            (
                AppId::new(Desktop, "org.mozilla.firefox"),
                "desktop:org.mozilla.firefox",
            ),
            (
                AppId::new(Aumid, "Microsoft.WindowsTerminal_8wekyb3d8bbwe!App"),
                "aumid:Microsoft.WindowsTerminal_8wekyb3d8bbwe!App",
            ),
            (
                AppId::new(Exe, r"C:\Program Files\App\app.exe"),
                r"exe:C:\Program Files\App\app.exe",
            ),
            (AppId::new(Exe, "/usr/bin/foot"), "exe:/usr/bin/foot"),
            (AppId::bundle(""), ""),
        ] {
            assert_eq!(app.to_string(), text);
            assert_eq!(AppId::parse(text), app, "{text}");
        }
    }

    #[test]
    fn only_an_exact_lowercase_prefix_picks_a_kind() {
        for text in [
            "Desktop:org.a",
            "DESKTOP:org.a",
            " desktop:org.a",
            "desktop",
            "aumid",
            "exe",
            "com.apple.Safari",
            "x:desktop:org.a",
            "Привет",
        ] {
            assert_eq!(AppId::parse(text), AppId::bundle(text), "{text:?}");
        }
        assert_eq!(
            AppId::parse("desktop:"),
            AppId::new(Desktop, ""),
            "empty value"
        );
        assert_eq!(
            AppId::parse("exe:exe:/a"),
            AppId::new(Exe, "exe:/a"),
            "only the first prefix"
        );
        assert_eq!(
            AppId::parse("aumid: x "),
            AppId::new(Aumid, " x "),
            "kept as is"
        );
        assert_eq!(AppId::from("desktop:a"), AppId::new(Desktop, "a"));
    }

    #[test]
    fn every_id_reads_back_from_its_text_whatever_its_value() {
        let mut values = vec![
            String::new(),
            "com.apple.Safari".into(),
            "Привет 例え 🦀".into(),
            ":".into(),
            "a:b:c".into(),
            "/usr/bin/foot".into(),
            r"C:\App\app.exe".into(),
            "Desktop:x".into(),
        ];
        for prefix in ["bundle:", "desktop:", "aumid:", "exe:"] {
            values.push(prefix.into());
            values.push(format!("{prefix}x"));
            for second in ["bundle:", "desktop:", "aumid:", "exe:"] {
                values.push(format!("{prefix}{second}x"));
            }
        }
        for kind in [Bundle, Desktop, Aumid, Exe] {
            for value in &values {
                let app = AppId::new(kind, value.as_str());
                assert_eq!(AppId::parse(&app.to_string()), app, "{app:?}");
            }
        }
    }

    #[test]
    fn a_bundle_that_looks_like_another_kind_is_written_with_the_bundle_prefix() {
        for (value, text) in [
            ("desktop:x", "bundle:desktop:x"),
            ("aumid:x", "bundle:aumid:x"),
            ("exe:/a", "bundle:exe:/a"),
            ("bundle:x", "bundle:bundle:x"),
            ("bundle:", "bundle:bundle:"),
            ("x:desktop:y", "x:desktop:y"),
            ("Desktop:x", "Desktop:x"),
            ("bundle", "bundle"),
        ] {
            assert_eq!(AppId::bundle(value).to_string(), text, "{value:?}");
        }
        assert_eq!(AppId::parse("bundle:com.a"), AppId::bundle("com.a"));
        assert_eq!(AppId::parse("bundle:"), AppId::bundle(""));
    }

    #[test]
    fn only_a_bundle_has_a_bundle_id() {
        assert_eq!(AppId::bundle("com.a").as_bundle(), Some("com.a"));
        for kind in [Desktop, Aumid, Exe] {
            assert_eq!(AppId::new(kind, "com.a").as_bundle(), None, "{kind:?}");
        }
    }

    #[test]
    fn json_holds_the_text_form_as_a_string_also_as_a_map_key() {
        for (app, json) in [
            (AppId::bundle("com.a"), r#""com.a""#),
            (AppId::bundle("desktop:a"), r#""bundle:desktop:a""#),
            (AppId::new(Desktop, "org.a"), r#""desktop:org.a""#),
            (AppId::new(Aumid, "A!b"), r#""aumid:A!b""#),
            (AppId::new(Exe, "/bin/\"x\""), r#""exe:/bin/\"x\"""#),
        ] {
            assert_eq!(serde_json::to_string(&app).unwrap(), json);
            assert_eq!(serde_json::from_str::<AppId>(json).unwrap(), app);
            let map = std::collections::BTreeMap::from([(app.clone(), 1)]);
            let text = serde_json::to_string(&map).unwrap();
            assert_eq!(text, format!("{{{json}:1}}"));
            assert_eq!(
                serde_json::from_str::<std::collections::BTreeMap<AppId, u8>>(&text).unwrap(),
                map
            );
        }
        for bad in [r#"{"kind":"bundle","value":"com.a"}"#, "1", "null", "[]"] {
            assert!(serde_json::from_str::<AppId>(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn bundle_ids_sort_by_value_before_the_other_kinds() {
        let mut apps = vec![
            AppId::new(Exe, "/a"),
            AppId::bundle("com.b"),
            AppId::new(Desktop, "a"),
            AppId::bundle("com.a"),
        ];
        apps.sort();
        assert_eq!(
            apps,
            [
                AppId::bundle("com.a"),
                AppId::bundle("com.b"),
                AppId::new(Desktop, "a"),
                AppId::new(Exe, "/a"),
            ]
        );
    }

    #[test]
    fn an_exe_name_is_the_file_name_without_a_windows_exe() {
        let name = |kind, value: &str| AppId::new(kind, value).exe_name().map(str::to_string);
        assert_eq!(
            name(Exe, r"c:\program files\spotify\Spotify.EXE").as_deref(),
            Some("Spotify")
        );
        assert_eq!(name(Exe, "/usr/bin/mpv").as_deref(), Some("mpv"));
        assert_eq!(name(Exe, "C:/mixed/app.exe").as_deref(), Some("app"));
        assert_eq!(
            name(Exe, "/opt/app.exe.bak").as_deref(),
            Some("app.exe.bak")
        );
        assert_eq!(name(Exe, "plain").as_deref(), Some("plain"));
        assert_eq!(name(Exe, ".exe"), None, "nothing before the suffix");
        assert_eq!(name(Exe, r"c:\dir\"), None, "no file name");
        assert_eq!(name(Exe, ""), None);
        assert_eq!(name(Desktop, "app.exe"), None, "only an exe has one");
        assert_eq!(name(Aumid, r"c:\app.exe"), None);
    }
}
