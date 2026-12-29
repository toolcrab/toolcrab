//! Tells whether someone speaks into the microphone from the loudness of 16 kHz audio alone: cheap,
//! with hysteresis so it does not flicker.

use crate::SAMPLE_RATE;

/// Samples the level is measured over: 10 ms at [`SAMPLE_RATE`].
pub const FRAME: usize = SAMPLE_RATE as usize / 100;
/// A frame this many dB over the noise floor is loud. Ours.
pub const MARGIN_DB: f32 = 12.0;
/// A frame quieter than this is never loud, whatever the floor: dB of RMS relative to full scale.
/// Ours.
pub const MIN_LOUD_DB: f32 = -50.0;
/// The noise floor rises this fast while the sound stays above it, so a steady new noise stops
/// counting as speech. Ours.
pub const FLOOR_RISE_DB_PER_S: f32 = 2.0;
/// Loud frames in a row that turn it on: 150 ms. Ours.
pub const ON_FRAMES: u32 = 15;
/// Quiet frames in a row that turn it off: 600 ms. Ours.
pub const OFF_FRAMES: u32 = 60;
/// The level of digital silence, in place of minus infinity.
const SILENCE_DB: f32 = -120.0;

/// A speech detector over a stream of mono samples at [`SAMPLE_RATE`]. The noise floor starts at
/// the first frame's level, drops at once to any quieter frame and rises by [`FLOOR_RISE_DB_PER_S`]
/// otherwise. A frame is loud from the higher of [`MIN_LOUD_DB`] and [`MARGIN_DB`] over the floor,
/// compared with the floor before that frame moves it.
#[derive(Debug, Default)]
pub struct Heard {
    on: bool,
    floor: Option<f32>,
    loud: u32,
    quiet: u32,
    sum: f64,
    taken: usize,
}

impl Heard {
    /// Feeds the next samples, which may split frames anywhere; returns every new state they
    /// brought, oldest first (empty: no change).
    ///
    /// Decision record: `docs/adr/0124-speech-detector-reports-every-change.md`.
    pub fn push(&mut self, samples: &[f32]) -> Vec<bool> {
        let mut changes = Vec::new();
        for &v in samples {
            self.sum += f64::from(v) * f64::from(v);
            self.taken += 1;
            if self.taken == FRAME {
                let rms = (self.sum / FRAME as f64).sqrt() as f32;
                let was = self.on;
                self.frame(level_db(rms));
                if self.on != was {
                    changes.push(self.on);
                }
                self.sum = 0.0;
                self.taken = 0;
            }
        }
        changes
    }

    pub fn on(&self) -> bool {
        self.on
    }

    fn frame(&mut self, level: f32) {
        let floor = *self.floor.get_or_insert(level);
        let loud = level >= (floor + MARGIN_DB).max(MIN_LOUD_DB);
        self.floor =
            Some(level.min(floor + FLOOR_RISE_DB_PER_S * FRAME as f32 / SAMPLE_RATE as f32));
        if loud {
            self.quiet = 0;
            self.loud = self.loud.saturating_add(1);
            if self.loud >= ON_FRAMES {
                self.on = true;
            }
        } else {
            self.loud = 0;
            self.quiet = self.quiet.saturating_add(1);
            if self.quiet >= OFF_FRAMES {
                self.on = false;
            }
        }
    }
}

