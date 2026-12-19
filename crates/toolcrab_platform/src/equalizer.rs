//! A 10-band graphic equalizer for an app's sound: the band gains, named presets and the
//! processor (one peaking biquad per band and channel). Pure sample math, no OS calls; a tap's
//! realtime audio thread owns the `Equalizer` and reads the wanted gains from `TapMeter`.

use biquad::{Biquad, Coefficients, DirectForm2Transposed, Hertz, Type};

use crate::audio::fade_frames;

pub const BANDS: usize = 10;
/// The bands' centre frequencies in Hz, one octave apart.
pub const BAND_HZ: [f32; BANDS] = [
    31.25, 62.5, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0,
];
/// The largest boost or cut of one band, in dB.
pub const MAX_BAND_DB: f32 = 12.0;

/// One octave wide, so neighbouring bands meet without a dip.
const Q: f32 = std::f32::consts::SQRT_2;
/// A band at or above this share of the sample rate is left out: the filter would bend
/// towards Nyquist.
const MAX_CENTRE_SHARE: f32 = 0.45;
/// The filtered channels (left and right); further ones only get the preamp.
const FILTERED: usize = 2;
/// The band of frequencies the preamp keeps within full scale, in Hz (the top also at most
/// `MAX_CENTRE_SHARE` of the sample rate).
const AUDIBLE_HZ: (f64, f64) = (20.0, 20_000.0);
/// Points per octave of the grid the curve's peak is searched on.
const GRID_PER_OCTAVE: f64 = 12.0;

/// The gain of each band in dB (`BAND_HZ` order); the default is flat.
#[derive(Copy, Clone, PartialEq, Debug, Default)]
pub struct EqGains(pub [f32; BANDS]);

impl EqGains {
    pub fn flat() -> Self {
        Self::default()
    }

    pub fn is_flat(&self) -> bool {
        self.0.iter().all(|&db| db == 0.0)
    }

    /// Each band within ±`MAX_BAND_DB`; NaN is 0.
    pub fn clamped(self) -> Self {
        Self(self.0.map(|db| {
            if db.is_nan() {
                0.0
            } else {
                db.clamp(-MAX_BAND_DB, MAX_BAND_DB)
            }
        }))
    }
}

/// A named curve.
#[derive(Copy, Clone, PartialEq, Eq, Debug, Hash, Default)]
pub enum EqPreset {
    #[default]
    Flat,
    Rock,
    Pop,
    Jazz,
    Classical,
    BassBoost,
    TrebleBoost,
    Vocal,
}

impl EqPreset {
    pub const ALL: [EqPreset; 8] = [
        Self::Flat,
        Self::Rock,
        Self::Pop,
        Self::Jazz,
        Self::Classical,
        Self::BassBoost,
        Self::TrebleBoost,
        Self::Vocal,
    ];

    pub fn gains(self) -> EqGains {
        EqGains(match self {
            Self::Flat => [0.0; BANDS],
            Self::Rock => [5.0, 4.0, 3.0, 1.0, -1.0, -1.0, 1.0, 3.0, 4.0, 5.0],
            Self::Pop => [-1.0, 1.0, 3.0, 4.0, 3.0, 0.0, -1.0, -1.0, 1.0, 2.0],
            Self::Jazz => [3.0, 2.0, 1.0, 2.0, -1.0, -1.0, 0.0, 1.0, 2.0, 3.0],
            Self::Classical => [4.0, 3.0, 2.0, 1.0, -1.0, -1.0, 0.0, 2.0, 3.0, 4.0],
            Self::BassBoost => [6.0, 5.0, 4.0, 2.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            Self::TrebleBoost => [0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 2.0, 4.0, 5.0, 6.0],
            Self::Vocal => [-2.0, -2.0, -1.0, 1.0, 3.0, 4.0, 4.0, 2.0, 0.0, -1.0],
        })
    }

    /// The stable snake_case name, for settings and commands.
    pub fn id(self) -> &'static str {
        match self {
            Self::Flat => "flat",
            Self::Rock => "rock",
            Self::Pop => "pop",
            Self::Jazz => "jazz",
            Self::Classical => "classical",
            Self::BassBoost => "bass_boost",
            Self::TrebleBoost => "treble_boost",
            Self::Vocal => "vocal",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|preset| preset.id() == id)
    }
}

