//! A 10-band equalizer for an app's sound: the curve it plays (`EqCurve`), the gains of the ten
//! fixed sliders and their named presets, and the processor (one biquad per band and channel).
//! Pure sample math, no OS calls; a tap's realtime audio thread owns the `Equalizer` and reads
//! the wanted curve from `TapMeter`.

use biquad::{Biquad, Coefficients, DirectForm2Transposed, Hertz, Type};

use crate::audio::fade_frames;

pub const BANDS: usize = 10;
/// The bands' centre frequencies in Hz, one octave apart.
pub const BAND_HZ: [f32; BANDS] = [
    31.25, 62.5, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0,
];
/// The largest boost or cut of one band, in dB.
pub const MAX_BAND_DB: f32 = 12.0;

/// The lowest and the highest centre or corner frequency of a band, in Hz.
pub const MIN_HZ: f32 = 20.0;
pub const MAX_HZ: f32 = 20_000.0;
/// The widest (about four octaves) and the narrowest (about a quarter of an octave) band.
/// Narrower ones ring, and near `MIN_HZ` single-precision coefficients no longer hold them.
pub const MIN_Q: f32 = 0.3;
pub const MAX_Q: f32 = 6.0;
/// The steepest shelf: above it the response passes the shelf's gain next to the corner.
pub const MAX_SHELF_Q: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// The width of a slider's band: one octave, so neighbouring bands meet without a dip.
const SLIDER_Q: f32 = std::f32::consts::SQRT_2;
/// A band at or above this share of the sample rate is left out: the filter would bend
/// towards Nyquist.
const MAX_CENTRE_SHARE: f32 = 0.45;
/// The filtered channels (left and right); further ones only get the preamp.
const FILTERED: usize = 2;
/// The band of frequencies the preamp keeps within full scale, in Hz (the top also at most
/// `MAX_CENTRE_SHARE` of the sample rate).
const AUDIBLE_HZ: (f64, f64) = (MIN_HZ as f64, MAX_HZ as f64);
/// Points per octave of the grid the curve's peak is searched on.
const GRID_PER_OCTAVE: f64 = 12.0;
/// Extra points on each side of a sharp band's resonance, within one step of the grid.
const SHARP_POINTS: i32 = 8;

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

/// The shape of one band.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum BandKind {
    /// Raises or cuts around `EqBand::hz`.
    Peak,
    /// Raises or cuts everything below `EqBand::hz`, where it reaches half its gain.
    LowShelf,
    /// Raises or cuts everything above `EqBand::hz`, where it reaches half its gain.
    HighShelf,
}

/// One band of an `EqCurve`.
#[derive(Copy, Clone, PartialEq, Debug)]
pub struct EqBand {
    pub kind: BandKind,
    /// The centre of a peak or the corner of a shelf, `MIN_HZ`..=`MAX_HZ`.
    pub hz: f32,
    /// The gain, within ±`MAX_BAND_DB`; at 0 the band changes nothing.
    pub db: f32,
    /// The quality factor: higher is narrower, for a shelf steeper. `MIN_Q`..=`MAX_Q` for a
    /// peak, `MIN_Q`..=`MAX_SHELF_Q` for a shelf.
    pub q: f32,
}

impl EqBand {
    /// Each value within its range; `None` when one is not finite.
    pub fn clamped(self) -> Option<Self> {
        let max_q = match self.kind {
            BandKind::Peak => MAX_Q,
            BandKind::LowShelf | BandKind::HighShelf => MAX_SHELF_Q,
        };
        [self.hz, self.db, self.q]
            .iter()
            .all(|value| value.is_finite())
            .then(|| Self {
                kind: self.kind,
                hz: self.hz.clamp(MIN_HZ, MAX_HZ),
                db: self.db.clamp(-MAX_BAND_DB, MAX_BAND_DB),
                q: self.q.clamp(MIN_Q, max_q),
            })
    }

    /// True when an `Equalizer` at `sample_rate` Hz has a filter for this band; it leaves out
    /// one too close to Nyquist, and every band at an invalid rate.
    pub fn plays_at(&self, sample_rate: f32) -> bool {
        is_valid_rate(sample_rate) && band_coefficients(self, sample_rate).is_some()
    }
}

/// What the audio thread plays: up to `BANDS` bands in any order, `None` for an unused slot.
/// The default is flat. A band that keeps its slot from one curve to the next glides to its
/// new values.
#[derive(Copy, Clone, PartialEq, Debug, Default)]
pub struct EqCurve {
    pub bands: [Option<EqBand>; BANDS],
}

impl EqCurve {
    pub fn flat() -> Self {
        Self::default()
    }

    /// True when no band changes the sound: every slot is unused or at 0 dB.
    pub fn is_flat(&self) -> bool {
        self.bands.iter().flatten().all(|band| band.db == 0.0)
    }

    /// Each band clamped (`EqBand::clamped`); one with a non-finite value is dropped.
    pub fn clamped(self) -> Self {
        Self {
            bands: self.bands.map(|band| band.and_then(EqBand::clamped)),
        }
    }

    /// True when both are the same bands or both are flat.
    pub(crate) fn sounds_like(&self, other: &Self) -> bool {
        self == other || (self.is_flat() && other.is_flat())
    }
}

