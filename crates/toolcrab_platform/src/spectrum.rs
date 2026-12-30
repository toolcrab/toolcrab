//! A Hann-windowed radix-2 FFT of the latest mono samples, reduced to logarithmic bands, in dB
//! relative to a full-scale sine. Pure; [`Analyzer`] allocates once, in [`Analyzer::new`].

use std::ops::Range;

/// The transform's tables and scratch space for `B` bands, made once.
pub struct Analyzer<const B: usize> {
    size: usize,
    window: Vec<f32>,
    window_sum: f32,
    cos: Vec<f32>,
    sin: Vec<f32>,
    re: Vec<f32>,
    im: Vec<f32>,
    edges: Vec<f32>,
}

impl<const B: usize> Analyzer<B> {
    /// An analyser of `size` samples per transform (a power of two, at least 4) whose `B` bands
    /// are spaced evenly on a log scale from `lowest_hz` to `highest_hz`.
    pub fn new(size: usize, lowest_hz: f32, highest_hz: f32) -> Self {
        assert!(
            size.is_power_of_two() && size >= 4,
            "size must be a power of two"
        );
        assert!(B > 0 && 0.0 < lowest_hz && lowest_hz < highest_hz);
        let tau = std::f64::consts::TAU;
        let window: Vec<f32> = (0..size)
            .map(|n| (0.5 - 0.5 * (tau * n as f64 / size as f64).cos()) as f32)
            .collect();
        let window_sum = window.iter().sum();
        let half = size / 2;
        let ratio = highest_hz / lowest_hz;
        Self {
            size,
            window,
            window_sum,
            cos: (0..half)
                .map(|k| (tau * k as f64 / size as f64).cos() as f32)
                .collect(),
            sin: (0..half)
                .map(|k| (tau * k as f64 / size as f64).sin() as f32)
                .collect(),
            re: vec![0.0; size],
            im: vec![0.0; size],
            edges: (0..=B)
                .map(|index| lowest_hz * ratio.powf(index as f32 / B as f32))
                .collect(),
        }
    }

    /// The `B + 1` band edges in Hz, lowest first.
    #[cfg(test)]
    fn edges(&self) -> &[f32] {
        &self.edges
    }

    /// Each band's mean power over its bins, in dB. `samples` are the latest `size`, oldest
    /// first (fewer are padded with silence at the front, more use the newest) at `rate` Hz,
    /// which must be finite and positive. A band without a bin takes the bin nearest its
    /// centre; a band at or above the Nyquist frequency is `NEG_INFINITY`. Samples that are not
    /// finite count as silence.
    pub fn band_db(&mut self, samples: &[f32], rate: f32) -> [f32; B] {
        self.reduce(samples, rate, false)
    }

    /// Like [`Self::band_db`], but each band is its strongest bin; a full-scale sine on a bin's
    /// centre is 0 dB.
    pub fn band_peak_db(&mut self, samples: &[f32], rate: f32) -> [f32; B] {
        self.reduce(samples, rate, true)
    }

    fn reduce(&mut self, samples: &[f32], rate: f32, peak: bool) -> [f32; B] {
        self.transform_of(samples);
        let half = self.size / 2;
        let bin_hz = rate / self.size as f32;
        let scale = 2.0 / self.window_sum;
        let power = |k: usize| {
            let amplitude = self.re[k].hypot(self.im[k]) * scale;
            amplitude * amplitude
        };
        std::array::from_fn(|band| {
            let (low, high) = (self.edges[band], self.edges[band + 1]);
            if low >= rate / 2.0 {
                return f32::NEG_INFINITY;
            }
            let owned = bins(low, high, bin_hz, half);
            let level = if owned.is_empty() {
                let centre = ((low * high).sqrt() / bin_hz).round() as usize;
                power(centre.clamp(1, half - 1))
            } else {
                let count = owned.len() as f32;
                let powers = owned.map(power);
                if peak {
                    powers.fold(0.0, f32::max)
                } else {
                    powers.sum::<f32>() / count
                }
            };
            10.0 * level.log10()
        })
    }