/// The filters of one stream, owned by one thread (the audio thread). `set` and `process`
/// never allocate. A change glides over a `TAP_FADE` (`fade_frames`), across buffers: the
/// preamp and each band's coefficients move to their new values, and turning the equalizer on
/// or off crossfades between the input and the filtered sound.
pub struct Equalizer {
    filters: [[DirectForm2Transposed<f32>; BANDS]; FILTERED],
    /// The bands that run; none: bypassed, `process` copies.
    active: [bool; BANDS],
    /// What each band plays now (both channels), gliding to `coefficients_to`.
    coefficients: [Coefficients<f32>; BANDS],
    coefficients_to: [Coefficients<f32>; BANDS],
    /// Linear gain before the bands: the inverse of the bands' highest gain (see
    /// `cascade_peak`), 1 when no band boosts; gliding to `preamp_to`.
    preamp: f32,
    preamp_to: f32,
    /// The filtered sound's share of the output (0: the input as it is), gliding to `wet_to`.
    wet: f32,
    wet_to: f32,
    /// Frames until `preamp` and `wet` reach their targets.
    left: usize,
    gains: EqGains,
    sample_rate: f32,
}

impl Default for Equalizer {
    fn default() -> Self {
        Self::new()
    }
}

/// A band that passes its input as it is.
const UNITY: Coefficients<f32> = Coefficients {
    a1: 0.0,
    a2: 0.0,
    b0: 1.0,
    b1: 0.0,
    b2: 0.0,
};

impl Equalizer {
    /// Flat.
    pub fn new() -> Self {
        Self {
            filters: [[DirectForm2Transposed::<f32>::new(UNITY); BANDS]; FILTERED],
            active: [false; BANDS],
            coefficients: [UNITY; BANDS],
            coefficients_to: [UNITY; BANDS],
            preamp: 1.0,
            preamp_to: 1.0,
            wet: 0.0,
            wet_to: 0.0,
            left: 0,
            gains: EqGains::flat(),
            sample_rate: 0.0,
        }
    }

    /// Tuned to `gains` at `sample_rate` Hz (as `set`) from the first sample on, without a
    /// fade.
    pub fn tuned(gains: EqGains, sample_rate: f32) -> Self {
        let mut equalizer = Self::new();
        equalizer.set(gains, sample_rate);
        equalizer.left = equalizer.left.min(1);
        equalizer.step();
        equalizer
    }

    /// Tunes the bands to `gains` (clamped) at `sample_rate` Hz, gliding there. A band too
    /// close to Nyquist or without valid coefficients is left out; a band set to 0 dB while
    /// others play goes on at 0 dB; with no band left the equalizer fades out on the curve it
    /// played, then copies. An invalid rate leaves all out at once. A band that keeps playing
    /// keeps its state, so a new curve does not restart the sound.
    pub fn set(&mut self, gains: EqGains, sample_rate: f32) {
        let gains = gains.clamped();
        if gains == self.gains && sample_rate.to_bits() == self.sample_rate.to_bits() {
            return;
        }
        self.gains = gains;
        self.sample_rate = sample_rate;
        let rate = (sample_rate.is_finite() && sample_rate > 0.0)
            .then(|| Hertz::<f32>::from_hz(sample_rate).ok())
            .flatten();
        let Some(fs) = rate else {
            self.bypass();
            return;
        };
        let heard = |band: usize| BAND_HZ[band] < MAX_CENTRE_SHARE * sample_rate;
        let bypassed = self.is_flat();
        if !(0..BANDS).any(|band| gains.0[band] != 0.0 && heard(band)) {
            if !bypassed {
                self.glide(self.preamp_to, 0.0);
            }
            return;
        }
        let mut tuned = [None; BANDS];
        let mut boosted = false;
        for (band, &db) in gains.0.iter().enumerate() {
            let was_active = self.active[band];
            let coefficients = (heard(band) && (db != 0.0 || was_active))
                .then(|| {
                    let f0 = Hertz::<f32>::from_hz(BAND_HZ[band]).ok()?;
                    Coefficients::<f32>::from_params(Type::PeakingEQ(db), fs, f0, Q).ok()
                })
                .flatten();
            self.active[band] = coefficients.is_some();
            let Some(coefficients) = coefficients else {
                continue;
            };
            tuned[band] = Some(coefficients);
            boosted |= db > 0.0;
            self.coefficients_to[band] = coefficients;
            if !was_active {
                // A band coming in while others play glides from passing its input as it is.
                self.coefficients[band] = if bypassed { coefficients } else { UNITY };
                for channel in &mut self.filters {
                    channel[band].reset_state();
                    channel[band].update_coefficients(self.coefficients[band]);
                }
            }
        }
        // Cuts never raise the curve, so only a boost needs the search.
        let preamp = if boosted {
            (1.0 / cascade_peak(&tuned, sample_rate).max(1.0)) as f32
        } else {
            1.0
        };
        if bypassed {
            // Nothing filtered is heard yet: the crossfade alone brings the curve in.
            self.preamp = preamp;
        }
        self.glide(preamp, 1.0);
    }

