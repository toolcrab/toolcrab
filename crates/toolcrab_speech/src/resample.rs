//! Downmixes audio and resamples it, across buffer borders: device audio to 16 kHz for the
//! recording, the recording to the device rate for playback.
//!
//! Downsampling averages the input samples that fall into each output sample (a box filter);
//! upsampling interpolates linearly. The output does not depend on how the input is split.

use crate::SAMPLE_RATE;

/// Converts interleaved `f32` audio of any rate and channel count to mono at another rate.
#[derive(Debug, Clone)]
pub struct Resampler {
    rate: u64,
    /// The output rate in Hz.
    out: u64,
    channels: usize,
    frame_sum: f32,
    frame_len: usize,
    /// Mono input samples taken so far.
    seen: u64,
    /// Output samples produced so far.
    made: u64,
    box_sum: f32,
    box_len: u32,
    last: f32,
}

impl Resampler {
    /// To mono at `SAMPLE_RATE` from `rate` in Hz and `channels` of the interleaved input; both
    /// at least 1.
    pub fn new(rate: u32, channels: u16) -> Self {
        Self::between(rate, channels, SAMPLE_RATE)
    }

    /// To mono at `out` Hz from `rate` Hz and `channels`; all at least 1.
    pub fn between(rate: u32, channels: u16, out: u32) -> Self {
        assert!(
            rate > 0 && channels > 0 && out > 0,
            "rates and channels must be positive"
        );
        Self {
            rate: u64::from(rate),
            out: u64::from(out),
            channels: usize::from(channels),
            frame_sum: 0.0,
            frame_len: 0,
            seen: 0,
            made: 0,
            box_sum: 0.0,
            box_len: 0,
            last: 0.0,
        }
    }

    /// Appends to `out` every output sample that `input` completes. A frame split between two
    /// calls is joined.
    pub fn push(&mut self, input: &[f32], out: &mut Vec<f32>) {
        for &sample in input {
            self.frame_sum += sample;
            self.frame_len += 1;
            if self.frame_len == self.channels {
                let mono = self.frame_sum / self.channels as f32;
                self.frame_sum = 0.0;
                self.frame_len = 0;
                self.mono(mono, out);
            }
        }
    }

    /// Appends the output samples that wait for input that will not come: when upsampling, the
    /// tail after the last input sample repeats it. Downsampling drops a partial last box.
    pub fn finish(&mut self, out: &mut Vec<f32>) {
        if self.rate < self.out && self.seen > 0 {
            while self.source(self.made) == self.seen - 1 {
                out.push(self.last);
                self.made += 1;
            }
        }
    }

    /// The input index output sample `i` starts at.
    fn source(&self, i: u64) -> u64 {
        i * self.rate / self.out
    }

    fn mono(&mut self, sample: f32, out: &mut Vec<f32>) {
        let n = self.seen;
        self.seen += 1;
        if self.rate >= self.out {
            self.box_sum += sample;
            self.box_len += 1;
            if self.seen == self.source(self.made + 1) {
                out.push(self.box_sum / self.box_len as f32);
                self.made += 1;
                self.box_sum = 0.0;
                self.box_len = 0;
            }
        } else {
            if n > 0 {
                while self.source(self.made) == n - 1 {
                    let rest = self.made * self.rate % self.out;
                    let f = rest as f32 / self.out as f32;
                    out.push(self.last * (1.0 - f) + sample * f);
                    self.made += 1;
                }
            }
            self.last = sample;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn convert(input: &[f32], rate: u32, channels: u16) -> Vec<f32> {
        let mut r = Resampler::new(rate, channels);
        let mut out = Vec::new();
        r.push(input, &mut out);
        r.finish(&mut out);
        out
    }

    fn sine(hz: f32, rate: u32, seconds: f32, amp: f32) -> Vec<f32> {
        let n = (rate as f32 * seconds) as usize;
        (0..n)
            .map(|i| amp * (std::f32::consts::TAU * hz * i as f32 / rate as f32).sin())
            .collect()
    }

    /// A tiny fixed-seed LCG, enough to pick piece sizes.
    struct Lcg(u64);

    impl Lcg {
        fn below(&mut self, n: u64) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 33) % n
        }
    }

    #[test]
    fn lengths_follow_the_ratio() {
        for rate in [48_000u32, 44_100, 22_050, 16_000, 11_025, 8_000] {
            let n = rate as usize * 10;
            let out = convert(&vec![0.25; n], rate, 1);
            let exact = n as f64 * f64::from(SAMPLE_RATE) / f64::from(rate);
            assert!(
                (out.len() as f64 - exact).abs() <= 1.0,
                "{rate}: {} vs {exact}",
                out.len()
            );
        }
        assert_eq!(convert(&[0.0; 7], 48_000, 1).len(), 2);
        assert_eq!(convert(&[0.0; 5], 8_000, 1).len(), 10);
    }

