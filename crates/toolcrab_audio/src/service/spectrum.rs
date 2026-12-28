//! The spectrum of a narrow mixer row's meter: [`toolcrab_platform::spectrum`]'s analysis of a
//! tap's latest mono samples in logarithmic bands from [`LOWEST_HZ`] to [`HIGHEST_HZ`], mapped from
//! dB to 0..=1.

use toolcrab_platform::spectrum;

/// Samples per transform: 43 ms at 48 kHz, 23.4 Hz between bins.
pub const FFT_SIZE: usize = 2048;
/// Bands (meter bars), low frequencies first.
pub const BANDS: usize = 22;
pub const LOWEST_HZ: f32 = 60.0;
pub const HIGHEST_HZ: f32 = 16_000.0;
/// A band this many dB under a full-scale sine shows as 0; 0 dB and louder as 1.
pub const FLOOR_DB: f32 = -60.0;
/// The rate used when the tap's is unknown.
pub const FALLBACK_RATE: f32 = 48_000.0;

/// A band's level in dB (relative to a full-scale sine) as 0..=1 over `FLOOR_DB..=0`; not a
/// number is 0.
pub fn unit_from_db(db: f32) -> f32 {
    if db.is_nan() {
        return 0.0;
    }
    ((db - FLOOR_DB) / -FLOOR_DB).clamp(0.0, 1.0)
}

/// An amplitude (1 = full scale) as [`unit_from_db`] shows it: 0 and below the floor are 0, 1 and
/// above are 1, not a number is 0.
pub fn unit_from_amplitude(amplitude: f32) -> f32 {
    unit_from_db(20.0 * amplitude.abs().log10())
}

/// The analysis of [`BANDS`] bands at [`FFT_SIZE`]; [`Analyzer::new`] allocates once.
pub struct Analyzer(spectrum::Analyzer<BANDS>);

impl Default for Analyzer {
    fn default() -> Self {
        Self::new()
    }
}

impl Analyzer {
    pub fn new() -> Self {
        Self(spectrum::Analyzer::new(FFT_SIZE, LOWEST_HZ, HIGHEST_HZ))
    }

    /// The bands of `samples` (the latest [`FFT_SIZE`], oldest first; fewer are padded with silence
    /// at the front, more use the newest) at `rate` Hz, as 0..=1 ([`unit_from_db`]).
    pub fn bands(&mut self, samples: &[f32], rate: f32) -> [f32; BANDS] {
        self.band_db(samples, rate).map(unit_from_db)
    }

    /// Like [`Self::bands`], in dB ([`toolcrab_platform::spectrum::Analyzer::band_db`]). A `rate`
    /// that is not finite and positive is [`FALLBACK_RATE`].
    fn band_db(&mut self, samples: &[f32], rate: f32) -> [f32; BANDS] {
        let rate = if rate.is_finite() && rate > 0.0 {
            rate
        } else {
            FALLBACK_RATE
        };
        self.0.band_db(samples, rate)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(hz: f32, amplitude: f32, rate: f32) -> Vec<f32> {
        (0..FFT_SIZE)
            .map(|n| amplitude * (std::f32::consts::TAU * hz * n as f32 / rate).sin())
            .collect()
    }

    #[test]
    fn silence_gives_empty_bands() {
        let mut analyzer = Analyzer::new();
        assert_eq!(analyzer.bands(&[0.0; FFT_SIZE], 48_000.0), [0.0; BANDS]);
        assert_eq!(analyzer.bands(&[], 48_000.0), [0.0; BANDS], "no samples");
        let broken = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY];
        assert_eq!(analyzer.bands(&broken, 48_000.0), [0.0; BANDS]);
    }

    #[test]
    fn a_louder_sine_shows_higher_by_the_db_difference() {
        let mut analyzer = Analyzer::new();
        let loud = analyzer.bands(&sine(1000.0, 1.0, 48_000.0), 48_000.0);
        assert!(
            loud.iter().copied().fold(0.0, f32::max) > 0.7,
            "near the top"
        );
        let quiet = analyzer.bands(&sine(1000.0, 0.01, 48_000.0), 48_000.0);
        let (loud_max, quiet_max) = (
            loud.iter().copied().fold(0.0, f32::max),
            quiet.iter().copied().fold(0.0, f32::max),
        );
        assert!(
            (loud_max - quiet_max - 40.0 / -FLOOR_DB).abs() < 0.02,
            "40 dB quieter is 40/60 lower"
        );
    }

    #[test]
    fn dc_alone_shows_in_no_band() {
        let mut analyzer = Analyzer::new();
        assert_eq!(analyzer.bands(&[0.8; FFT_SIZE], 48_000.0), [0.0; BANDS]);
    }

    #[test]
    fn an_unknown_rate_uses_the_fallback() {
        let mut analyzer = Analyzer::new();
        let samples = sine(1000.0, 0.5, FALLBACK_RATE);
        let expected = analyzer.bands(&samples, FALLBACK_RATE);
        for rate in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            assert_eq!(analyzer.bands(&samples, rate), expected, "{rate}");
        }
    }

    #[test]
    fn levels_map_from_db_and_clamp() {
        assert_eq!(unit_from_amplitude(0.0), 0.0);
        assert_eq!(unit_from_amplitude(1e-9), 0.0, "far under the floor");
        assert_eq!(unit_from_amplitude(0.001), 0.0, "-60 dB is the floor");
        assert!(
            (unit_from_amplitude(0.01) - 1.0 / 3.0).abs() < 1e-5,
            "-40 dB"
        );
        assert_eq!(unit_from_amplitude(1.0), 1.0);
        assert_eq!(unit_from_amplitude(4.0), 1.0, "above full scale");
        assert_eq!(unit_from_amplitude(-1.0), 1.0, "the sign does not matter");
        assert_eq!(unit_from_amplitude(f32::NAN), 0.0);
        assert_eq!(unit_from_db(f32::NEG_INFINITY), 0.0);
        assert_eq!(unit_from_db(f32::INFINITY), 1.0);
        assert_eq!(unit_from_db(-30.0), 0.5);
    }
}
