//! The volume notice on the closed island: shown when the system output volume or the output
//! mute changes (volume keys, the mute key, the quick button). Pure.

use toolcrab_core::notice::{Glyph, Notice};

/// The kind of the volume notice.
pub const VOLUME_NOTICE: &str = "audio.volume";

/// Volume changes smaller than this are noise, not a change.
const VOLUME_STEP: f32 = 0.001;

/// The system output as the volume notice sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct SystemOutput {
    /// Unique id of the default output device.
    pub device: Option<String>,
    pub muted: Option<bool>,
    /// 0 to 1; `None` when the device has no volume control.
    pub volume: Option<f32>,
}

/// The notice for the change from `before` to `now`; none for the first state seen, for a
/// switch to another device, or when nothing the user hears changed. The mute and the volume
/// count as changed only when both readings are known, so a reading that fails for a moment
/// shows nothing. A device without a volume control shows the notice only for mute changes.
pub fn volume_notice(before: Option<&SystemOutput>, now: &SystemOutput) -> Option<Notice> {
    let before = before?;
    if before.device != now.device || now.device.is_none() {
        return None;
    }
    let mute_changed = matches!((before.muted, now.muted), (Some(old), Some(new)) if old != new);
    let volume_changed = match (before.volume, now.volume) {
        (Some(old), Some(new)) => (old - new).abs() >= VOLUME_STEP,
        _ => false,
    };
    if !mute_changed && !volume_changed {
        return None;
    }
    let notice = match (now.muted, now.volume) {
        (Some(true), _) => Notice::new(VOLUME_NOTICE, Glyph::SpeakerMuted, "").meter(0.0),
        (_, Some(volume)) => Notice::new(VOLUME_NOTICE, Glyph::Speaker, "").meter(volume),
        (_, None) => Notice::new(VOLUME_NOTICE, Glyph::Speaker, ""),
    };
    Some(notice.island_switch(super::NOTIFY_SWITCH))
}

