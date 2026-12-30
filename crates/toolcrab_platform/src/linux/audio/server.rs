//! What the audio logic reads from and asks of the sound server (PulseAudio or
//! pipewire-pulse), and the [`Server`] seam in front of it: the real one speaks the native
//! protocol ([`super::system`]), tests use a fake. The server's own records are turned into these
//! smaller ones here, so the conversion is tested on every OS.

use std::collections::HashMap;

use anyhow::Result;
use pulse_native::{
    ChannelVolume, ClientInfo, Facility, Proplist, SinkInfo, SinkInputInfo, SourceInfo, Volume,
};

use super::meter::Recording;

/// `PA_VOLUME_NORM`: the raw volume of 100 %.
pub const VOLUME_NORM: u32 = Volume::NORM.0;
/// `PA_VOLUME_MAX`: the largest raw volume the server accepts.
pub const VOLUME_MAX: u32 = Volume::MAX.0;

/// One channel of a device: its position name (`front-left`, `mono`, …) and raw volume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Channel {
    pub position: String,
    pub volume: u32,
}

/// The active port of a device.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Port {
    pub name: String,
    /// `Speaker`, `Headphones`, `HDMI`, … (newer servers only).
    pub kind: Option<String>,
}

/// A sink (an output device).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Sink {
    /// The server's index of the sink (it names the sink of a stream).
    pub index: Option<u32>,
    pub name: String,
    pub description: Option<String>,
    pub mute: Option<bool>,
    /// In the order of the channel map; empty when the volume could not be read.
    pub channels: Vec<Channel>,
    /// True when `channels` follows the device's channel map, which setting volumes needs.
    pub ordered: bool,
    pub active_port: Option<Port>,
    pub properties: HashMap<String, String>,
}

/// A source (an input device, or the monitor of a sink).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Source {
    pub name: String,
    pub description: Option<String>,
    pub mute: Option<bool>,
    /// Channel positions with their raw volumes, as for a sink.
    pub channels: Vec<Channel>,
    /// True for the monitor of a sink, which is not a microphone.
    pub monitor: bool,
}

/// A sink input (one playback stream of an app).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Stream {
    /// The server's index of the stream; streams without one cannot be changed.
    pub index: Option<u32>,
    /// The index of the sink it plays on.
    pub sink: Option<u32>,
    pub corked: bool,
    /// As [`Sink::channels`].
    pub channels: Vec<Channel>,
    pub ordered: bool,
    pub properties: HashMap<String, String>,
    /// The text properties of the client that plays it; empty when unknown.
    pub client: HashMap<String, String>,
    /// True when a server module plays it (a loopback, a filter), not an app.
    pub from_module: bool,
}

/// The pids given to streams without a known process ([`Stream::pid`]): above every kernel
/// pid (Linux caps them at 2^22), so they never name a real process.
pub const UNKNOWN_PROCESS_PIDS: u32 = 1 << 31;

/// Whether `pid` stands for an app identity, not a process ([`UNKNOWN_PROCESS_PIDS`]).
pub fn is_unknown_process(pid: u32) -> bool {
    pid >= UNKNOWN_PROCESS_PIDS
}

const PID_KEYS: [&str; 2] = ["application.process.id", "pipewire.sec.pid"];
const IDENTITY_KEYS: [&str; 4] = [
    "application.id",
    "pipewire.access.portal.app_id",
    "application.process.binary",
    "application.name",
];

fn text<'a>(properties: &'a HashMap<String, String>, key: &str) -> Option<&'a str> {
    properties
        .get(key)
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
}

fn real_pid(properties: &HashMap<String, String>) -> Option<u32> {
    PID_KEYS.iter().find_map(|key| {
        text(properties, key)?
            .parse::<u32>()
            .ok()
            .filter(|pid| *pid > 0 && !is_unknown_process(*pid))
    })
}

impl Stream {
    /// The process that plays it: the first valid `application.process.id` or
    /// `pipewire.sec.pid` of the stream, then of its client.
    pub fn process_id(&self) -> Option<u32> {
        real_pid(&self.properties).or_else(|| real_pid(&self.client))
    }

