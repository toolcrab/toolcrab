//! The spectrum of a narrow mixer row's meter: a Hann-windowed radix-2 FFT of a tap's latest
//! mono samples, averaged into logarithmic bands from `LOWEST_HZ` to `HIGHEST_HZ` and mapped
//! from dB to 0..=1. Pure; `Analyzer` allocates once and never again.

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

/// The `BANDS + 1` band edges in Hz, evenly spaced on a log scale.
pub fn band_edges() -> [f32; BANDS + 1] {
    let ratio = HIGHEST_HZ / LOWEST_HZ;
    std::array::from_fn(|index| LOWEST_HZ * ratio.powf(index as f32 / BANDS as f32))
}

/// A band's level in dB (relative to a full-scale sine) as 0..=1 over `FLOOR_DB..=0`; not a
/// number is 0.
pub fn unit_from_db(db: f32) -> f32 {
    if db.is_nan() {
        return 0.0;
    }
    ((db - FLOOR_DB) / -FLOOR_DB).clamp(0.0, 1.0)
}

/// An amplitude (1 = full scale) as `unit_from_db` shows it: 0 and below the floor are 0,
/// 1 and above are 1, not a number is 0.
pub fn unit_from_amplitude(amplitude: f32) -> f32 {
    unit_from_db(20.0 * amplitude.abs().log10())
}

/// The transform's tables and scratch space, made once.
pub struct Analyzer {
    window: Vec<f32>,
    window_sum: f32,
    cos: Vec<f32>,
    sin: Vec<f32>,
    re: Vec<f32>,
    im: Vec<f32>,
    edges: [f32; BANDS + 1],
}

impl Default for Analyzer {
    fn default() -> Self {
        Self::new()
    }
}

impl Analyzer {
    pub fn new() -> Self {
        let tau = std::f64::consts::TAU;
        let window: Vec<f32> = (0..FFT_SIZE)
            .map(|n| (0.5 - 0.5 * (tau * n as f64 / FFT_SIZE as f64).cos()) as f32)
            .collect();
        let window_sum = window.iter().sum();
        let half = FFT_SIZE / 2;
        Self {
            window,
            window_sum,
            cos: (0..half)
                .map(|k| (tau * k as f64 / FFT_SIZE as f64).cos() as f32)
                .collect(),
            sin: (0..half)
                .map(|k| (tau * k as f64 / FFT_SIZE as f64).sin() as f32)
                .collect(),
            re: vec![0.0; FFT_SIZE],
            im: vec![0.0; FFT_SIZE],
            edges: band_edges(),
        }
    }

    /// The bands of `samples` (the latest `FFT_SIZE`, oldest first; fewer are padded with
    /// silence at the front, more use the newest) at `rate` Hz, as 0..=1 (`unit_from_db`).
    pub fn bands(&mut self, samples: &[f32], rate: f32) -> [f32; BANDS] {
        self.band_db(samples, rate).map(unit_from_db)
    }

    /// Like `bands`, in dB: each band's mean power over its bins (a band without a bin takes
    /// the bin nearest its centre). A band at or above the Nyquist frequency is
    /// `NEG_INFINITY`. Samples that are not finite count as silence.
    pub fn band_db(&mut self, samples: &[f32], rate: f32) -> [f32; BANDS] {
        let rate = if rate.is_finite() && rate > 0.0 {
            rate
        } else {
            FALLBACK_RATE
        };
        let samples = &samples[samples.len().saturating_sub(FFT_SIZE)..];
        let missing = FFT_SIZE - samples.len();
        for (index, re) in self.re.iter_mut().enumerate() {
            let sample = index
                .checked_sub(missing)
                .map_or(0.0, |index| samples[index]);
            let sample = if sample.is_finite() { sample } else { 0.0 };
            *re = sample * self.window[index];
        }
        self.im.fill(0.0);
        self.transform();

        let half = FFT_SIZE / 2;
        let bin_hz = rate / FFT_SIZE as f32;
        let scale = 2.0 / self.window_sum;
        let power = |k: usize, re: &[f32], im: &[f32]| {
            let amplitude = (re[k] * re[k] + im[k] * im[k]).sqrt() * scale;
            amplitude * amplitude
        };
        std::array::from_fn(|band| {
            let (low, high) = (self.edges[band], self.edges[band + 1]);
            if low >= rate / 2.0 {
                return f32::NEG_INFINITY;
            }
            let first = ((low / bin_hz).ceil() as usize).max(1);
            let last = ((high / bin_hz).ceil() as usize).min(half);
            let (sum, count) = if first < last {
                let sum: f32 = (first..last).map(|k| power(k, &self.re, &self.im)).sum();
                (sum, (last - first) as f32)
            } else {
                let centre = ((low * high).sqrt() / bin_hz).round() as usize;
                (power(centre.clamp(1, half - 1), &self.re, &self.im), 1.0)
            };
            10.0 * (sum / count).log10()
        })
    }

