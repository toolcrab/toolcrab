//! Read-only information about the server, its sinks and its sink inputs.

use crate::error::Result;
use crate::tagstruct::{
    ChannelMap, ChannelVolume, FormatInfo, Proplist, SampleSpec, TagReader, Volume,
};

/// What [`crate::Connection::server_info`] returns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerInfo {
    /// Server implementation, e.g. "pulseaudio" or "PulseAudio (on PipeWire 1.2.0)".
    pub server_name: Option<String>,
    /// Server version string.
    pub server_version: Option<String>,
    /// User the server runs as.
    pub user_name: Option<String>,
    /// Host the server runs on.
    pub host_name: Option<String>,
    /// Default sample spec.
    pub sample_spec: SampleSpec,
    /// Name of the default sink.
    pub default_sink_name: Option<String>,
    /// Name of the default source.
    pub default_source_name: Option<String>,
    /// Random cookie identifying this server instance.
    pub cookie: u32,
    /// Default channel map.
    pub channel_map: ChannelMap,
}

/// Run state of a sink. Codes outside the known three (pipewire-pulse sends -1, -2 and -3,
/// for example) are kept as `Unknown`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SinkState {
    /// Playing.
    Running,
    /// Open but nothing plays.
    Idle,
    /// Suspended (device closed).
    Suspended,
    /// Any other code.
    Unknown(i32),
}

impl SinkState {
    /// Decodes the wire value (a `u32` carrying a signed code).
    pub fn from_code(code: u32) -> Self {
        match code as i32 {
            0 => SinkState::Running,
            1 => SinkState::Idle,
            2 => SinkState::Suspended,
            other => SinkState::Unknown(other),
        }
    }
}

/// A port (jack, speaker, ...) of a device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortInfo {
    /// Port name.
    pub name: String,
    /// Human-readable description.
    pub description: Option<String>,
    /// Higher is preferred.
    pub priority: u32,
    /// Raw availability code (0 unknown, 1 no, 2 yes; other codes are kept).
    pub available: u32,
    /// Ports sharing a group share one jack-detection state.
    pub availability_group: Option<String>,
    /// Raw port type code (protocol 34 and later, else 0).
    pub port_type: u32,
}

/// An output device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SinkInfo {
    /// Sink index.
    pub index: u32,
    /// Sink name.
    pub name: String,
    /// Human-readable description.
    pub description: Option<String>,
    /// Sample spec.
    pub sample_spec: SampleSpec,
    /// Channel map.
    pub channel_map: ChannelMap,
    /// Module that owns the sink.
    pub owner_module: Option<u32>,
    /// Per-channel volume.
    pub volume: ChannelVolume,
    /// Whether the sink is muted.
    pub muted: bool,
    /// Index of the monitor source (records what the sink plays).
    pub monitor_source: Option<u32>,
    /// Name of the monitor source.
    pub monitor_source_name: Option<String>,
    /// Current latency in microseconds.
    pub latency_usec: u64,
    /// Driver name.
    pub driver: Option<String>,
    /// Raw sink flag bits.
    pub flags: u32,
    /// Properties.
    pub properties: Proplist,
    /// Configured latency in microseconds.
    pub configured_latency_usec: u64,
    /// Volume at which the hardware is at 0 dB.
    pub base_volume: Volume,
    /// Run state.
    pub state: SinkState,
    /// Number of hardware volume steps (0 when the volume is software only).
    pub volume_steps: u32,
    /// Card the sink belongs to.
    pub card: Option<u32>,
    /// Ports.
    pub ports: Vec<PortInfo>,
    /// Name of the active port.
    pub active_port: Option<String>,
    /// Supported formats.
    pub formats: Vec<FormatInfo>,
}

