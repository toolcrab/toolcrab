# pulse-native

A pure-Rust client for the PulseAudio native protocol, with no dependencies beyond `std` and
no `unsafe`. It talks to PulseAudio and to PipeWire's `pipewire-pulse` without `libpulse`.

What it does today:

- connect over the local Unix socket (`$PULSE_SERVER`, `$PULSE_RUNTIME_PATH`, `$XDG_RUNTIME_DIR`)
  with cookie authentication;
- read the server info, the sinks and the sink inputs;
- record PCM from a source, or from a single sink input (`direct_on_input`, like
  `parec --monitor-stream=<index>`).

```rust,no_run
use pulse_native::{RecordParams, RecordStream, SampleFormat, SampleSpec, Source};

fn main() -> pulse_native::Result<()> {
    let mut conn = pulse_native::connect("my-app")?;
    let input = conn.sink_inputs()?.into_iter().next().expect("something plays");
    let sink = conn.sinks()?.into_iter().find(|s| s.index == input.sink).unwrap();

    let spec = SampleSpec { format: SampleFormat::S16Le, channels: 1, rate: 32000 };
    let mut params = RecordParams::new(Source::Index(sink.monitor_source.unwrap()), spec);
    params.direct_on_input = Some(input.index);
    // One connection per record stream.
    let mut stream = RecordStream::open(pulse_native::connect("my-app meter")?, &params)?;
    let pcm = stream.read()?; // s16le samples of that one application
    println!("{} bytes", pcm.len());
    Ok(())
}
```

See `examples/meters.rs` for per-application peak meters.

## Supported servers

- PulseAudio 12 and later (protocol version 32 and later)
- PipeWire's `pipewire-pulse` (reports protocol version 35)

The codec and the generic `Connection<S: Read + Write>` build on every platform; the socket
discovery and `connect` helpers are Unix only. Shared memory and memfd transport are not used.

## Status

0.1: the API may change. Volume, mute, move, defaults, sources and subscriptions are not
covered yet.

## License

MIT OR Apache-2.0
