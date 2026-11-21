//! The left/right balance of a device from its channel volumes, computed as PulseAudio does
//! (`pa_cvolume_get_balance`, `pa_cvolume_set_balance`) but on Toolcrab's scale: 0 full left,
//! 0.5 the centre, 1 full right. Setting it keeps the louder side's level, so the overall
//! volume (the loudest channel) stays.

use super::server::{Channel, VOLUME_MAX};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Left,
    Right,
}

fn side(position: &str) -> Option<Side> {
    match position {
        "front-left"
        | "rear-left"
        | "front-left-of-center"
        | "side-left"
        | "top-front-left"
        | "top-rear-left"
        | "left" => Some(Side::Left),
        "front-right"
        | "rear-right"
        | "front-right-of-center"
        | "side-right"
        | "top-front-right"
        | "top-rear-right"
        | "right" => Some(Side::Right),
        _ => None,
    }
}

/// The mean volume of the left and of the right channels; `None` without a channel on each
/// side (a mono device has no balance).
fn sides(channels: &[Channel]) -> Option<(f64, f64)> {
    let mean = |wanted: Side| {
        let volumes: Vec<f64> = channels
            .iter()
            .filter(|channel| side(&channel.position) == Some(wanted))
            .map(|channel| f64::from(channel.volume))
            .collect();
        (!volumes.is_empty()).then(|| volumes.iter().sum::<f64>() / volumes.len() as f64)
    };
    Some((mean(Side::Left)?, mean(Side::Right)?))
}

/// The balance of `channels`, 0 to 1; `None` when they cannot be balanced. Silent channels
/// on both sides are the centre.
pub fn balance(channels: &[Channel]) -> Option<f32> {
    let (left, right) = sides(channels)?;
    let pulse = if left == right {
        0.0
    } else if left > right {
        right / left - 1.0
    } else {
        1.0 - left / right
    };
    Some(((pulse + 1.0) / 2.0) as f32)
}

