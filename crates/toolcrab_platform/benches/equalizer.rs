//! One tapped app's equalizer on one buffer, on the audio thread:
//! `cargo bench -p toolcrab_platform --bench equalizer`. Budget: 512 frames last 10.7 ms at
//! 48 kHz and 5.3 ms at 96 kHz.

use std::hint::black_box;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use toolcrab_platform::equalizer::{BANDS, EqGains, Equalizer};

const FRAMES: usize = 512;
const CURVE: EqGains = EqGains([6.0, 4.5, 3.0, -2.0, -4.0, -3.0, 1.5, 3.0, 5.0, -6.0]);
const OTHER: EqGains = EqGains([-3.0, 2.0, 5.0, 4.0, -1.5, 2.5, -4.0, -2.0, 1.0, 3.0]);

/// Stereo, interleaved: a sine sweep left, a fixed pseudo-random sequence right.
fn signal(rate: f32) -> Vec<f32> {
    let mut seed = 0x2545_f491_u32;
    (0..FRAMES)
        .flat_map(|frame| {
            let t = frame as f32 / rate;
            let sweep = 0.5 * (std::f32::consts::TAU * (100.0 + 20_000.0 * t) * t).sin();
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = (seed >> 8) as f32 / (1 << 24) as f32 - 0.5;
            [sweep, noise]
        })
        .collect()
}

fn process(c: &mut Criterion) {
    let mut group = c.benchmark_group("equalizer process 512 stereo");
    for (name, gains, rate) in [
        ("flat 48 kHz", EqGains([0.0; BANDS]), 48_000.0),
        ("10 bands 48 kHz", CURVE, 48_000.0),
        ("10 bands 96 kHz", CURVE, 96_000.0),
    ] {
        let input = signal(rate);
        let mut output = vec![0.0_f32; input.len()];
        let mut equalizer = Equalizer::tuned(gains.into(), rate);
        group.bench_function(name, |b| {
            b.iter(|| equalizer.process(black_box(&input), 2, black_box(&mut output)))
        });
    }
    let input = signal(48_000.0);
    let mut output = vec![0.0_f32; input.len()];
    group.bench_function("10 bands 48 kHz, gliding after set", |b| {
        b.iter_batched_ref(
            || {
                let mut equalizer = Equalizer::tuned(CURVE.into(), 48_000.0);
                equalizer.set(OTHER.into(), 48_000.0);
                equalizer
            },
            |equalizer| equalizer.process(black_box(&input), 2, black_box(&mut output)),
            BatchSize::SmallInput,
        )
    });
    group.finish();
}

fn set(c: &mut Criterion) {
    c.bench_function("equalizer set/boost curve 48 kHz", |b| {
        b.iter_batched_ref(
            || Equalizer::tuned(OTHER.into(), 48_000.0),
            |equalizer| equalizer.set(black_box(CURVE.into()), black_box(48_000.0)),
            BatchSize::SmallInput,
        )
    });
}

criterion_group!(benches, process, set);
criterion_main!(benches);