    /// The names the stream's app goes by, best first and each once: `application.id`,
    /// `pipewire.access.portal.app_id`, `application.process.binary`, `application.name`, each
    /// of the stream before its client's.
    pub fn identities(&self) -> Vec<&str> {
        let mut found: Vec<&str> = Vec::new();
        for key in IDENTITY_KEYS {
            for value in [text(&self.properties, key), text(&self.client, key)]
                .into_iter()
                .flatten()
            {
                if !found.contains(&value) {
                    found.push(value);
                }
            }
        }
        found
    }

    /// The pid its app row is grouped by: [`Stream::process_id`], else, for an app's stream,
    /// one made from the first of [`Stream::identities`] (stable across runs, see
    /// [`UNKNOWN_PROCESS_PIDS`]); `None` when the stream names neither.
    pub fn pid(&self) -> Option<u32> {
        self.process_id().or_else(|| {
            (!self.from_module).then(|| self.identities().first().map(|id| identity_pid(id)))?
        })
    }
}

/// The pid standing for app identity `identity`: FNV-1a, so it is the same in every run.
pub fn identity_pid(identity: &str) -> u32 {
    let hash = identity.bytes().fold(0x811c_9dc5_u32, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    });
    hash | UNKNOWN_PROCESS_PIDS
}

/// The sink inputs as streams, each with the properties of its client from `clients`.
pub fn streams(inputs: Vec<SinkInputInfo>, clients: &[ClientInfo]) -> Vec<Stream> {
    inputs
        .into_iter()
        .map(|input| {
            let client = input
                .client
                .and_then(|index| clients.iter().find(|client| client.index == index))
                .map(|client| properties(&client.properties))
                .unwrap_or_default();
            Stream {
                client,
                ..Stream::from(input)
            }
        })
        .collect()
}

/// The default devices and the identity of the server run.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ServerInfo {
    pub default_sink: Option<String>,
    pub default_source: Option<String>,
    /// The server's random cookie, new at every server start.
    pub cookie: Option<String>,
    pub server_name: Option<String>,
}

impl ServerInfo {
    /// What tells this server run from the next one; `None` without a cookie.
    pub fn identity(&self) -> Option<String> {
        let cookie = self.cookie.as_deref()?;
        Some(format!(
            "{}|{cookie}",
            self.server_name.as_deref().unwrap_or("")
        ))
    }
}

/// A change asked of the server. Raw volumes are one per channel, or one for every channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Call {
    StreamVolume {
        index: u32,
        volumes: Vec<u32>,
    },
    MoveStream {
        index: u32,
        sink: String,
    },
    SinkVolume {
        sink: String,
        volumes: Vec<u32>,
    },
    /// `sink` may be `@DEFAULT_SINK@`, which the server resolves.
    SinkMute {
        sink: String,
        muted: bool,
    },
    SourceMute {
        source: String,
        muted: bool,
    },
    SourceVolume {
        source: String,
        volumes: Vec<u32>,
    },
    DefaultSink(String),
    DefaultSource(String),
}

/// What a record stream listens to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recorded {
    /// One sink input (`direct_on_input` on its sink's monitor).
    Stream(u32),
    /// The default sink's monitor (`Output`) or the default source (`Input`), as they are when
    /// the stream opens.
    Default(crate::AudioSide),
}

/// The operations of the sound server the audio feature uses. Every call may block for a
/// bounded time and fails when the server cannot be reached.
pub trait Server: Send + Sync + 'static {
    fn info(&self) -> Result<ServerInfo>;
    fn sinks(&self) -> Result<Vec<Sink>>;
    fn sources(&self) -> Result<Vec<Source>>;
    fn streams(&self) -> Result<Vec<Stream>>;
    fn call(&self, call: &Call) -> Result<()>;
    /// Starts listening to the server's change events.
    fn subscribe(&self) -> Result<Subscription>;
    /// Starts recording `what` (see [`super::meter`]).
    fn record(&self, what: Recorded) -> Result<Recording>;
}

/// A running subscription to the server's change events.
pub struct Subscription {
    /// What each event is about; they end when the connection ends or is stopped.
    pub events: Box<dyn Iterator<Item = Facility> + Send>,
    /// Ends the connection, which also ends `events`.
    pub stop: Box<dyn FnOnce() + Send>,
}

/// Whether an event can change the snapshot. Clients are not: every connection of ours (one
/// per level meter) is a client, so listening to them would loop.
pub fn wakes_watch(facility: Facility) -> bool {
    matches!(
        facility,
        Facility::Sink | Facility::Source | Facility::SinkInput | Facility::Server | Facility::Card
    )
}

