//! What the media controls give the app: the quick item, the widget, the automatic quick item
//! while something plays (always where nothing hears what plays), and the Accessibility need of
//! the media keys.

use std::time::{Duration, Instant};

use gpui::{AnyView, App, Subscription};
use serde_json::json;
use toolcrab_core::Command;
use toolcrab_ui::feature::{Action, Automatic, FeatureUi, OnChange, QuickSpec, Run, WidgetSpec};
use toolcrab_ui::playback::PlayingApp;
use toolcrab_ui::{Lucide, QuickItem, QuickShape, ShowSection, t};

use crate::{ID, NEXT, PLAY_PAUSE, QUICK_ID};

/// The media controls show by themselves this long after the last moment something played
/// (a paused browser closes its stream, and must still be resumable).
pub const MEDIA_HOLD: Duration = Duration::from_secs(10 * 60);

/// The widget's id.
pub const WIDGET: &str = "media";

/// Whether the media controls show by themselves at `now`: the playback source `running`, and
/// one of `apps` holds a stream open or one did `MEDIA_HOLD` or less before (an instant after
/// `now` counts as now).
pub fn shows_by_itself(
    running: bool,
    apps: &[PlayingApp],
    played_at: Option<Instant>,
    now: Instant,
) -> bool {
    running
        && (apps.iter().any(|app| app.playing)
            || played_at.is_some_and(|at| now.saturating_duration_since(at) <= MEDIA_HOLD))
}

/// The media controls as a quick item that shows by itself: when `shows` (`shows_by_itself`
/// over the playback source), or always when `None` (no feature hears the apps on this system,
/// so nothing tells when something plays).
pub fn automatic(shows: Option<bool>) -> Vec<Automatic> {
    if shows.unwrap_or(true) {
        vec![Automatic {
            id: QUICK_ID,
            widget: Some(WIDGET),
        }]
    } else {
        Vec::new()
    }
}

/// Play / pause and next; none while the media keys may not be sent (`allowed`).
fn actions(allowed: bool) -> Vec<Action> {
    if !allowed {
        return Vec::new();
    }
    [
        (PLAY_PAUSE, t!("media.button.play_pause"), Lucide::Play),
        (NEXT, t!("media.action.next"), Lucide::SkipForward),
    ]
    .into_iter()
    .map(|(command, title, icon)| Action {
        id: command.into(),
        title: title.into(),
        icon,
        toggle: None,
        run: Run::Command(Command::new(command, json!({}))),
    })
    .collect()
}

pub struct MediaUi;

impl FeatureUi for MediaUi {
    fn id(&self) -> &'static str {
        ID
    }

    fn quick_items(&self) -> Vec<QuickSpec> {
        vec![QuickSpec {
            id: QUICK_ID,
            title_key: toolcrab_ui::key!("media.quick.title"),
            rank: 90,
            default: false,
            actions: &["media.play_pause", "media.next", "media.previous"],
            needs: None,
            automatic_only: false,
        }]
    }

    fn quick_shape(&self, id: &str) -> QuickShape {
        if id == QUICK_ID {
            super::quick_shape()
        } else {
            QuickShape::TOGGLE
        }
    }

    fn actions(&self, _: &App) -> Vec<Action> {
        actions(super::keys_allowed())
    }

    fn build_quick(&self, ids: &[&str], _: &ShowSection, cx: &mut App) -> Vec<QuickItem> {
        if ids.contains(&QUICK_ID) {
            vec![super::quick_item(cx)]
        } else {
            Vec::new()
        }
    }

    fn automatic_quick(&self, cx: &App) -> Vec<Automatic> {
        automatic(toolcrab_ui::playback::source(cx).map(|source| {
            shows_by_itself(
                source.running(cx),
                &source.apps(cx),
                source.played_at(cx),
                Instant::now(),
            )
        }))
    }

    fn widgets(&self) -> Vec<WidgetSpec> {
        vec![WidgetSpec {
            name: WIDGET,
            title: "Media controls",
            title_key: toolcrab_ui::key!("widgets.title.media"),
            rank: 40,
            home_default: false,
            needs: None,
        }]
    }

    fn build_widget(&self, name: &str, _: &ShowSection, cx: &mut App) -> Option<AnyView> {
        (name == WIDGET).then(|| super::widget(cx))
    }

    fn observe_quick(&self, on_change: OnChange, cx: &mut App) -> Option<Subscription> {
        toolcrab_ui::playback::source(cx)?.observe(on_change, cx)
    }

    fn needs_accessibility(&self, cx: &App) -> bool {
        toolcrab_ui::host::is_running(cx, ID) && toolcrab_platform::media_keys_need_accessibility()
    }
}