    /// Glides from where the preamp and the mix are now to `preamp` and `wet`.
    fn glide(&mut self, preamp: f32, wet: f32) {
        self.preamp_to = preamp;
        self.wet_to = wet;
        self.left = fade_frames(self.sample_rate, usize::MAX);
    }

    /// Stops filtering at once: the filters forget their state.
    fn bypass(&mut self) {
        for filter in self.filters.iter_mut().flatten() {
            filter.reset_state();
        }
        self.active = [false; BANDS];
        (self.preamp, self.preamp_to) = (1.0, 1.0);
        (self.wet, self.wet_to, self.left) = (0.0, 0.0, 0);
    }

    /// Moves the preamp, the mix and the bands' coefficients one frame on, evenly over the
    /// frames left (exactly to their targets on the last).
    fn step(&mut self) {
        if self.left == 0 {
            return;
        }
        let last = self.left == 1;
        let share = 1.0 / self.left as f32;
        let toward = |now: f32, to: f32| if last { to } else { now + (to - now) * share };
        self.preamp = toward(self.preamp, self.preamp_to);
        self.wet = toward(self.wet, self.wet_to);
        for band in (0..BANDS).filter(|&band| self.active[band]) {
            let (now, to) = (self.coefficients[band], self.coefficients_to[band]);
            let next = Coefficients {
                a1: toward(now.a1, to.a1),
                a2: toward(now.a2, to.a2),
                b0: toward(now.b0, to.b0),
                b1: toward(now.b1, to.b1),
                b2: toward(now.b2, to.b2),
            };
            self.coefficients[band] = next;
            for channel in &mut self.filters {
                channel[band].update_coefficients(next);
            }
        }
        self.left -= 1;
    }

    /// True when bypassed: `process` copies.
    pub fn is_flat(&self) -> bool {
        !self.active.contains(&true)
    }

    /// Filters `input` (`channels` interleaved, 0 counts as 1) into `output`, the same
    /// layout, `min(input.len(), output.len())` samples. Channels 0 and 1 go through the
    /// bands, the others only through the preamp. A non-finite filter output resets that
    /// filter and counts as 0, so one bad sample does not silence the stream.
    pub fn process(&mut self, input: &[f32], channels: usize, output: &mut [f32]) {
        let count = input.len().min(output.len());
        if self.is_flat() {
            output[..count].copy_from_slice(&input[..count]);
            return;
        }
        let channels = channels.max(1);
        let frames = input[..count]
            .chunks(channels)
            .zip(output[..count].chunks_mut(channels));
        for (frame, out) in frames {
            self.step();
            for (channel, (&sample, out)) in frame.iter().zip(out).enumerate() {
                let mut value = sample * self.preamp;
                if let Some(filters) = self.filters.get_mut(channel) {
                    for (filter, _) in filters.iter_mut().zip(self.active).filter(|(_, on)| *on) {
                        value = filter.run(value);
                        if !value.is_finite() {
                            filter.reset_state();
                            value = 0.0;
                        }
                    }
                }
                *out = match self.wet {
                    1.0 => value,
                    0.0 => sample,
                    wet => sample * (1.0 - wet) + value * wet,
                };
            }
        }
        if self.left == 0 && self.wet_to == 0.0 {
            self.bypass();
        }
    }
}

