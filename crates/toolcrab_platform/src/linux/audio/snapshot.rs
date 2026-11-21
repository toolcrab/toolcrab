//! An [`AudioSnapshot`] from what `pactl` lists, with the macOS backend's meaning: one
//! [`AudioProcess`] per pid (the audio service groups them into apps), the default sink as the
//! default output, and its loudest channel as the output volume.

use std::collections::BTreeMap;

use super::pactl::{ServerInfo, Sink, Source, Stream, VOLUME_NORM};
use crate::{AppId, AppIdKind, AudioProcess, AudioSnapshot, OutputDevice, Pid, Transport};

/// Everything one snapshot is made of.
#[derive(Debug, Clone, Default)]
pub struct Lists {
    pub info: ServerInfo,
    pub sinks: Vec<Sink>,
    pub sources: Vec<Source>,
    pub streams: Vec<Stream>,
}

/// How a sink is connected, from its properties and active port; `Other` when nothing says.
pub fn transport(sink: &Sink) -> Transport {
    let prop = |key: &str| {
        sink.properties
            .get(key)
            .map(|value| value.to_ascii_lowercase())
            .unwrap_or_default()
    };
    let (bus, api, form) = (
        prop("device.bus"),
        prop("device.api"),
        prop("device.form_factor"),
    );
    let name = sink.name.to_ascii_lowercase();
    let port = sink.active_port.as_ref();
    let port_name = port
        .map(|port| port.name.to_ascii_lowercase())
        .unwrap_or_default();
    let port_kind = port
        .and_then(|port| port.kind.as_deref())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let port_says = |words: &[&str]| {
        words
            .iter()
            .any(|word| port_kind == *word || port_name.contains(word))
    };
    if bus == "bluetooth" || api == "bluez5" || name.starts_with("bluez_") {
        Transport::Bluetooth
    } else if name.starts_with("raop") || api == "raop" {
        Transport::AirPlay
    } else if matches!(prop("device.class").as_str(), "abstract" | "filter")
        || prop("factory.name") == "support.null-audio-sink"
        || name == "auto_null"
    {
        Transport::Virtual
    } else if bus == "usb" {
        Transport::Usb
    } else if port_says(&["hdmi", "displayport"]) || name.contains("hdmi") || form == "tv" {
        Transport::Display
    } else if matches!(form.as_str(), "headphone" | "headset" | "handset")
        || port_says(&["headphone", "headset"])
    {
        Transport::Headphones
    } else if matches!(form.as_str(), "internal" | "speaker") || port_says(&["speaker"]) {
        Transport::BuiltInSpeakers
    } else {
        Transport::Other
    }
}

/// The listed output devices (Toolcrab's own left out), by name then id so the order does not
/// follow the server's indexes, which change on every reconnect.
pub fn outputs(sinks: &[Sink]) -> Vec<OutputDevice> {
    let mut outputs: Vec<OutputDevice> = sinks
        .iter()
        .filter(|sink| crate::audio::is_listed_output(&sink.name, sink.channels.len().max(1)))
        .map(|sink| OutputDevice {
            uid: sink.name.clone(),
            name: sink
                .description
                .clone()
                .unwrap_or_else(|| sink.name.clone()),
            transport: transport(sink),
        })
        .collect();
    outputs.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.uid.cmp(&b.uid))
    });
    outputs
}

/// The volume of the loudest channel, 0 to 1 (more than 100 % reads as 1); `None` without
/// channel volumes.
pub fn output_volume(sink: &Sink) -> Option<f32> {
    let loudest = sink.channels.iter().map(|channel| channel.volume).max()?;
    Some(crate::clamp_volume(
        (f64::from(loudest) / f64::from(VOLUME_NORM)) as f32,
    ))
}

/// One process per pid that has a playback stream, by pid. A process plays while any of its
/// streams is not corked (paused). Streams without a pid are left out.
pub fn processes(streams: &[Stream]) -> Vec<AudioProcess> {
    let mut by_pid: BTreeMap<u32, AudioProcess> = BTreeMap::new();
    for stream in streams {
        let prop = |key: &str| {
            stream
                .properties
                .get(key)
                .map(|value| value.trim())
                .filter(|value| !value.is_empty())
        };
        let Some(pid) = prop("application.process.id")
            .and_then(|pid| pid.parse::<u32>().ok())
            .filter(|pid| *pid > 0)
        else {
            continue;
        };
        let app_id = prop("pipewire.access.portal.app_id")
            .map(|id| AppId::new(AppIdKind::Desktop, id.to_owned()));
        let name = prop("application.process.binary")
            .or_else(|| prop("application.name"))
            .map(str::to_owned);
        let process = by_pid.entry(pid).or_insert_with(|| AudioProcess {
            pid: Pid(pid),
            app_id: None,
            name: None,
            is_playing: false,
        });
        process.is_playing |= !stream.corked;
        if process.app_id.is_none() {
            process.app_id = app_id;
        }
        if process.name.is_none() {
            process.name = name;
        }
    }
    by_pid.into_values().collect()
}

