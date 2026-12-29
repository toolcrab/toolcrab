//! An [`AudioSnapshot`] from what the sound server lists, with the macOS backend's meaning: one
//! [`AudioProcess`] per pid, or per app identity for streams without one (the audio service
//! groups them into apps), the default sink as the default output, and its loudest channel as
//! the output volume.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::server::{ServerInfo, Sink, Source, Stream, VOLUME_NORM, is_unknown_process};
use crate::linux::apps::DesktopEntry;
use crate::{
    AppId, AppIdKind, AppInfo, AudioProcess, AudioSnapshot, DeviceFacts, OutputDevice, Pid,
    Transport,
};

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

/// The listed input devices (monitors left out), sorted as [`outputs`]. A source has no
/// transport the icon could tell, so it is `Other`.
pub fn inputs(sources: &[Source]) -> Vec<OutputDevice> {
    let mut inputs: Vec<OutputDevice> = sources
        .iter()
        .filter(|source| !source.monitor)
        .map(|source| OutputDevice {
            uid: source.name.clone(),
            name: source
                .description
                .clone()
                .unwrap_or_else(|| source.name.clone()),
            transport: Transport::Other,
        })
        .collect();
    inputs.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.uid.cmp(&b.uid))
    });
    inputs
}

/// The volume of the loudest channel, 0 to 1 (more than 100 % reads as 1); `None` without
/// channel volumes.
pub fn output_volume(sink: &Sink) -> Option<f32> {
    volume(&sink.channels)
}

fn volume(channels: &[super::server::Channel]) -> Option<f32> {
    let loudest = channels.iter().map(|channel| channel.volume).max()?;
    Some(crate::clamp_volume(
        (f64::from(loudest) / f64::from(VOLUME_NORM)) as f32,
    ))
}

/// Finds the installed app (desktop entry) an app identity names ([`Index::find`]).
///
/// [`Index::find`]: crate::linux::apps::Index::find
pub type DesktopLookup = Arc<dyn Fn(&str) -> Option<DesktopEntry> + Send + Sync>;

/// One process per pid that has a playback stream, by pid ([`Stream::pid`]: streams without a
/// process share the pid of their app identity). A process plays while any of its streams is
/// not corked (paused). A stream without a process names its app itself: the desktop entry
/// `apps` finds for the first of its identities that has one, else its own name and identity.
/// Streams naming neither a process nor an app are left out.
pub fn processes(
    streams: &[Stream],
    apps: &dyn Fn(&str) -> Option<DesktopEntry>,
) -> Vec<AudioProcess> {
    let mut by_pid: BTreeMap<u32, AudioProcess> = BTreeMap::new();
    for stream in streams {
        let Some(pid) = stream.pid() else {
            continue;
        };
        let prop = |key: &str| {
            stream
                .properties
                .get(key)
                .map(|value| value.trim())
                .filter(|value| !value.is_empty())
        };
        let process = by_pid.entry(pid).or_insert_with(|| AudioProcess {
            pid: Pid(pid),
            app_id: None,
            name: None,
            is_playing: false,
            app: is_unknown_process(pid)
                .then(|| stream_app(stream, pid, apps))
                .flatten(),
        });
        process.is_playing |= !stream.corked;
        if let Some(app) = &process.app {
            process.app_id.clone_from(&app.app_id);
            process.name = Some(app.name.clone());
            continue;
        }
        if process.app_id.is_none() {
            process.app_id = prop("pipewire.access.portal.app_id")
                .map(|id| AppId::new(AppIdKind::Desktop, id.to_owned()));
        }
        if process.name.is_none() {
            process.name = prop("application.process.binary")
                .or_else(|| prop("application.name"))
                .map(str::to_owned);
        }
    }
    by_pid.into_values().collect()
}

