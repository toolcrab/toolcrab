# Performance rules for new code

The rules are grouped by where the code runs. Each names a place where the code already does it
right; copy that pattern. Why some well-known techniques are absent is in
[decisions.md](decisions.md).

## Realtime audio threads

This covers the tap's IO block, the equalizer, the channel mixdown, the resampler and the cpal
stream callbacks. A late buffer is an audible crackle, so the callback has a hard deadline.

**No allocation.** Allocate every buffer before the stream starts and reuse it. A buffer that
does not fit plays unfiltered instead of growing.
Example in the code: `TapEqualizer` in `toolcrab_platform/src/macos/tap.rs` owns a `scratch`
of `EQ_SCRATCH` samples made in `TapEqualizer::new`; `TapEqualizer::filter` returns either
that slice or the source itself, so a flat equalizer copies nothing.

**No lock that can block.** Share values through atomics. When the callback must reach state
behind a `Mutex`, it uses `try_lock` and skips the work when the lock is taken.
Example in the code: `TapMeter` in `toolcrab_platform/src/audio.rs` carries gain, balance,
peaks, the wanted curve (`eq_bands` plus `eq_generation`) and the counters as atomics; the
IO block takes the equalizer with `try_lock().ok()`.

**No logging and no syscalls in the callback.** Count instead, and let another thread read and
log the counts.
Example in the code: `TapMeter` counts `hot`, `limited`, `gaps`, `short` and `starved`
buffers; the audio service reads them as `TapCounters` and logs a line at most every
`COUNTERS_LOG_EVERY` (5 s), only when they grew.

**Fixed-size data in fixed-size arrays.** Per-band and per-channel state is an array sized by a
constant, not a `Vec`.
Example in the code: `EqCurve { bands: [Option<EqBand>; BANDS] }` in
`toolcrab_platform/src/equalizer.rs`, `eq_bands: [[AtomicU32; 4]; BANDS]` in `TapMeter`.

**Flat sample buffers and lock-free rings.** Move samples between threads through flat rings,
never as per-sample or per-chunk heap objects.
Example in the code: `rtrb` rings in `toolcrab_speech` (capture, playback, recorder); the
`TapMeter` sample ring, a `Box<[AtomicU32]>` of `SAMPLE_RING` samples.

**Gains glide between buffers.** A gain, balance or band change moves evenly over a span of
frames; it never jumps at a buffer edge.
Example in the code: `Mixdown::gliding` (no allocation, safe on the audio thread) followed by
`Mixdown::limiter`; `Equalizer::set` glides the filters to new gains, and every change glides
over `TAP_FADE`.

**Generic over the sample type, not `dyn`.** The per-sample code is monomorphised; trait objects
are called only at start and stop.
Example in the code: `build::<T>` per `SampleFormat` in `toolcrab_speech/src/capture_cpal.rs`.

