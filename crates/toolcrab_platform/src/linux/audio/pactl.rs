//! Parsers for what `pactl` prints: the `-f json` lists of sinks, sources and sink inputs,
//! `-f json info`, and the lines of `pactl subscribe`. Both pipewire-pulse and PulseAudio
//! shapes are read; a missing or odd field is absent, text that is not the expected JSON is an
//! error.

use std::collections::HashMap;

use anyhow::{Result, bail};
use serde_json::{Map, Value};

/// `PA_VOLUME_NORM`: the raw volume of 100 %.
pub const VOLUME_NORM: u32 = 0x1_0000;
/// `PA_VOLUME_MAX`: the largest raw volume the server accepts.
pub const VOLUME_MAX: u32 = u32::MAX / 2;

/// One channel of a device: its position name (`front-left`, `mono`, …) and raw volume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Channel {
    pub position: String,
    pub volume: u32,
}

/// A port of a device, as `active_port` names it.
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
    pub mute: Option<bool>,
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
}

impl Stream {
    /// The process that plays it: `application.process.id`, a positive number.
    pub fn pid(&self) -> Option<u32> {
        self.properties
            .get("application.process.id")?
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|pid| *pid > 0)
    }
}

/// The default devices from `info`.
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

fn json(text: &str) -> Result<Value> {
    match serde_json::from_str(text) {
        Ok(value) => Ok(value),
        Err(error) => {
            let first = text.lines().next().unwrap_or("").trim();
            bail!("pactl did not answer with JSON ({error}): {first:.120}")
        }
    }
}

fn list(text: &str) -> Result<Vec<Map<String, Value>>> {
    let Value::Array(items) = json(text)? else {
        bail!("pactl did not answer with a JSON list");
    };
    Ok(items
        .into_iter()
        .filter_map(|item| match item {
            Value::Object(map) => Some(map),
            _ => None,
        })
        .collect())
}

fn text(map: &Map<String, Value>, key: &str) -> Option<String> {
    match map.get(key)? {
        Value::String(text) if !text.is_empty() && text != "n/a" => Some(text.clone()),
        _ => None,
    }
}

