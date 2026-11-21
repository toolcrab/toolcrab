//! Information about the server and its objects, and how to address a device.

use crate::error::{Result, invalid};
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

/// Run state of a sink or source. Codes outside the known three (pipewire-pulse sends -1,
/// -2 and -3, for example) are kept as `Unknown`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeviceState {
    /// Playing.
    Running,
    /// Open but nothing plays.
    Idle,
    /// Suspended (device closed).
    Suspended,
    /// Any other code.
    Unknown(i32),
}

impl DeviceState {
    /// Decodes the wire value (a `u32` carrying a signed code).
    pub fn from_code(code: u32) -> Self {
        match code as i32 {
            0 => DeviceState::Running,
            1 => DeviceState::Idle,
            2 => DeviceState::Suspended,
            other => DeviceState::Unknown(other),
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
    pub state: DeviceState,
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

/// A sink or source addressed by index or by name; `3.into()` and `"name".into()` both work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeviceId<'a> {
    /// By index.
    Index(u32),
    /// By name.
    Name(&'a str),
}

impl<'a> DeviceId<'a> {
    /// The (index, name) pair the protocol sends; a name with a NUL byte is rejected.
    pub(crate) fn split(self) -> Result<(Option<u32>, Option<&'a str>)> {
        Ok(match self {
            DeviceId::Index(i) => (Some(i), None),
            DeviceId::Name(n) => (None, Some(check_name(n)?)),
        })
    }
}

impl From<u32> for DeviceId<'_> {
    fn from(index: u32) -> Self {
        DeviceId::Index(index)
    }
}

impl<'a> From<&'a str> for DeviceId<'a> {
    fn from(name: &'a str) -> Self {
        DeviceId::Name(name)
    }
}

impl<'a> From<&'a String> for DeviceId<'a> {
    fn from(name: &'a String) -> Self {
        DeviceId::Name(name)
    }
}

pub(crate) fn check_name(name: &str) -> Result<&str> {
    if name.contains('\0') {
        return Err(invalid(format!("name {name:?} contains a NUL byte")));
    }
    Ok(name)
}

/// An input device (microphone, line in, or the monitor of a sink).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceInfo {
    /// Source index.
    pub index: u32,
    /// Source name.
    pub name: String,
    /// Human-readable description.
    pub description: Option<String>,
    /// Sample spec.
    pub sample_spec: SampleSpec,
    /// Channel map.
    pub channel_map: ChannelMap,
    /// Module that owns the source.
    pub owner_module: Option<u32>,
    /// Per-channel volume.
    pub volume: ChannelVolume,
    /// Whether the source is muted.
    pub muted: bool,
    /// For a monitor source, the index of the sink it records.
    pub monitor_of_sink: Option<u32>,
    /// For a monitor source, the name of the sink it records.
    pub monitor_of_sink_name: Option<String>,
    /// Current latency in microseconds.
    pub latency_usec: u64,
    /// Driver name.
    pub driver: Option<String>,
    /// Raw source flag bits.
    pub flags: u32,
    /// Properties.
    pub properties: Proplist,
    /// Configured latency in microseconds.
    pub configured_latency_usec: u64,
    /// Volume at which the hardware is at 0 dB.
    pub base_volume: Volume,
    /// Run state.
    pub state: DeviceState,
    /// Number of hardware volume steps (0 when the volume is software only).
    pub volume_steps: u32,
    /// Card the source belongs to.
    pub card: Option<u32>,
    /// Ports.
    pub ports: Vec<PortInfo>,
    /// Name of the active port.
    pub active_port: Option<String>,
    /// Supported formats.
    pub formats: Vec<FormatInfo>,
}

/// A record stream of an application, connected to a source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceOutputInfo {
    /// Source output index.
    pub index: u32,
    /// Stream name.
    pub name: String,
    /// Module that owns the stream.
    pub owner_module: Option<u32>,
    /// Client that owns the stream.
    pub client: Option<u32>,
    /// Source the stream records from.
    pub source: u32,
    /// Sample spec.
    pub sample_spec: SampleSpec,
    /// Channel map.
    pub channel_map: ChannelMap,
    /// Buffer latency in microseconds.
    pub buffer_latency_usec: u64,
    /// Source latency in microseconds.
    pub source_latency_usec: u64,
    /// Resampling method.
    pub resample_method: Option<String>,
    /// Driver name.
    pub driver: Option<String>,
    /// Properties (see the typed getters on [`Proplist`]).
    pub properties: Proplist,
    /// Whether the stream is paused.
    pub corked: bool,
    /// Per-channel volume.
    pub volume: ChannelVolume,
    /// Whether the stream is muted.
    pub muted: bool,
    /// Whether the stream has a volume at all.
    pub has_volume: bool,
    /// Whether the volume can be changed.
    pub volume_writable: bool,
    /// Stream format.
    pub format: FormatInfo,
}