/// The ten sliders (clamped) as ten peaks at `BAND_HZ`; one at 0 dB keeps its slot.
impl From<EqGains> for EqCurve {
    fn from(gains: EqGains) -> Self {
        let gains = gains.clamped();
        Self {
            bands: std::array::from_fn(|band| {
                Some(EqBand {
                    kind: BandKind::Peak,
                    hz: BAND_HZ[band],
                    db: gains.0[band],
                    q: SLIDER_Q,
                })
            }),
        }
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
    /// The active bands the curve no longer has: they glide to `UNITY`, then stop.
    leaving: [bool; BANDS],
    /// What each band plays now (both channels), gliding to `coefficients_to`.
    coefficients: [Coefficients<f32>; BANDS],
    coefficients_to: [Coefficients<f32>; BANDS],
    /// Linear gain before the bands: the inverse of the bands' highest gain (see
    /// `cascade_peak`), 1 when nothing raises the curve (a cutting shelf can, slightly, at a high
    /// rate); gliding to `preamp_to`.
    preamp: f32,
    preamp_to: f32,
    /// The filtered sound's share of the output (0: the input as it is), gliding to `wet_to`.
    wet: f32,
    wet_to: f32,
    /// Frames until `preamp` and `wet` reach their targets.
    left: usize,
    curve: EqCurve,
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
            leaving: [false; BANDS],
            coefficients: [UNITY; BANDS],
            coefficients_to: [UNITY; BANDS],
            preamp: 1.0,
            preamp_to: 1.0,
            wet: 0.0,
            wet_to: 0.0,
            left: 0,
            curve: EqCurve::flat(),
            sample_rate: 0.0,
        }
    }

    /// Tuned to `curve` at `sample_rate` Hz (as `set`) from the first sample on, without a
    /// fade.
    pub fn tuned(curve: EqCurve, sample_rate: f32) -> Self {
        let mut equalizer = Self::new();
        equalizer.set(curve, sample_rate);
        equalizer.left = equalizer.left.min(1);
        equalizer.step();
        equalizer
    }

    /// Tunes the bands to `curve` (clamped) at `sample_rate` Hz, gliding there. A band too
    /// close to Nyquist or without valid coefficients is left out; a band set to 0 dB while
    /// others play goes on at 0 dB, and one the curve no longer has glides out (at a new rate
    /// it stops at once); with no band left the equalizer fades out on the curve it played,
    /// then copies. An invalid rate leaves all out at once. A band that keeps playing keeps its
    /// state, so a new curve does not restart the sound.
    pub fn set(&mut self, curve: EqCurve, sample_rate: f32) {
        let curve = curve.clamped();
        let same_rate = sample_rate.to_bits() == self.sample_rate.to_bits();
        if same_rate && curve.sounds_like(&self.curve) {
            return;
        }
        self.curve = curve;
        self.sample_rate = sample_rate;
        if !is_valid_rate(sample_rate) {
            self.bypass();
            return;
        }
        let bypassed = self.is_flat();
        let mut tuned = [None; BANDS];
        let mut audible = false;
        // Only these bands can raise the curve: a boost, or a shelf, whose rounded coefficients
        // are slightly off at a high rate.
        let mut raises = false;
        for (index, slot) in curve.bands.iter().enumerate() {
            let Some(band) = slot.filter(|band| band.db != 0.0 || self.active[index]) else {
                continue;
            };
            tuned[index] = band_coefficients(&band, sample_rate);
            if tuned[index].is_some() && band.db != 0.0 {
                audible = true;
                raises |= band.db > 0.0 || band.kind != BandKind::Peak;
            }
        }
        if !audible {
            if !bypassed {
                self.glide(self.preamp_to, 0.0);
            }
            return;
        }
        for (band, &wanted) in tuned.iter().enumerate() {
            let was_active = self.active[band];
            self.leaving[band] = wanted.is_none() && was_active && same_rate;
            let coefficients = wanted.or(self.leaving[band].then_some(UNITY));
            self.active[band] = coefficients.is_some();
            let Some(coefficients) = coefficients else {
                continue;
            };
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
        let preamp = if raises {
            (1.0 / cascade_peak(&curve, &tuned, sample_rate).max(1.0)) as f32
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
        let settled = self.left == 0;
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
        } else if settled {
            // One buffer after the glide, so that the filter's state has run out.
            for (active, leaving) in self.active.iter_mut().zip(&mut self.leaving) {
                *active &= !std::mem::take(leaving);
            }
        }
    }
}

fn is_valid_rate(sample_rate: f32) -> bool {
    sample_rate.is_finite() && sample_rate > 0.0
}

/// The filter of `band` at `sample_rate` Hz (a valid one); `None` when the band is too close to
/// Nyquist (`MAX_CENTRE_SHARE`) or, at a very high rate, too low for a stable
/// single-precision filter.
fn band_coefficients(band: &EqBand, sample_rate: f32) -> Option<Coefficients<f32>> {
    if band.hz >= MAX_CENTRE_SHARE * sample_rate {
        return None;
    }
    let shape = match band.kind {
        BandKind::Peak => Type::PeakingEQ(band.db),
        BandKind::LowShelf => Type::LowShelf(band.db),
        BandKind::HighShelf => Type::HighShelf(band.db),
    };
    let fs = Hertz::<f32>::from_hz(sample_rate).ok()?;
    let f0 = Hertz::<f32>::from_hz(band.hz).ok()?;
    let c = Coefficients::<f32>::from_params(shape, fs, f0, band.q).ok()?;
    let (a1, a2) = (f64::from(c.a1), f64::from(c.a2));
    (a2 < 1.0 && a1.abs() < 1.0 + a2).then_some(c)
}