#[cfg(test)]
mod tests {
    use toolcrab_core::Feature;
    use toolcrab_ui::testing::check_actions;

    use super::*;

    fn app(playing: bool) -> PlayingApp {
        PlayingApp {
            name: "Music".into(),
            playing,
            audible: None,
        }
    }

    #[test]
    fn media_shows_while_playing_and_for_ten_minutes_after() {
        let start = Instant::now();
        let playing = [app(true)];
        assert!(shows_by_itself(true, &playing, None, start));
        assert!(
            shows_by_itself(
                true,
                &playing,
                Some(start),
                start + Duration::from_secs(3600)
            ),
            "plays now: an old instant does not matter"
        );
        for (after, shown) in [
            (Duration::ZERO, true),
            (Duration::from_secs(5 * 60), true),
            (MEDIA_HOLD, true),
            (MEDIA_HOLD + Duration::from_millis(1), false),
        ] {
            assert_eq!(
                shows_by_itself(true, &[], Some(start), start + after),
                shown,
                "{after:?} after it played"
            );
        }
        assert!(!shows_by_itself(true, &[], None, start), "never played");
        assert!(
            shows_by_itself(true, &[], Some(start + Duration::from_secs(1)), start),
            "an instant after now (clock skew) counts as just now"
        );
    }

    #[test]
    fn an_open_stream_counts_not_the_measured_sound() {
        let now = Instant::now();
        let silent_stream = PlayingApp {
            audible: Some(false),
            ..app(true)
        };
        assert!(shows_by_itself(true, &[silent_stream], None, now));
        let closed_but_heard = PlayingApp {
            audible: Some(true),
            ..app(false)
        };
        assert!(!shows_by_itself(true, &[closed_but_heard], None, now));
        assert!(
            shows_by_itself(true, &[app(false), app(true)], None, now),
            "one app with a stream is enough"
        );
        assert!(!shows_by_itself(true, &[app(false)], None, now));
    }

    #[test]
    fn without_the_audio_feature_media_never_shows_by_itself() {
        let now = Instant::now();
        assert!(!shows_by_itself(false, &[app(true)], Some(now), now));
        assert!(!shows_by_itself(false, &[], Some(now), now));
        assert!(!shows_by_itself(false, &[], None, now));
    }

    #[test]
    fn without_a_playback_source_media_always_shows_by_itself() {
        let media = [Automatic {
            id: QUICK_ID,
            widget: Some(WIDGET),
        }];
        assert_eq!(automatic(None), media, "nothing hears what plays");
        assert_eq!(automatic(Some(true)), media, "something plays");
        assert!(
            automatic(Some(false)).is_empty(),
            "the source hears nothing"
        );
    }

    #[test]
    fn the_actions_are_there_only_while_the_media_keys_may_be_sent() {
        let offered = actions(true);
        let ids: Vec<&str> = offered.iter().map(|action| action.id.as_ref()).collect();
        assert_eq!(ids, ["media.play_pause", "media.next"]);
        assert_eq!(offered[1].title, "Next track");
        check_actions(&offered, &crate::MediaFeature::default().commands());
        assert!(actions(false).is_empty());
    }

    #[test]
    fn it_declares_one_quick_item_and_one_widget() {
        let ui = MediaUi;
        assert_eq!(ui.id(), "media");
        assert_eq!(
            ui.quick_items(),
            [QuickSpec {
                id: "media",
                title_key: "media.quick.title",
                rank: 90,
                default: false,
                actions: &["media.play_pause", "media.next", "media.previous"],
                needs: None,
                automatic_only: false,
            }]
        );
        assert_eq!(
            ui.widgets(),
            [WidgetSpec {
                name: "media",
                title: "Media controls",
                title_key: "widgets.title.media",
                rank: 40,
                home_default: false,
                needs: None,
            }]
        );
        assert!(ui.section().is_none());
        assert!(ui.settings_page().is_none());
        assert!(ui.live("anything").is_none());
    }
}