/// The volumes of a call for a stream or device of `channels` channels: one value is
/// spread over every channel, as the server wants one per channel.
pub fn channel_volume(volumes: &[u32], channels: usize) -> ChannelVolume {
    let volumes: Vec<Volume> = match volumes {
        [one] => vec![Volume(*one); channels.max(1)],
        many => many.iter().copied().map(Volume).collect(),
    };
    ChannelVolume(volumes)
}

/// The volumes of a call as the server takes them, one per channel: a single value is spread
/// over the channels of `map` (read only then), as a device or stream refuses a volume of
/// another channel count.
pub fn spread_volume<E>(
    volumes: &[u32],
    map: impl FnOnce() -> Result<pulse_native::ChannelMap, E>,
) -> Result<ChannelVolume, E> {
    let channels = match volumes {
        [_] => map()?.0.len(),
        many => many.len(),
    };
    Ok(channel_volume(volumes, channels))
}

/// `pa_channel_position_to_string`.
fn position_name(position: u8) -> String {
    const NAMED: [&str; 12] = [
        "mono",
        "front-left",
        "front-right",
        "front-center",
        "rear-center",
        "rear-left",
        "rear-right",
        "lfe",
        "front-left-of-center",
        "front-right-of-center",
        "side-left",
        "side-right",
    ];
    const TOP: [&str; 7] = [
        "top-center",
        "top-front-left",
        "top-front-right",
        "top-front-center",
        "top-rear-left",
        "top-rear-right",
        "top-rear-center",
    ];
    match position {
        0..=11 => NAMED[usize::from(position)].to_owned(),
        12..=43 => format!("aux{}", position - 12),
        44..=50 => TOP[usize::from(position - 44)].to_owned(),
        other => format!("position-{other}"),
    }
}

/// The name of a `pa_device_port_type`, as PulseAudio's tools show it; `None` for unknown.
fn port_kind(kind: u32) -> Option<&'static str> {
    const KINDS: [&str; 22] = [
        "Aux",
        "Speaker",
        "Headphones",
        "Line",
        "Mic",
        "Headset",
        "Handset",
        "Earpiece",
        "SPDIF",
        "HDMI",
        "TV",
        "Radio",
        "Video",
        "USB",
        "Bluetooth",
        "Portable",
        "Handsfree",
        "Car",
        "HiFi",
        "Phone",
        "Network",
        "Analog",
    ];
    KINDS
        .get(usize::try_from(kind.checked_sub(1)?).ok()?)
        .copied()
}

/// The text properties; binary ones are left out.
fn properties(list: &Proplist) -> HashMap<String, String> {
    list.0
        .keys()
        .filter_map(|key| Some((key.clone(), list.get_str(key)?.to_owned())))
        .collect()
}

/// The channels in the order of `map`, ordered when every position has a volume.
fn channels(map: &pulse_native::ChannelMap, volume: &ChannelVolume) -> (Vec<Channel>, bool) {
    if map.0.len() == volume.0.len() {
        let channels = map
            .0
            .iter()
            .zip(&volume.0)
            .map(|(position, volume)| Channel {
                position: position_name(*position),
                volume: volume.0,
            })
            .collect();
        return (channels, true);
    }
    let channels = volume
        .0
        .iter()
        .enumerate()
        .map(|(i, volume)| Channel {
            position: format!("channel-{i}"),
            volume: volume.0,
        })
        .collect();
    (channels, false)
}

fn non_empty(text: Option<String>) -> Option<String> {
    text.filter(|text| !text.is_empty())
}

/// `PA_INVALID_INDEX` is no index.
fn index(index: u32) -> Option<u32> {
    (index != u32::MAX).then_some(index)
}

impl From<SinkInfo> for Sink {
    fn from(info: SinkInfo) -> Self {
        let (channels, ordered) = channels(&info.channel_map, &info.volume);
        let active_port = non_empty(info.active_port).map(|name| Port {
            kind: info
                .ports
                .iter()
                .find(|port| port.name == name)
                .and_then(|port| port_kind(port.port_type))
                .map(str::to_owned),
            name,
        });
        Sink {
            index: index(info.index),
            name: info.name,
            description: non_empty(info.description),
            mute: Some(info.muted),
            channels,
            ordered,
            active_port,
            properties: properties(&info.properties),
        }
    }
}