fn index(map: &Map<String, Value>, key: &str) -> Option<u32> {
    match map.get(key)? {
        Value::Number(number) => u32::try_from(number.as_u64()?).ok(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

fn flag(map: &Map<String, Value>, key: &str) -> Option<bool> {
    match map.get(key)? {
        Value::Bool(value) => Some(*value),
        Value::String(text) => match text.as_str() {
            "yes" | "true" | "1" => Some(true),
            "no" | "false" | "0" => Some(false),
            _ => None,
        },
        Value::Number(number) => number.as_u64().map(|number| number != 0),
        _ => None,
    }
}

fn properties(map: &Map<String, Value>) -> HashMap<String, String> {
    let Some(Value::Object(props)) = map.get("properties") else {
        return HashMap::new();
    };
    props
        .iter()
        .filter_map(|(key, value)| {
            let value = match value {
                Value::String(text) => text.clone(),
                Value::Number(number) => number.to_string(),
                Value::Bool(flag) => flag.to_string(),
                _ => return None,
            };
            Some((key.clone(), value))
        })
        .collect()
}

/// A raw volume from one channel's entry: `value`, else `value_percent`, else `db`.
pub fn channel_volume(entry: &Value) -> Option<u32> {
    let raw = match entry {
        Value::Object(entry) => entry
            .get("value")
            .and_then(Value::as_f64)
            .or_else(|| percent(entry.get("value_percent")?.as_str()?))
            .or_else(|| decibels(entry.get("db")?.as_str()?))?,
        Value::Number(number) => number.as_f64()?,
        _ => return None,
    };
    (raw.is_finite() && raw >= 0.0).then(|| raw.round().min(f64::from(VOLUME_MAX)) as u32)
}

/// `"50%"` as a raw volume.
fn percent(text: &str) -> Option<f64> {
    let value: f64 = text.trim().strip_suffix('%')?.trim().parse().ok()?;
    Some(value / 100.0 * f64::from(VOLUME_NORM))
}

/// `"-18.06 dB"` as a raw volume, as `pa_sw_volume_from_dB` (a cubic scale); `-inf` is 0.
fn decibels(text: &str) -> Option<f64> {
    let number = text.trim().strip_suffix("dB")?.trim();
    if number == "-inf" {
        return Some(0.0);
    }
    let db: f64 = number.parse().ok()?;
    Some(10f64.powf(db / 20.0).cbrt() * f64::from(VOLUME_NORM))
}

/// The channels of a device, in the order of `channel_map` when it is given (each position
/// must then have a volume), else in the order of the volume object.
fn channels(map: &Map<String, Value>) -> (Vec<Channel>, bool) {
    let Some(Value::Object(volume)) = map.get("volume") else {
        return (Vec::new(), false);
    };
    if let Some(channel_map) = text(map, "channel_map") {
        let ordered: Option<Vec<Channel>> = channel_map
            .split(',')
            .map(|position| {
                let position = position.trim();
                Some(Channel {
                    position: position.to_owned(),
                    volume: channel_volume(volume.get(position)?)?,
                })
            })
            .collect();
        return ordered.map_or((Vec::new(), false), |channels| (channels, true));
    }
    let channels = volume
        .iter()
        .filter_map(|(position, entry)| {
            Some(Channel {
                position: position.clone(),
                volume: channel_volume(entry)?,
            })
        })
        .collect();
    (channels, false)
}

fn active_port(map: &Map<String, Value>) -> Option<Port> {
    let name = text(map, "active_port")?;
    let kind = match map.get("ports") {
        Some(Value::Array(ports)) => ports.iter().find_map(|port| {
            let port = port.as_object()?;
            (text(port, "name").as_deref() == Some(name.as_str()))
                .then(|| text(port, "type"))
                .flatten()
        }),
        _ => None,
    };
    Some(Port { name, kind })
}

/// `pactl -f json list sinks`. Entries without a name are left out.
pub fn parse_sinks(text_in: &str) -> Result<Vec<Sink>> {
    Ok(list(text_in)?
        .iter()
        .filter_map(|map| {
            let (channels, ordered) = channels(map);
            Some(Sink {
                index: index(map, "index"),
                name: text(map, "name")?,
                description: text(map, "description"),
                mute: flag(map, "mute"),
                channels,
                ordered,
                active_port: active_port(map),
                properties: properties(map),
            })
        })
        .collect())
}

/// `pactl -f json list sources`. Entries without a name are left out.
pub fn parse_sources(text_in: &str) -> Result<Vec<Source>> {
    Ok(list(text_in)?
        .iter()
        .filter_map(|map| {
            let monitor = text(map, "monitor_of_sink").is_some()
                || properties(map).get("device.class").map(String::as_str) == Some("monitor");
            Some(Source {
                name: text(map, "name")?,
                mute: flag(map, "mute"),
                monitor,
            })
        })
        .collect())
}

/// `pactl -f json list sink-inputs`.
pub fn parse_streams(text_in: &str) -> Result<Vec<Stream>> {
    Ok(list(text_in)?
        .iter()
        .map(|map| {
            let (channels, ordered) = channels(map);
            Stream {
                index: index(map, "index"),
                sink: index(map, "sink"),
                corked: flag(map, "corked").unwrap_or(false),
                channels,
                ordered,
                properties: properties(map),
            }
        })
        .collect())
}

/// `pactl -f json info`.
pub fn parse_info(text_in: &str) -> Result<ServerInfo> {
    let Value::Object(map) = json(text_in)? else {
        bail!("pactl did not answer with a JSON object");
    };
    Ok(ServerInfo {
        default_sink: text(&map, "default_sink_name"),
        default_source: text(&map, "default_source_name"),
        cookie: text(&map, "cookie"),
        server_name: text(&map, "server_name"),
    })
}

/// What happened to an object, from a `pactl subscribe` line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventKind {
    New,
    Change,
    Remove,
}

/// Which kind of object an event is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Facility {
    Sink,
    Source,
    SinkInput,
    SourceOutput,
    Module,
    Client,
    SampleCache,
    Server,
    Card,
}

/// One `pactl subscribe` line: `Event 'change' on sink #53`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Event {
    pub kind: EventKind,
    pub facility: Facility,
}