/// The raw volumes, in the order of `channels`, that give `balance` (clamped to 0..=1);
/// channels on neither side keep theirs. `None` when they cannot be balanced.
pub fn with_balance(channels: &[Channel], balance: f32) -> Option<Vec<u32>> {
    let (left, right) = sides(channels)?;
    let pulse = f64::from(balance.clamp(0.0, 1.0)) * 2.0 - 1.0;
    let loudest = left.max(right);
    let (new_left, new_right) = if pulse <= 0.0 {
        (loudest, (pulse + 1.0) * loudest)
    } else {
        ((1.0 - pulse) * loudest, loudest)
    };
    let scale = |volume: u32, mean: f64, target: f64| {
        let scaled = if mean == 0.0 {
            target
        } else {
            f64::from(volume) * target / mean
        };
        scaled.round().clamp(0.0, f64::from(VOLUME_MAX)) as u32
    };
    Some(
        channels
            .iter()
            .map(|channel| match side(&channel.position) {
                Some(Side::Left) => scale(channel.volume, left, new_left),
                Some(Side::Right) => scale(channel.volume, right, new_right),
                None => channel.volume,
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linux::audio::server::VOLUME_NORM;

    fn channels(pairs: &[(&str, u32)]) -> Vec<Channel> {
        pairs
            .iter()
            .map(|(position, volume)| Channel {
                position: (*position).into(),
                volume: *volume,
            })
            .collect()
    }

    fn stereo(left: u32, right: u32) -> Vec<Channel> {
        channels(&[("front-left", left), ("front-right", right)])
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn equal_sides_are_the_centre_and_one_silent_side_is_the_far_end() {
        assert_eq!(balance(&stereo(40_000, 40_000)), Some(0.5));
        assert_eq!(balance(&stereo(0, 0)), Some(0.5));
        assert_eq!(balance(&stereo(40_000, 0)), Some(0.0));
        assert_eq!(balance(&stereo(0, 40_000)), Some(1.0));
        assert_eq!(balance(&stereo(1, 0)), Some(0.0));
    }

    #[test]
    fn a_quieter_side_moves_the_balance_proportionally() {
        assert!(close(
            balance(&stereo(VOLUME_NORM, VOLUME_NORM / 2)).unwrap(),
            0.25
        ));
        assert!(close(
            balance(&stereo(VOLUME_NORM / 2, VOLUME_NORM)).unwrap(),
            0.75
        ));
        assert!(close(balance(&stereo(32768, 16384)).unwrap(), 0.25));
    }

    #[test]
    fn mono_and_one_sided_layouts_have_no_balance() {
        assert_eq!(balance(&channels(&[("mono", VOLUME_NORM)])), None);
        assert_eq!(balance(&channels(&[("front-left", 1)])), None);
        assert_eq!(balance(&channels(&[("front-center", 1), ("lfe", 1)])), None);
        assert_eq!(balance(&[]), None);
        assert_eq!(with_balance(&channels(&[("mono", 5)]), 0.0), None);
        assert_eq!(with_balance(&[], 0.5), None);
    }

    #[test]
    fn setting_keeps_the_louder_level_and_reads_back() {
        let start = stereo(VOLUME_NORM / 2, VOLUME_NORM / 4);
        assert_eq!(with_balance(&start, 0.5), Some(vec![32768, 32768]));
        assert_eq!(with_balance(&start, 0.0), Some(vec![32768, 0]));
        assert_eq!(with_balance(&start, 1.0), Some(vec![0, 32768]));
        for wanted in [0.0, 0.1, 0.25, 0.4, 0.5, 0.6, 0.75, 0.9, 1.0] {
            let set = with_balance(&start, wanted).unwrap();
            assert_eq!(*set.iter().max().unwrap(), 32768, "{wanted}");
            let back = balance(&stereo(set[0], set[1])).unwrap();
            assert!((back - wanted).abs() < 1e-3, "{wanted} read back as {back}");
        }
    }

    #[test]
    fn out_of_range_values_are_clamped() {
        let start = stereo(1000, 1000);
        assert_eq!(with_balance(&start, -3.0), with_balance(&start, 0.0));
        assert_eq!(with_balance(&start, 7.0), with_balance(&start, 1.0));
    }

    #[test]
    fn tiny_and_silent_volumes_stay_in_range() {
        assert_eq!(with_balance(&stereo(1, 1), 0.0), Some(vec![1, 0]));
        assert_eq!(with_balance(&stereo(1, 1), 1.0), Some(vec![0, 1]));
        assert_eq!(with_balance(&stereo(0, 0), 0.0), Some(vec![0, 0]));
        assert_eq!(with_balance(&stereo(0, 0), 0.8), Some(vec![0, 0]));
        let one_sided = with_balance(&stereo(0, 2), 0.25).unwrap();
        assert_eq!(one_sided, vec![2, 1]);
    }

    #[test]
    fn a_muted_device_keeps_its_volumes_so_its_balance_is_read_and_set_as_usual() {
        let muted = stereo(VOLUME_NORM, VOLUME_NORM / 2);
        assert!(close(balance(&muted).unwrap(), 0.25));
        assert_eq!(
            with_balance(&muted, 0.5),
            Some(vec![VOLUME_NORM, VOLUME_NORM])
        );
    }

    #[test]
    fn a_surround_layout_moves_every_side_channel_and_keeps_the_middle() {
        let surround = channels(&[
            ("front-left", 40_000),
            ("front-right", 40_000),
            ("rear-left", 20_000),
            ("rear-right", 20_000),
            ("front-center", 30_000),
            ("lfe", 10_000),
        ]);
        assert_eq!(balance(&surround), Some(0.5));
        let left = with_balance(&surround, 0.0).unwrap();
        assert_eq!(left, vec![40_000, 0, 20_000, 0, 30_000, 10_000]);
        let partly = with_balance(&surround, 0.75).unwrap();
        assert_eq!(partly, vec![20_000, 40_000, 10_000, 20_000, 30_000, 10_000]);
        assert!(close(
            balance(&channels(&[
                ("front-left", partly[0]),
                ("front-right", partly[1]),
                ("rear-left", partly[2]),
                ("rear-right", partly[3]),
            ]))
            .unwrap(),
            0.75
        ));
    }

    #[test]
    fn a_loud_device_never_goes_past_the_largest_volume() {
        let loud = stereo(VOLUME_MAX, VOLUME_MAX / 2);
        let set = with_balance(&loud, 0.5).unwrap();
        assert_eq!(set, vec![VOLUME_MAX, VOLUME_MAX]);
    }
}