    fn transform_of(&mut self, samples: &[f32]) {
        let samples = &samples[samples.len().saturating_sub(self.size)..];
        let missing = self.size - samples.len();
        for (index, re) in self.re.iter_mut().enumerate() {
            let sample = index
                .checked_sub(missing)
                .map_or(0.0, |index| samples[index]);
            let sample = if sample.is_finite() { sample } else { 0.0 };
            *re = sample * self.window[index];
        }
        self.im.fill(0.0);
        self.transform();
    }

    /// In-place iterative radix-2 FFT of `re` + i·`im`.
    fn transform(&mut self) {
        let n = self.size;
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

/// The bins from `low` Hz up to, not including, `high` Hz, without DC and above Nyquist.
fn bins(low: f32, high: f32, bin_hz: f32, half: usize) -> Range<usize> {
    let first = ((low / bin_hz).ceil() as usize).max(1);
    let last = ((high / bin_hz).ceil() as usize).min(half);
    first..last.max(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    const AUDIO_SIZE: usize = 2048;
    const AUDIO_BANDS: usize = 22;
    const SPEECH_SIZE: usize = 512;
    const SPEECH_BANDS: usize = 16;

    fn audio() -> Analyzer<AUDIO_BANDS> {
        Analyzer::new(AUDIO_SIZE, 60.0, 16_000.0)
    }

    fn speech() -> Analyzer<SPEECH_BANDS> {
        Analyzer::new(SPEECH_SIZE, 100.0, 7_000.0)
    }

    fn sine(hz: f32, amplitude: f32, rate: f32, size: usize) -> Vec<f32> {
        (0..size)
            .map(|n| amplitude * (std::f32::consts::TAU * hz * n as f32 / rate).sin())
            .collect()
    }

    fn centre<const B: usize>(analyzer: &Analyzer<B>, band: usize) -> f32 {
        let edges = analyzer.edges();
        (edges[band] * edges[band + 1]).sqrt()
    }

    fn loudest<const B: usize>(db: &[f32; B]) -> usize {
        (0..B).max_by(|&a, &b| db[a].total_cmp(&db[b])).unwrap()
    }

    /// Deterministic white-ish noise, -1..1.
    fn noise(seed: u64) -> Vec<f32> {
        let mut state = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (0..AUDIO_SIZE)
            .map(|_| {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                ((state >> 40) as f32 / (1u64 << 24) as f32) * 2.0 - 1.0
            })
            .collect()
    }

    #[test]
    #[should_panic(expected = "power of two")]
    fn a_size_that_is_not_a_power_of_two_is_refused() {
        Analyzer::<4>::new(1000, 100.0, 1000.0);
    }

    #[test]
    fn band_edges_rise_from_the_lowest_to_the_highest_frequency() {
        let analyzer = audio();
        let edges = analyzer.edges();
        assert_eq!(edges.len(), AUDIO_BANDS + 1);
        assert_eq!(edges[0], 60.0);
        assert!((edges[AUDIO_BANDS] - 16_000.0).abs() < 0.5);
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
    fn silence_is_negative_infinity_in_every_band() {
        let mut analyzer = audio();
        let silent = [f32::NEG_INFINITY; AUDIO_BANDS];
        assert_eq!(analyzer.band_db(&[0.0; AUDIO_SIZE], 48_000.0), silent);
        assert_eq!(analyzer.band_db(&[], 48_000.0), silent, "no samples");
        let broken = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY];
        assert_eq!(analyzer.band_db(&broken, 48_000.0), silent);
    }

    #[test]
    fn a_sine_at_a_band_centre_peaks_in_that_band() {
        let mut analyzer = audio();
        for rate in [44_100.0, 48_000.0] {
            for band in 0..AUDIO_BANDS {
                let tone = sine(centre(&analyzer, band), 1.0, rate, AUDIO_SIZE);
                let db = analyzer.band_db(&tone, rate);
                for other in 0..AUDIO_BANDS {
                    assert!(db[other] <= db[band] + 1e-3, "{rate} {band} vs {other}");
                    if other.abs_diff(band) >= 4 {
                        assert!(db[other] <= db[band] - 30.0, "{rate} {band} vs {other}");
                    }
                }
            }
        }
    }

    #[test]
    fn dc_alone_shows_in_no_band() {
        let mut analyzer = audio();
        let db = analyzer.band_db(&[0.8; AUDIO_SIZE], 48_000.0);
        assert!(db.iter().all(|&db| db < -60.0), "{db:?}");
    }

    #[test]
    fn white_noise_is_roughly_even() {
        let mut analyzer = audio();
        let blocks = 16;
        let mut mean = [0.0f32; AUDIO_BANDS];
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
        assert!(low > -60.0 && high < 0.0, "inside -60..0 dB: {mean:?}");
    }

    #[test]
    fn bands_at_or_above_the_nyquist_frequency_stay_empty() {
        let mut analyzer = audio();
        let rate = 16_000.0;
        let db = analyzer.band_db(&noise(1), rate);
        let edges = analyzer.edges().to_vec();
        for band in 0..AUDIO_BANDS {
            if edges[band] >= rate / 2.0 {
                assert_eq!(db[band], f32::NEG_INFINITY, "{band}");
            } else {
                assert!(db[band] > -60.0, "{band}");
            }
        }
        assert!(
            edges.iter().any(|&edge| edge >= rate / 2.0),
            "the test covers some"
        );
        for rate in [44_100.0, 48_000.0, 96_000.0] {
            let db = analyzer.band_db(&noise(2), rate);
            assert!(db.iter().all(|&db| db > -60.0), "{rate}: every band filled");
        }
    }

    #[test]
    fn more_samples_use_the_newest() {
        let mut analyzer = audio();
        let tone = sine(1000.0, 1.0, 48_000.0, AUDIO_SIZE);
        let mut longer = vec![0.0; 500];
        longer.extend(&tone);
        assert_eq!(
            analyzer.band_db(&longer, 48_000.0),
            analyzer.band_db(&tone, 48_000.0)
        );
        assert_eq!(
            analyzer.band_peak_db(&longer, 48_000.0),
            analyzer.band_peak_db(&tone, 48_000.0)
        );
    }

    #[test]
    fn peak_silence_is_far_below_any_shown_level() {
        let mut analyzer = speech();
        let db = analyzer.band_peak_db(&[0.0; SPEECH_SIZE], 16_000.0);
        assert!(db.iter().all(|&db| db < -100.0), "{db:?}");
        let db = analyzer.band_peak_db(&[], 16_000.0);
        assert!(db.iter().all(|&db| db < -100.0), "no samples");
    }

    #[test]
    fn a_full_scale_tone_is_zero_db_in_its_band_and_the_loudest() {
        let mut analyzer = speech();
        let db = analyzer.band_peak_db(&sine(1000.0, 1.0, 16_000.0, SPEECH_SIZE), 16_000.0);
        let own = (0..SPEECH_BANDS)
            .find(|&band| (analyzer.edges()[band]..analyzer.edges()[band + 1]).contains(&1000.0))
            .unwrap();
        assert_eq!(loudest(&db), own);
        assert!(db[own].abs() < 1.0, "{}", db[own]);
    }

    #[test]
    fn a_low_and_a_high_tone_land_left_and_right() {
        let mut analyzer = speech();
        let low =
            loudest(&analyzer.band_peak_db(&sine(200.0, 1.0, 16_000.0, SPEECH_SIZE), 16_000.0));
        let high =
            loudest(&analyzer.band_peak_db(&sine(5000.0, 1.0, 16_000.0, SPEECH_SIZE), 16_000.0));
        assert!(low < high, "{low} {high}");
    }

    #[test]
    fn every_speech_band_owns_a_bin() {
        let analyzer = speech();
        let bin_hz = 16_000.0 / SPEECH_SIZE as f32;
        for band in 0..SPEECH_BANDS {
            let owned = bins(
                analyzer.edges()[band],
                analyzer.edges()[band + 1],
                bin_hz,
                SPEECH_SIZE / 2,
            );
            assert!(!owned.is_empty(), "band {band}");
        }
    }

    #[test]
    fn the_start_of_a_recording_does_not_panic() {
        let mut analyzer = speech();
        let tone = sine(1000.0, 1.0, 16_000.0, SPEECH_SIZE);
        for len in [1, 100, SPEECH_SIZE - 1] {
            let db = analyzer.band_peak_db(&tone[..len], 16_000.0);
            assert!(db.iter().all(|db| !db.is_nan()));
        }
    }
}
