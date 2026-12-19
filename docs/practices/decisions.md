# Performance decisions

What the project does about well-known Rust performance techniques, as of 0.4.1. The rules for
new code are in [performance.md](performance.md); how to measure is in
[measuring.md](measuring.md). Update a row when its status changes.

## Applied or planned

| Technique | Where | Status |
| --- | --- | --- |
| No allocation, no blocking lock in audio callbacks; atomics between threads | `TapMeter`, `TapEqualizer`, `Mixdown` in `toolcrab_platform` | in the code |
| Flat sample rings instead of per-sample objects | `rtrb` rings in `toolcrab_speech`, `TapMeter` ring, `tap_dump` rings | in the code |
| One sample buffer plus offsets instead of several lists | `Unit` (samples, sentence starts) in `toolcrab_speech/src/speech_player.rs` | in the code |
| `Box<[T]>` / `Arc<[T]>` for data that never grows | `TapMeter` ring, `Arc<[UnitText]>` in read-aloud | in the code |
| Generics instead of `dyn` on per-sample paths | `build::<T>` in `capture_cpal.rs`; `biquad` and `spectrum::Analyzer` are generic | in the code |
| Counters instead of guesses for audio problems | `TapCounters`, `TOOLCRAB_TAP_DUMP` | in the code |
| Poll only while visible; merge update bursts | leases (`toolcrab_core::lease`), `toolcrab_ui/src/follow.rs` | in the code |
| Cache derived lists, rebuild on change | clipboard popover `shown`, Ports view `ports_stale`, dictation `Listing` | in the code |
| Cut text before processing | `one_line` / `PREVIEW_CHARS`, `TAIL_CHARS` | in the code |
| Entry API, `sort_by_cached_key`, `swap_remove`, one `BufReader` per stream | see performance.md | in the code |
| One write per record instead of many small writes | `WavSink`, app and agent logs, IPC responses | in the code |
| Large enum variants rejected | `clippy::large_enum_variant` through `-D warnings` in CI | in the code |
| Release builds for everything shipped | `packaging/`, `scripts/bundle.sh --release` | in the code |
| Clipboard cards: cut the preview to what a card shows, compute the card content once, cache matching indexes as the popover list does | `card_lines_styled`, `card_content` in `toolcrab_clipboard/src/ui/cards_logic.rs`; `ClipboardCards::shown`, made by `shown_cards` | in the code |
| Clipboard search: normalize the query once per search | `matches` in `toolcrab_clipboard/src/service/search.rs` | in the code |
| `[profile.dev] debug = "line-tables-only"` (smaller dev builds; panics keep file and line) | `Cargo.toml` | in the code |
| `[profile.profiling] inherits = "release"` with line tables, for profilers | `Cargo.toml` | in the code |
| First criterion benches: `card_lines_styled` and clipboard search | `toolcrab_clipboard/benches/previews.rs` (`cargo bench -p toolcrab_clipboard`) | in the code |
| Criterion benches of `Equalizer::process` and `Resampler::push` | `toolcrab_platform/benches/equalizer.rs` (`cargo bench -p toolcrab_platform --bench equalizer`), `toolcrab_speech/benches/resample.rs` (`cargo bench -p toolcrab_speech --bench resample`) | in the code |
| Paused read-aloud feeder waits up to 1 s instead of waking every 10 ms (each change wakes it; an output error is seen within the second) | `PAUSED_TICK`, feeder loop in `speech_player.rs` | in the code |
| CI saves the Rust cache only from `main` (`save-if`), to stay under the 10 GB cache limit | `.github/workflows/ci.yml`, `release.yml` | in the code |

## Later

