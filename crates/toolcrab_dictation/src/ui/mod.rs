//! What the app shows of the dictation without a section: whether it records (for the tray
//! mark), brought from the service to the main thread through a channel and a GPUI task.

pub mod contract;

use std::sync::Arc;

use futures::StreamExt;
use gpui::{App, AppContext, Entity};
use toolcrab_platform::TrayMark;

use crate::Shared;

/// The native name of each offered language, for the settings page.
pub const LANGUAGE_NAMES: [(&str, &str); 44] = [
    ("es", "Español"),
    ("it", "Italiano"),
    ("en", "English"),
    ("pt", "Português"),
    ("de", "Deutsch"),
    ("ja", "日本語"),
    ("ru", "Русский"),
    ("pl", "Polski"),
    ("fr", "Français"),
    ("ca", "Català"),
    ("nl", "Nederlands"),
    ("id", "Bahasa Indonesia"),
    ("tr", "Türkçe"),
    ("ms", "Bahasa Melayu"),
    ("uk", "Українська"),
    ("sv", "Svenska"),
    ("vi", "Tiếng Việt"),
    ("no", "Norsk"),
    ("fi", "Suomi"),
    ("th", "ไทย"),
    ("ko", "한국어"),
    ("ro", "Română"),
    ("sk", "Slovenčina"),
    ("tl", "Tagalog"),
    ("hr", "Hrvatski"),
    ("da", "Dansk"),
    ("cs", "Čeština"),
    ("ar", "العربية"),
    ("bg", "Български"),
    ("el", "Ελληνικά"),
    ("gl", "Galego"),
    ("zh", "中文"),
    ("mk", "Македонски"),
    ("ta", "தமிழ்"),
    ("bs", "Bosanski"),
    ("hu", "Magyar"),
    ("ur", "اردو"),
    ("et", "Eesti"),
    ("hi", "हिन्दी"),
    ("sl", "Slovenščina"),
    ("lv", "Latviešu"),
    ("az", "Azərbaycanca"),
    ("sr", "Српски"),
    ("he", "עברית"),
];

/// The native name of language `code`; the code itself for one not offered.
pub fn language_name(code: &str) -> &str {
    LANGUAGE_NAMES
        .iter()
        .find(|(known, _)| *known == code)
        .map_or(code, |(_, name)| name)
}

/// The tray mark for a service that `recording`.
pub fn tray_mark(recording: bool) -> Option<TrayMark> {
    recording.then_some(TrayMark::Recording)
}

/// Whether a dictation records, as the main thread last heard.
pub struct DictationModel {
    pub recording: bool,
}

impl DictationModel {
    /// Creates the model and follows the service's changes; it notifies only when the
    /// recording starts or ends. Create it once per app.
    pub fn new(shared: Arc<Shared>, cx: &mut App) -> Entity<Self> {
        let (sender, mut changes) = futures::channel::mpsc::unbounded::<()>();
        shared.set_on_change(Arc::new(move || {
            let _ = sender.unbounded_send(());
        }));
        let model = cx.new(|_| Self {
            recording: shared.recording(),
        });
        let weak = model.downgrade();
        cx.spawn(async move |cx| {
            while changes.next().await.is_some() {
                let recording = shared.recording();
                let alive = weak.update(cx, |model, cx| {
                    if model.recording != recording {
                        model.recording = recording;
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    return;
                }
            }
        })
        .detach();
        model
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use toolcrab_speech::languages::LANGUAGES;

    #[test]
    fn every_offered_language_has_its_name_in_the_catalogs_order() {
        let codes: Vec<&str> = LANGUAGES.iter().map(|language| language.code).collect();
        let named: Vec<&str> = LANGUAGE_NAMES.iter().map(|(code, _)| *code).collect();
        assert_eq!(named, codes);
        assert_eq!(language_name("uk"), "Українська");
        assert_eq!(language_name("cy"), "cy", "not offered: the code");
    }

    #[test]
    fn the_tray_mark_follows_the_recording() {
        assert_eq!(tray_mark(true), Some(TrayMark::Recording));
        assert_eq!(tray_mark(false), None);
    }
}