/// The event of a `pactl subscribe` line (run with `LC_ALL=C`); `None` for any other line.
pub fn parse_event(line: &str) -> Option<Event> {
    let rest = line.trim().strip_prefix("Event '")?;
    let (kind, rest) = rest.split_once("' on ")?;
    let (facility, index) = rest.rsplit_once(" #")?;
    index.trim().parse::<i64>().ok()?;
    let kind = match kind {
        "new" => EventKind::New,
        "change" => EventKind::Change,
        "remove" => EventKind::Remove,
        _ => return None,
    };
    let facility = match facility.trim() {
        "sink" => Facility::Sink,
        "source" => Facility::Source,
        "sink-input" => Facility::SinkInput,
        "source-output" => Facility::SourceOutput,
        "module" => Facility::Module,
        "client" => Facility::Client,
        "sample-cache" => Facility::SampleCache,
        "server" => Facility::Server,
        "card" => Facility::Card,
        _ => return None,
    };
    Some(Event { kind, facility })
}

/// Whether an event can change the snapshot. Clients are not: every `pactl` call of ours is a
/// client, so listening to them would loop.
pub fn wakes_watch(event: Event) -> bool {
    matches!(
        event.facility,
        Facility::Sink | Facility::Source | Facility::SinkInput | Facility::Server | Facility::Card
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// `pactl -f json list sinks` from pipewire-pulse (PipeWire 1.0), trimmed.
    pub(crate) const PIPEWIRE_SINKS: &str = r#"[
      {"index":53,"state":"SUSPENDED","name":"alsa_output.pci-0000_00_1f.3.analog-stereo",
       "description":"Built-in Audio Analog Stereo","driver":"PipeWire",
       "sample_specification":"s32le 2ch 48000Hz","channel_map":"front-left,front-right",
       "owner_module":4294967295,"mute":false,
       "volume":{"front-left":{"value":32768,"value_percent":"50%","db":"-18.06 dB"},
                 "front-right":{"value":16384,"value_percent":"25%","db":"-36.12 dB"}},
       "balance":-0.5,"base_volume":{"value":65536,"value_percent":"100%","db":"0.00 dB"},
       "monitor_source":"alsa_output.pci-0000_00_1f.3.analog-stereo.monitor",
       "latency":{"actual":0,"configured":0},"flags":["HARDWARE","HW_MUTE_CTRL"],
       "properties":{"alsa.card":"0","device.bus":"pci","device.form_factor":"internal",
                     "device.api":"alsa","node.nick":"ALC257 Analog","object.serial":"54"},
       "ports":[{"name":"analog-output-speaker","description":"Speakers","type":"Speaker",
                 "priority":100,"availability_group":"","availability":"availability unknown"},
                {"name":"analog-output-headphones","description":"Headphones",
                 "type":"Headphones","priority":200,"availability":"not available"}],
       "active_port":"analog-output-speaker","formats":["pcm"]},
      {"index":61,"state":"RUNNING","name":"bluez_output.00_1B_66_AA_BB_CC.1",
       "description":"WH-1000XM4","driver":"PipeWire","channel_map":"front-left,front-right",
       "mute":true,"volume":{"front-left":{"value":65536,"value_percent":"100%","db":"0.00 dB"},
                             "front-right":{"value":65536,"value_percent":"100%","db":"0.00 dB"}},
       "properties":{"device.bus":"bluetooth","device.api":"bluez5",
                     "device.form_factor":"headphone","api.bluez5.codec":"ldac"},
       "ports":[{"name":"headphone-output","description":"Headphone","type":"Headphones"}],
       "active_port":"headphone-output"},
      {"index":70,"name":"alsa_output.pci-0000_01_00.1.hdmi-stereo","description":"HDMI",
       "channel_map":"front-left,front-right,rear-left,rear-right,front-center,lfe",
       "mute":false,"volume":{"front-left":{"value":65536},"front-right":{"value":65536},
         "rear-left":{"value":65536},"rear-right":{"value":65536},
         "front-center":{"value":65536},"lfe":{"value":65536}},
       "properties":{"device.bus":"pci"},"ports":[{"name":"hdmi-output-0","type":"HDMI"}],
       "active_port":"hdmi-output-0","extra":{"nested":[1,2,3]}}
    ]"#;

    /// `pactl -f json list sinks` from PulseAudio 16: no port types, a USB mono device, a
    /// null sink, values only as percent or dB, nulls.
    pub(crate) const PULSE_SINKS: &str = r#"[
      {"index":0,"name":"alsa_output.usb-Generic_USB_Audio-00.mono-fallback",
       "description":"USB Audio Mono","driver":"module-alsa-card.c","channel_map":"mono",
       "mute":"no","volume":{"mono":{"value_percent":"75%","db":"-7.50 dB"}},
       "properties":{"device.bus":"usb","device.form_factor":null,"device.icon_name":"audio-card-usb"},
       "ports":[{"name":"analog-output","description":"Analog Output"}],
       "active_port":"analog-output"},
      {"index":1,"name":"auto_null","description":"Dummy Output","driver":"module-null-sink.c",
       "channel_map":"front-left,front-right","mute":false,
       "volume":{"front-left":{"db":"-inf dB"},"front-right":{"db":"0.00 dB"}},
       "properties":{"device.class":"abstract"},"ports":[],"active_port":null},
      {"index":2,"description":"nameless"},
      "not an object"
    ]"#;

    #[test]
    fn reads_pipewire_sinks_with_ordered_channels_ports_and_properties() {
        let sinks = parse_sinks(PIPEWIRE_SINKS).unwrap();
        assert_eq!(sinks.len(), 3);
        let speakers = &sinks[0];
        assert_eq!(speakers.name, "alsa_output.pci-0000_00_1f.3.analog-stereo");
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
        let hdmi = &sinks[2];
        let positions: Vec<&str> = hdmi.channels.iter().map(|c| &*c.position).collect();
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
    }

    #[test]
    fn reads_pulseaudio_sinks_with_percent_db_nulls_and_skips_nameless_entries() {
        let sinks = parse_sinks(PULSE_SINKS).unwrap();
        assert_eq!(sinks.len(), 2);
        let usb = &sinks[0];
        assert_eq!(usb.mute, Some(false));
        assert_eq!(usb.channels.len(), 1);
        assert_eq!(usb.channels[0].volume, 49152);
        assert_eq!(usb.active_port.as_ref().unwrap().kind, None);
        assert!(!usb.properties.contains_key("device.form_factor"));
        let null = &sinks[1];
        assert_eq!(null.channels[0].volume, 0);
        assert_eq!(null.channels[1].volume, VOLUME_NORM);
        assert_eq!(null.active_port, None);
    }

    #[test]
    fn a_channel_without_a_volume_drops_the_whole_order() {
        let sinks = parse_sinks(
            r#"[{"name":"a","channel_map":"front-left,front-right",
                 "volume":{"front-left":{"value":100}}}]"#,
        )
        .unwrap();
        assert!(sinks[0].channels.is_empty());
        assert!(!sinks[0].ordered);
    }

    #[test]
    fn without_a_channel_map_the_volumes_are_kept_but_unordered() {
        let sinks = parse_sinks(
            r#"[{"name":"a","volume":{"front-left":{"value":100},"front-right":{"value":50}}}]"#,
        )
        .unwrap();
        assert_eq!(sinks[0].channels.len(), 2);
        assert!(!sinks[0].ordered);
        let none = parse_sinks(r#"[{"name":"a","volume":null,"mute":null}]"#).unwrap();
        assert!(none[0].channels.is_empty());
        assert_eq!(none[0].mute, None);
    }

    #[test]
    fn channel_volume_takes_value_then_percent_then_db() {
        let volume = |text: &str| channel_volume(&serde_json::from_str(text).unwrap());
        assert_eq!(
            volume(r#"{"value":1234,"value_percent":"99%"}"#),
            Some(1234)
        );
        assert_eq!(volume(r#"{"value_percent":"100%"}"#), Some(VOLUME_NORM));
        assert_eq!(volume(r#"{"value_percent":" 0 % "}"#), Some(0));
        assert_eq!(volume(r#"{"value_percent":"153%"}"#), Some(100_270));
        assert_eq!(volume(r#"{"db":"0.00 dB"}"#), Some(VOLUME_NORM));
        assert_eq!(volume(r#"{"db":"-inf dB"}"#), Some(0));
        // -18.06 dB is about 50 % on the cubic scale.
        let half = volume(r#"{"db":"-18.06 dB"}"#).unwrap();
        assert!((32700..32840).contains(&half), "{half}");
        assert_eq!(volume("42"), Some(42));
        assert_eq!(volume(r#"{"value":-1}"#), None);
        assert_eq!(volume(r#"{"value":1e30}"#), Some(VOLUME_MAX));
        assert_eq!(volume(r#"{"value_percent":"loud"}"#), None);
        assert_eq!(volume(r#"{"db":"12"}"#), None);
        assert_eq!(volume(r#"{}"#), None);
        assert_eq!(volume(r#""50%""#), None);
    }

    #[test]
    fn reads_sources_and_tells_monitors_from_microphones() {
        let sources = parse_sources(
            r#"[{"name":"alsa_output.pci.analog-stereo.monitor","mute":false,
                 "monitor_of_sink":"alsa_output.pci.analog-stereo"},
                {"name":"alsa_input.pci.analog-stereo","mute":true,"monitor_of_sink":"n/a"},
                {"name":"pw.monitor","properties":{"device.class":"monitor"}},
                {"name":"mic","monitor_of_sink":null}]"#,
        )
        .unwrap();
        let monitors: Vec<bool> = sources.iter().map(|s| s.monitor).collect();
        assert_eq!(monitors, [true, false, true, false]);
        assert_eq!(sources[1].mute, Some(true));
        assert_eq!(sources[2].mute, None);
    }

    #[test]
    fn reads_streams_with_corked_and_string_or_number_properties() {
        let streams = parse_streams(
            r#"[{"index":80,"sink":53,"corked":false,"mute":false,
                 "properties":{"application.name":"Firefox","application.process.id":"4242",
                               "application.process.binary":"firefox"}},
                {"index":81,"corked":true,"properties":{"application.process.id":77,
                                                       "x.flag":true,"x.null":null}},
                {"index":82}]"#,
        )
        .unwrap();
        assert_eq!(streams.len(), 3);
        assert!(!streams[0].corked);
        assert_eq!(streams[0].properties["application.process.id"], "4242");
        assert!(streams[1].corked);
        assert_eq!(streams[1].properties["application.process.id"], "77");
        assert_eq!(streams[1].properties["x.flag"], "true");
        assert!(!streams[1].properties.contains_key("x.null"));
        assert!(!streams[2].corked);
        assert!(streams[2].properties.is_empty());
        assert!(parse_streams("[]").unwrap().is_empty());
        assert_eq!((streams[0].index, streams[0].sink), (Some(80), Some(53)));
        assert_eq!((streams[1].index, streams[1].sink), (Some(81), None));
        assert_eq!(streams[0].pid(), Some(4242));
        assert_eq!(streams[1].pid(), Some(77));
        assert_eq!(streams[2].pid(), None);
    }

    #[test]
    fn stream_indexes_volumes_and_pids_must_be_plain_numbers() {
        let streams = parse_streams(
            r#"[{"index":7,"channel_map":"front-left,front-right",
                 "volume":{"front-left":{"value":65536},"front-right":{"value":32768}},
                 "properties":{"application.process.id":"0"}},
                {"index":-1,"sink":4294967296,"properties":{"application.process.id":"-5"}},
                {"index":"12; rm","properties":{"application.process.id":"9 9"}},
                {"index":1.5,"volume":{"mono":{"value":100}}}]"#,
        )
        .unwrap();
        assert_eq!(streams[0].index, Some(7));
        assert!(streams[0].ordered);
        let volumes: Vec<u32> = streams[0].channels.iter().map(|c| c.volume).collect();
        assert_eq!(volumes, [65536, 32768]);
        assert_eq!(streams[0].pid(), None, "pid 0 is no process");
        assert_eq!((streams[1].index, streams[1].sink), (None, None));
        assert_eq!(streams[1].pid(), None);
        assert_eq!(streams[2].index, None);
        assert_eq!(streams[2].pid(), None);
        assert_eq!(streams[3].index, None);
        assert!(!streams[3].ordered, "no channel map");
        assert_eq!(streams[3].channels.len(), 1);
    }

    #[test]
    fn the_server_identity_needs_its_cookie() {
        let info = parse_info(r#"{"server_name":"pulseaudio","cookie":"ab:cd"}"#).unwrap();
        assert_eq!(info.identity().as_deref(), Some("pulseaudio|ab:cd"));
        let other = parse_info(r#"{"server_name":"pulseaudio","cookie":"ab:ce"}"#).unwrap();
        assert_ne!(info.identity(), other.identity());
        let nameless = parse_info(r#"{"cookie":"1:2"}"#).unwrap();
        assert_eq!(nameless.identity().as_deref(), Some("|1:2"));
        assert_eq!(
            parse_info(r#"{"server_name":"x"}"#).unwrap().identity(),
            None
        );
        assert_eq!(parse_info(r#"{"cookie":""}"#).unwrap().identity(), None);
    }

    #[test]
    fn reads_the_default_devices_from_info() {
        let info = parse_info(
            r#"{"server_string":"/run/user/1000/pulse/native","server_name":"PulseAudio (on PipeWire 1.0.5)",
                "default_sink_name":"alsa_output.pci.analog-stereo",
                "default_source_name":"alsa_input.pci.analog-stereo","cookie":"1:2"}"#,
        )
        .unwrap();
        assert_eq!(
            info.default_sink.as_deref(),
            Some("alsa_output.pci.analog-stereo")
        );
        assert_eq!(
            info.default_source.as_deref(),
            Some("alsa_input.pci.analog-stereo")
        );
        let empty = parse_info(r#"{"default_sink_name":"","default_source_name":null}"#).unwrap();
        assert_eq!(empty, ServerInfo::default());
    }

    #[test]
    fn text_that_is_not_the_expected_json_is_an_error() {
        let refused = "Verbindungsaufbau fehlgeschlagen: Verbindung verweigert";
        for bad in [
            "",
            refused,
            "Connection failure: Connection refused",
            "[{\"name\":\"a\"",
            "pactl: invalid option -- 'f'",
        ] {
            assert!(parse_sinks(bad).is_err(), "{bad}");
            assert!(parse_info(bad).is_err(), "{bad}");
        }
        assert!(parse_sinks("{}").is_err());
        assert!(parse_info("[]").is_err());
        let message = parse_sources(refused).unwrap_err().to_string();
        assert!(message.contains("Verbindungsaufbau"), "{message}");
    }

    #[test]
    fn parses_subscribe_lines_and_ignores_garbage() {
        let event = |kind, facility| Some(Event { kind, facility });
        assert_eq!(
            parse_event("Event 'change' on sink #53"),
            event(EventKind::Change, Facility::Sink)
        );
        assert_eq!(
            parse_event("Event 'new' on sink-input #80\n"),
            event(EventKind::New, Facility::SinkInput)
        );
        assert_eq!(
            parse_event("Event 'remove' on source-output #4"),
            event(EventKind::Remove, Facility::SourceOutput)
        );
        assert_eq!(
            parse_event("Event 'change' on server #4294967295"),
            event(EventKind::Change, Facility::Server)
        );
        assert_eq!(
            parse_event("Event 'change' on server #-1"),
            event(EventKind::Change, Facility::Server)
        );
        assert_eq!(
            parse_event("Event 'new' on sample-cache #0"),
            event(EventKind::New, Facility::SampleCache)
        );
        for garbage in [
            "",
            "Event",
            "Event 'change' on sink",
            "Event 'change' on sink #x",
            "Event 'explode' on sink #1",
            "Event 'change' on toaster #1",
            "Ereignis »change« auf Sink #53",
            "Connection failure: Connection refused",
        ] {
            assert_eq!(parse_event(garbage), None, "{garbage}");
        }
    }

    #[test]
    fn only_device_stream_server_and_card_events_wake_the_watch() {
        let wakes = |facility| {
            wakes_watch(Event {
                kind: EventKind::Change,
                facility,
            })
        };
        for facility in [
            Facility::Sink,
            Facility::Source,
            Facility::SinkInput,
            Facility::Server,
            Facility::Card,
        ] {
            assert!(wakes(facility), "{facility:?}");
        }
        for facility in [
            Facility::Client,
            Facility::Module,
            Facility::SampleCache,
            Facility::SourceOutput,
        ] {
            assert!(!wakes(facility), "{facility:?}");
        }
    }
}
