# pulse-native

A pure-Rust client for the PulseAudio native protocol, with no dependencies beyond `std` and
no `unsafe`. It talks to PulseAudio and to PipeWire's `pipewire-pulse` without `libpulse`.

## Features

- connect over the local Unix socket (`$PULSE_SERVER`, `$PULSE_RUNTIME_PATH`,
  `$XDG_RUNTIME_DIR`) with cookie authentication, optionally with a handshake timeout;
- read the server info, sinks, sources (including monitors), sink inputs, source outputs and
  clients, or a single sink, source or sink input;
- set the volume (per channel) and mute of sinks, sources and sink inputs, by index or name;
  move a sink input to another sink; set the default sink and source;
- subscribe to change events, decoded into facility, kind and index;
- record PCM from a source, or from a single sink input (`direct_on_input`, like
  `parec --monitor-stream=<index>`);
- wait for events or audio with a timeout without losing a half-received packet, and stop a
  blocked reader from another thread;
- volume helpers: percent, linear gain (the protocol's cubic mapping), uniform channel volumes.

Calls are blocking; there is no event loop and no background thread.

## Examples

List what is playing:

```rust,no_run
fn main() -> pulse_native::Result<()> {
    let mut conn = pulse_native::connect("my-app")?;
    for input in conn.sink_inputs()? {
        println!(
            "#{} {} at {:.0}%{}",
            input.index,
            input.properties.application_name().unwrap_or(&input.name),
            input.volume.max().percent(),
            if input.muted { " (muted)" } else { "" }
        );
    }
    Ok(())
}
```

Set a sink input to 50 % on every channel:

```rust,no_run
use pulse_native::{ChannelVolume, Volume};

fn main() -> pulse_native::Result<()> {
    let mut conn = pulse_native::connect("my-app")?;
    let input = conn.sink_inputs()?.into_iter().next().expect("something plays");
    let volume = ChannelVolume::uniform(input.sample_spec.channels, Volume::from_percent(50.0));
    conn.set_sink_input_volume(input.index, &volume)?;
    Ok(())
}
```

Meter one application:

```rust,no_run
use std::time::Duration;
use pulse_native::{RecordParams, RecordStream, SampleFormat, SampleSpec, Source};

fn main() -> pulse_native::Result<()> {
    let mut conn = pulse_native::connect("my-app")?;
    let input = conn.sink_inputs()?.into_iter().next().expect("something plays");
    let monitor = conn.sink(input.sink)?.monitor_source.expect("sinks have monitors");

    let spec = SampleSpec { format: SampleFormat::S16Le, channels: 1, rate: 32000 };
    let mut params = RecordParams::new(Source::Index(monitor), spec);
    params.direct_on_input = Some(input.index);
    // One connection per record stream.
    let mut stream = RecordStream::open(pulse_native::connect("my-app meter")?, &params)?;
    if let Some(pcm) = stream.read_timeout(Duration::from_millis(200))? {
        let peak = pcm.chunks_exact(2).map(|s| i16::from_le_bytes([s[0], s[1]]).unsigned_abs()).max();
        println!("peak {:?}", peak);
    }
    Ok(())
}
```

More in `examples/`: `list` (devices and streams), `watch` (prints change events for 30 s)
and `meters` (live per-application peaks). All three are read-only.

## Supported servers

- PulseAudio speaking protocol version 32 and later
- PipeWire's `pipewire-pulse` (reports protocol version 35)

Servers older than protocol version 32 are refused at the handshake with `Error::Version`.
The codec and the generic `Connection<S: Read + Write>` build on every platform; the socket
discovery, `connect` and the shutdown handle are Unix only. Shared memory and memfd transport
are not used.

## Status

0.1: the API may change. Cards, modules, playback streams and the sample cache are not covered.

## License

MIT OR Apache-2.0