/// A playback stream of an application, connected to a sink.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SinkInputInfo {
    /// Sink input index.
    pub index: u32,
    /// Stream name.
    pub name: String,
    /// Module that owns the stream.
    pub owner_module: Option<u32>,
    /// Client that owns the stream.
    pub client: Option<u32>,
    /// Sink the stream plays to.
    pub sink: u32,
    /// Sample spec.
    pub sample_spec: SampleSpec,
    /// Channel map.
    pub channel_map: ChannelMap,
    /// Per-channel volume.
    pub volume: ChannelVolume,
    /// Buffer latency in microseconds.
    pub buffer_latency_usec: u64,
    /// Sink latency in microseconds.
    pub sink_latency_usec: u64,
    /// Resampling method.
    pub resample_method: Option<String>,
    /// Driver name.
    pub driver: Option<String>,
    /// Whether the stream is muted.
    pub muted: bool,
    /// Properties (see the typed getters on [`Proplist`]).
    pub properties: Proplist,
    /// Whether the stream is paused.
    pub corked: bool,
    /// Whether the stream has a volume at all.
    pub has_volume: bool,
    /// Whether the volume can be changed.
    pub volume_writable: bool,
    /// Stream format.
    pub format: FormatInfo,
}

pub(crate) fn parse_server_info(r: &mut TagReader<'_>, _version: u16) -> Result<ServerInfo> {
    Ok(ServerInfo {
        server_name: r.read_string()?,
        server_version: r.read_string()?,
        user_name: r.read_string()?,
        host_name: r.read_string()?,
        sample_spec: r.read_sample_spec()?,
        default_sink_name: r.read_string()?,
        default_source_name: r.read_string()?,
        cookie: r.read_u32()?,
        channel_map: r.read_channel_map()?,
    })
}

pub(crate) fn parse_sink_info(r: &mut TagReader<'_>, version: u16) -> Result<SinkInfo> {
    let index = r.read_u32()?;
    let name = r.read_string_or_empty()?;
    let description = r.read_string()?;
    let sample_spec = r.read_sample_spec()?;
    let channel_map = r.read_channel_map()?;
    let owner_module = r.read_index()?;
    let volume = r.read_cvolume()?;
    let muted = r.read_bool()?;
    let monitor_source = r.read_index()?;
    let monitor_source_name = r.read_string()?;
    let latency_usec = r.read_usec()?;
    let driver = r.read_string()?;
    let flags = r.read_u32()?;
    let properties = r.read_proplist()?;
    let configured_latency_usec = r.read_usec()?;
    let base_volume = r.read_volume()?;
    let state = SinkState::from_code(r.read_u32()?);
    let volume_steps = r.read_u32()?;
    let card = r.read_index()?;
    let port_count = r.read_u32()?;
    let mut ports = Vec::new();
    for _ in 0..port_count {
        let name = r.read_string_or_empty()?;
        let description = r.read_string()?;
        let priority = r.read_u32()?;
        let available = r.read_u32()?;
        let (availability_group, port_type) = if version >= 34 {
            (r.read_string()?, r.read_u32()?)
        } else {
            (None, 0)
        };
        ports.push(PortInfo {
            name,
            description,
            priority,
            available,
            availability_group,
            port_type,
        });
    }
    let active_port = r.read_string()?;
    let format_count = r.read_u8()?;
    let formats = (0..format_count)
        .map(|_| r.read_format_info())
        .collect::<Result<_>>()?;
    Ok(SinkInfo {
        index,
        name,
        description,
        sample_spec,
        channel_map,
        owner_module,
        volume,
        muted,
        monitor_source,
        monitor_source_name,
        latency_usec,
        driver,
        flags,
        properties,
        configured_latency_usec,
        base_volume,
        state,
        volume_steps,
        card,
        ports,
        active_port,
        formats,
    })
}