impl From<SourceInfo> for Source {
    fn from(info: SourceInfo) -> Self {
        let monitor = info.monitor_of_sink.is_some()
            || info.properties.get_str("device.class") == Some("monitor");
        let (channels, _) = channels(&info.channel_map, &info.volume);
        Source {
            name: info.name,
            description: non_empty(info.description),
            mute: Some(info.muted),
            channels,
            monitor,
        }
    }
}

impl From<SinkInputInfo> for Stream {
    fn from(info: SinkInputInfo) -> Self {
        let (channels, ordered) = channels(&info.channel_map, &info.volume);
        Stream {
            index: index(info.index),
            sink: index(info.sink),
            corked: info.corked,
            channels,
            ordered,
            properties: properties(&info.properties),
            client: HashMap::new(),
            from_module: info.owner_module.is_some(),
        }
    }
}

impl From<pulse_native::ServerInfo> for ServerInfo {
    fn from(info: pulse_native::ServerInfo) -> Self {
        ServerInfo {
            default_sink: non_empty(info.default_sink_name),
            default_source: non_empty(info.default_source_name),
            cookie: Some(format!(
                "{:04x}:{:04x}",
                info.cookie >> 16,
                info.cookie & 0xffff
            )),
            server_name: non_empty(info.server_name),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use pulse_native::{ChannelMap, DeviceState, FormatInfo, PortInfo, SampleFormat, SampleSpec};

    use super::*;

    const FL: u8 = 1;
    const FR: u8 = 2;
    const FC: u8 = 3;
    const RL: u8 = 5;
    const RR: u8 = 6;
    const LFE: u8 = 7;
    /// The speaker, headphones and HDMI port types.
    const SPEAKER: u32 = 2;
    const HEADPHONES: u32 = 3;
    const HDMI: u32 = 10;

    pub(crate) fn props(pairs: &[(&str, &str)]) -> Proplist {
        let mut list = Proplist::new();
        for (key, value) in pairs {
            list.set_str(key, value);
        }
        list
    }

    fn spec(channels: usize) -> SampleSpec {
        SampleSpec {
            format: SampleFormat::S16Le,
            channels: channels as u8,
            rate: 48_000,
        }
    }

    fn volume(raw: &[u32]) -> ChannelVolume {
        ChannelVolume(raw.iter().copied().map(Volume).collect())
    }

    fn port(name: &str, port_type: u32) -> PortInfo {
        PortInfo {
            name: name.into(),
            description: None,
            priority: 0,
            available: 0,
            availability_group: None,
            port_type,
        }
    }

    /// A sink as the server lists it, with the given channel `positions` and raw `volumes`.
    pub(crate) fn sink_info(index: u32, name: &str, positions: &[u8], volumes: &[u32]) -> SinkInfo {
        SinkInfo {
            index,
            name: name.into(),
            description: None,
            sample_spec: spec(positions.len()),
            channel_map: ChannelMap(positions.to_vec()),
            owner_module: None,
            volume: volume(volumes),
            muted: false,
            monitor_source: None,
            monitor_source_name: None,
            latency_usec: 0,
            driver: None,
            flags: 0,
            properties: Proplist::new(),
            configured_latency_usec: 0,
            base_volume: Volume::NORM,
            state: DeviceState::Suspended,
            volume_steps: 0,
            card: None,
            ports: Vec::new(),
            active_port: None,
            formats: Vec::new(),
        }
    }

    pub(crate) fn source_info(name: &str, muted: bool, monitor_of: Option<u32>) -> SourceInfo {
        SourceInfo {
            index: 0,
            name: name.into(),
            description: None,
            sample_spec: spec(2),
            channel_map: ChannelMap::stereo(),
            owner_module: None,
            volume: volume(&[VOLUME_NORM; 2]),
            muted,
            monitor_of_sink: monitor_of,
            monitor_of_sink_name: None,
            latency_usec: 0,
            driver: None,
            flags: 0,
            properties: Proplist::new(),
            configured_latency_usec: 0,
            base_volume: Volume::NORM,
            state: DeviceState::Idle,
            volume_steps: 0,
            card: None,
            ports: Vec::new(),
            active_port: None,
            formats: Vec::new(),
        }
    }

    /// A sink input on `sink` of the process `pid` (`None`: no pid property).
    pub(crate) fn stream_info(
        index: u32,
        sink: u32,
        pid: Option<&str>,
        positions: &[u8],
        volumes: &[u32],
    ) -> SinkInputInfo {
        SinkInputInfo {
            index,
            name: "playback".into(),
            owner_module: None,
            client: None,
            sink,
            sample_spec: spec(positions.len()),
            channel_map: ChannelMap(positions.to_vec()),
            volume: volume(volumes),
            buffer_latency_usec: 0,
            sink_latency_usec: 0,
            resample_method: None,
            driver: None,
            muted: false,
            properties: pid.map_or_else(Proplist::new, |pid| {
                props(&[("application.process.id", pid)])
            }),
            corked: false,
            has_volume: true,
            volume_writable: true,
            format: FormatInfo::default(),
        }
    }

    pub(crate) const SPEAKERS: &str = "alsa_output.pci-0000_00_1f.3.analog-stereo";
    pub(crate) const HEADPHONES_SINK: &str = "bluez_output.00_1B_66_AA_BB_CC.1";

    /// pipewire-pulse: built-in speakers (53, at 50 % / 25 %), Bluetooth headphones (61,
    /// muted) and a 5.1 HDMI output (70).
    pub(crate) fn pipewire_sinks() -> Vec<Sink> {
        let mut speakers = sink_info(53, SPEAKERS, &[FL, FR], &[32768, 16384]);
        speakers.description = Some("Built-in Audio Analog Stereo".into());
        speakers.properties = props(&[
            ("device.bus", "pci"),
            ("device.form_factor", "internal"),
            ("device.api", "alsa"),
        ]);
        speakers.ports = vec![
            port("analog-output-speaker", SPEAKER),
            port("analog-output-headphones", HEADPHONES),
        ];
        speakers.active_port = Some("analog-output-speaker".into());
        let mut headphones = sink_info(61, HEADPHONES_SINK, &[FL, FR], &[VOLUME_NORM; 2]);
        headphones.description = Some("WH-1000XM4".into());
        headphones.muted = true;
        headphones.properties = props(&[
            ("device.bus", "bluetooth"),
            ("device.api", "bluez5"),
            ("device.form_factor", "headphone"),
        ]);
        headphones.ports = vec![port("headphone-output", HEADPHONES)];
        headphones.active_port = Some("headphone-output".into());
        let mut hdmi = sink_info(
            70,
            "alsa_output.pci-0000_01_00.1.hdmi-stereo",
            &[FL, FR, RL, RR, FC, LFE],
            &[VOLUME_NORM; 6],
        );
        hdmi.description = Some("HDMI".into());
        hdmi.properties = props(&[("device.bus", "pci")]);
        hdmi.ports = vec![port("hdmi-output-0", HDMI)];
        hdmi.active_port = Some("hdmi-output-0".into());
        [speakers, headphones, hdmi].map(Sink::from).into()
    }

    /// PulseAudio: a USB mono device without port types and a null sink.
    pub(crate) fn pulse_sinks() -> Vec<Sink> {
        let mut usb = sink_info(
            0,
            "alsa_output.usb-Generic_USB_Audio-00.mono-fallback",
            &[0],
            &[49152],
        );
        usb.description = Some("USB Audio Mono".into());
        usb.properties = props(&[("device.bus", "usb")]);
        usb.ports = vec![port("analog-output", 0)];
        usb.active_port = Some("analog-output".into());
        let mut null = sink_info(1, "auto_null", &[FL, FR], &[0, VOLUME_NORM]);
        null.description = Some("Dummy Output".into());
        null.properties = props(&[("device.class", "abstract")]);
        [usb, null].map(Sink::from).into()
    }

    #[test]
    fn sinks_keep_ordered_channels_ports_and_properties() {
        let sinks = pipewire_sinks();
        let speakers = &sinks[0];
        assert_eq!(speakers.index, Some(53));
        assert_eq!(speakers.name, SPEAKERS);
        assert_eq!(
            speakers.description.as_deref(),
            Some("Built-in Audio Analog Stereo")
        );
        assert_eq!(speakers.mute, Some(false));
        assert!(speakers.ordered);
        assert_eq!(
            speakers.channels,
            vec![
                Channel {
                    position: "front-left".into(),
                    volume: 32768
                },
                Channel {
                    position: "front-right".into(),
                    volume: 16384
                },
            ]
        );
        assert_eq!(
            speakers.active_port,
            Some(Port {
                name: "analog-output-speaker".into(),
                kind: Some("Speaker".into())
            })
        );
        assert_eq!(speakers.properties["device.bus"], "pci");
        assert_eq!(sinks[1].mute, Some(true));
        let positions: Vec<&str> = sinks[2].channels.iter().map(|c| &*c.position).collect();
        assert_eq!(
            positions,
            [
                "front-left",
                "front-right",
                "rear-left",
                "rear-right",
                "front-center",
                "lfe"
            ]
        );
        let pulse = pulse_sinks();
        assert_eq!(pulse[0].channels[0].position, "mono");
        assert_eq!(pulse[0].active_port.as_ref().unwrap().kind, None);
        assert_eq!(pulse[1].active_port, None);
        assert_eq!(pulse[1].description.as_deref(), Some("Dummy Output"));
    }

    #[test]
    fn a_volume_that_does_not_fit_the_map_is_kept_but_unordered() {
        let sink = Sink::from(sink_info(1, "a", &[FL, FR], &[100]));
        assert!(!sink.ordered);
        assert_eq!(sink.channels.len(), 1);
        assert_eq!(sink.channels[0].volume, 100);
        let none = Sink::from(sink_info(1, "a", &[FL, FR], &[]));
        assert!(none.channels.is_empty());
        assert!(!none.ordered);
    }

    #[test]
    fn every_channel_position_and_port_type_has_a_name() {
        let names: Vec<String> = [0, 11, 12, 43, 44, 50, 51, 255]
            .into_iter()
            .map(position_name)
            .collect();
        assert_eq!(
            names,
            [
                "mono",
                "side-right",
                "aux0",
                "aux31",
                "top-center",
                "top-rear-center",
                "position-51",
                "position-255"
            ]
        );
        assert_eq!(port_kind(0), None, "unknown says nothing");
        assert_eq!(port_kind(1), Some("Aux"));
        assert_eq!(port_kind(HDMI), Some("HDMI"));
        assert_eq!(port_kind(22), Some("Analog"));
        assert_eq!(port_kind(23), None);
        assert_eq!(port_kind(u32::MAX), None);
    }

    #[test]
    fn sources_tell_monitors_from_microphones() {
        let mut pw_monitor = source_info("pw.monitor", false, None);
        pw_monitor.properties = props(&[("device.class", "monitor")]);
        let sources: Vec<Source> = [
            source_info("speakers.monitor", false, Some(53)),
            source_info("mic", true, None),
            pw_monitor,
        ]
        .map(Source::from)
        .into();
        let monitors: Vec<bool> = sources.iter().map(|s| s.monitor).collect();
        assert_eq!(monitors, [true, false, true]);
        assert_eq!(sources[1].mute, Some(true));
    }

    #[test]
    fn streams_keep_their_sink_corked_and_pid() {
        let mut playing = stream_info(80, 53, Some("4242"), &[FL, FR], &[65536, 32768]);
        playing
            .properties
            .set_str("application.process.binary", "firefox");
        let playing = Stream::from(playing);
        assert_eq!((playing.index, playing.sink), (Some(80), Some(53)));
        assert!(playing.ordered);
        assert_eq!(playing.pid(), Some(4242));
        assert_eq!(playing.properties["application.process.binary"], "firefox");
        let mut paused = stream_info(81, u32::MAX, Some("0"), &[0], &[1]);
        paused.corked = true;
        paused
            .properties
            .0
            .insert("x.binary".into(), vec![0xff, 0xfe]);
        let paused = Stream::from(paused);
        assert!(paused.corked);
        assert_eq!(paused.sink, None, "a stream between sinks plays on none");
        assert_eq!(paused.pid(), None, "pid 0 is no process");
        assert!(!paused.properties.contains_key("x.binary"), "not text");
        for odd in ["-5", "9 9", "12; rm"] {
            assert_eq!(
                Stream::from(stream_info(1, 1, Some(odd), &[], &[])).pid(),
                None
            );
        }
        assert_eq!(Stream::from(stream_info(1, 1, None, &[], &[])).pid(), None);
    }

    fn text_map(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).into(), (*value).into()))
            .collect()
    }

    fn with(own: &[(&str, &str)], client: &[(&str, &str)]) -> Stream {
        Stream {
            properties: text_map(own),
            client: text_map(client),
            ..Stream::default()
        }
    }

    #[test]
    fn the_pid_comes_from_the_stream_then_its_client_first_valid_wins() {
        let own_id = ("application.process.id", "10");
        let own_sec = ("pipewire.sec.pid", "20");
        let client_id = ("application.process.id", "30");
        let client_sec = ("pipewire.sec.pid", "40");
        type Pairs<'a> = &'a [(&'a str, &'a str)];
        let cases: [(Pairs, Pairs, Option<u32>); 9] = [
            (&[own_id, own_sec], &[client_id, client_sec], Some(10)),
            (&[own_sec], &[client_id, client_sec], Some(20)),
            (&[], &[client_id, client_sec], Some(30)),
            (&[], &[client_sec], Some(40)),
            (&[], &[], None),
            (
                &[("application.process.id", "x"), ("pipewire.sec.pid", "0")],
                &[("application.process.id", "-1"), client_sec],
                Some(40),
            ),
            (&[("application.process.id", " 7 ")], &[], Some(7)),
            (
                &[("pipewire.sec.pid", "2147483648")],
                &[client_id],
                Some(30),
            ),
            (
                &[
                    ("application.process.id", ""),
                    ("pipewire.sec.pid", "4294967296"),
                ],
                &[("application.process.id", "1 2")],
                None,
            ),
        ];
        for (own, client, expected) in cases {
            let stream = with(own, client);
            assert_eq!(stream.process_id(), expected, "{own:?} {client:?}");
            if expected.is_some() {
                assert_eq!(stream.pid(), expected, "a process wins over the identity");
            }
        }
    }

    #[test]
    fn identities_are_ordered_unique_and_trimmed() {
        let stream = with(
            &[
                ("application.name", "Celluloid"),
                ("application.process.binary", " celluloid "),
                ("application.id", ""),
            ],
            &[
                ("application.id", "io.github.celluloid_player.Celluloid"),
                (
                    "pipewire.access.portal.app_id",
                    "io.github.celluloid_player.Celluloid",
                ),
                ("application.process.binary", "celluloid"),
                ("application.name", "mpv"),
            ],
        );
        assert_eq!(
            stream.identities(),
            [
                "io.github.celluloid_player.Celluloid",
                "celluloid",
                "Celluloid",
                "mpv"
            ]
        );
        let portal = with(
            &[
                ("application.name", "Name"),
                ("application.process.binary", "bin"),
                ("pipewire.access.portal.app_id", "org.example.App"),
            ],
            &[],
        );
        assert_eq!(portal.identities(), ["org.example.App", "bin", "Name"]);
        assert!(
            with(&[("media.name", "Video")], &[])
                .identities()
                .is_empty()
        );
    }

    #[test]
    fn a_stream_without_a_process_gets_a_stable_pid_of_its_identity() {
        let id = "io.github.celluloid_player.Celluloid";
        let stream = with(&[("application.name", id)], &[]);
        let pid = stream.pid().unwrap();
        assert!(is_unknown_process(pid));
        assert_eq!(pid, identity_pid(id));
        assert_eq!(identity_pid(id), identity_pid(id));
        assert_ne!(
            identity_pid(id),
            identity_pid("io.github.celluloid_player.celluloid")
        );
        assert!(is_unknown_process(identity_pid("")));
        assert_eq!(
            with(&[], &[("application.name", id)]).pid(),
            Some(pid),
            "the client's identity counts too"
        );
        let module = Stream {
            from_module: true,
            ..stream.clone()
        };
        assert_eq!(module.pid(), None, "a server module is no app");
        assert_eq!(
            Stream {
                from_module: true,
                ..with(&[("application.process.id", "5")], &[])
            }
            .pid(),
            Some(5)
        );
        assert!(!is_unknown_process(UNKNOWN_PROCESS_PIDS - 1));
        assert!(!is_unknown_process(1 << 22), "the kernel's largest pid");
    }

    fn client(index: u32, pairs: &[(&str, &str)]) -> ClientInfo {
        ClientInfo {
            index,
            name: "client".into(),
            owner_module: None,
            driver: None,
            properties: props(pairs),
        }
    }

    #[test]
    fn streams_carry_the_properties_of_their_own_client() {
        let mut mine = stream_info(1, 53, None, &[], &[]);
        mine.client = Some(31);
        let mut gone = stream_info(2, 53, None, &[], &[]);
        gone.client = Some(99);
        let mut module = stream_info(3, 53, None, &[], &[]);
        module.owner_module = Some(4);
        let clients = [
            client(30, &[("application.process.id", "300")]),
            client(
                31,
                &[("pipewire.sec.pid", "310"), ("application.name", "mpv")],
            ),
        ];
        let streams = streams(vec![mine, gone, module], &clients);
        assert_eq!(streams[0].client["application.name"], "mpv");
        assert_eq!(streams[0].pid(), Some(310));
        assert!(streams[1].client.is_empty(), "a client that is not listed");
        assert_eq!(streams[1].pid(), None);
        assert!(streams[2].from_module && streams[2].client.is_empty());
        assert!(!streams[0].from_module);
        assert!(super::streams(Vec::new(), &clients).is_empty());
    }

    fn server_info(cookie: u32, name: &str, sink: &str, source: &str) -> ServerInfo {
        pulse_native::ServerInfo {
            server_name: Some(name.into()),
            server_version: None,
            user_name: None,
            host_name: None,
            sample_spec: spec(2),
            default_sink_name: Some(sink.into()),
            default_source_name: Some(source.into()),
            cookie,
            channel_map: ChannelMap::stereo(),
        }
        .into()
    }

    #[test]
    fn the_server_info_names_the_defaults_and_the_run() {
        let info = server_info(0xab_00cd, "pulseaudio", "speakers", "mic");
        assert_eq!(info.default_sink.as_deref(), Some("speakers"));
        assert_eq!(info.default_source.as_deref(), Some("mic"));
        assert_eq!(info.identity().as_deref(), Some("pulseaudio|00ab:00cd"));
        assert_ne!(
            info.identity(),
            server_info(0xab_00ce, "pulseaudio", "", "").identity()
        );
        let empty = server_info(0, "", "", "");
        assert_eq!((&empty.default_sink, &empty.default_source), (&None, &None));
        assert_eq!(empty.identity().as_deref(), Some("|0000:0000"));
        assert_eq!(ServerInfo::default().identity(), None);
    }

    #[test]
    fn one_volume_is_spread_over_every_channel() {
        let raw = |volume: ChannelVolume| -> Vec<u32> { volume.0.iter().map(|v| v.0).collect() };
        assert_eq!(raw(channel_volume(&[7], 3)), [7, 7, 7]);
        assert_eq!(raw(channel_volume(&[7], 0)), [7], "never empty");
        assert_eq!(raw(channel_volume(&[1, 2], 6)), [1, 2]);
        assert!(raw(channel_volume(&[], 2)).is_empty());
    }

    #[test]
    fn one_call_volume_gets_the_channel_count_of_the_device() {
        let raw = |volume: ChannelVolume| -> Vec<u32> { volume.0.iter().map(|v| v.0).collect() };
        let stereo = || Ok::<_, ()>(ChannelMap::stereo());
        assert_eq!(raw(spread_volume(&[6554], stereo).unwrap()), [6554, 6554]);
        let mono = || Ok::<_, ()>(ChannelMap::mono());
        assert_eq!(raw(spread_volume(&[6554], mono).unwrap()), [6554]);
        let surround = || Ok::<_, ()>(ChannelMap(vec![FL, FR, FC, LFE, RL, RR]));
        assert_eq!(raw(spread_volume(&[1], surround).unwrap()), [1; 6]);
        let unread = || -> Result<ChannelMap, ()> { panic!("read for a full volume") };
        assert_eq!(raw(spread_volume(&[1, 2], unread).unwrap()), [1, 2]);
        assert_eq!(
            spread_volume(&[1], || Err::<ChannelMap, _>("gone")),
            Err("gone")
        );
    }

    #[test]
    fn only_device_stream_server_and_card_events_wake_the_watch() {
        for facility in [
            Facility::Sink,
            Facility::Source,
            Facility::SinkInput,
            Facility::Server,
            Facility::Card,
        ] {
            assert!(wakes_watch(facility), "{facility:?}");
        }
        for facility in [
            Facility::Client,
            Facility::Module,
            Facility::SampleCache,
            Facility::SourceOutput,
            Facility::Unknown(9),
        ] {
            assert!(!wakes_watch(facility), "{facility:?}");
        }
    }
}