/// The app a stream without a process stands for.
fn stream_app(
    stream: &Stream,
    pid: u32,
    apps: &dyn Fn(&str) -> Option<DesktopEntry>,
) -> Option<AppInfo> {
    let identities = stream.identities();
    if let Some(entry) = identities.iter().find_map(|identity| apps(identity)) {
        return Some(AppInfo {
            pid: Pid(pid),
            app_id: Some(AppId::new(AppIdKind::Desktop, entry.id)),
            name: entry.name,
        });
    }
    let identity = *identities.first()?;
    let name = [&stream.properties, &stream.client]
        .into_iter()
        .find_map(|properties| {
            properties
                .get("application.name")
                .map(|name| name.trim())
                .filter(|name| !name.is_empty())
        })
        .unwrap_or(identity);
    Some(AppInfo {
        pid: Pid(pid),
        app_id: Some(AppId::new(AppIdKind::Desktop, identity)),
        name: name.to_owned(),
    })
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

/// [`crate::headset_call_mode`] from the names of the default source and sink: a BlueZ node's
/// name holds its headset's address. A monitor of a sink is no microphone.
pub fn headset_call_mode(info: &ServerInfo) -> bool {
    let facts = |name: &str| DeviceFacts {
        uid: name.into(),
        transport: if name.starts_with("bluez_") {
            Transport::Bluetooth
        } else {
            Transport::Other
        },
        related: Vec::new(),
    };
    match (info.default_source.as_deref(), info.default_sink.as_deref()) {
        (Some(source), Some(sink)) if !source.ends_with(".monitor") => {
            crate::audio::one_bluetooth_headset(&facts(source), &facts(sink))
        }
        _ => false,
    }
}

pub fn snapshot(lists: &Lists, apps: &dyn Fn(&str) -> Option<DesktopEntry>) -> AudioSnapshot {
    let output = default_sink(&lists.info, &lists.sinks);
    let input = default_input(&lists.info, &lists.sources);
    AudioSnapshot {
        processes: processes(&lists.streams, apps),
        default_output: output.map(|sink| sink.name.clone()).into(),
        output_muted: output.and_then(|sink| sink.mute).into(),
        input_muted: input.and_then(|source| source.mute).into(),
        output_volume: output.and_then(output_volume).into(),
        outputs: outputs(&lists.sinks),
        default_input: input.map(|source| source.name.clone()).into(),
        input_volume: input.and_then(|source| volume(&source.channels)).into(),
        inputs: inputs(&lists.sources),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::audio::{ControlState, DefaultDevice};
    use crate::linux::audio::server::tests::{pipewire_sinks, pulse_sinks};
    use crate::linux::audio::server::{Channel, Port, identity_pid};

    #[test]
    fn a_headsets_own_source_and_its_sink_put_it_in_call_mode() {
        let info = |source: Option<&str>, sink: Option<&str>| ServerInfo {
            default_source: source.map(Into::into),
            default_sink: sink.map(Into::into),
            ..ServerInfo::default()
        };
        let pipewire_out = Some("bluez_output.00_1B_66_AA_BB_CC.1");
        let pulse_out = Some("bluez_sink.00_1B_66_AA_BB_CC.headset_head_unit");
        for (source, sink) in [
            (Some("bluez_input.00_1B_66_AA_BB_CC.0"), pipewire_out),
            (Some("bluez_input.00:1B:66:AA:BB:CC.0"), pipewire_out),
            (
                Some("bluez_source.00_1B_66_AA_BB_CC.headset_head_unit"),
                pulse_out,
            ),
        ] {
            assert!(headset_call_mode(&info(source, sink)), "{source:?}");
        }
        let built_in_mic = Some("alsa_input.pci-0000_00_1f.3.analog-stereo");
        for (source, sink, why) in [
            (built_in_mic, pipewire_out, "another microphone"),
            (
                Some("bluez_input.00_1B_66_AA_BB_CC.0"),
                Some("alsa_output.pci-0000_00_1f.3.analog-stereo"),
                "the speakers play",
            ),
            (
                Some("bluez_input.11_22_33_44_55_66.0"),
                pipewire_out,
                "two headsets",
            ),
            (
                Some("bluez_output.00_1B_66_AA_BB_CC.1.monitor"),
                pipewire_out,
                "the headset's monitor",
            ),
            (None, pipewire_out, "no source"),
            (Some("bluez_input.00_1B_66_AA_BB_CC.0"), None, "no sink"),
            (
                Some("bluez_input.headset"),
                Some("bluez_output.headset"),
                "no address",
            ),
        ] {
            assert!(!headset_call_mode(&info(source, sink)), "{why}");
        }
    }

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

    fn source(name: &str, description: Option<&str>, monitor: bool, volume: u32) -> Source {
        Source {
            name: name.into(),
            description: description.map(Into::into),
            monitor,
            mute: Some(false),
            channels: vec![Channel {
                position: "mono".into(),
                volume,
            }],
        }
    }

    #[test]
    fn the_input_list_leaves_out_monitors_and_the_default_is_a_microphone() {
        let sources = vec![
            source(
                "speakers.monitor",
                Some("Monitor of Speakers"),
                true,
                VOLUME_NORM,
            ),
            source("usb-mic", Some("USB microphone"), false, VOLUME_NORM / 2),
            source("builtin-mic", Some("built-in Mic"), false, VOLUME_NORM),
            source("nameless", None, false, 0),
        ];
        let mut lists = Lists {
            sources,
            ..Lists::default()
        };
        lists.info.default_source = Some("usb-mic".into());
        let shot = snapshot(&lists, &none);
        let uids: Vec<&str> = shot.inputs.iter().map(|input| input.uid.as_str()).collect();
        assert_eq!(
            uids,
            ["builtin-mic", "nameless", "usb-mic"],
            "by name, no monitor"
        );
        assert_eq!(shot.inputs[1].name, "nameless", "no description: the name");
        assert_eq!(shot.default_input.uid(), Some("usb-mic"));
        assert_eq!(shot.input_volume, ControlState::Present(0.5));
        assert_eq!(shot.input_muted, ControlState::Present(false));

        lists.info.default_source = Some("speakers.monitor".into());
        let shot = snapshot(&lists, &none);
        assert_eq!(
            shot.default_input,
            DefaultDevice::Missing,
            "a monitor is no microphone"
        );
        assert_eq!(shot.input_volume, ControlState::Absent);
        assert_eq!(shot.input_muted, ControlState::Absent);
        assert_eq!(shot.inputs.len(), 3);

        lists.sources.retain(|source| source.monitor);
        assert!(
            snapshot(&lists, &none).inputs.is_empty(),
            "only monitors: no input"
        );
    }

    #[test]
    fn the_fixtures_map_to_the_transports() {
        let pipewire = pipewire_sinks();
        let kinds: Vec<Transport> = pipewire.iter().map(transport).collect();
        assert_eq!(
            kinds,
            [
                Transport::BuiltInSpeakers,
                Transport::Bluetooth,
                Transport::Display
            ]
        );
        let pulse = pulse_sinks();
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

    fn none(_: &str) -> Option<DesktopEntry> {
        None
    }

    const CELLULOID: &str = "io.github.celluloid_player.Celluloid";

    /// Knows Celluloid only.
    fn installed(identity: &str) -> Option<DesktopEntry> {
        (identity == CELLULOID).then(|| DesktopEntry {
            id: CELLULOID.into(),
            name: "Celluloid".into(),
            icon: Some(CELLULOID.into()),
            exec: vec!["celluloid".into()],
            ..DesktopEntry::default()
        })
    }

    fn desktop(id: &str) -> Option<AppId> {
        Some(AppId::new(AppIdKind::Desktop, id))
    }

    #[test]
    fn streams_make_one_process_per_pid_sorted_and_playing_unless_all_corked() {
        let processes = processes(
            &[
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
                stream(&[("application.process.id", "0")], false),
                stream(&[("application.process.id", "-5")], false),
                stream(&[("application.process.id", " ")], false),
                stream(&[], false),
            ],
            &none,
        );
        assert_eq!(
            processes,
            vec![
                AudioProcess {
                    pid: Pid(12),
                    app_id: desktop("org.gnome.Music"),
                    name: Some("Music".into()),
                    is_playing: true,
                    app: None,
                },
                AudioProcess {
                    pid: Pid(41),
                    app_id: None,
                    name: None,
                    is_playing: false,
                    app: None,
                },
                AudioProcess {
                    pid: Pid(300),
                    app_id: None,
                    name: Some("firefox".into()),
                    is_playing: true,
                    app: None,
                },
            ]
        );
        assert!(super::processes(&[], &none).is_empty());
    }

    #[test]
    fn a_stream_without_a_process_is_its_desktop_app_and_shares_its_row() {
        let celluloid = |corked| stream(&[("application.name", CELLULOID)], corked);
        let processes = processes(&[celluloid(true), celluloid(false)], &installed);
        let pid = identity_pid(CELLULOID);
        let app = AppInfo {
            pid: Pid(pid),
            app_id: desktop(CELLULOID),
            name: "Celluloid".into(),
        };
        assert_eq!(
            processes,
            vec![AudioProcess {
                pid: Pid(pid),
                app_id: desktop(CELLULOID),
                name: Some("Celluloid".into()),
                is_playing: true,
                app: Some(app),
            }],
            "two streams of one identity are one process, playing when either plays"
        );
    }

    #[test]
    fn a_stream_without_a_process_finds_its_entry_by_any_identity() {
        let processes = processes(
            &[stream(
                &[
                    ("application.process.binary", "celluloid"),
                    ("application.name", CELLULOID),
                ],
                false,
            )],
            &installed,
        );
        let app = processes[0].app.as_ref().unwrap();
        assert_eq!(
            processes[0].pid,
            Pid(identity_pid("celluloid")),
            "keyed by the first"
        );
        assert_eq!(
            app.app_id,
            desktop(CELLULOID),
            "named by the one that matches"
        );
        assert_eq!(app.name, "Celluloid");
    }

    #[test]
    fn a_stream_without_a_process_or_an_entry_keeps_its_raw_name() {
        let processes = processes(
            &[
                stream(&[("application.process.binary", "mystery-player")], false),
                stream(
                    &[
                        ("application.id", "org.example.Unknown"),
                        ("application.name", " Unknown Player "),
                    ],
                    true,
                ),
            ],
            &installed,
        );
        let apps: Vec<(Option<AppId>, String, Option<String>)> = processes
            .iter()
            .map(|process| {
                let app = process.app.clone().unwrap();
                (app.app_id, app.name, process.name.clone())
            })
            .collect();
        let mut expected = vec![
            (
                desktop("mystery-player"),
                "mystery-player".to_string(),
                Some("mystery-player".to_string()),
            ),
            (
                desktop("org.example.Unknown"),
                "Unknown Player".into(),
                Some("Unknown Player".into()),
            ),
        ];
        if identity_pid("org.example.Unknown") < identity_pid("mystery-player") {
            expected.reverse();
        }
        assert_eq!(apps, expected);
    }

    #[test]
    fn a_stream_of_a_known_process_does_not_ask_for_a_desktop_entry() {
        let asked = std::cell::Cell::new(false);
        let lookup = |identity: &str| {
            asked.set(true);
            installed(identity)
        };
        let processes = processes(
            &[stream(
                &[
                    ("application.process.id", "77"),
                    ("application.name", CELLULOID),
                ],
                false,
            )],
            &lookup,
        );
        assert_eq!(processes[0].pid, Pid(77));
        assert_eq!(processes[0].app, None);
        assert!(!asked.get());
    }

    #[test]
    fn a_snapshot_names_the_default_devices_and_their_state() {
        let lists = Lists {
            info: ServerInfo {
                default_sink: Some("alsa_output.pci-0000_00_1f.3.analog-stereo".into()),
                default_source: Some("mic".into()),
                ..ServerInfo::default()
            },
            sinks: pipewire_sinks(),
            sources: vec![Source {
                name: "mic".into(),
                mute: Some(true),
                monitor: false,
                ..Source::default()
            }],
            streams: vec![stream(&[("application.process.id", "7")], false)],
        };
        let snapshot = snapshot(&lists, &none);
        assert_eq!(
            snapshot.default_output.uid(),
            Some("alsa_output.pci-0000_00_1f.3.analog-stereo")
        );
        assert_eq!(snapshot.output_muted, ControlState::Present(false));
        assert_eq!(snapshot.input_muted, ControlState::Present(true));
        assert_eq!(snapshot.output_volume, ControlState::Present(0.5));
        assert_eq!(snapshot.input_volume, ControlState::Absent, "no channels");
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
            sinks: pipewire_sinks(),
            sources: vec![Source {
                name: "speakers.monitor".into(),
                mute: Some(false),
                monitor: true,
                ..Source::default()
            }],
            streams: Vec::new(),
        };
        let snapshot = snapshot(&lists, &none);
        assert_eq!(snapshot.default_output, DefaultDevice::Missing);
        assert_eq!(snapshot.output_muted, ControlState::Absent);
        assert_eq!(snapshot.output_volume, ControlState::Absent);
        assert_eq!(snapshot.input_muted, ControlState::Absent);
        assert_eq!(
            super::snapshot(&Lists::default(), &none),
            AudioSnapshot::default()
        );
    }
}