pub(crate) fn parse_sink_input_info(r: &mut TagReader<'_>, _version: u16) -> Result<SinkInputInfo> {
    Ok(SinkInputInfo {
        index: r.read_u32()?,
        name: r.read_string_or_empty()?,
        owner_module: r.read_index()?,
        client: r.read_index()?,
        sink: r.read_u32()?,
        sample_spec: r.read_sample_spec()?,
        channel_map: r.read_channel_map()?,
        volume: r.read_cvolume()?,
        buffer_latency_usec: r.read_usec()?,
        sink_latency_usec: r.read_usec()?,
        resample_method: r.read_string()?,
        driver: r.read_string()?,
        muted: r.read_bool()?,
        properties: r.read_proplist()?,
        corked: r.read_bool()?,
        has_volume: r.read_bool()?,
        volume_writable: r.read_bool()?,
        format: r.read_format_info()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Error;
    use crate::connection::command;
    use crate::tagstruct::{SampleFormat, TagWriter};
    use crate::test_util::*;

    #[test]
    fn server_info_parses_every_field() {
        let mut conn = connected(35, reply(2, server_info_body));
        let info = conn.server_info().unwrap();
        assert_eq!(
            info.server_name.as_deref(),
            Some("PulseAudio (on PipeWire 1.2.7)")
        );
        assert_eq!(info.server_version.as_deref(), Some("15.0.0"));
        assert_eq!(info.user_name, None);
        assert_eq!(info.host_name.as_deref(), Some("box"));
        assert_eq!(info.sample_spec.rate, 48000);
        assert_eq!(info.default_sink_name.as_deref(), Some("speakers"));
        assert_eq!(info.default_source_name.as_deref(), Some("mic"));
        assert_eq!(info.cookie, 0xdead_beef);
        assert_eq!(info.channel_map, ChannelMap::stereo());
        let sent = sent_commands(&conn.get_ref().output);
        assert_eq!(sent[2].0, command::GET_SERVER_INFO);
        assert!(sent[2].2.is_empty());
    }

    #[test]
    fn server_info_ignores_trailing_fields_of_newer_servers() {
        let mut conn = connected(
            35,
            reply(2, |w| {
                server_info_body(w);
                w.put_string(Some("future field"));
            }),
        );
        assert!(conn.server_info().is_ok());
    }

    #[test]
    fn truncated_server_info_is_a_protocol_error() {
        let mut body = TagWriter::new();
        server_info_body(&mut body);
        let mut body = body.into_bytes();
        body.truncate(body.len() - 3);
        let mut conn = connected(
            35,
            control(command::REPLY, 2, |w| {
                w.put_u32(0);
            }),
        );
        assert!(matches!(conn.server_info(), Err(Error::Protocol(_))));
        assert!(parse_server_info(&mut TagReader::new(&body), 35).is_err());
    }

    #[test]
    fn sink_states_including_pipewire_negatives_parse() {
        for (code, want) in [
            (0u32, SinkState::Running),
            (1, SinkState::Idle),
            (2, SinkState::Suspended),
            (-1i32 as u32, SinkState::Unknown(-1)),
            (-2i32 as u32, SinkState::Unknown(-2)),
            (-3i32 as u32, SinkState::Unknown(-3)),
            (3, SinkState::Unknown(3)),
            (u32::MAX / 2, SinkState::Unknown(i32::MAX)),
        ] {
            let mut conn = connected(
                35,
                reply(2, |w| {
                    sink_body(w, 1, code, 35);
                }),
            );
            let sinks = conn.sinks().unwrap();
            assert_eq!(sinks[0].state, want, "code {code}");
        }
    }

    #[test]
    fn sink_list_parses_two_entries_with_all_fields() {
        let mut conn = connected(
            35,
            reply(2, |w| {
                sink_body(w, 0, 0, 35);
                sink_body(w, 7, 2, 35);
            }),
        );
        let sinks = conn.sinks().unwrap();
        assert_eq!(sinks.len(), 2);
        let s = &sinks[1];
        assert_eq!(s.index, 7);
        assert_eq!(s.name, "sink7");
        assert_eq!(s.description.as_deref(), Some("Speakers"));
        assert_eq!(s.owner_module, None);
        assert_eq!(s.volume, ChannelVolume(vec![Volume::NORM, Volume(0x8000)]));
        assert!(s.muted);
        assert_eq!(s.monitor_source, Some(70));
        assert_eq!(s.monitor_source_name.as_deref(), Some("sink7.monitor"));
        assert_eq!(s.properties.get_str("device.class"), Some("sound"));
        assert_eq!(s.base_volume, Volume::NORM);
        assert_eq!(s.card, Some(3));
        assert_eq!(s.ports.len(), 2);
        assert_eq!(s.ports[1].availability_group.as_deref(), Some("jack"));
        assert_eq!(s.ports[1].port_type, 9);
        assert_eq!(s.ports[0].available, 99);
        assert_eq!(s.active_port.as_deref(), Some("speaker"));
        assert_eq!(s.formats.len(), 1);
        assert_eq!(s.formats[0].encoding, 1);
    }

    #[test]
    fn sink_ports_omit_group_and_type_before_protocol_34() {
        let mut conn = connected(
            33,
            reply(2, |w| {
                sink_body(w, 1, 0, 33);
            }),
        );
        let s = conn.sinks().unwrap().remove(0);
        assert_eq!(s.ports[1].availability_group, None);
        assert_eq!(s.ports[1].port_type, 0);
        assert_eq!(s.active_port.as_deref(), Some("speaker"));
    }

    #[test]
    fn sink_input_list_parses_fields_and_typed_properties() {
        let mut conn = connected(
            35,
            reply(2, |w| {
                sink_input_body(w, 12, "Firefox", Some("4242"));
                sink_input_body(w, 13, "mpv", None);
            }),
        );
        let inputs = conn.sink_inputs().unwrap();
        assert_eq!(inputs.len(), 2);
        let i = &inputs[0];
        assert_eq!(i.index, 12);
        assert_eq!(i.name, "Playback");
        assert_eq!(i.owner_module, None);
        assert_eq!(i.client, Some(30));
        assert_eq!(i.sink, 1);
        assert_eq!(i.sample_spec.format, SampleFormat::F32Le);
        assert_eq!(i.channel_map, ChannelMap::stereo());
        assert_eq!(i.volume.max(), Volume::NORM);
        assert_eq!(i.buffer_latency_usec, 1000);
        assert_eq!(i.sink_latency_usec, 2000);
        assert!(!i.muted);
        assert!(i.corked);
        assert!(i.has_volume);
        assert!(!i.volume_writable);
        assert_eq!(i.properties.application_name(), Some("Firefox"));
        assert_eq!(i.properties.process_id(), Some(4242));
        assert_eq!(i.properties.process_binary(), Some("firefox"));
        assert_eq!(i.properties.media_name(), Some("Video"));
        assert_eq!(inputs[1].properties.process_id(), None);
        assert_eq!(i.format.encoding, 1);
    }

    #[test]
    fn sink_input_entry_cut_short_is_an_error() {
        let mut full = TagWriter::new();
        sink_input_body(&mut full, 1, "a", None);
        let full = full.into_bytes();
        for cut in [1, full.len() / 2, full.len() - 1] {
            assert!(parse_sink_input_info(&mut TagReader::new(&full[..cut]), 35).is_err());
        }
        assert!(parse_sink_input_info(&mut TagReader::new(&full), 35).is_ok());
    }

    #[test]
    fn unknown_sample_format_in_a_listing_parses() {
        let mut conn = connected(
            35,
            reply(2, |w| {
                w.put_u32(1)
                    .put_string(Some("odd"))
                    .put_index(None)
                    .put_index(None)
                    .put_u32(0)
                    .put_sample_spec(&SampleSpec {
                        format: SampleFormat::Unknown(200),
                        channels: 1,
                        rate: 1,
                    })
                    .put_channel_map(&ChannelMap::mono())
                    .put_cvolume(&ChannelVolume(vec![Volume::NORM]))
                    .put_usec(0)
                    .put_usec(0)
                    .put_string(None)
                    .put_string(None)
                    .put_bool(false)
                    .put_proplist(&Proplist::new())
                    .put_bool(false)
                    .put_bool(false)
                    .put_bool(false)
                    .put_format_info(&FormatInfo {
                        encoding: 250,
                        properties: Proplist::new(),
                    });
            }),
        );
        let i = conn.sink_inputs().unwrap().remove(0);
        assert_eq!(i.sample_spec.format, SampleFormat::Unknown(200));
        assert_eq!(i.format.encoding, 250);
    }
}