| Change | Why it waits | What would trigger it |
| --- | --- | --- |
| Processes view: cache rows like the Ports view; `Arc` or a borrowed snapshot instead of a deep clone per render | Sub-millisecond today; renders come every 2 s and on input | A profile that shows the Processes render in frame time |
| `top()`: `select_nth_unstable_by` plus one lowercase key per row | Few hundred grouped rows, cold path; gain unmeasured | The same profile, or a bench of `top` |
| Process grouping: check `done` before `leader_of`, a `HashSet` for members | Real groups are tens of processes, well under 1 ms | A bench of `rows` with large groups |
| Mixer 80 ms tick: read only levels, look values up under each lock instead of cloning service maps; `get_mut` before `entry(key.clone())` | Maps hold `Arc`s and a few dozen entries; the split must keep `audible` working | An Instruments trace of the main thread with the mixer open |
| Feeder threads: reuse a buffer instead of a new `Vec` per block (`stretch_block`, `read_range`) | Not on the callback; cost unmeasured | A bench or trace of the feeder |
| HAL listener sends bits of what changed, so the watcher skips device lists | The watcher already merges bursts | A trace that shows the watcher re-reading often |
| Copy on select reads the clipboard before taking the write-mark lock | Delicate own-write logic; a freeze needs a timing overlap | A measured stall with a large image on the clipboard |
| Windows: keep one UI Automation object per thread instead of one per selection read | Once per gesture, a few ms | Selection reads that run out of their time budget |
| `[profile.release] lto = "thin"`; `codegen-units = 1` in a dist-only profile | Longer release builds; the hot audio code is already crate-local or generic | Binary size, CI time and the equalizer bench measured before and after |
| `[profile.dev.package."*"] opt-level = 2` | Slower clean builds and CI on a cache miss; speedup unmeasured | A dev build that is too slow to check by hand |
| A per-entry normalized search haystack in the clipboard model | Matters only with several very large entries | A bench of search over large entries after the query fix |

## Not used here

Do not propose these again unless the stated reason stops being true.

| Technique | Reason |
| --- | --- |
| Partitioning hash maps to fit CPU caches | No table is large enough: the largest hold hundreds to low thousands of items; equalizer state and the spectrum tables fit in L1/L2 |
| `Option<NonZero*>` niches | No type with optional integers exists in millions of instances; atomics use sentinels because `Option` cannot be atomic |
| `SmallVec` | No hot path builds many short `Vec`s; fixed-size data is already in arrays; it would be a new dependency |
| Rayon / DashMap | Audio work is serial per stream and a pool would add jitter; UI data is hundreds of items; heavy work already has its own threads |
| Cache-line padded counters (`#[repr(align(128))]`) | `TapMeter` atomics are written about once per buffer and read at UI rate; re-check if a per-sample shared counter is added |
| `Box<str>` / bit flags in history records and other structs | Hundreds of records whose Strings dwarf the saved bytes; the cost is cloning, which indexes fix |
| Reordering fields of `#[repr(C)]` structs | They mirror C and Objective-C layouts and must keep the declared order; `repr(Rust)` already reorders |
| `binary_search` on sorted data | Linear lookups run over small word lists or a few hundred ids; bigger tables are maps |
| `Cow` returns | `TapEqualizer::filter` already returns a borrowed slice; the UI cost is repeated work, which caching fixes |
| `#[inline]` by hand | Per-sample code is in the caller's crate or generic |
| Nightly `-Z threads`, Cranelift backend | The toolchain is pinned to stable (`rust-toolchain.toml`, required by GPUI) |
| `opt-level = "s"` / `"z"` | The equalizer and resampler run per audio buffer and need opt-level 3; most of the binary is native C++ that a Rust opt-level does not shrink |
| `strip = true` | Crash reports print `Backtrace::force_capture()` (`toolcrab/src/crash.rs`), which needs symbol names; Cargo's default already strips debug info in release |
| `panic = "abort"` | `catch_unwind` guards FFI callbacks (for example `macos/hotkey.rs`, `toolcrab_tts/src/process.rs`), and a panicking thread must not end the app |
| dhat and a custom global allocator | A new dependency and a build change; Instruments Allocations and heaptrack give the same view |
| tracing, tokio-console | There is no tokio runtime; async work runs on GPUI's executor and logging uses the `log` crate |