Threads that feed audio but are not the callback (the read-aloud feeder, the recorder's writer)
should follow the same rules on their per-block path: reuse buffers instead of collecting a new
`Vec` per block.

## The GPUI thread

Render functions and event handlers run on the main thread. Anything slow there freezes every
window.

**No blocking work.** No file or network I/O, process spawn, D-Bus call or wait for a lock that
another thread holds for long. Send it to a service thread or the background executor and
apply the result in a GPUI task.
Example in the code: `cx.background_spawn` in `toolcrab/src/pill/act.rs`; services own their
threads and signal changes through a channel (ARCHITECTURE.md section 9).

**Cache what render would recompute.** Keep derived data (matching indexes, rows, a listing) in
the view and rebuild it only when the model or the query changes, not on every frame.
Example in the code: the clipboard popover list keeps `shown: Vec<usize>` and rebuilds it only
in `refresh` (`toolcrab_clipboard/src/ui/mod.rs`); the Ports view sets `ports_stale` when the
data changes and runs `refresh_ports` only then (`toolcrab_processes/src/ui/mod.rs`); the
dictation `Listing` is rebuilt only when `Rc::ptr_eq` says its source changed
(`toolcrab_dictation/src/ui/logic.rs`).

**Borrow, do not clone.** Render reads entries through indexes or a borrow of the service state.
It does not clone a whole list or snapshot each frame.
Example in the code: `read_snapshot(|s| ..)` on the dictation service
(`toolcrab_dictation/src/service/mod.rs`) lends the snapshot under the lock.

**Cut text to what is shown before you process it.** A clipboard entry can hold 1,000,000
characters. Take the characters or lines a row or card can show, then split, map or style them.
Example in the code: `one_line` stops at `PREVIEW_CHARS` (`toolcrab_clipboard/src/commands.rs`);
the dictation draft is cut to `TAIL_CHARS` (`toolcrab_dictation/src/ui/panel.rs`).

**Do the per-query work once per query.** Normalize the search query once, not once per entry.

**Poll only while visible.** Samplers run under a lease that each draw renews; redraw timers end
when their view is gone; bursts of updates are merged.
Example in the code: `keep_sampling` on the processes and monitor services
(`toolcrab_core::lease`); `toolcrab_ui/src/follow.rs` updates at most once per `UPDATE_GAP`.

## Data and collections

**Entry API.** Use `entry(..).or_default()` / `or_insert_with(..)` instead of `contains_key`
followed by `insert` and `get_mut`. On a path that repeats (a poll tick, a render),
`entry(key.clone())` allocates the key even when it exists; call `get_mut` first and clone the
key only for a new entry.
Example in the code: process grouping in `rows` (`toolcrab_processes/src/service/list.rs`).

**`sort_by_cached_key` when the key allocates.** A comparator that calls `to_lowercase` allocates
twice per comparison. Compute one key per item.
Example in the code: the app list sort in `toolcrab_platform/src/audio.rs` and the mixer list in
`toolcrab_audio/src/ui/logic.rs`.

**Top-N with `select_nth_unstable_by`.** To keep the first `n` of many rows, partition with
`select_nth_unstable_by(n, cmp)`, then sort only `[..n]`. It panics when `n >= len`, so guard
with `if n < rows.len()`.

**No needless `collect`.** Iterate directly when the result is only counted, tested or looped
over. CI's clippy (`-D warnings`) catches the obvious cases.

**Borrow in loops.** Pass `&str` and slices; do not call `clone` or `to_string` per item to read
a value.

**One write per record.** Build a record or response in memory and send it with one
`write_all`, or wrap a stream of small writes in a `BufWriter` and `flush` it. Do not buffer the
app log: buffered lines are lost on a crash.
Example in the code: `WavSink` packs samples into one reused byte buffer and writes it in one
call (`toolcrab_speech/src/wav.rs`); the log writers in `toolcrab/src/app_log.rs` and
`toolcrab/src/agent_log.rs` write each line with one `write_all`.

**One `BufReader` for the life of a stream.** A new `BufReader` per read drops the bytes the old
one had buffered.
Example in the code: the IPC server reads each connection through one `BufReader`
(`toolcrab_ipc/src/server.rs`).

**`swap_remove` when order does not matter.** Use it to drop an item from the middle of an
unordered `Vec`. Lists with an order (history newest first, sorted rows) keep `remove`.
Example in the code: `swap_remove` in `toolcrab/src/quick.rs` and the dictation service.

**Shared frozen data as `Arc<[T]>`.** Data that never grows and is read by several owners is a
shared slice, so a reader clones a pointer.
Example in the code: `texts: Arc<[UnitText]>` in `toolcrab_read_aloud/src/service/read.rs`.

**Enums sent at a high rate stay small.** `clippy::large_enum_variant` is on through CI; check
`size_of` when you add such an enum.

## Threads and waiting

**Park when nothing can happen.** A thread that waits for an event blocks on a channel, a
`Condvar` or `thread::park()` and is woken by the event. A short timed poll (`park_timeout` of a
few ms) is only for a state that changes without a wake, such as a counter written by an audio
callback.
Example in the code: the timer's waiter thread sleeps on a `Condvar` until the nearest end
(`toolcrab_timer/src/service/mod.rs`); `Lease::wait_for_lease` in `toolcrab_core::lease`.

**Check a cancel flag often.** Split long work into batches small enough that cancel and quit
take effect promptly on the slowest supported machine (a CPU-only build), not only on a GPU.

**Never join a worker on the UI thread without a bound.** Signal it to stop and let it finish on
its own, or wait with a deadline. An unbounded `join` on the main thread freezes the app for as
long as the worker's current step takes.