/// A connected client (an application, or a server-side module acting as one).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientInfo {
    /// Client index.
    pub index: u32,
    /// Client name.
    pub name: String,
    /// Module that owns the client.
    pub owner_module: Option<u32>,
    /// Driver name.
    pub driver: Option<String>,
    /// Properties (see the typed getters on [`Proplist`]).
    pub properties: Proplist,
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
    let state = DeviceState::from_code(r.read_u32()?);
    let volume_steps = r.read_u32()?;
    let card = r.read_index()?;
    let (ports, active_port, formats) = read_ports_and_formats(r, version)?;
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

fn read_ports_and_formats(
    r: &mut TagReader<'_>,
    version: u16,
) -> Result<(Vec<PortInfo>, Option<String>, Vec<FormatInfo>)> {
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
    Ok((ports, active_port, formats))
}

pub(crate) fn parse_source_info(r: &mut TagReader<'_>, version: u16) -> Result<SourceInfo> {
    let index = r.read_u32()?;
    let name = r.read_string_or_empty()?;
    let description = r.read_string()?;
    let sample_spec = r.read_sample_spec()?;
    let channel_map = r.read_channel_map()?;
    let owner_module = r.read_index()?;
    let volume = r.read_cvolume()?;
    let muted = r.read_bool()?;
    let monitor_of_sink = r.read_index()?;
    let monitor_of_sink_name = r.read_string()?;
    let latency_usec = r.read_usec()?;
    let driver = r.read_string()?;
    let flags = r.read_u32()?;
    let properties = r.read_proplist()?;
    let configured_latency_usec = r.read_usec()?;
    let base_volume = r.read_volume()?;
    let state = DeviceState::from_code(r.read_u32()?);
    let volume_steps = r.read_u32()?;
    let card = r.read_index()?;
    let (ports, active_port, formats) = read_ports_and_formats(r, version)?;
    Ok(SourceInfo {
        index,
        name,
        description,
        sample_spec,
        channel_map,
        owner_module,
        volume,
        muted,
        monitor_of_sink,
        monitor_of_sink_name,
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

pub(crate) fn parse_source_output_info(
    r: &mut TagReader<'_>,
    _version: u16,
) -> Result<SourceOutputInfo> {
    Ok(SourceOutputInfo {
        index: r.read_u32()?,
        name: r.read_string_or_empty()?,
        owner_module: r.read_index()?,
        client: r.read_index()?,
        source: r.read_u32()?,
        sample_spec: r.read_sample_spec()?,
        channel_map: r.read_channel_map()?,
        buffer_latency_usec: r.read_usec()?,
        source_latency_usec: r.read_usec()?,
        resample_method: r.read_string()?,
        driver: r.read_string()?,
        properties: r.read_proplist()?,
        corked: r.read_bool()?,
        volume: r.read_cvolume()?,
        muted: r.read_bool()?,
        has_volume: r.read_bool()?,
        volume_writable: r.read_bool()?,
        format: r.read_format_info()?,
    })
}

pub(crate) fn parse_client_info(r: &mut TagReader<'_>, _version: u16) -> Result<ClientInfo> {
    Ok(ClientInfo {
        index: r.read_u32()?,
        name: r.read_string_or_empty()?,
        owner_module: r.read_index()?,
        driver: r.read_string()?,
        properties: r.read_proplist()?,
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
    use crate::connection::command;
    use crate::tagstruct::{SampleFormat, TagWriter};
    use crate::test_util::*;
    use crate::{Error, ServerError};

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
            (0u32, DeviceState::Running),
            (1, DeviceState::Idle),
            (2, DeviceState::Suspended),
            (-1i32 as u32, DeviceState::Unknown(-1)),
            (-2i32 as u32, DeviceState::Unknown(-2)),
            (-3i32 as u32, DeviceState::Unknown(-3)),
            (3, DeviceState::Unknown(3)),
            (u32::MAX / 2, DeviceState::Unknown(i32::MAX)),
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

    #[test]
    fn source_list_parses_monitors_and_plain_sources() {
        let mut conn = connected(
            35,
            reply(2, |w| {
                source_body(w, 70, 0, Some(7));
                source_body(w, 71, 2, None);
            }),
        );
        let sources = conn.sources().unwrap();
        assert_eq!(
            sent_commands(&conn.get_ref().output)[2].0,
            command::GET_SOURCE_INFO_LIST
        );
        assert_eq!(sources.len(), 2);
        let m = &sources[0];
        assert_eq!((m.index, m.name.as_str()), (70, "source70"));
        assert_eq!(m.description.as_deref(), Some("Microphone"));
        assert_eq!(m.owner_module, Some(2));
        assert_eq!(m.volume, ChannelVolume(vec![Volume(0x8000)]));
        assert!(m.muted);
        assert_eq!(m.monitor_of_sink, Some(7));
        assert_eq!(m.monitor_of_sink_name.as_deref(), Some("sink.name"));
        assert_eq!((m.latency_usec, m.configured_latency_usec), (11, 22));
        assert_eq!(m.driver.as_deref(), Some("alsa"));
        assert_eq!(m.flags, 0x22);
        assert_eq!(m.properties.get_str("device.class"), Some("monitor"));
        assert_eq!(m.base_volume, Volume(0x9000));
        assert_eq!(m.state, DeviceState::Running);
        assert_eq!(m.card, None);
        assert_eq!(m.ports.len(), 1);
        assert_eq!(m.ports[0].priority, 5);
        assert_eq!(m.ports[0].port_type, 0);
        assert_eq!(m.active_port.as_deref(), Some("mic"));
        assert!(m.formats.is_empty());
        assert_eq!(sources[1].monitor_of_sink, None);
        assert_eq!(sources[1].monitor_of_sink_name, None);
        assert_eq!(sources[1].state, DeviceState::Suspended);
    }

    #[test]
    fn source_states_including_negative_codes_parse() {
        for (code, want) in [
            (0u32, DeviceState::Running),
            (1, DeviceState::Idle),
            (2, DeviceState::Suspended),
            (-1i32 as u32, DeviceState::Unknown(-1)),
            (-3i32 as u32, DeviceState::Unknown(-3)),
            (i32::MIN as u32, DeviceState::Unknown(i32::MIN)),
            (3, DeviceState::Unknown(3)),
        ] {
            let mut conn = connected(35, reply(2, |w| source_body(w, 1, code, None)));
            assert_eq!(conn.sources().unwrap()[0].state, want, "code {code}");
        }
    }

    #[test]
    fn source_ports_before_protocol_34_have_no_group_or_type() {
        let mut conn = connected(33, reply(2, |w| source_body_v(w, 1, 0, None, 33)));
        let s = conn.sources().unwrap().remove(0);
        assert_eq!(s.ports[0].name, "mic");
        assert_eq!(
            (s.ports[0].availability_group.clone(), s.ports[0].port_type),
            (None, 0)
        );
        assert_eq!(s.active_port.as_deref(), Some("mic"));
    }

    #[test]
    fn single_lookups_send_index_or_name() {
        let mut script = reply(2, |w| sink_body(w, 7, 0, 35));
        script.extend(reply(3, |w| sink_body(w, 7, 0, 35)));
        script.extend(reply(4, |w| source_body(w, 70, 0, Some(7))));
        script.extend(reply(5, |w| source_body(w, 70, 0, Some(7))));
        script.extend(reply(6, |w| sink_input_body(w, 12, "mpv", None)));
        let mut conn = connected(35, script);
        assert_eq!(conn.sink(7).unwrap().index, 7);
        assert_eq!(conn.sink("sink7").unwrap().name, "sink7");
        assert_eq!(conn.source(70).unwrap().monitor_of_sink, Some(7));
        let name = String::from("source70");
        assert_eq!(conn.source(&name).unwrap().index, 70);
        assert_eq!(conn.sink_input(12).unwrap().index, 12);
        let sent = sent_commands(&conn.get_ref().output);
        let by = |i: usize| {
            let mut r = TagReader::new(&sent[i].2);
            let id = (r.read_index().unwrap(), r.read_string().unwrap());
            assert!(r.is_empty());
            (sent[i].0, id)
        };
        assert_eq!(by(2), (command::GET_SINK_INFO, (Some(7), None)));
        assert_eq!(
            by(3),
            (command::GET_SINK_INFO, (None, Some("sink7".into())))
        );
        assert_eq!(by(4), (command::GET_SOURCE_INFO, (Some(70), None)));
        assert_eq!(
            by(5),
            (command::GET_SOURCE_INFO, (None, Some("source70".into())))
        );
        assert_eq!(sent[6].0, command::GET_SINK_INPUT_INFO);
        let mut r = TagReader::new(&sent[6].2);
        assert_eq!(r.read_u32().unwrap(), 12);
        assert!(r.is_empty());
    }

    #[test]
    fn unknown_object_is_a_no_entity_error_and_bad_names_are_not_sent() {
        let mut script = error(2, 5);
        script.extend(error(3, 5));
        script.extend(error(4, 3));
        let mut conn = connected(35, script);
        let no_entity = |r: Result<()>| matches!(r, Err(Error::Server(ServerError::NO_ENTITY)));
        assert!(no_entity(conn.sink(99).map(drop)));
        assert!(no_entity(conn.source("nope").map(drop)));
        assert!(matches!(
            conn.sink_input(u32::MAX - 1),
            Err(Error::Server(ServerError(3)))
        ));
        assert!(matches!(conn.sink("a\0b"), Err(Error::InvalidArgument(_))));
        assert!(matches!(conn.source("\0"), Err(Error::InvalidArgument(_))));
        assert_eq!(sent_commands(&conn.get_ref().output).len(), 5);
    }

    #[test]
    fn single_lookup_with_an_empty_reply_is_a_protocol_error() {
        let mut conn = connected(35, reply(2, |_| {}));
        assert!(matches!(conn.sink(1), Err(Error::Protocol(_))));
    }

    #[test]
    fn source_outputs_and_clients_parse() {
        let mut script = reply(2, |w| {
            source_output_body(w, 40, "recorder");
            source_output_body(w, 41, "voip");
        });
        script.extend(reply(3, |w| {
            client_body(w, 31, "recorder");
        }));
        script.extend(reply(4, |_| {}));
        let mut conn = connected(35, script);
        let outs = conn.source_outputs().unwrap();
        assert_eq!(outs.len(), 2);
        let o = &outs[0];
        assert_eq!((o.index, o.name.as_str()), (40, "Recording"));
        assert_eq!((o.owner_module, o.client, o.source), (None, Some(31), 4));
        assert_eq!(o.sample_spec.rate, 16000);
        assert_eq!((o.buffer_latency_usec, o.source_latency_usec), (10, 20));
        assert_eq!(o.resample_method, None);
        assert_eq!(o.driver.as_deref(), Some("protocol-native.c"));
        assert_eq!(o.properties.application_name(), Some("recorder"));
        assert!(!o.corked);
        assert_eq!(o.volume, ChannelVolume(vec![Volume(0x4000)]));
        assert!(o.muted && o.has_volume && o.volume_writable);
        assert_eq!(o.format.encoding, 1);
        assert_eq!(outs[1].properties.application_name(), Some("voip"));

        let clients = conn.clients().unwrap();
        assert_eq!(clients.len(), 1);
        let c = &clients[0];
        assert_eq!(
            (c.index, c.name.as_str(), c.owner_module),
            (31, "recorder", Some(1))
        );
        assert_eq!(c.driver.as_deref(), Some("protocol-native.c"));
        assert_eq!(c.properties.process_id(), Some(77));
        assert!(conn.clients().unwrap().is_empty());

        let sent = sent_commands(&conn.get_ref().output);
        assert_eq!(sent[2].0, command::GET_SOURCE_OUTPUT_INFO_LIST);
        assert_eq!(sent[3].0, command::GET_CLIENT_INFO_LIST);
        assert!(sent[2].2.is_empty() && sent[3].2.is_empty());
    }

    type Build = fn(&mut TagWriter);
    type Parses = fn(&mut TagReader<'_>) -> bool;

    #[test]
    fn every_truncation_of_new_entries_is_an_error() {
        let parsers: [(Build, Parses); 3] = [
            (
                |w| source_output_body(w, 1, "a"),
                |r| parse_source_output_info(r, 35).is_ok(),
            ),
            (
                |w| client_body(w, 1, "a"),
                |r| parse_client_info(r, 35).is_ok(),
            ),
            (
                |w| source_body(w, 1, 0, None),
                |r| parse_source_info(r, 35).is_ok(),
            ),
        ];
        for (build, parses) in parsers {
            let mut full = TagWriter::new();
            build(&mut full);
            let full = full.into_bytes();
            assert!(parses(&mut TagReader::new(&full)));
            for cut in 0..full.len() {
                assert!(!parses(&mut TagReader::new(&full[..cut])), "cut {cut}");
            }
        }
    }
}