/// The amplitude gain of the `bands` in cascade (`None`: left out) at `hz`.
fn cascade_gain(bands: &[Option<Coefficients<f32>>; BANDS], hz: f64, sample_rate: f64) -> f64 {
    let w = std::f64::consts::TAU * hz / sample_rate;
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
}

/// Where `band` (clamped) resonates, in Hz: a peak at its centre. `None` for a shelf and for a
/// peak wide enough for the plain grid of `cascade_peak`.
fn resonance_hz(band: &EqBand) -> Option<f64> {
    (band.kind == BandKind::Peak && band.q > SLIDER_Q).then(|| f64::from(band.hz))
}

/// The highest amplitude gain of `curve`, whose filters are `bands` (`None`: left out), at
/// `sample_rate` Hz: on a log grid of `GRID_PER_OCTAVE` points per octave over `AUDIBLE_HZ`,
/// at the bands' frequencies and, closer together, around a sharp band's resonance.
/// Fixed-size arithmetic only, so the audio thread can call it.
fn cascade_peak(
    curve: &EqCurve,
    bands: &[Option<Coefficients<f32>>; BANDS],
    sample_rate: f32,
) -> f64 {
    let rate = f64::from(sample_rate);
    let top = f64::from(MAX_CENTRE_SHARE) * rate;
    let (low, high) = (AUDIBLE_HZ.0, AUDIBLE_HZ.1.min(top));
    let steps = (GRID_PER_OCTAVE * (high / low).log2()).ceil().max(1.0) as u32;
    let grid = (0..=steps)
        .filter(|_| high > low)
        .map(|step| low * (high / low).powf(f64::from(step) / f64::from(steps)));
    let centres = curve
        .bands
        .iter()
        .flatten()
        .map(|band| f64::from(band.hz))
        .filter(|&hz| hz < top);
    let around_sharp = curve
        .bands
        .iter()
        .zip(bands)
        .filter(|(_, played)| played.is_some())
        .filter_map(|(band, _)| resonance_hz(band.as_ref()?))
        .flat_map(|hz| {
            (-SHARP_POINTS..=SHARP_POINTS).map(move |point| {
                hz * 2f64.powf(f64::from(point) / f64::from(SHARP_POINTS) / GRID_PER_OCTAVE)
            })
        })
        .filter(|&hz| (low..=high).contains(&hz));
    grid.chain(centres)
        .chain(around_sharp)
        .map(|hz| cascade_gain(bands, hz, rate))
        .fold(0.0, f64::max)
}

/// The gain of `curve` (clamped) at `hz` in dB, as an `Equalizer` at `sample_rate` Hz plays it
/// without its preamp: the sum of the bands, without those it leaves out. A `hz` above Nyquist
/// counts as Nyquist; 0 when `hz` or `sample_rate` is not a positive finite number.
pub fn response_db(curve: &EqCurve, hz: f32, sample_rate: f32) -> f32 {
    if !(is_valid_rate(sample_rate) && hz.is_finite() && hz > 0.0) {
        return 0.0;
    }
    let bands = curve.clamped().bands.map(|band| {
        band.filter(|band| band.db != 0.0)
            .and_then(|band| band_coefficients(&band, sample_rate))
    });
    let hz = f64::from(hz.min(sample_rate / 2.0));
    (20.0 * cascade_gain(&bands, hz, sample_rate.into()).log10()) as f32
}

#[cfg(test)]
mod tests {
    use super::BandKind::{HighShelf, LowShelf, Peak};
    use super::*;