/// The highest amplitude gain of the `bands` in cascade (`None`: left out) at `sample_rate` Hz,
/// on a log grid of `GRID_PER_OCTAVE` points per octave over `AUDIBLE_HZ` plus the band
/// centres. Fixed-size arithmetic only, so the audio thread can call it.
fn cascade_peak(bands: &[Option<Coefficients<f32>>; BANDS], sample_rate: f32) -> f64 {
    let rate = f64::from(sample_rate);
    let (low, high) = (
        AUDIBLE_HZ.0,
        AUDIBLE_HZ.1.min(f64::from(MAX_CENTRE_SHARE) * rate),
    );
    let gain_at = |hz: f64| -> f64 {
        let w = std::f64::consts::TAU * hz / rate;
        let (cos1, sin1, cos2, sin2) = (w.cos(), w.sin(), (2.0 * w).cos(), (2.0 * w).sin());
        let power = |c0: f64, c1: f64, c2: f64| {
            let re = c0 + c1 * cos1 + c2 * cos2;
            let im = c1 * sin1 + c2 * sin2;
            re * re + im * im
        };
        bands.iter().flatten().fold(1.0, |gain, c| {
            let num = power(c.b0.into(), c.b1.into(), c.b2.into());
            let den = power(1.0, c.a1.into(), c.a2.into());
            gain * (num / den).sqrt()
        })
    };
    let steps = (GRID_PER_OCTAVE * (high / low).log2()).ceil().max(1.0) as u32;
    let grid = (0..=steps)
        .filter(|_| high > low)
        .map(|step| low * (high / low).powf(f64::from(step) / f64::from(steps)));
    let centres = BAND_HZ
        .iter()
        .map(|&hz| f64::from(hz))
        .filter(|&hz| hz < f64::from(MAX_CENTRE_SHARE) * rate);
    grid.chain(centres).map(gain_at).fold(0.0, f64::max)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f32 = 48_000.0;

    fn one_band(band: usize, db: f32) -> EqGains {
        let mut gains = EqGains::flat();
        gains.0[band] = db;
        gains
    }

    fn sine(freq: f32, rate: f32, amplitude: f32, frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|n| amplitude * (std::f32::consts::TAU * freq * n as f32 / rate).sin())
            .collect()
    }

    /// Runs a mono sine through `eq` in 512-sample buffers; the output.
    fn run_mono(eq: &mut Equalizer, input: &[f32]) -> Vec<f32> {
        let mut output = vec![0.0; input.len()];
        for (chunk, out) in input.chunks(512).zip(output.chunks_mut(512)) {
            eq.process(chunk, 1, out);
        }
        output
    }

    fn rms(samples: &[f32]) -> f32 {
        (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
    }

    /// The gain in dB of a settled sine at `freq` through `eq`, measured over the last half
    /// of one second.
    fn level_db(eq: &mut Equalizer, freq: f32, rate: f32) -> f32 {
        let frames = rate as usize;
        let input = sine(freq, rate, 0.5, frames);
        let output = run_mono(eq, &input);
        20.0 * (rms(&output[frames / 2..]) / rms(&input[frames / 2..])).log10()
    }

    fn equalizer(gains: EqGains, rate: f32) -> Equalizer {
        Equalizer::tuned(gains, rate)
    }

    #[test]
    fn flat_is_a_bit_exact_copy() {
        let input = [
            0.5,
            -0.0,
            f32::MIN_POSITIVE / 2.0,
            1.5,
            -1.0,
            f32::NAN,
            f32::INFINITY,
        ];
        for eq in [&mut Equalizer::new(), &mut equalizer(EqGains::flat(), RATE)] {
            assert!(eq.is_flat());
            assert_eq!(eq.preamp, 1.0);
            let mut output = [9.0f32; 7];
            eq.process(&input, 2, &mut output);
            let bits = |s: &[f32]| s.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
            assert_eq!(bits(&output), bits(&input));
        }
    }

    #[test]
    fn gains_are_clamped_and_nan_is_zero() {
        let gains = EqGains([
            -12.0,
            12.0,
            -12.5,
            12.5,
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            3.0,
            -0.0,
            0.0,
        ])
        .clamped();
        assert_eq!(
            gains.0,
            [-12.0, 12.0, -12.0, 12.0, 0.0, 12.0, -12.0, 3.0, 0.0, 0.0]
        );
        assert!(EqGains::flat().is_flat());
        assert!(!gains.is_flat());
    }

    #[test]
    fn a_single_band_changes_its_centre_and_little_two_octaves_away() {
        // (band, a frequency two octaves away)
        for (band, far) in [(1, 250.0), (5, 4000.0), (5, 250.0), (9, 4000.0)] {
            for db in [6.0, -6.0] {
                let gains = one_band(band, db);
                let preamp = 20.0 * equalizer(gains, RATE).preamp.log10();
                let centre = level_db(&mut equalizer(gains, RATE), BAND_HZ[band], RATE);
                assert!(
                    (centre - (preamp + db)).abs() <= 0.5,
                    "band {band} at {db} dB: the centre at {centre} dB"
                );
                let away = level_db(&mut equalizer(gains, RATE), far, RATE);
                assert!(
                    (away - preamp).abs() < 1.5,
                    "band {band} at {db} dB: {far} Hz at {away} dB"
                );
            }
        }
    }

    fn preamp_db(gains: EqGains, rate: f32) -> f32 {
        20.0 * equalizer(gains, rate).preamp.log10()
    }

    #[test]
    fn the_preamp_is_unity_without_a_boost_and_covers_neighbouring_boosts() {
        assert_eq!(equalizer(EqGains::flat(), RATE).preamp, 1.0);
        assert_eq!(equalizer(EqGains([-3.0; BANDS]), RATE).preamp, 1.0);
        assert_eq!(
            equalizer(
                EqGains([-12.0, 0.0, -6.0, 0.0, 0.0, -1.0, 0.0, 0.0, -12.0, -0.5]),
                RATE
            )
            .preamp,
            1.0,
            "cuts only"
        );
        let single = preamp_db(one_band(5, 6.0), RATE);
        assert!(
            (single + 6.0).abs() < 0.05,
            "one band: its own boost, {single}"
        );
        let pair = {
            let mut gains = one_band(4, 6.0);
            gains.0[5] = 6.0;
            preamp_db(gains, RATE)
        };
        assert!(pair < -6.5, "two neighbours add up: {pair}");
        let all = preamp_db(EqGains([MAX_BAND_DB; BANDS]), RATE);
        assert!(all < -MAX_BAND_DB, "{all}");
    }

    /// The highest settled sample of a full-scale sine at `freq` through `eq`.
    fn settled_peak(eq: &mut Equalizer, freq: f32, rate: f32) -> f32 {
        let settle = (rate * 0.2) as usize;
        let measure = ((rate * 4.0 / freq) as usize).max((rate * 0.01) as usize);
        let output = run_mono(eq, &sine(freq, rate, 1.0, settle + measure));
        output[settle..]
            .iter()
            .fold(0.0f32, |peak, s| peak.max(s.abs()))
    }

    #[test]
    fn a_full_scale_sine_at_any_frequency_stays_within_full_scale_and_near_it() {
        let mut curves: Vec<(String, EqGains)> = EqPreset::ALL
            .into_iter()
            .filter(|preset| *preset != EqPreset::Flat)
            .map(|preset| (format!("{preset:?}"), preset.gains()))
            .collect();
        curves.push(("all +12".into(), EqGains([MAX_BAND_DB; BANDS])));
        for band in [0, 5, 9] {
            curves.push((format!("band {band} +12"), one_band(band, MAX_BAND_DB)));
        }
        let limit = 10f32.powf(0.05 / 20.0);
        for rate in [44_100.0, 48_000.0, 96_000.0] {
            let (low, high) = (20.0f32, 20_000.0f32.min(MAX_CENTRE_SHARE * rate));
            for (name, gains) in &curves {
                let mut loudest = 0.0f32;
                for step in 0..60 {
                    let freq = low * (high / low).powf(step as f32 / 59.0);
                    let peak = settled_peak(&mut equalizer(*gains, rate), freq, rate);
                    assert!(
                        peak <= limit,
                        "{name} at {rate} Hz: {freq} Hz peaks at {peak}"
                    );
                    loudest = loudest.max(peak);
                }
                assert!(loudest > 0.89, "{name} at {rate} Hz: at most {loudest}");
            }
        }
    }

    #[test]
    fn a_full_scale_sine_at_a_boosted_centre_stays_within_full_scale() {
        for band in [1, 5, 9] {
            let mut eq = equalizer(one_band(band, MAX_BAND_DB), RATE);
            let output = run_mono(&mut eq, &sine(BAND_HZ[band], RATE, 1.0, RATE as usize));
            let settled = &output[output.len() / 2..];
            let peak = settled.iter().fold(0.0f32, |peak, s| peak.max(s.abs()));
            assert!(peak <= 1.01, "band {band}: {peak}");
            let amplitude = rms(settled) * std::f32::consts::SQRT_2;
            assert!(
                (0.95..=1.01).contains(&amplitude),
                "band {band}: {amplitude}"
            );
        }
    }

    #[test]
    fn common_rates_keep_every_band() {
        for rate in [44_100.0, 48_000.0, 96_000.0] {
            let eq = equalizer(EqGains([1.0; BANDS]), rate);
            assert_eq!(eq.active, [true; BANDS], "{rate}");
        }
    }

    #[test]
    fn a_call_rate_drops_the_bands_near_nyquist() {
        let rate = 16_000.0;
        let eq = equalizer(EqGains([1.0; BANDS]), rate);
        let mut expected = [true; BANDS];
        expected[8] = false;
        expected[9] = false;
        assert_eq!(eq.active, expected);
        let gains = one_band(5, 6.0);
        let centre = level_db(&mut equalizer(gains, rate), 1000.0, rate);
        assert!((centre - 0.0).abs() <= 0.5, "1 kHz at {centre} dB");
        let only_high = equalizer(one_band(9, 6.0), rate);
        assert!(only_high.is_flat(), "nothing left to filter");
        assert_eq!(only_high.preamp, 1.0, "and no preamp for a band not heard");
    }

    #[test]
    fn a_new_rate_retunes_the_bands_and_drops_those_past_nyquist() {
        let gains = one_band(5, 6.0);
        let mut eq = equalizer(gains, 48_000.0);
        eq.set(gains, 96_000.0);
        let preamp = 20.0 * eq.preamp_to.log10();
        let centre = level_db(&mut eq, BAND_HZ[5], 96_000.0);
        assert!(
            (centre - (preamp + 6.0)).abs() <= 0.5,
            "the centre stays at 1 kHz: {centre} dB"
        );
        let octave_up = level_db(&mut eq, 2.0 * BAND_HZ[5], 96_000.0);
        assert!(octave_up - preamp < 3.0, "not at 2 kHz: {octave_up} dB");

        let mut eq = equalizer(EqGains([1.0; BANDS]), 48_000.0);
        eq.set(EqGains([1.0; BANDS]), 16_000.0);
        let mut expected = [true; BANDS];
        expected[8] = false;
        expected[9] = false;
        assert_eq!(eq.active, expected, "16 kHz drops the top bands");
        eq.set(EqGains([1.0; BANDS]), 44_100.0);
        assert_eq!(eq.active, [true; BANDS], "and 44.1 kHz brings them back");

        let mut only_high = equalizer(one_band(9, 6.0), 48_000.0);
        only_high.set(one_band(9, 6.0), 16_000.0);
        level_db(&mut only_high, 1000.0, 16_000.0);
        assert!(only_high.is_flat(), "nothing left to filter: it fades out");
    }

    #[test]
    fn an_invalid_rate_is_flat() {
        for rate in [
            0.0,
            -0.0,
            -48_000.0,
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
        ] {
            let eq = equalizer(EqGains([6.0; BANDS]), rate);
            assert!(eq.is_flat(), "{rate}");
        }
        let mut eq = equalizer(EqGains([6.0; BANDS]), RATE);
        eq.set(EqGains([6.0; BANDS]), f32::NAN);
        assert!(eq.is_flat(), "a valid rate that goes invalid");
    }

    #[test]
    fn left_and_right_are_filtered_apart() {
        let mut eq = equalizer(one_band(5, 6.0), RATE);
        let left = sine(1000.0, RATE, 0.5, 4800);
        let input: Vec<f32> = left.iter().flat_map(|&s| [s, 0.0]).collect();
        let mut output = vec![9.0; input.len()];
        eq.process(&input, 2, &mut output);
        assert!(output.iter().skip(1).step_by(2).all(|&s| s == 0.0));
        assert!(output.iter().step_by(2).any(|&s| s.abs() > 0.1));

        let mut mono = equalizer(one_band(5, 6.0), RATE);
        let alone = run_mono(&mut mono, &left);
        let paired: Vec<f32> = output.iter().step_by(2).copied().collect();
        assert_eq!(paired, alone, "the silent side does not leak into the left");
    }

    #[test]
    fn channels_past_the_second_get_only_the_preamp() {
        let mut eq = equalizer(one_band(5, 6.0), RATE);
        let preamp = eq.preamp;
        let input: Vec<f32> = (0..6 * 100)
            .map(|n| ((n % 13) as f32 - 6.0) / 8.0)
            .collect();
        let mut output = vec![9.0; input.len()];
        eq.process(&input, 6, &mut output);
        for (index, (&x, &y)) in input.iter().zip(&output).enumerate() {
            if index % 6 >= 2 {
                assert_eq!(y, x * preamp, "sample {index}");
            }
        }
        assert_ne!(
            output[0..2],
            input[0..2].iter().map(|x| x * preamp).collect::<Vec<_>>()[..]
        );
    }

    #[test]
    fn zero_channels_count_as_one() {
        let input = sine(1000.0, RATE, 0.5, 1000);
        let (mut zero, mut one) = (vec![0.0; 1000], vec![0.0; 1000]);
        equalizer(one_band(5, 6.0), RATE).process(&input, 0, &mut zero);
        equalizer(one_band(5, 6.0), RATE).process(&input, 1, &mut one);
        assert_eq!(zero, one);
    }

    #[test]
    fn the_shorter_side_bounds_the_samples_written() {
        let input = [0.5f32; 10];
        for mut eq in [Equalizer::new(), equalizer(one_band(5, 6.0), RATE)] {
            let mut short = [9.0f32; 4];
            eq.process(&input, 2, &mut short);
            assert!(short.iter().all(|&s| s != 9.0));
            let mut long = [9.0f32; 14];
            eq.process(&input, 2, &mut long);
            assert!(long[..10].iter().all(|&s| s != 9.0));
            assert_eq!(long[10..], [9.0; 4], "past the input: untouched");
            let mut untouched = [9.0f32; 3];
            eq.process(&[], 2, &mut untouched);
            assert_eq!(untouched, [9.0; 3], "an empty input");
            eq.process(&input, 2, &mut []);
        }
    }

    #[test]
    fn a_bad_sample_does_not_poison_the_stream() {
        let mut eq = equalizer(
            EqGains([3.0, 0.0, -4.0, 0.0, 6.0, 0.0, 2.0, 0.0, 0.0, 5.0]),
            RATE,
        );
        let mut input = sine(1000.0, RATE, 0.5, 9600);
        input[1000] = f32::NAN;
        input[2000] = f32::INFINITY;
        input[3000] = f32::NEG_INFINITY;
        let output = run_mono(&mut eq, &input);
        assert!(output.iter().all(|s| s.is_finite()));
        assert!(rms(&output[4800..]) > 0.1, "sound after the bad samples");
    }

    #[test]
    fn a_new_curve_keeps_the_filters_running_and_reaches_its_gain() {
        let mut eq = equalizer(one_band(5, 6.0), RATE);
        run_mono(&mut eq, &sine(1000.0, RATE, 0.5, 4800));
        let state = (eq.filters[0][5].s1, eq.filters[0][5].s2);
        assert_ne!(state, (0.0, 0.0));
        eq.set(one_band(5, -6.0), RATE);
        assert_eq!(
            (eq.filters[0][5].s1, eq.filters[0][5].s2),
            state,
            "not reset"
        );
        let level = level_db(&mut eq, 1000.0, RATE);
        assert!((level + 6.0).abs() <= 0.5, "{level}");
    }

    #[test]
    fn a_band_that_comes_back_starts_from_silence() {
        let mut eq = equalizer(one_band(5, 6.0), RATE);
        run_mono(&mut eq, &sine(1000.0, RATE, 0.5, 4800));
        eq.set(EqGains::flat(), RATE);
        assert!(!eq.is_flat(), "it fades out first");
        run_mono(&mut eq, &sine(1000.0, RATE, 0.5, FADE));
        assert!(eq.is_flat());
        eq.set(one_band(5, 6.0), RATE);
        assert_eq!((eq.filters[0][5].s1, eq.filters[0][5].s2), (0.0, 0.0));
    }

    /// A `TAP_FADE` at `RATE`, in frames.
    const FADE: usize = 144;

    /// The largest step between neighbouring samples.
    fn largest_step(samples: &[f32]) -> f32 {
        samples
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .fold(0.0, f32::max)
    }

    #[test]
    fn a_change_of_curve_never_steps_the_sound() {
        const PART: usize = 16 * 512;
        // Near a peak of the sine at each change, where a step would be largest.
        let freq = 119.375 * RATE / PART as f32;
        let rock = EqPreset::Rock.gains();
        let loud = one_band(5, MAX_BAND_DB);
        for curves in [
            vec![EqGains::flat(), rock, EqGains::flat()],
            vec![loud, EqGains::flat()],
            vec![rock, EqPreset::Vocal.gains(), loud, rock],
        ] {
            let input = sine(freq, RATE, 0.5, PART * curves.len());
            let steady = curves
                .iter()
                .map(|curve| {
                    let output = run_mono(&mut equalizer(*curve, RATE), &input);
                    largest_step(&output[input.len() / 2..])
                })
                .fold(0.0, f32::max);
            let mut eq = Equalizer::new();
            let mut output = vec![0.0; input.len()];
            for (index, (chunk, out)) in input.chunks(512).zip(output.chunks_mut(512)).enumerate() {
                if (index * 512).is_multiple_of(PART) {
                    eq.set(curves[index * 512 / PART], RATE);
                }
                eq.process(chunk, 1, out);
            }
            let step = largest_step(&output);
            assert!(
                step <= steady + 0.01,
                "{curves:?}: a step of {step}, {steady} when steady"
            );
        }
    }

    #[test]
    fn turning_off_crossfades_a_constant_over_exactly_the_fade() {
        assert_eq!(fade_frames(RATE, usize::MAX), FADE);
        let mut eq = equalizer(one_band(5, 6.0), RATE);
        let filtered = *run_mono(&mut eq, &[1.0; 48_000]).last().unwrap();
        assert!(filtered < 0.6, "the preamp lowers it: {filtered}");
        eq.set(EqGains::flat(), RATE);
        let ramp = run_mono(&mut eq, &[1.0; 2 * FADE]);
        assert!(ramp[0] > filtered, "{} after {filtered}", ramp[0]);
        let even = (1.0 - filtered) / FADE as f32;
        for pair in ramp[..FADE].windows(2) {
            assert!(pair[1] > pair[0], "{pair:?}");
            assert!((pair[1] - pair[0] - even).abs() < 1e-4, "{pair:?}");
        }
        assert!(ramp[FADE - 2] < 1.0);
        assert!(
            ramp[FADE - 1..].iter().all(|&s| s == 1.0),
            "the input from the fade's end"
        );
        assert!(eq.is_flat());
    }

    #[test]
    fn the_preamp_glides_and_a_change_midway_goes_on_from_where_it_is() {
        let quiet = equalizer(one_band(5, MAX_BAND_DB), RATE).preamp;
        let mut eq = equalizer(one_band(5, 6.0), RATE);
        let from = eq.preamp;
        assert!(quiet < from);
        eq.set(one_band(5, MAX_BAND_DB), RATE);
        eq.process(&[0.0; 48], 1, &mut [0.0; 48]);
        let expected = from + (quiet - from) * 48.0 / FADE as f32;
        assert!(
            (eq.preamp - expected).abs() < 1e-6,
            "{} != {expected}",
            eq.preamp
        );

        let midway = eq.preamp;
        eq.set(one_band(5, 6.0), RATE);
        eq.process(&[0.0], 1, &mut [0.0]);
        let expected = midway + (from - midway) / FADE as f32;
        assert!(
            (eq.preamp - expected).abs() < 1e-6,
            "{} != {expected}",
            eq.preamp
        );
        eq.process(&[0.0; FADE - 2], 1, &mut [0.0; FADE - 2]);
        assert!(eq.preamp != from, "a whole fade from the change");
        eq.process(&[0.0], 1, &mut [0.0]);
        assert_eq!(eq.preamp, from);
        assert_eq!(eq.wet, 1.0);
    }

    #[test]
    fn a_buffer_shorter_than_the_fade_goes_on_in_the_next() {
        let input: Vec<f32> = sine(700.0, RATE, 0.5, 6 * FADE)
            .iter()
            .flat_map(|&s| [s, -s])
            .collect();
        let played = |size: usize| {
            let mut eq = equalizer(EqPreset::Pop.gains(), RATE);
            let mut output = vec![0.0; input.len()];
            for (step, curve) in [EqPreset::Rock.gains(), EqGains::flat()]
                .into_iter()
                .enumerate()
            {
                let half = input.len() / 2;
                eq.set(curve, RATE);
                let range = step * half..(step + 1) * half;
                for (chunk, out) in input[range.clone()]
                    .chunks(size)
                    .zip(output[range].chunks_mut(size))
                {
                    eq.process(chunk, 2, out);
                }
            }
            output
        };
        let whole = played(input.len());
        for size in [2, 14, 64, 2 * FADE - 2, 2 * FADE] {
            assert_eq!(played(size), whole, "buffers of {size} samples");
        }
    }

    #[test]
    fn flat_to_flat_stays_a_copy_and_a_bad_sample_in_a_fade_passes() {
        let mut eq = Equalizer::new();
        eq.set(EqGains::flat(), RATE);
        eq.set(EqGains::flat(), 44_100.0);
        assert!(eq.is_flat());
        let input = [0.25, -0.0, f32::NAN, 1.5];
        let mut output = [9.0f32; 4];
        eq.process(&input, 1, &mut output);
        let bits = |s: &[f32]| s.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
        assert_eq!(bits(&output), bits(&input));

        eq.set(EqPreset::Rock.gains(), RATE);
        let mut input = sine(1000.0, RATE, 0.5, 4800);
        input[10] = f32::NAN;
        input[FADE + 5] = f32::INFINITY;
        let output = run_mono(&mut eq, &input);
        assert!(output[11..FADE + 5].iter().all(|s| s.is_finite()));
        assert!(output[FADE + 6..].iter().all(|s| s.is_finite()));
        assert!(rms(&output[2400..]) > 0.1, "sound after the bad samples");
    }

    #[test]
    fn presets_round_trip_stay_in_range_and_differ() {
        let mut ids = std::collections::HashSet::new();
        for preset in EqPreset::ALL {
            assert_eq!(EqPreset::from_id(preset.id()), Some(preset));
            assert!(ids.insert(preset.id()), "{preset:?}: a unique id");
            let gains = preset.gains();
            assert_eq!(gains, gains.clamped(), "{preset:?}");
            assert!(gains.0.iter().all(|db| db.abs() <= 8.0), "{preset:?}");
            assert_eq!(gains.is_flat(), preset == EqPreset::Flat, "{preset:?}");
        }
        assert_eq!(EqPreset::default(), EqPreset::Flat);
        for unknown in ["", "Rock", "bass-boost", "loud", " flat"] {
            assert_eq!(EqPreset::from_id(unknown), None, "{unknown:?}");
        }
    }
}
