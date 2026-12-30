//! A pure-Rust, dependency-free client for the PulseAudio native protocol.
//!
//! It talks to PulseAudio and to PipeWire's `pipewire-pulse` over a blocking byte stream:
//! list devices, streams and clients; change volumes, mute, defaults and routing; subscribe
//! to change events; and record PCM from a source or from a single sink input.
//!
//! ```no_run
//! # #[cfg(unix)]
//! # fn main() -> pulse_native::Result<()> {
//! use pulse_native::{RecordParams, RecordStream, SampleFormat, SampleSpec, Source};
//!
//! let mut conn = pulse_native::connect("example")?;
//! let input = conn.sink_inputs()?.into_iter().next().expect("something is playing");
//! let sink = conn.sinks()?.into_iter().find(|s| s.index == input.sink).expect("its sink");
//!
//! let spec = SampleSpec { format: SampleFormat::S16Le, channels: 1, rate: 32000 };
//! let mut params = RecordParams::new(Source::Index(sink.monitor_source.unwrap()), spec);
//! params.direct_on_input = Some(input.index);
//! let mut stream = RecordStream::open(pulse_native::connect("example meter")?, &params)?;
//! let chunk = stream.read()?;
//! println!("{} bytes from {:?}", chunk.len(), input.properties.application_name());
//! # Ok(())
//! # }
//! # #[cfg(not(unix))]
//! # fn main() {}
//! ```
//!
//! Calls are blocking and single-threaded: each [`Connection`] waits for the reply of one
//! request at a time and queues what the server sends meanwhile. Use one connection per
//! [`RecordStream`]. To wait with a limit, use [`Connection::next_event_timeout`] or
//! [`RecordStream::read_timeout`]; to stop a reader on another thread, see the `unix` module.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod connection;
mod error;
pub mod frame;
mod introspect;
mod stream;
mod subscribe;
pub mod tagstruct;
#[cfg(test)]
mod test_util;
#[cfg(unix)]
pub mod unix;

pub use connection::{
    COOKIE_LEN, Connection, Event, MAX_QUEUED_EVENTS, MIN_PROTOCOL_VERSION, MIN_TIMEOUT,
    PROTOCOL_VERSION, ReadTimeout, command,
};
pub use error::{Error, Result, ServerError};
pub use introspect::{
    ClientInfo, DeviceId, DeviceState, PortInfo, ServerInfo, SinkInfo, SinkInputInfo, SourceInfo,
    SourceOutputInfo,
};
pub use stream::{RecordParams, RecordStream, Source};
pub use subscribe::{ChangeKind, Facility, SubscriptionEvent, SubscriptionMask};
pub use tagstruct::{
    ChannelMap, ChannelVolume, FormatInfo, Proplist, SampleFormat, SampleSpec, Volume,
};
#[cfg(unix)]
pub use unix::{connect, connect_timeout};