    const RATE: f32 = 48_000.0;
    /// Exact where the golden samples were made. Other math libraries may round a coefficient
    /// one step apart, which moves these samples by up to 0.002.
    const GOLDEN_TOLERANCE: f32 = if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        0.0
    } else {
        0.005
    };

    fn one_band(band: usize, db: f32) -> EqGains {
        let mut gains = EqGains::flat();
        gains.0[band] = db;
        gains
    }

    fn band(kind: BandKind, hz: f32, db: f32, q: f32) -> EqBand {
        EqBand { kind, hz, db, q }
    }

    fn curve(bands: &[EqBand]) -> EqCurve {
        let mut curve = EqCurve::flat();
        for (slot, band) in curve.bands.iter_mut().zip(bands) {
            *slot = Some(*band);
        }
        curve
    }

    fn lone(kind: BandKind, hz: f32, db: f32, q: f32) -> EqCurve {
        curve(&[band(kind, hz, db, q)])
    }

    const KINDS: [BandKind; 3] = [Peak, LowShelf, HighShelf];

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

    fn equalizer(curve: impl Into<EqCurve>, rate: f32) -> Equalizer {
        Equalizer::tuned(curve.into(), rate)
    }

    /// Every 67th sample of 1200 frames of a fixed noise through `curve`, then of 1200 more
    /// after a change to `EqPreset::Vocal`.
    fn golden_samples(curve: EqGains) -> Vec<f32> {
        let mut seed = 0x2545_f491_u32;
        let input: Vec<f32> = (0..2400)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 8) as f32 / (1 << 24) as f32 - 0.5
            })
            .collect();
        let mut eq = equalizer(curve, RATE);
        let mut output = run_mono(&mut eq, &input[..1200]);
        eq.set(EqPreset::Vocal.gains().into(), RATE);
        output.extend(run_mono(&mut eq, &input[1200..]));
        output.into_iter().step_by(67).collect()
    }

    /// What the sliders played before `EqCurve` existed, for three curves.
    #[test]
    fn the_sliders_play_the_same_samples_as_before_the_curve_type() {
        let extreme = EqGains(std::array::from_fn(|band| {
            if band % 2 == 0 {
                MAX_BAND_DB
            } else {
                -MAX_BAND_DB
            }
        }));
        let golden: [(EqGains, [f32; 36]); 3] = [
            (
                EqPreset::Rock.gains(),
                [
                    0.26508027,
                    -0.22474883,
                    0.13204272,
                    -0.3114195,
                    0.1984708,
                    -0.25693288,
                    0.27891165,
                    -0.17037569,
                    0.16109961,
                    -0.22831874,
                    0.1943288,
                    0.27901354,
                    -0.009094901,
                    -0.08811549,
                    0.3277913,
                    -0.11652513,
                    -0.09052058,
                    0.2955622,
                    -0.0997317,
                    0.31647357,
                    -0.13064928,
                    -0.1580993,
                    0.20467901,
                    -0.0657132,
                    0.2798673,
                    -0.03451891,
                    0.20809646,
                    -0.31085178,
                    0.34540117,
                    -0.17964016,
                    0.1792677,
                    0.17229064,
                    -0.29975262,
                    0.13674499,
                    -0.15348002,
                    0.22020218,
                ],
            ),
            (
                extreme,
                [
                    0.10716836,
                    -0.26668626,
                    0.076323286,
                    -0.219061,
                    0.022434667,
                    -0.047919743,
                    0.06270433,
                    -0.20936912,
                    0.077507645,
                    -0.14295222,
                    0.025531817,
                    0.035812024,
                    0.14905263,
                    0.044661853,
                    0.06749122,
                    -0.15507987,
                    0.07616151,
                    0.16941407,
                    -0.074388675,
                    0.19530526,
                    -0.13610935,
                    -0.13086218,
                    0.2179997,
                    -0.062382825,
                    0.27982312,
                    -0.038147353,
                    0.20303051,
                    -0.31579685,
                    0.34086114,
                    -0.18332767,
                    0.17675722,
                    0.17085907,
                    -0.30035686,
                    0.1366983,
                    -0.15327236,
                    0.22046149,
                ],
            ),
            (
                one_band(5, 6.0),
                [
                    0.19909376,
                    -0.20263524,
                    0.043469436,
                    -0.2446534,
                    0.11238487,
                    -0.15032485,
                    0.20987661,
                    -0.17592597,
                    0.19716005,
                    -0.18560022,
                    0.08416851,
                    0.14081296,
                    0.09385342,
                    -0.04271598,
                    0.25828803,
                    -0.1134709,
                    -0.06470788,
                    0.2441864,
                    -0.082421236,
                    0.26031095,
                    -0.13618779,
                    -0.14513746,
                    0.21753925,
                    -0.05594248,
                    0.2894662,
                    -0.026516045,
                    0.21401957,
                    -0.30635116,
                    0.34909105,
                    -0.17633519,
                    0.18237463,
                    0.1750234,
                    -0.2976392,
                    0.13808343,
                    -0.15300024,
                    0.21982655,
                ],
            ),
        ];
        for (gains, expected) in golden {
            let played = golden_samples(gains);
            assert_eq!(played.len(), expected.len());
            for (index, (now, before)) in played.iter().zip(expected).enumerate() {
                assert!(
                    (now - before).abs() <= GOLDEN_TOLERANCE,
                    "{gains:?}, sample {index}: {now}, {before} before"
                );
            }
        }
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
        eq.set(gains.into(), 96_000.0);
        let preamp = 20.0 * eq.preamp_to.log10();
        let centre = level_db(&mut eq, BAND_HZ[5], 96_000.0);
        assert!(
            (centre - (preamp + 6.0)).abs() <= 0.5,
            "the centre stays at 1 kHz: {centre} dB"
        );
        let octave_up = level_db(&mut eq, 2.0 * BAND_HZ[5], 96_000.0);
        assert!(octave_up - preamp < 3.0, "not at 2 kHz: {octave_up} dB");

        let mut eq = equalizer(EqGains([1.0; BANDS]), 48_000.0);
        eq.set(EqGains([1.0; BANDS]).into(), 16_000.0);
        let mut expected = [true; BANDS];
        expected[8] = false;
        expected[9] = false;
        assert_eq!(eq.active, expected, "16 kHz drops the top bands");
        eq.set(EqGains([1.0; BANDS]).into(), 44_100.0);
        assert_eq!(eq.active, [true; BANDS], "and 44.1 kHz brings them back");

        let mut only_high = equalizer(one_band(9, 6.0), 48_000.0);
        only_high.set(one_band(9, 6.0).into(), 16_000.0);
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

            let mut eq = equalizer(EqGains([6.0; BANDS]), RATE);
            eq.set(EqGains([6.0; BANDS]).into(), rate);
            assert!(eq.is_flat(), "{RATE} to {rate}: stops at once, no fade");
        }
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
        eq.set(one_band(5, -6.0).into(), RATE);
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
        eq.set(EqGains::flat().into(), RATE);
        assert!(!eq.is_flat(), "it fades out first");
        run_mono(&mut eq, &sine(1000.0, RATE, 0.5, FADE));
        assert!(eq.is_flat());
        eq.set(one_band(5, 6.0).into(), RATE);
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
        let rock = EqPreset::Rock.gains().into();
        let loud = one_band(5, MAX_BAND_DB).into();
        let bass = band(LowShelf, 100.0, 9.0, 0.7);
        let bass_only = curve(&[bass]);
        let two = curve(&[bass, band(Peak, 700.0, MAX_BAND_DB, 2.0)]);
        let moved = curve(&[bass, band(HighShelf, 900.0, -MAX_BAND_DB, 0.7)]);
        for curves in [
            vec![EqCurve::flat(), rock, EqCurve::flat()],
            vec![loud, EqCurve::flat()],
            vec![rock, EqPreset::Vocal.gains().into(), loud, rock],
            vec![two, moved, bass_only, two],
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
        eq.set(EqGains::flat().into(), RATE);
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
        eq.set(one_band(5, MAX_BAND_DB).into(), RATE);
        eq.process(&[0.0; 48], 1, &mut [0.0; 48]);
        let expected = from + (quiet - from) * 48.0 / FADE as f32;
        assert!(
            (eq.preamp - expected).abs() < 1e-6,
            "{} != {expected}",
            eq.preamp
        );

        let midway = eq.preamp;
        eq.set(one_band(5, 6.0).into(), RATE);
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
                eq.set(curve.into(), RATE);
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
        eq.set(EqGains::flat().into(), RATE);
        eq.set(EqGains::flat().into(), 44_100.0);
        assert!(eq.is_flat());
        let input = [0.25, -0.0, f32::NAN, 1.5];
        let mut output = [9.0f32; 4];
        eq.process(&input, 1, &mut output);
        let bits = |s: &[f32]| s.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
        assert_eq!(bits(&output), bits(&input));

        eq.set(EqPreset::Rock.gains().into(), RATE);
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

    #[test]
    fn each_preset_has_its_ten_gains() {
        #[rustfmt::skip]
        let expected = [
            (EqPreset::Flat, [0.0; BANDS]),
            (EqPreset::Rock, [5.0, 4.0, 3.0, 1.0, -1.0, -1.0, 1.0, 3.0, 4.0, 5.0]),
            (EqPreset::Pop, [-1.0, 1.0, 3.0, 4.0, 3.0, 0.0, -1.0, -1.0, 1.0, 2.0]),
            (EqPreset::Jazz, [3.0, 2.0, 1.0, 2.0, -1.0, -1.0, 0.0, 1.0, 2.0, 3.0]),
            (EqPreset::Classical, [4.0, 3.0, 2.0, 1.0, -1.0, -1.0, 0.0, 2.0, 3.0, 4.0]),
            (EqPreset::BassBoost, [6.0, 5.0, 4.0, 2.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
            (EqPreset::TrebleBoost, [0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 2.0, 4.0, 5.0, 6.0]),
            (EqPreset::Vocal, [-2.0, -2.0, -1.0, 1.0, 3.0, 4.0, 4.0, 2.0, 0.0, -1.0]),
        ];
        assert_eq!(expected.map(|(preset, _)| preset), EqPreset::ALL);
        for (preset, gains) in expected {
            assert_eq!(preset.gains().0, gains, "{preset:?}");
        }
    }

    #[test]
    fn a_band_is_clamped_at_each_limit_and_dropped_when_not_finite() {
        let good = band(Peak, 1000.0, 3.0, 1.0);
        // (set, value, clamped value)
        let hz: fn(&mut EqBand) -> &mut f32 = |band| &mut band.hz;
        let db: fn(&mut EqBand) -> &mut f32 = |band| &mut band.db;
        let q: fn(&mut EqBand) -> &mut f32 = |band| &mut band.q;
        let (peak, shelves): (&[_], &[_]) = (&[Peak], &[LowShelf, HighShelf]);
        for (part, low, high, kinds) in [
            (hz, 20.0, 20_000.0, &KINDS[..]),
            (db, -12.0, 12.0, &KINDS[..]),
            (q, MIN_Q, 6.0, peak),
            (q, MIN_Q, std::f32::consts::FRAC_1_SQRT_2, shelves),
        ] {
            for (value, expected) in [
                (low, low),
                (low.next_down(), low),
                (low.next_up(), low.next_up()),
                (f32::MIN, low),
                (high, high),
                (high.next_up(), high),
                (high.next_down(), high.next_down()),
                (f32::MAX, high),
            ] {
                for &kind in kinds {
                    let mut given = band(kind, 1000.0, 3.0, 0.5);
                    let mut wanted = given;
                    *part(&mut given) = value;
                    *part(&mut wanted) = expected;
                    assert_eq!(given.clamped(), Some(wanted));
                }
            }
            for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                let mut given = curve(&[good, good, good]);
                *part(given.bands[1].as_mut().unwrap()) = bad;
                let mut wanted = given;
                wanted.bands[1] = None;
                assert_eq!(given.clamped(), wanted, "only the bad band goes");
            }
        }
    }

    #[test]
    fn a_curve_is_flat_without_a_band_that_changes_the_sound() {
        assert!(EqCurve::default().is_flat());
        assert!(EqCurve::from(EqGains::flat()).is_flat());
        assert!(curve(&KINDS.map(|kind| band(kind, 500.0, 0.0, 1.0))).is_flat());
        assert!(!lone(Peak, 500.0, f32::MIN_POSITIVE, 1.0).is_flat());
        assert!(!curve(&[band(Peak, 500.0, 0.0, 1.0), band(LowShelf, 50.0, -0.1, 1.0)]).is_flat());
    }

    #[test]
    fn the_sliders_become_ten_peaks_an_octave_wide() {
        let gains = EqGains([
            f32::NAN,
            f32::INFINITY,
            -40.0,
            1.0,
            0.0,
            2.0,
            3.0,
            4.0,
            5.0,
            -12.0,
        ]);
        let curve = EqCurve::from(gains);
        for (index, slot) in curve.bands.iter().enumerate() {
            let expected = band(
                Peak,
                BAND_HZ[index],
                gains.clamped().0[index],
                std::f32::consts::SQRT_2,
            );
            assert_eq!(*slot, Some(expected));
        }
        assert_eq!(curve, curve.clamped());
    }

    #[test]
    fn a_band_plays_below_0_45_of_the_rate_only() {
        for (rate, limit) in [
            (16_000.0, 7_200.0),
            (44_100.0, 19_845.0),
            (48_000.0, 21_600.0),
            (96_000.0, 43_200.0),
        ] {
            for kind in KINDS {
                let plays = |hz| band(kind, hz, 6.0, 0.7).plays_at(rate);
                assert!(plays(1_000.0), "{kind:?} at {rate}");
                assert!(plays(limit - 1.0), "{kind:?} below {limit}");
                assert!(!plays(limit), "{kind:?} at {limit}");
                assert!(!plays(limit + 1.0), "{kind:?} above {limit}");
            }
        }
        for rate in [0.0, -48_000.0, f32::NAN, f32::INFINITY] {
            assert!(!band(Peak, 1_000.0, 6.0, 1.0).plays_at(rate), "{rate}");
        }
    }

    #[test]
    fn a_band_at_the_nyquist_guard_is_left_out_and_one_below_it_plays() {
        for rate in [44_100.0f32, 48_000.0] {
            let guard = MAX_CENTRE_SHARE * rate;
            for kind in KINDS {
                let plays = |hz: f32| band_coefficients(&band(kind, hz, 6.0, 1.0), rate).is_some();
                assert!(plays(guard.next_down()), "{kind:?} below {guard}");
                assert!(!plays(guard), "{kind:?} at {guard}");
                assert!(!plays(guard.next_up()), "{kind:?} above {guard}");
            }
        }
        // At 44.1 kHz the guard is within a band's range, at 48 kHz it is above it.
        for (hz, rate, plays) in [
            (19_840.0, 44_100.0, true),
            (19_850.0, 44_100.0, false),
            (MAX_HZ, 44_100.0, false),
            (MAX_HZ, 48_000.0, true),
        ] {
            let high = lone(Peak, hz, 6.0, 1.0);
            assert_eq!(!equalizer(high, rate).is_flat(), plays, "{hz} at {rate}");
            let heard = response_db(&high, hz, rate);
            let expected = if plays { 6.0 } else { 0.0 };
            assert!((heard - expected).abs() < 0.01, "{hz} at {rate}: {heard}");
        }
    }

    #[test]
    fn shelves_reach_their_gain_on_their_side_and_half_of_it_at_the_corner() {
        let q = std::f32::consts::FRAC_1_SQRT_2;
        for db in [6.0, -12.0] {
            for (kind, below, above) in [(LowShelf, db, 0.0), (HighShelf, 0.0, db)] {
                let shelf = lone(kind, 1000.0, db, q);
                let preamp = 20.0 * equalizer(shelf, RATE).preamp.log10();
                for (hz, expected) in [(30.0, below), (1000.0, db / 2.0), (20_000.0, above)] {
                    let computed = response_db(&shelf, hz, RATE);
                    assert!(
                        (computed - expected).abs() < 0.02,
                        "{kind:?} {db} dB: {computed} dB at {hz} Hz"
                    );
                    let played = level_db(&mut equalizer(shelf, RATE), hz, RATE);
                    assert!(
                        (played - preamp - expected).abs() < 0.1,
                        "{kind:?} {db} dB: plays {played} dB at {hz} Hz"
                    );
                }
            }
        }
    }

    #[test]
    fn a_shelf_never_passes_its_gain() {
        // Single-precision coefficients alone put it up to 0.016 dB over (0.005 dB at ±12 dB).
        const TOLERANCE_DB: f32 = 0.05;
        for rate in [44_100.0, RATE] {
            for kind in [LowShelf, HighShelf] {
                for corner in [MIN_HZ, 100.0, 175.0, 1000.0, 8000.0, 19_000.0] {
                    for (db, q) in [
                        (12.0f32, MAX_SHELF_Q),
                        (-12.0, MAX_SHELF_Q),
                        (3.0, MAX_SHELF_Q),
                        (-3.0, MAX_SHELF_Q),
                        (12.0, MIN_Q),
                        (12.0, MAX_Q),
                    ] {
                        let shelf = lone(kind, corner, db, q);
                        for step in 0..=1000 {
                            let hz = MIN_HZ * (MAX_HZ / MIN_HZ).powf(step as f32 / 1000.0);
                            let heard = response_db(&shelf, hz, rate);
                            let over = (heard - db.max(0.0)).max(db.min(0.0) - heard);
                            assert!(
                                over < TOLERANCE_DB,
                                "{kind:?} {db} dB at {corner} Hz, Q {q}: {over} dB over at {hz} Hz"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn the_response_is_the_sum_of_the_bands() {
        for hz in [1.0, 20.0, 997.0, 20_000.0, 24_000.0] {
            for flat in [EqCurve::flat(), EqGains::flat().into()] {
                assert_eq!(response_db(&flat, hz, RATE), 0.0, "{hz}");
            }
        }
        for (hz, db, q) in [
            (20.0, 12.0, 1.0),
            (1000.0, -12.0, MIN_Q),
            (1000.0, 0.5, MAX_Q),
            (20_000.0, 6.0, 1.4),
        ] {
            let centre = response_db(&lone(Peak, hz, db, q), hz, RATE);
            assert!((centre - db).abs() < 0.01, "{centre} dB at {hz}, not {db}");
        }
        let (one, two) = (
            band(Peak, 800.0, 6.0, 1.0),
            band(HighShelf, 1500.0, -4.0, 0.7),
        );
        for hz in [100.0, 800.0, 1100.0, 1500.0, 9000.0] {
            let sum = response_db(&curve(&[one]), hz, RATE) + response_db(&curve(&[two]), hz, RATE);
            let both = response_db(&curve(&[one, two]), hz, RATE);
            assert!((both - sum).abs() < 1e-4, "{both}, not {sum} at {hz} Hz");
        }
    }

    #[test]
    fn the_response_takes_wild_values() {
        let shelf = lone(HighShelf, 1000.0, 6.0, 0.7);
        for bad in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            assert_eq!(response_db(&shelf, bad, RATE), 0.0, "{bad} Hz");
            assert_eq!(response_db(&shelf, 1000.0, bad), 0.0, "a rate of {bad}");
        }
        assert_eq!(
            response_db(&shelf, 90_000.0, RATE),
            response_db(&shelf, RATE / 2.0, RATE),
            "past Nyquist"
        );
        let wild = response_db(&lone(Peak, 1000.0, 90.0, 1.0), 1000.0, RATE);
        assert!((wild - 12.0).abs() < 0.01, "clamped: {wild}");
    }

    #[test]
    fn an_empty_curve_is_a_bit_exact_copy() {
        let input = [0.5, -0.0, f32::MIN_POSITIVE / 2.0, 1.5, f32::NAN, -1.0];
        let zero_shelves = curve(&[band(LowShelf, 100.0, 0.0, 1.0); BANDS]);
        for flat in [EqCurve::flat(), zero_shelves] {
            let mut eq = equalizer(flat, RATE);
            assert!(eq.is_flat());
            let mut output = [9.0f32; 6];
            eq.process(&input, 2, &mut output);
            assert_eq!(output.map(f32::to_bits), input.map(f32::to_bits));
        }
    }

    /// Curves of ten bands anywhere in their ranges, from a fixed sequence.
    fn random_curves(count: usize) -> impl Iterator<Item = EqCurve> {
        let mut seed = 0x1234_5678_u32;
        let mut next = move || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1 << 24) as f32
        };
        (0..count).map(move |_| EqCurve {
            bands: std::array::from_fn(|_| {
                let kind = KINDS[(next() * 3.0) as usize];
                let hz = MIN_HZ * (MAX_HZ / MIN_HZ).powf(next());
                let db = (next() * 2.0 - 1.0) * MAX_BAND_DB;
                let q = MIN_Q * (MAX_Q / MIN_Q).powf(next());
                (next() < 0.7).then_some(band(kind, hz, db, q))
            }),
        })
    }

    #[test]
    fn the_preamp_holds_any_curve_within_full_scale() {
        let resonant = [12.0, -12.0, 1.0]
            .into_iter()
            .flat_map(|db| KINDS.map(|kind| lone(kind, 1111.0, db, MAX_Q)));
        let full = curve(&[band(Peak, 1000.0, MAX_BAND_DB, MAX_Q); BANDS]);
        for rate in [44_100.0, 96_000.0] {
            for curve in resonant.clone().chain([full]).chain(random_curves(60)) {
                let preamp = 20.0 * equalizer(curve, rate).preamp.log10();
                let highest = (0..=4000)
                    .map(|step| MIN_HZ * (19_800.0 / MIN_HZ).powf(step as f32 / 4000.0))
                    .map(|hz| response_db(&curve, hz, rate))
                    .fold(0.0, f32::max);
                let over = highest + preamp;
                assert!(over < 0.1, "{over} dB over full scale: {curve:?}");
                assert!(over > -0.2, "{over} dB, quieter than needed: {curve:?}");
            }
        }
    }

    #[test]
    fn ten_full_bands_play_as_computed() {
        let hz = [40.0, 80.0, 160.0, 320.0, 640.0, 1280.0, 2560.0, 5120.0];
        let mut bands = vec![band(LowShelf, 30.0, 12.0, 0.7)];
        bands.extend(hz.map(|hz| band(Peak, hz, 12.0, 3.0)));
        bands.push(band(HighShelf, 9000.0, 12.0, 0.7));
        let full = curve(&bands);
        let eq = equalizer(full, RATE);
        assert_eq!(eq.active, [true; BANDS]);
        let preamp = 20.0 * eq.preamp.log10();
        for hz in [40.0, 500.0, 15_000.0] {
            let played = level_db(&mut equalizer(full, RATE), hz, RATE);
            let computed = response_db(&full, hz, RATE) + preamp;
            assert!((played - computed).abs() < 0.1, "{played}, not {computed}");
        }
    }

    #[test]
    fn a_removed_band_glides_out_then_costs_nothing() {
        let (kept, gone) = (band(Peak, 200.0, 6.0, 1.0), band(LowShelf, 90.0, -9.0, 0.7));
        let mut eq = equalizer(curve(&[kept, gone]), RATE);
        eq.set(curve(&[kept]), RATE);
        eq.process(&[0.5; FADE], 1, &mut [0.0; FADE]);
        assert!(eq.active[1], "until its state has run out");
        eq.process(&[0.5; 2], 1, &mut [0.0; 2]);
        assert_eq!(eq.active[..2], [true, false]);
        let level = level_db(&mut eq, 60.0, RATE);
        let alone = level_db(&mut equalizer(curve(&[kept]), RATE), 60.0, RATE);
        assert!((level - alone).abs() < 0.01, "{level}, not {alone}");
    }

    #[test]
    fn a_removed_band_that_comes_back_in_its_glide_stays() {
        let both = curve(&[band(Peak, 200.0, 6.0, 1.0), band(LowShelf, 90.0, -9.0, 0.7)]);
        let mut eq = equalizer(both, RATE);
        eq.set(curve(&[both.bands[0].unwrap()]), RATE);
        eq.process(&[0.5; 40], 1, &mut [0.0; 40]);
        eq.set(both, RATE);
        run_mono(&mut eq, &[0.5; 4 * FADE]);
        assert_eq!(eq.active[..2], [true, true]);
        assert_eq!(eq.preamp, equalizer(both, RATE).preamp);
    }

    #[test]
    fn a_band_moved_past_the_guard_glides_out() {
        let at = |hz| curve(&[band(Peak, 200.0, 6.0, 1.0), band(Peak, hz, -12.0, 1.0)]);
        let mut eq = equalizer(at(19_000.0), 44_100.0);
        eq.set(at(MAX_HZ), 44_100.0);
        assert!(eq.active[1], "not cut off at once");
        run_mono(&mut eq, &[0.5; 1024]);
        assert_eq!(eq.active[..2], [true, false]);
    }

    #[test]
    fn a_band_too_low_for_a_very_high_rate_never_runs_away() {
        for rate in [96_000.0, 192_000.0, 384_000.0, 768_000.0, 3_072_000.0] {
            for kind in KINDS {
                for (db, q) in [(12.0, MAX_Q), (-12.0, MAX_Q), (12.0, MIN_Q), (-12.0, MIN_Q)] {
                    let mut eq = equalizer(lone(kind, MIN_HZ, db, q), rate);
                    let output = run_mono(&mut eq, &sine(1000.0, rate, 0.5, 200_000));
                    let peak = output.iter().fold(0.0f32, |peak, s| peak.max(s.abs()));
                    assert!(peak < 4.0, "{kind:?} {db} dB, Q {q} at {rate} Hz: {peak}");
                }
            }
        }
    }

    #[test]
    fn a_filter_whose_pole_rounds_onto_the_unit_circle_is_left_out() {
        let rate = 1_536_000.0;
        let (mut inside, mut on, mut outside) = (0, 0, 0);
        for step in 0..400 {
            let hz = MIN_HZ * 50f32.powf(step as f32 / 400.0);
            for db in [-12.0, 6.0] {
                let (fs, f0) = (Hertz::from_hz(rate).unwrap(), Hertz::from_hz(hz).unwrap());
                let raw = Coefficients::<f32>::from_params(Type::PeakingEQ(db), fs, f0, 1.0);
                let raw = raw.unwrap();
                // The denominator at 0 Hz: 0 with a pole on the circle, where a constant input
                // grows without end, and negative with a pole outside it.
                let at_dc = 1.0 + f64::from(raw.a1) + f64::from(raw.a2);
                let plays = band_coefficients(&band(Peak, hz, db, 1.0), rate).is_some();
                assert_eq!(plays, at_dc > 0.0, "{hz} Hz, {db} dB: {at_dc}");
                *match at_dc {
                    0.0 => &mut on,
                    below if below < 0.0 => &mut outside,
                    _ => &mut inside,
                } += 1;
            }
        }
        assert!(
            inside > 0 && on > 0 && outside > 0,
            "the sweep meets each side: {inside} inside, {on} on, {outside} outside"
        );
    }

    #[test]
    fn the_preamp_covers_a_cut_shelf_that_rounding_lifts_at_a_high_rate() {
        for rate in [192_000.0, 384_000.0] {
            for kind in [LowShelf, HighShelf] {
                let mut lifted = 0.0f32;
                for hz in [20.0, 25.0, 30.0, 40.0, 60.0] {
                    for db in [-1.0, -6.0] {
                        let cut = lone(kind, hz, db, MAX_SHELF_Q);
                        let highest = (0..=1000)
                            .map(|step| MIN_HZ * (MAX_HZ / MIN_HZ).powf(step as f32 / 1000.0))
                            .map(|hz| response_db(&cut, hz, rate))
                            .fold(0.0, f32::max);
                        let over = highest + 20.0 * equalizer(cut, rate).preamp.log10();
                        assert!(
                            over.abs() < 0.05,
                            "{over} dB over full scale at {rate}: {cut:?}"
                        );
                        lifted = lifted.max(highest);
                    }
                }
                assert!(
                    lifted > 0.1,
                    "{kind:?} at {rate}: no curve needs it, {lifted}"
                );
            }
        }
    }

    #[test]
    fn the_preamp_follows_the_curve_up_to_the_nyquist_guard_only() {
        // Rising past the guard (7200 Hz): what lies above it is left to the limiter.
        let rate = 16_000.0;
        let guard = MAX_CENTRE_SHARE * rate;
        for corner in [4000.0, 7000.0, guard.next_down()] {
            let shelf = lone(HighShelf, corner, MAX_BAND_DB, MAX_SHELF_Q);
            let at_guard = response_db(&shelf, guard, rate);
            let preamp = 20.0 * equalizer(shelf, rate).preamp.log10();
            assert!(
                (at_guard + preamp).abs() < 0.01,
                "{corner} Hz: {preamp} dB for {at_guard} dB"
            );
        }
        let past = lone(HighShelf, 7000.0, MAX_BAND_DB, MAX_SHELF_Q);
        assert!(response_db(&past, 8000.0, rate) - response_db(&past, guard, rate) > 3.0);
    }
}