/// The default sink, when the server names one that exists.
pub fn default_sink<'a>(info: &ServerInfo, sinks: &'a [Sink]) -> Option<&'a Sink> {
    let name = info.default_sink.as_deref()?;
    sinks.iter().find(|sink| sink.name == name)
}

/// The default source when it exists and is a microphone, not the monitor of a sink.
pub fn default_input<'a>(info: &ServerInfo, sources: &'a [Source]) -> Option<&'a Source> {
    let name = info.default_source.as_deref()?;
    sources
        .iter()
        .find(|source| source.name == name && !source.monitor)
}

pub fn snapshot(lists: &Lists) -> AudioSnapshot {
    let output = default_sink(&lists.info, &lists.sinks);
    AudioSnapshot {
        processes: processes(&lists.streams),
        default_output: output.map(|sink| sink.name.clone()),
        output_muted: output.and_then(|sink| sink.mute),
        input_muted: default_input(&lists.info, &lists.sources).and_then(|source| source.mute),
        output_volume: output.and_then(output_volume),
        outputs: outputs(&lists.sinks),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::linux::audio::pactl::tests::{PIPEWIRE_SINKS, PULSE_SINKS};
    use crate::linux::audio::pactl::{Channel, Port, parse_sinks};

    fn sink(name: &str, props: &[(&str, &str)], port: Option<(&str, Option<&str>)>) -> Sink {
        Sink {
            name: name.into(),
            properties: props
                .iter()
                .map(|(key, value)| ((*key).into(), (*value).into()))
                .collect(),
            active_port: port.map(|(name, kind)| Port {
                name: name.into(),
                kind: kind.map(Into::into),
            }),
            ..Sink::default()
        }
    }

    fn stream(props: &[(&str, &str)], corked: bool) -> Stream {
        Stream {
            corked,
            properties: props
                .iter()
                .map(|(key, value)| ((*key).into(), (*value).into()))
                .collect::<HashMap<_, _>>(),
            ..Stream::default()
        }
    }

    #[test]
    fn the_fixtures_map_to_the_transports() {
        let pipewire = parse_sinks(PIPEWIRE_SINKS).unwrap();
        let kinds: Vec<Transport> = pipewire.iter().map(transport).collect();
        assert_eq!(
            kinds,
            [
                Transport::BuiltInSpeakers,
                Transport::Bluetooth,
                Transport::Display
            ]
        );
        let pulse = parse_sinks(PULSE_SINKS).unwrap();
        let kinds: Vec<Transport> = pulse.iter().map(transport).collect();
        assert_eq!(kinds, [Transport::Usb, Transport::Virtual]);
    }

    #[test]
    fn transport_rules_from_bus_form_factor_and_port() {
        let cases = [
            (sink("bluez_output.x", &[], None), Transport::Bluetooth),
            (
                sink(
                    "x",
                    &[("device.api", "bluez5"), ("device.bus", "usb")],
                    None,
                ),
                Transport::Bluetooth,
            ),
            (sink("raop_sink.kitchen", &[], None), Transport::AirPlay),
            (
                sink("null", &[("factory.name", "support.null-audio-sink")], None),
                Transport::Virtual,
            ),
            (
                sink("eq", &[("device.class", "filter")], None),
                Transport::Virtual,
            ),
            (
                sink(
                    "usb",
                    &[("device.bus", "USB"), ("device.form_factor", "headset")],
                    None,
                ),
                Transport::Usb,
            ),
            (
                sink("x", &[], Some(("hdmi-output-1", None))),
                Transport::Display,
            ),
            (
                sink("x", &[], Some(("port", Some("DisplayPort")))),
                Transport::Display,
            ),
            (
                sink("x", &[("device.form_factor", "headphone")], None),
                Transport::Headphones,
            ),
            (
                sink(
                    "x",
                    &[("device.form_factor", "internal")],
                    Some(("analog-output-headphones", Some("Headphones"))),
                ),
                Transport::Headphones,
            ),
            (
                sink("x", &[], Some(("analog-output-speaker", None))),
                Transport::BuiltInSpeakers,
            ),
            (
                sink("x", &[("device.form_factor", "speaker")], None),
                Transport::BuiltInSpeakers,
            ),
            (
                sink("x", &[], Some(("analog-output", Some("Line")))),
                Transport::Other,
            ),
            (sink("x", &[("device.bus", "pci")], None), Transport::Other),
        ];
        for (sink, expected) in cases {
            assert_eq!(transport(&sink), expected, "{sink:?}");
        }
    }

    #[test]
    fn outputs_are_sorted_by_name_and_leave_out_our_own_devices() {
        let mut sinks = vec![
            Sink {
                description: Some("zeta".into()),
                ..sink("b", &[], None)
            },
            Sink {
                description: Some("Alpha".into()),
                ..sink("c", &[], None)
            },
            Sink {
                description: Some("alpha".into()),
                ..sink("a", &[], None)
            },
            sink("org.toolcrab.Toolcrab.tap", &[], None),
            sink("no-description", &[], None),
        ];
        let names = |sinks: &[Sink]| -> Vec<(String, String)> {
            outputs(sinks)
                .into_iter()
                .map(|output| (output.name, output.uid))
                .collect()
        };
        let expected = vec![
            ("alpha".to_string(), "a".to_string()),
            ("Alpha".into(), "c".into()),
            ("no-description".into(), "no-description".into()),
            ("zeta".into(), "b".into()),
        ];
        assert_eq!(names(&sinks), expected);
        sinks.reverse();
        assert_eq!(
            names(&sinks),
            expected,
            "the server's order does not matter"
        );
        assert!(outputs(&[]).is_empty());
    }

    #[test]
    fn the_output_volume_is_the_loudest_channel() {
        let with = |volumes: &[u32]| Sink {
            channels: volumes
                .iter()
                .map(|volume| Channel {
                    position: "aux0".into(),
                    volume: *volume,
                })
                .collect(),
            ..Sink::default()
        };
        assert_eq!(output_volume(&with(&[32768, 16384])), Some(0.5));
        assert_eq!(output_volume(&with(&[0, 0])), Some(0.0));
        assert_eq!(output_volume(&with(&[VOLUME_NORM])), Some(1.0));
        assert_eq!(output_volume(&with(&[VOLUME_NORM * 3 / 2])), Some(1.0));
        assert_eq!(output_volume(&with(&[1])), Some(1.0 / 65536.0));
        assert_eq!(output_volume(&with(&[])), None);
    }

    #[test]
    fn streams_make_one_process_per_pid_sorted_and_playing_unless_all_corked() {
        let processes = processes(&[
            stream(
                &[
                    ("application.process.id", "300"),
                    ("application.process.binary", "firefox"),
                    ("application.name", "Firefox"),
                ],
                true,
            ),
            stream(
                &[
                    ("application.process.id", "12"),
                    ("application.name", "Music"),
                    ("pipewire.access.portal.app_id", "org.gnome.Music"),
                ],
                false,
            ),
            stream(&[("application.process.id", "300")], false),
            stream(&[("application.process.id", "41")], true),
            stream(&[("application.process.id", "41")], true),
            stream(&[("application.name", "no pid")], false),
            stream(&[("application.process.id", "0")], false),
            stream(&[("application.process.id", "-5")], false),
            stream(&[("application.process.id", " ")], false),
        ]);
        assert_eq!(
            processes,
            vec![
                AudioProcess {
                    pid: Pid(12),
                    app_id: Some(AppId::new(AppIdKind::Desktop, "org.gnome.Music")),
                    name: Some("Music".into()),
                    is_playing: true,
                },
                AudioProcess {
                    pid: Pid(41),
                    app_id: None,
                    name: None,
                    is_playing: false,
                },
                AudioProcess {
                    pid: Pid(300),
                    app_id: None,
                    name: Some("firefox".into()),
                    is_playing: true,
                },
            ]
        );
        assert!(super::processes(&[]).is_empty());
    }

    #[test]
    fn a_snapshot_names_the_default_devices_and_their_state() {
        let lists = Lists {
            info: ServerInfo {
                default_sink: Some("alsa_output.pci-0000_00_1f.3.analog-stereo".into()),
                default_source: Some("mic".into()),
                ..ServerInfo::default()
            },
            sinks: parse_sinks(PIPEWIRE_SINKS).unwrap(),
            sources: vec![Source {
                name: "mic".into(),
                mute: Some(true),
                monitor: false,
            }],
            streams: vec![stream(&[("application.process.id", "7")], false)],
        };
        let snapshot = snapshot(&lists);
        assert_eq!(
            snapshot.default_output.as_deref(),
            Some("alsa_output.pci-0000_00_1f.3.analog-stereo")
        );
        assert_eq!(snapshot.output_muted, Some(false));
        assert_eq!(snapshot.input_muted, Some(true));
        assert_eq!(snapshot.output_volume, Some(0.5));
        assert_eq!(snapshot.outputs.len(), 3);
        assert_eq!(snapshot.processes.len(), 1);
    }

    #[test]
    fn a_missing_or_stale_default_and_a_monitor_input_are_absent() {
        let lists = Lists {
            info: ServerInfo {
                default_sink: Some("gone".into()),
                default_source: Some("speakers.monitor".into()),
                ..ServerInfo::default()
            },
            sinks: parse_sinks(PIPEWIRE_SINKS).unwrap(),
            sources: vec![Source {
                name: "speakers.monitor".into(),
                mute: Some(false),
                monitor: true,
            }],
            streams: Vec::new(),
        };
        let snapshot = snapshot(&lists);
        assert_eq!(snapshot.default_output, None);
        assert_eq!(snapshot.output_muted, None);
        assert_eq!(snapshot.output_volume, None);
        assert_eq!(snapshot.input_muted, None);
        assert_eq!(super::snapshot(&Lists::default()), AudioSnapshot::default());
    }
}
