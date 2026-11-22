//! The Settings app's page (`ms-settings:` URI) for each `SystemSetting`.

use crate::SystemSetting;

/// The page of `setting`. Windows has no switch for capturing other apps' audio, so
/// `AudioCapture` opens the per-app volume and device page, the nearest one.
pub fn page(setting: SystemSetting) -> &'static str {
    match setting {
        SystemSetting::AudioCapture => "ms-settings:apps-volume",
        SystemSetting::Microphone => "ms-settings:privacy-microphone",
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
        for setting in [SystemSetting::AudioCapture, SystemSetting::Microphone] {
            assert!(page(setting).starts_with("ms-settings:"), "{setting:?}");
        }
    }
}
