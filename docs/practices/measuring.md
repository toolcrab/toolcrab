# Measuring

Measure before you optimise and again after, with the same tool and input. A performance PR
states the number before and after (time, allocations, size or wake-ups) and how it was taken.

## Which tool for which question

| Question | Tool |
| --- | --- |
| How fast is one pure function (equalizer, resampler, search, text split)? | A criterion bench (below) |
| Where does the running app spend CPU (a render, a glide, the mixer tick)? | macOS: Instruments Time Profiler. Linux: `perf record` / `perf report` |
| How much does a path allocate? | macOS: Instruments Allocations. Linux: heaptrack |
| How often does an idle thread wake? | Activity Monitor's Idle Wake Ups column, or `sudo powermetrics --samplers tasks` |
| How long does a CLI or IPC command take? | `hyperfine`, only for the CLI path, for example `hyperfine 'toolcrab clipboard list --limit 5'` with the app running. It cannot time the GUI or an audio thread |
| Why is the build slow? | `cargo build -p toolcrab --timings` (clean, then after touching one crate) |
| What makes the binary big? | `cargo bloat --release --crates -n 20`, plus `ls -l target/release/toolcrab` |
| Why does a tap crackle? | The tap counters in the log and `TOOLCRAB_TAP_DUMP` (below) |

Profile an optimized build: a debug build's timings are not representative.
`scripts/bundle.sh --optimized` puts release-profile binaries in the debug bundle for checks of
speed and audio. `cargo flamegraph` on macOS needs dtrace and root; Instruments or samply are
simpler there.

A temporary `Instant` timer log around one function is a fine first measurement in the app.
Remove it before the PR.

## Audio: tap counters and the tap dump

Each macOS volume tap counts, on its audio thread, buffers that are `hot` (input above full
scale), `limited` (lowered by the limiter), `gaps` (an IO cycle that did not start where the last
one ended), `short` (input and output frame counts differ) and `starved` (input ends in exact
zeros after sound). The audio service logs them as one `tap: <app>: …` info line when they grew,
at most every 5 s per tap (`TapCounters`, `COUNTERS_LOG_EVERY`). Compare the counts before and
after a change with the same playback.

`TOOLCRAB_TAP_DUMP=<existing directory>` makes each new volume tap keep its last 12 s (at 48 kHz)
of raw input and played output (channel 0) and its last IO cycles in rings, written to that
directory every 15 s and when the tap closes (`toolcrab_platform/src/macos/tap_dump.rs`).
`TOOLCRAB_TAP_DRIFT=on|off` overrides drift compensation of the tap's aggregate device. Both are
read once per tap as it starts.

The budget for one 512-frame buffer at 48 kHz is 10.7 ms; equalizer and mixdown cost must stay
far below it.

## Cargo profiles

`Cargo.toml` sets two profiles; everything else is Cargo's defaults. CI sets
`CARGO_PROFILE_DEV_DEBUG=0`, which overrides the dev setting there.

```toml
[profile.dev]
debug = "line-tables-only"

[profile.profiling]
inherits = "release"
debug = "line-tables-only"
```

`line-tables-only` keeps file and line in panics and crash backtraces and cuts link time and
disk use. Build the profiling binary with `cargo build --profile profiling -p toolcrab`; the
shipped release profile stays as it is. Do not change `opt-level`, `strip` or `panic` in release
(see [decisions.md](decisions.md)).

## Benchmarks

Benches use criterion as a dev-dependency of the crate that owns the function; the first ones,
clipboard card previews and search, run with `cargo bench -p toolcrab_clipboard`; the equalizer
with `cargo bench -p toolcrab_platform --bench equalizer` and the resampler with
`cargo bench -p toolcrab_speech --bench resample`. A quick
one-off timing can still be an `#[ignore]` test with `std::time::Instant` and
`std::hint::black_box`, run with `cargo test --release -- --ignored`.

A bench lives in the crate that owns the function. In that crate's `Cargo.toml`:

```toml
[dev-dependencies]
criterion = "0.8"

[[bench]]
name = "equalizer"
harness = false
```

`benches/equalizer.rs`:

```rust
//! Cost of one equalizer buffer: 512 stereo frames at 48 kHz.

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use toolcrab_platform::equalizer::{BANDS, EqGains, Equalizer};

fn process(c: &mut Criterion) {
    let mut equalizer = Equalizer::tuned(EqGains([6.0; BANDS]).into(), 48_000.0);
    let input = vec![0.25_f32; 512 * 2];
    let mut output = vec![0.0_f32; input.len()];
    c.bench_function("equalizer process 512 stereo", |b| {
        b.iter(|| equalizer.process(black_box(&input), 2, black_box(&mut output)))
    });
}

criterion_group!(benches, process);
criterion_main!(benches);
```

Run `cargo bench -p toolcrab_platform --bench equalizer` before and after the change. Criterion
keeps the last result and prints the change against it. Use `black_box` on inputs and outputs so
the compiler cannot remove the measured work. Bench synthetic inputs that hit the costly case
(a 1,000,000-character line for a text preview, many large entries for search).