/// The log line for a volume notice: the mute and the volume before and after.
pub fn volume_notice_line(before: Option<&SystemOutput>, now: &SystemOutput) -> String {
    fn muted(value: Option<bool>) -> String {
        value.map_or("unknown".into(), |muted| muted.to_string())
    }
    fn volume(value: Option<f32>) -> String {
        value.map_or("unknown".into(), |volume| format!("{volume:.4}"))
    }
    let (old_muted, old_volume) =
        before.map_or((None, None), |before| (before.muted, before.volume));
    format!(
        "volume notice: muted {} -> {}, volume {} -> {}",
        muted(old_muted),
        muted(now.muted),
        volume(old_volume),
        volume(now.volume)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use toolcrab_core::notice::Detail;

    fn output(muted: Option<bool>, volume: Option<f32>) -> SystemOutput {
        SystemOutput {
            device: Some("speakers".into()),
            muted,
            volume,
        }
    }

    fn shown(notice: Option<Notice>) -> Option<(Glyph, Option<Detail>)> {
        notice.map(|notice| {
            assert_eq!(notice.kind, VOLUME_NOTICE);
            assert_eq!(
                notice.island_switch,
                Some("notify_volume"),
                "every volume notice"
            );
            (notice.glyph, notice.detail)
        })
    }

    #[test]
    fn the_first_state_and_an_unchanged_one_show_nothing() {
        let now = output(Some(false), Some(0.5));
        assert_eq!(volume_notice(None, &now), None);
        assert_eq!(volume_notice(Some(&now), &now), None);
    }

    #[test]
    fn a_volume_change_shows_the_new_level() {
        let before = output(Some(false), Some(0.5));
        assert_eq!(
            shown(volume_notice(
                Some(&before),
                &output(Some(false), Some(0.5625))
            )),
            Some((Glyph::Speaker, Some(Detail::Meter(0.5625))))
        );
        assert_eq!(
            shown(volume_notice(
                Some(&before),
                &output(Some(false), Some(0.0))
            )),
            Some((Glyph::Speaker, Some(Detail::Meter(0.0)))),
            "down to zero is still sound on"
        );
        assert_eq!(
            shown(volume_notice(
                Some(&before),
                &output(Some(false), Some(1.0))
            )),
            Some((Glyph::Speaker, Some(Detail::Meter(1.0))))
        );
    }

    #[test]
    fn changes_below_the_step_are_noise() {
        let before = output(Some(false), Some(0.5));
        assert_eq!(
            volume_notice(
                Some(&before),
                &output(Some(false), Some(0.5 + VOLUME_STEP / 2.0))
            ),
            None
        );
        assert!(
            volume_notice(
                Some(&before),
                &output(Some(false), Some(0.5 + VOLUME_STEP * 2.0))
            )
            .is_some()
        );
    }

    #[test]
    fn muting_shows_the_crossed_speaker_and_an_empty_meter() {
        let before = output(Some(false), Some(0.7));
        assert_eq!(
            shown(volume_notice(Some(&before), &output(Some(true), Some(0.7)))),
            Some((Glyph::SpeakerMuted, Some(Detail::Meter(0.0))))
        );
        let muted = output(Some(true), Some(0.7));
        assert_eq!(
            shown(volume_notice(Some(&muted), &output(Some(false), Some(0.7)))),
            Some((Glyph::Speaker, Some(Detail::Meter(0.7)))),
            "unmuting shows the level again"
        );
    }

    #[test]
    fn an_unknown_mute_on_either_side_is_not_a_change() {
        for (old, new) in [
            (Some(false), None),
            (None, Some(false)),
            (Some(true), None),
            (None, Some(true)),
            (None, None),
        ] {
            assert_eq!(
                volume_notice(Some(&output(old, Some(0.5))), &output(new, Some(0.5))),
                None,
                "{old:?} -> {new:?}"
            );
        }
        let playing = output(Some(false), Some(0.5));
        let unread = output(None, Some(0.5));
        assert_eq!(volume_notice(Some(&playing), &unread), None);
        assert_eq!(
            volume_notice(Some(&unread), &playing),
            None,
            "a mute that cannot be read for a moment shows nothing either way"
        );
        assert_eq!(
            shown(volume_notice(Some(&unread), &output(None, Some(0.75)))),
            Some((Glyph::Speaker, Some(Detail::Meter(0.75)))),
            "a volume change still shows while the mute is unknown"
        );
    }

    #[test]
    fn the_log_line_states_both_sides() {
        assert_eq!(
            volume_notice_line(
                Some(&output(Some(false), Some(0.5))),
                &output(Some(true), Some(0.5625))
            ),
            "volume notice: muted false -> true, volume 0.5000 -> 0.5625"
        );
        assert_eq!(
            volume_notice_line(Some(&output(None, None)), &output(Some(false), Some(1.0))),
            "volume notice: muted unknown -> false, volume unknown -> 1.0000"
        );
        assert_eq!(
            volume_notice_line(None, &output(None, Some(0.0))),
            "volume notice: muted unknown -> unknown, volume unknown -> 0.0000"
        );
    }

    #[test]
    fn a_device_without_volume_shows_only_mute_changes() {
        let before = output(Some(false), None);
        assert_eq!(volume_notice(Some(&before), &before), None);
        assert_eq!(
            shown(volume_notice(Some(&before), &output(Some(true), None))),
            Some((Glyph::SpeakerMuted, Some(Detail::Meter(0.0))))
        );
        assert_eq!(
            shown(volume_notice(Some(&output(Some(true), None)), &before)),
            Some((Glyph::Speaker, None))
        );
        let gained = output(Some(false), Some(0.3));
        assert_eq!(
            volume_notice(Some(&before), &gained),
            None,
            "a volume that appears is not a change"
        );
    }

    #[test]
    fn switching_devices_or_losing_the_device_shows_nothing() {
        let before = output(Some(false), Some(0.5));
        let headphones = SystemOutput {
            device: Some("headphones".into()),
            ..output(Some(true), Some(0.2))
        };
        assert_eq!(volume_notice(Some(&before), &headphones), None);
        let gone = SystemOutput {
            device: None,
            muted: None,
            volume: None,
        };
        assert_eq!(volume_notice(Some(&before), &gone), None);
        assert_eq!(volume_notice(Some(&gone), &gone), None);
    }
}
