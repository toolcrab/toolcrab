//! The Settings app's page (`ms-settings:` URI) for each [`SystemSetting`], and the rule that reads
//! the microphone switches of Privacy & security.

use crate::{Permission, SystemSetting};

/// The Privacy & security page with the microphone switches.
pub const MICROPHONE_PAGE: &str = "ms-settings:privacy-microphone";

/// The page of `setting`. Windows has no switch for capturing other apps' audio, so
/// [`SystemSetting::AudioCapture`] opens the per-app volume and device page, the nearest one. Nor
/// has it one for single folders: [`SystemSetting::FilesAndFolders`] opens the page of the access
/// to the whole file system.
pub fn page(setting: SystemSetting) -> &'static str {
    match setting {
        SystemSetting::AudioCapture => "ms-settings:apps-volume",
        SystemSetting::Microphone => MICROPHONE_PAGE,
        SystemSetting::FilesAndFolders => "ms-settings:privacy-broadfilesystemaccess",
    }
}

/// The microphone permission from the `Value`s of the consent store's switches that apply to
/// a desktop app (for the device, for the user, for desktop apps; `None`: not set). Any `Deny`
/// blocks; else Windows asks nothing.
pub fn microphone(switches: &[Option<String>]) -> Permission {
    let denied = switches.iter().flatten().any(|value| {
        value
            .trim_matches(|c: char| c == '\0' || c.is_whitespace())
            .eq_ignore_ascii_case("Deny")
    });
    if denied {
        Permission::Missing { can_request: false }
    } else {
        Permission::NotNeeded
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_setting_opens_its_own_settings_page() {
        assert_eq!(
            page(SystemSetting::Microphone),
            "ms-settings:privacy-microphone"
        );
        assert_eq!(page(SystemSetting::AudioCapture), "ms-settings:apps-volume");
        assert_eq!(
            page(SystemSetting::FilesAndFolders),
            "ms-settings:privacy-broadfilesystemaccess"
        );
        for setting in [
            SystemSetting::AudioCapture,
            SystemSetting::Microphone,
            SystemSetting::FilesAndFolders,
        ] {
            assert!(page(setting).starts_with("ms-settings:"), "{setting:?}");
        }
    }

    fn switches(values: [Option<&str>; 3]) -> Permission {
        microphone(&values.map(|value| value.map(str::to_owned)))
    }

    #[test]
    fn any_microphone_switch_off_blocks_it() {
        let blocked = Permission::Missing { can_request: false };
        assert_eq!(
            switches([Some("Deny"), Some("Allow"), Some("Allow")]),
            blocked
        );
        assert_eq!(switches([Some("Allow"), Some("Deny"), None]), blocked);
        assert_eq!(
            switches([None, None, Some("Deny")]),
            blocked,
            "desktop apps"
        );
        assert_eq!(switches([None, Some(" deny\0"), None]), blocked);
    }

    #[test]
    fn microphone_switches_on_or_unset_ask_nothing() {
        assert_eq!(
            switches([Some("Allow"), Some("Allow"), Some("Allow")]),
            Permission::NotNeeded
        );
        assert_eq!(switches([None, None, None]), Permission::NotNeeded);
        assert_eq!(
            switches([Some(""), Some("Prompt"), None]),
            Permission::NotNeeded
        );
        assert_eq!(microphone(&[]), Permission::NotNeeded);
    }
}