    #[test]
    fn constant_level_is_kept() {
        for rate in [48_000, 44_100, 8_000] {
            assert!(
                convert(&vec![0.5; rate as usize], rate, 1)
                    .iter()
                    .all(|v| (v - 0.5).abs() < 1e-6)
            );
        }
    }

    #[test]
    fn sixteen_k_passes_through() {
        let input = sine(440.0, 16_000, 0.5, 0.7);
        assert_eq!(convert(&input, 16_000, 1), input);
    }

    #[test]
    fn upsampling_interpolates_between_samples() {
        assert_eq!(
            convert(&[0.0, 1.0, 0.0], 8_000, 1),
            [0.0, 0.5, 1.0, 0.5, 0.0, 0.0]
        );
    }

    #[test]
    fn channels_are_averaged() {
        let stereo: Vec<f32> = (0..32_000).flat_map(|_| [1.0, 0.0]).collect();
        let out = convert(&stereo, 16_000, 2);
        assert_eq!(out.len(), 32_000);
        assert!(out.iter().all(|&v| v == 0.5));
        let quad = [0.4, 0.4, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0];
        assert_eq!(convert(&quad, 16_000, 4), [0.2, 1.0]);
        let mono = sine(300.0, 16_000, 0.1, 0.5);
        assert_eq!(convert(&mono, 16_000, 1), mono);
    }

    #[test]
    fn output_does_not_depend_on_the_split() {
        let mut lcg = Lcg(7);
        for (rate, channels) in [
            (48_000, 2),
            (44_100, 1),
            (16_000, 3),
            (8_000, 2),
            (22_050, 1),
        ] {
            let input = sine(523.0, rate, 0.7, 0.6)
                .into_iter()
                .flat_map(|v| (0..channels).map(move |c| v * (1.0 - 0.1 * f32::from(c))))
                .collect::<Vec<_>>();
            let whole = convert(&input, rate, channels);
            for max in [1, 7, 64, 1000] {
                let mut r = Resampler::new(rate, channels);
                let mut out = Vec::new();
                let mut at = 0;
                while at < input.len() {
                    let len = (1 + lcg.below(max) as usize).min(input.len() - at);
                    r.push(&input[at..at + len], &mut out);
                    at += len;
                }
                r.finish(&mut out);
                assert_eq!(out, whole, "{rate} Hz, {channels} ch, pieces up to {max}");
            }
        }
    }

    #[test]
    fn a_sine_keeps_its_frequency_and_level() {
        for rate in [48_000, 44_100, 8_000] {
            let out = convert(&sine(1_000.0, rate, 1.0, 0.8), rate, 1);
            let crossings = out
                .windows(2)
                .filter(|w| (w[0] < 0.0) != (w[1] < 0.0))
                .count();
            assert!(
                (1_990..=2_010).contains(&crossings),
                "{rate}: {crossings} crossings"
            );
            let peak = out.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            assert!((0.72..=0.81).contains(&peak), "{rate}: peak {peak}");
        }
    }

    #[test]
    fn the_recording_goes_to_any_device_rate_and_back() {
        let input = sine(440.0, SAMPLE_RATE, 0.5, 0.7);
        for out in [48_000u32, 44_100, 22_050, 16_000, 8_000] {
            let mut r = Resampler::between(SAMPLE_RATE, 1, out);
            let mut up = Vec::new();
            r.push(&input, &mut up);
            r.finish(&mut up);
            let exact = input.len() as f64 * f64::from(out) / f64::from(SAMPLE_RATE);
            assert!(
                (up.len() as f64 - exact).abs() <= 1.0,
                "{out}: {}",
                up.len()
            );
            let peak = up.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            assert!((0.65..=0.71).contains(&peak), "{out}: peak {peak}");
            let back = convert(&up, out, 1);
            assert!((back.len() as i64 - input.len() as i64).abs() <= 1, "{out}");
        }
        let mut same = Resampler::between(SAMPLE_RATE, 1, SAMPLE_RATE);
        let mut out = Vec::new();
        same.push(&input, &mut out);
        assert_eq!(out, input, "the same rate passes through");
        let mut triple = Resampler::between(16_000, 1, 48_000);
        let mut out = Vec::new();
        triple.push(&[0.0, 0.3], &mut out);
        triple.finish(&mut out);
        let want = [0.0, 0.1, 0.2, 0.3, 0.3, 0.3];
        assert_eq!(out.len(), want.len());
        assert!(
            out.iter().zip(want).all(|(a, b)| (a - b).abs() < 1e-6),
            "{out:?}"
        );
    }

    #[test]
    fn empty_input_gives_nothing() {
        for rate in [48_000, 16_000, 8_000] {
            assert!(convert(&[], rate, 2).is_empty());
        }
        let mut r = Resampler::new(48_000, 2);
        let mut out = Vec::new();
        r.push(&[0.5], &mut out);
        r.finish(&mut out);
        assert!(out.is_empty());
    }
}