    /// In-place iterative radix-2 FFT of `re` + i·`im`.
    fn transform(&mut self) {
        let n = FFT_SIZE;
        let bits = n.trailing_zeros();
        for index in 0..n {
            let reversed = index.reverse_bits() >> (usize::BITS - bits);
            if reversed > index {
                self.re.swap(index, reversed);
                self.im.swap(index, reversed);
            }
        }
        let mut length = 2;
        while length <= n {
            let step = n / length;
            for start in (0..n).step_by(length) {
                for offset in 0..length / 2 {
                    let (w_re, w_im) = (self.cos[offset * step], -self.sin[offset * step]);
                    let (a, b) = (start + offset, start + offset + length / 2);
                    let t_re = self.re[b] * w_re - self.im[b] * w_im;
                    let t_im = self.re[b] * w_im + self.im[b] * w_re;
                    self.re[b] = self.re[a] - t_re;
                    self.im[b] = self.im[a] - t_im;
                    self.re[a] += t_re;
                    self.im[a] += t_im;
                }
            }
            length *= 2;
        }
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

    fn centre(band: usize) -> f32 {
        let edges = band_edges();
        (edges[band] * edges[band + 1]).sqrt()
    }

    /// Deterministic white-ish noise, -1..1.
    fn noise(seed: u64) -> Vec<f32> {
        let mut state = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (0..FFT_SIZE)
            .map(|_| {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                ((state >> 40) as f32 / (1u64 << 24) as f32) * 2.0 - 1.0
            })
            .collect()
    }

    #[test]
    fn band_edges_rise_from_the_lowest_to_the_highest_frequency() {
        let edges = band_edges();
        assert_eq!(edges.len(), BANDS + 1);
        assert_eq!(edges[0], LOWEST_HZ);
        assert!((edges[BANDS] - HIGHEST_HZ).abs() < 0.5);
        assert!(edges.windows(2).all(|pair| pair[0] < pair[1]), "monotonic");
        let ratios: Vec<f32> = edges.windows(2).map(|pair| pair[1] / pair[0]).collect();
        assert!(
            ratios.iter().all(|r| (r - ratios[0]).abs() < 1e-3),
            "log spaced"
        );
        for rate in [44_100.0, 48_000.0, 96_000.0] {
            assert!(
                edges.iter().all(|&edge| edge > 0.0 && edge < rate / 2.0),
                "{rate}"
            );
        }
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
    fn a_sine_at_a_band_centre_peaks_in_that_band() {
        let mut analyzer = Analyzer::new();
        for rate in [44_100.0, 48_000.0] {
            for band in 0..BANDS {
                let db = analyzer.band_db(&sine(centre(band), 1.0, rate), rate);
                for other in 0..BANDS {
                    assert!(db[other] <= db[band] + 1e-3, "{rate} {band} vs {other}");
                    if other.abs_diff(band) >= 4 {
                        assert!(db[other] <= db[band] - 30.0, "{rate} {band} vs {other}");
                    }
                }
            }
        }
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
    fn white_noise_is_roughly_even() {
        let mut analyzer = Analyzer::new();
        let blocks = 16;
        let mut mean = [0.0f32; BANDS];
        for seed in 0..blocks {
            let db = analyzer.band_db(&noise(seed), 48_000.0);
            for (sum, db) in mean.iter_mut().zip(db) {
                *sum += db / blocks as f32;
            }
        }
        let (low, high) = (
            mean.iter().copied().fold(f32::INFINITY, f32::min),
            mean.iter().copied().fold(f32::NEG_INFINITY, f32::max),
        );
        assert!(high - low < 6.0, "{mean:?}");
        assert!(
            low > FLOOR_DB && high < 0.0,
            "inside the shown range: {mean:?}"
        );
    }

    #[test]
    fn bands_at_or_above_the_nyquist_frequency_stay_empty() {
        let mut analyzer = Analyzer::new();
        let rate = 16_000.0;
        let db = analyzer.band_db(&noise(1), rate);
        let edges = band_edges();
        for band in 0..BANDS {
            if edges[band] >= rate / 2.0 {
                assert_eq!(db[band], f32::NEG_INFINITY, "{band}");
            } else {
                assert!(db[band] > FLOOR_DB, "{band}");
            }
        }
        assert!(
            edges.iter().any(|&edge| edge >= rate / 2.0),
            "the test covers some"
        );
        for rate in [44_100.0, 48_000.0, 96_000.0] {
            let db = analyzer.band_db(&noise(2), rate);
            assert!(
                db.iter().all(|&db| db > FLOOR_DB),
                "{rate}: every band filled"
            );
        }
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
    fn more_samples_use_the_newest() {
        let mut analyzer = Analyzer::new();
        let tone = sine(1000.0, 1.0, 48_000.0);
        let mut longer = vec![0.0; 500];
        longer.extend(&tone);
        assert_eq!(
            analyzer.bands(&longer, 48_000.0),
            analyzer.bands(&tone, 48_000.0)
        );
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
