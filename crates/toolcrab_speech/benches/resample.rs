//! The resampler on the block each caller feeds it: `cargo bench -p toolcrab_speech --bench
//! resample`. Budget: the block's own duration (named in each bench).

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use toolcrab_speech::resample::Resampler;

/// `frames` interleaved frames of `channels`: a fixed pseudo-random sequence.
fn signal(frames: usize, channels: u16) -> Vec<f32> {
    let mut seed = 0x2545_f491_u32;
    (0..frames * usize::from(channels))
        .map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1 << 24) as f32 - 0.5
        })
        .collect()
}

fn push(c: &mut Criterion) {
    let mut group = c.benchmark_group("resampler push");
    for (name, rate, channels, out, frames) in [
        // The recorder: device capture to 16 kHz, what arrives in one 50 ms tick.
        ("48 kHz stereo to 16 kHz, 50 ms", 48_000, 2, 16_000, 2_400),
        // Playback of a recording: one 50 ms block to the device rate.
        ("16 kHz to 48 kHz, 50 ms", 16_000, 1, 48_000, 800),
        // Read aloud: one 20 ms block of speech to the device rate.
        ("24 kHz to 48 kHz, 20 ms", 24_000, 1, 48_000, 480),
    ] {
        let input = signal(frames, channels);
        let mut resampler = Resampler::between(rate, channels, out);
        let mut output = Vec::new();
        group.bench_function(name, |b| {
            b.iter(|| {
                output.clear();
                resampler.push(black_box(&input), &mut output);
                black_box(&output);
            })
        });
    }
    group.finish();
}

criterion_group!(benches, push);
criterion_main!(benches);