fn level_db(rms: f32) -> f32 {
    if rms > 0.0 {
        (20.0 * rms.log10()).max(SILENCE_DB)
    } else {
        SILENCE_DB
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NO_CHANGE: [bool; 0] = [];

    /// `frames` frames of a constant signal at `db` RMS relative to full scale.
    fn at(db: f32, frames: usize) -> Vec<f32> {
        vec![10f32.powf(db / 20.0); frames * FRAME]
    }

    /// A detector that heard `frames` frames at `db` first.
    fn after(db: f32, frames: usize) -> Heard {
        let mut heard = Heard::default();
        assert_eq!(heard.push(&at(db, frames)), NO_CHANGE);
        heard
    }

    #[test]
    fn turns_on_after_150_ms_of_loud_frames_and_not_before() {
        let mut heard = after(-70.0, 50);
        assert_eq!(heard.push(&at(-30.0, ON_FRAMES as usize - 1)), NO_CHANGE);
        assert!(!heard.on());
        assert_eq!(heard.push(&at(-30.0, 1)), [true], "the 15th frame");
        assert_eq!(heard.push(&at(-30.0, 20)), NO_CHANGE, "only on change");
    }

    #[test]
    fn one_quiet_frame_restarts_the_count_to_on() {
        let mut heard = after(-70.0, 50);
        let mut audio = at(-30.0, ON_FRAMES as usize - 1);
        audio.extend(at(-70.0, 1));
        audio.extend(at(-30.0, ON_FRAMES as usize - 1));
        assert_eq!(heard.push(&audio), NO_CHANGE);
        assert_eq!(heard.push(&at(-30.0, 1)), [true]);
    }

    #[test]
    fn turns_off_after_600_ms_of_quiet_frames_and_not_before() {
        let mut heard = after(-70.0, 50);
        assert_eq!(heard.push(&at(-30.0, 20)), [true]);
        assert_eq!(heard.push(&at(-70.0, OFF_FRAMES as usize - 1)), NO_CHANGE);
        assert!(heard.on(), "590 ms of pause between words keeps it on");
        assert_eq!(heard.push(&at(-70.0, 1)), [false], "the 60th frame");
        assert_eq!(heard.push(&at(-70.0, 100)), NO_CHANGE);
    }

    #[test]
    fn one_loud_frame_restarts_the_count_to_off() {
        let mut heard = after(-70.0, 50);
        assert_eq!(heard.push(&at(-30.0, 20)), [true]);
        let mut audio = at(-70.0, OFF_FRAMES as usize - 1);
        audio.extend(at(-30.0, 1));
        audio.extend(at(-70.0, OFF_FRAMES as usize - 1));
        assert_eq!(heard.push(&audio), NO_CHANGE);
        assert_eq!(heard.push(&at(-70.0, 1)), [false]);
    }

    #[test]
    fn loud_starts_at_the_margin_over_the_floor() {
        let floor = MIN_LOUD_DB + 10.0;
        let mut heard = after(floor, 50);
        assert_eq!(
            heard.push(&at(floor + MARGIN_DB - 0.5, 100)),
            NO_CHANGE,
            "just under the margin"
        );
        let mut heard = after(floor, 50);
        assert_eq!(
            heard.push(&at(floor + MARGIN_DB + 0.5, ON_FRAMES as usize)),
            [true],
            "just over the margin"
        );
    }

    #[test]
    fn nothing_under_the_absolute_minimum_is_loud() {
        let mut heard = after(f32::NEG_INFINITY, 50);
        assert_eq!(
            heard.push(&at(MIN_LOUD_DB - 0.5, 100)),
            NO_CHANGE,
            "far over silence"
        );
        let mut heard = after(f32::NEG_INFINITY, 50);
        assert_eq!(
            heard.push(&at(MIN_LOUD_DB + 0.5, ON_FRAMES as usize)),
            [true]
        );
    }

    #[test]
    fn the_floor_follows_a_quieter_room_at_once() {
        let mut heard = after(-30.0, 50);
        assert_eq!(
            heard.push(&at(-30.0, 20)),
            NO_CHANGE,
            "a steady sound is the floor"
        );
        heard.push(&at(-70.0, 1));
        assert_eq!(
            heard.push(&at(-45.0, ON_FRAMES as usize)),
            [true],
            "one quiet frame set the floor to -70"
        );
    }

    #[test]
    fn a_steady_new_noise_stops_counting_as_speech() {
        let mut heard = after(-70.0, 50);
        assert_eq!(heard.push(&at(-50.0, 20)), [true]);
        let rise_frames = ((20.0 - MARGIN_DB) / FLOOR_RISE_DB_PER_S * 100.0) as usize;
        assert_eq!(
            heard.push(&at(-50.0, rise_frames - 30)),
            NO_CHANGE,
            "still on"
        );
        assert_eq!(
            heard.push(&at(-50.0, 30 + OFF_FRAMES as usize + 5)),
            [false],
            "the floor rose to within the margin"
        );
    }

    #[test]
    fn on_then_off_in_one_push_gives_both_changes() {
        let mut heard = after(-70.0, 50);
        let mut audio = at(-30.0, ON_FRAMES as usize);
        audio.extend(at(-70.0, OFF_FRAMES as usize));
        assert_eq!(heard.push(&audio), [true, false]);
        assert!(!heard.on());
        assert_eq!(
            heard.push(&at(-70.0, 100)),
            NO_CHANGE,
            "both were given once"
        );
    }

    #[test]
    fn off_then_on_in_one_push_gives_both_changes() {
        let mut heard = after(-70.0, 50);
        assert_eq!(heard.push(&at(-30.0, 20)), [true]);
        let mut audio = at(-70.0, OFF_FRAMES as usize);
        audio.extend(at(-30.0, ON_FRAMES as usize));
        assert_eq!(heard.push(&audio), [false, true]);
        assert!(heard.on());
    }

    #[test]
    fn one_push_gives_the_changes_that_single_frames_give() {
        let mut audio = Vec::new();
        for _ in 0..3 {
            audio.extend(at(-30.0, ON_FRAMES as usize));
            audio.extend(at(-70.0, OFF_FRAMES as usize));
        }
        let mut whole = after(-70.0, 50);
        let mut split = after(-70.0, 50);
        let single: Vec<bool> = audio
            .chunks(FRAME)
            .flat_map(|frame| split.push(frame))
            .collect();
        assert_eq!(single, [true, false, true, false, true, false]);
        assert_eq!(whole.push(&audio), single);
        assert_eq!(whole.push(&[]), NO_CHANGE, "no samples");
    }

    #[test]
    fn frames_split_across_pushes_count_the_same() {
        let mut whole = after(-70.0, 50);
        let mut split = after(-70.0, 50);
        let audio = at(-30.0, ON_FRAMES as usize);
        assert_eq!(whole.push(&audio), [true]);
        let (a, b) = audio.split_at(FRAME * ON_FRAMES as usize - 7);
        assert_eq!(split.push(a), NO_CHANGE, "the last frame is not complete");
        assert_eq!(split.push(b), [true]);
    }

    #[test]
    fn the_first_frame_sets_the_floor() {
        let mut heard = Heard::default();
        assert_eq!(
            heard.push(&at(-30.0, 100)),
            NO_CHANGE,
            "speech already going on at the start is the floor until a quieter frame"
        );
    }
}
