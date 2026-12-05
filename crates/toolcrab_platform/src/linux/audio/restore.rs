//! What the volume taps changed on the audio server, so it can be given back. A stream keeps a
//! volume set on it (and the server may remember it for the app's next stream), unlike a macOS
//! tap that vanishes with the process. So every changed stream is listed here with what it had
//! before, the list is kept in a small state file while it is not empty, and a list left by a
//! crash is given back at the next start if the server still runs the same session. A stream
//! leaves the list only once it got its volume back or is gone.

use std::collections::BTreeMap;

use anyhow::Result;
use serde_json::{Value, json};

use super::server::{Call, Stream, VOLUME_MAX, VOLUME_NORM};
use super::source::checked_name;

/// Where the list is kept between runs (the real file, or memory in tests).
pub trait StateFile: Send + 'static {
    /// The file's text; `None` when there is none or it cannot be read.
    fn read(&self) -> Option<String>;
    /// Replaces the file (atomically, owner-only).
    fn write(&self, text: &str) -> Result<()>;
    /// Removes the file; a missing file is fine.
    fn remove(&self);
}

/// The owner of a stream no running tap holds (from an earlier run, or whose give-back
/// failed): it waits to be given back.
pub const ORPHAN: u64 = 0;

/// One changed stream and what it had before.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Touched {
    /// The tap that changed it last (taps are numbered upwards), or `ORPHAN`.
    pub owner: u64,
    pub pid: u32,
    /// Its raw volumes before, one per channel in channel-map order, or one for all.
    pub volumes: Vec<u32>,
    /// The sink it played on before it was moved, when it was.
    pub sink: Option<String>,
}

/// The changed streams by index, shared by every tap of the source.
pub struct Ledger {
    file: Box<dyn StateFile>,
    /// The server session the indexes belong to; without one nothing is written.
    server: Option<String>,
    streams: BTreeMap<u32, Touched>,
    /// The file of an earlier run was read and taken over or dropped; until then it is not
    /// overwritten.
    loaded: bool,
    /// The volumes last set on each process's streams in this run.
    last_set: BTreeMap<u32, Vec<u32>>,
}

impl Ledger {
    pub fn new(file: Box<dyn StateFile>) -> Self {
        Self {
            file,
            server: None,
            streams: BTreeMap::new(),
            loaded: false,
            last_set: BTreeMap::new(),
        }
    }

    pub fn set_server(&mut self, server: Option<String>) {
        if self.server != server {
            self.server = server;
            self.save();
        }
    }

    pub fn get(&self, index: u32) -> Option<&Touched> {
        self.streams.get(&index)
    }

    /// Whether tap `owner` holds stream `index`.
    pub fn holds(&self, owner: u64, index: u32) -> bool {
        self.streams.get(&index).is_some_and(|t| t.owner == owner)
    }

    /// Takes stream `index` for tap `owner`; false when a newer tap holds it. A stream already
    /// listed keeps what it had before the first tap; a new one keeps `current`, except when
    /// `current` is the `target` the tap is about to set (not silence, unless this run set
    /// silence on the process): then the server gave it a volume an earlier tap set on the
    /// app's stream, and 100 % is what it had. A relative tap has no `target` of its own.
    pub fn claim(
        &mut self,
        owner: u64,
        index: u32,
        pid: u32,
        current: &[u32],
        target: Option<&[u32]>,
    ) -> bool {
        let ours = target == Some(current)
            && (current.iter().any(|v| *v > 0)
                || self.last_set.get(&pid).map(Vec::as_slice) == Some(current));
        let touched = self.streams.entry(index).or_insert_with(|| Touched {
            owner,
            pid,
            volumes: if current.is_empty() || ours {
                vec![VOLUME_NORM; current.len().max(1)]
            } else {
                current.to_vec()
            },
            sink: None,
        });
        if touched.owner > owner {
            return false;
        }
        touched.owner = owner;
        self.save();
        true
    }

    /// Notes that `volumes` were set on a stream of process `pid`.
    pub fn set_on(&mut self, pid: u32, volumes: &[u32]) {
        self.last_set.insert(pid, volumes.to_vec());
    }

    /// Notes that stream `index` moves from `from` to `to`: the first sink it left is where it
    /// goes back, and once it is back there it has nothing to go back to.
    pub fn moved(&mut self, index: u32, from: Option<&str>, to: &str) {
        let Some(touched) = self.streams.get_mut(&index) else {
            return;
        };
        match touched.sink.as_deref() {
            Some(home) if home == to => touched.sink = None,
            Some(_) => return,
            None => touched.sink = from.map(str::to_owned),
        }
        self.save();
    }

    /// Removes stream `index` if tap `owner` holds it (its give-back is done or it is gone).
    pub fn release(&mut self, owner: u64, index: u32) {
        if self.holds(owner, index) {
            self.streams.remove(&index);
            self.save();
        }
    }

    /// Hands stream `index` of tap `owner` to the next recovery: its give-back failed.
    pub fn orphan(&mut self, owner: u64, index: u32) {
        if let Some(touched) = self.streams.get_mut(&index)
            && touched.owner == owner
        {
            touched.owner = ORPHAN;
        }
    }

    /// The streams tap `owner` holds.
    pub fn held(&self, owner: u64) -> Vec<(u32, Touched)> {
        self.streams
            .iter()
            .filter(|(_, touched)| touched.owner == owner)
            .map(|(index, touched)| (*index, touched.clone()))
            .collect()
    }

    fn save(&self) {
        let Some(server) = self.server.as_ref().filter(|_| self.loaded) else {
            return;
        };
        if self.streams.is_empty() {
            self.file.remove();
            return;
        }
        if let Err(error) = self.file.write(&encode(server, &self.streams)) {
            log::error!("cannot keep the changed app volumes: {error:#}");
        }
    }

    /// The list an earlier run left, until `adopt` handled it; a corrupt file is removed.
    pub fn left_over(&mut self) -> Option<LeftOver> {
        if self.loaded {
            return None;
        }
        let text = self.file.read();
        let left = text.as_deref().and_then(decode);
        if left.is_none() {
            if text.is_some() {
                self.file.remove();
            }
            self.loaded = true;
        }
        left
    }

    /// Takes the streams of `left` as orphans when the server is still its session `server`,
    /// else drops the list (its indexes name other streams there).
    pub fn adopt(&mut self, left: LeftOver, server: Option<String>) {
        self.loaded = true;
        if server.as_deref() == Some(left.server.as_str()) {
            for (index, mut touched) in left.streams {
                touched.owner = ORPHAN;
                self.streams.entry(index).or_insert(touched);
            }
        } else {
            self.file.remove();
        }
        self.server = server;
        self.save();
    }
}

/// The list an earlier run left.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftOver {
    pub server: String,
    pub streams: BTreeMap<u32, Touched>,
}

fn encode(server: &str, streams: &BTreeMap<u32, Touched>) -> String {
    let streams: Vec<Value> = streams
        .iter()
        .map(|(index, touched)| {
            json!({
                "index": index,
                "pid": touched.pid,
                "volumes": touched.volumes,
                "sink": touched.sink,
            })
        })
        .collect();
    json!({ "server": server, "streams": streams }).to_string()
}

/// The list in `text`; `None` when it is not one. Entries that do not read are left out.
pub fn decode(text: &str) -> Option<LeftOver> {
    let value: Value = serde_json::from_str(text).ok()?;
    let server = value.get("server")?.as_str()?.to_owned();
    let number =
        |entry: &Value, key: &str| -> Option<u32> { u32::try_from(entry.get(key)?.as_u64()?).ok() };
    let streams = value
        .get("streams")?
        .as_array()?
        .iter()
        .filter_map(|entry| {
            let volumes: Option<Vec<u32>> = entry
                .get("volumes")?
                .as_array()?
                .iter()
                .map(|volume| {
                    u32::try_from(volume.as_u64()?)
                        .ok()
                        .filter(|v| *v <= VOLUME_MAX)
                })
                .collect();
            let volumes = volumes.filter(|volumes| !volumes.is_empty())?;
            let sink = match entry.get("sink") {
                Some(Value::String(sink)) => Some(checked_name(sink).ok()?.to_owned()),
                _ => None,
            };
            let touched = Touched {
                owner: 0,
                pid: number(entry, "pid").filter(|pid| *pid > 0)?,
                volumes,
                sink,
            };
            Some((number(entry, "index")?, touched))
        })
        .collect();
    Some(LeftOver { server, streams })
}

/// The calls that give `touched` back to stream `index`: the sink first (when it was moved,
/// `sink_exists` and its name is a device name), then the volumes.
pub fn give_back(index: u32, touched: &Touched, sink_exists: bool) -> Vec<Call> {
    let mut calls = Vec::new();
    if let Some(sink) = touched
        .sink
        .as_ref()
        .filter(|sink| sink_exists && checked_name(sink).is_ok())
    {
        calls.push(Call::MoveStream {
            index,
            sink: sink.clone(),
        });
    }
    calls.push(Call::StreamVolume {
        index,
        volumes: touched.volumes.clone(),
    });
    calls
}

/// Whether stream `index` of `streams` is still the one `touched` lists: the same pid and a
/// channel count its volumes fit.
pub fn still_there(index: u32, touched: &Touched, streams: &[Stream]) -> bool {
    streams.iter().any(|stream| {
        stream.index == Some(index)
            && stream.pid() == Some(touched.pid)
            && (touched.volumes.len() == 1 || touched.volumes.len() == stream.channels.len())
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    /// A state file in memory; `fail` makes writes fail.
    #[derive(Clone, Default)]
    pub(crate) struct MemoryFile {
        pub text: Arc<Mutex<Option<String>>>,
        pub fail: Arc<Mutex<bool>>,
    }

    impl StateFile for MemoryFile {
        fn read(&self) -> Option<String> {
            self.text.lock().unwrap().clone()
        }
        fn write(&self, text: &str) -> Result<()> {
            if *self.fail.lock().unwrap() {
                anyhow::bail!("disk full");
            }
            *self.text.lock().unwrap() = Some(text.into());
            Ok(())
        }
        fn remove(&self) {
            *self.text.lock().unwrap() = None;
        }
    }

    fn ledger() -> (Ledger, MemoryFile) {
        let file = MemoryFile::default();
        let mut ledger = Ledger::new(Box::new(file.clone()));
        assert_eq!(ledger.left_over(), None);
        ledger.set_server(Some("pw|1:2".into()));
        (ledger, file)
    }

    fn stream(index: u32, pid: u32, channels: usize) -> Stream {
        Stream {
            index: Some(index),
            channels: (0..channels)
                .map(|_| super::super::server::Channel {
                    position: "front-left".into(),
                    volume: VOLUME_NORM,
                })
                .collect(),
            properties: [("application.process.id".into(), pid.to_string())].into(),
            ..Stream::default()
        }
    }

    #[test]
    fn the_file_lists_the_changed_streams_and_goes_when_none_is_left() {
        let (mut ledger, file) = ledger();
        assert_eq!(file.read(), None);
        assert!(ledger.claim(1, 80, 42, &[60000, 50000], Some(&[40000, 40000])));
        assert!(ledger.claim(1, 81, 42, &[65536], Some(&[40000])));
        ledger.moved(81, Some("speakers"), "desk");
        ledger.moved(81, Some("desk"), "hdmi");
        let left = decode(&file.read().unwrap()).unwrap();
        assert_eq!(left.server, "pw|1:2");
        assert_eq!(left.streams[&80].volumes, [60000, 50000]);
        assert_eq!(left.streams[&81].sink.as_deref(), Some("speakers"));
        ledger.release(1, 80);
        assert!(file.read().is_some());
        ledger.release(2, 81);
        assert!(file.read().is_some(), "another tap cannot let it go");
        ledger.release(1, 81);
        assert_eq!(file.read(), None, "nothing changed any more: no file");
    }

    #[test]
    fn a_stream_moved_back_home_has_no_sink_to_go_back_to() {
        let (mut ledger, _) = ledger();
        ledger.claim(1, 80, 42, &[60000], Some(&[30000]));
        ledger.moved(80, None, "desk");
        assert_eq!(
            ledger.get(80).unwrap().sink,
            None,
            "an unknown sink is no home"
        );
        ledger.moved(80, Some("speakers"), "desk");
        ledger.moved(80, Some("desk"), "speakers");
        assert_eq!(ledger.get(80).unwrap().sink, None);
        ledger.moved(81, Some("speakers"), "desk");
        assert_eq!(ledger.get(81), None, "an unlisted stream is not noted");
    }

    #[test]
    fn a_stream_already_at_the_target_had_full_volume_before() {
        let (mut ledger, _) = ledger();
        ledger.claim(1, 80, 42, &[40000, 40000], Some(&[40000, 40000]));
        assert_eq!(ledger.get(80).unwrap().volumes, [VOLUME_NORM, VOLUME_NORM]);
        ledger.claim(1, 81, 42, &[], Some(&[40000]));
        assert_eq!(ledger.get(81).unwrap().volumes, [VOLUME_NORM]);
        ledger.claim(1, 82, 42, &[0, 40000], Some(&[0, 40000]));
        assert_eq!(
            ledger.get(82).unwrap().volumes,
            [VOLUME_NORM; 2],
            "one side heard"
        );
        ledger.claim(1, 83, 42, &[40000, 40000], None);
        assert_eq!(
            ledger.get(83).unwrap().volumes,
            [40000, 40000],
            "a relative tap keeps what it finds"
        );
    }

    #[test]
    fn silence_is_the_original_unless_this_run_set_silence_on_the_process() {
        let (mut ledger, _) = ledger();
        ledger.claim(1, 80, 42, &[0, 0], Some(&[0, 0]));
        assert_eq!(
            ledger.get(80).unwrap().volumes,
            [0, 0],
            "muted in the mixer"
        );
        ledger.set_on(7, &[0, 0]);
        ledger.claim(1, 90, 7, &[0, 0], Some(&[0, 0]));
        assert_eq!(ledger.get(90).unwrap().volumes, [VOLUME_NORM; 2]);
        ledger.set_on(8, &[0]);
        ledger.claim(1, 91, 8, &[0, 0], Some(&[0, 0]));
        assert_eq!(ledger.get(91).unwrap().volumes, [0, 0], "another layout");
        ledger.claim(1, 92, 9, &[0], Some(&[100]));
        assert_eq!(ledger.get(92).unwrap().volumes, [0]);
    }

    #[test]
    fn a_newer_tap_takes_a_stream_over_and_an_older_one_cannot_take_it_back() {
        let (mut ledger, _) = ledger();
        assert!(ledger.claim(1, 80, 42, &[60000], Some(&[30000])));
        assert!(ledger.claim(2, 80, 42, &[30000], Some(&[20000])));
        assert!(!ledger.claim(1, 80, 42, &[20000], Some(&[30000])));
        assert!(!ledger.holds(1, 80));
        ledger.release(1, 80);
        ledger.orphan(1, 80);
        assert_eq!(ledger.held(1), []);
        let held = ledger.held(2);
        assert_eq!(held.len(), 1);
        assert_eq!(held[0].1.volumes, [60000], "the first volume is kept");
        ledger.orphan(2, 80);
        assert_eq!(ledger.held(ORPHAN).len(), 1, "a failed give-back waits");
        assert!(
            ledger.claim(3, 80, 42, &[20000], Some(&[1])),
            "a new tap takes an orphan"
        );
        assert_eq!(ledger.get(80).unwrap().volumes, [60000]);
    }

    #[test]
    fn without_a_server_identity_nothing_is_written() {
        let file = MemoryFile::default();
        let mut ledger = Ledger::new(Box::new(file.clone()));
        ledger.left_over();
        ledger.claim(1, 80, 42, &[60000], Some(&[30000]));
        assert_eq!(file.read(), None);
        assert!(
            ledger.get(80).is_some(),
            "it is still given back in this run"
        );
    }

    #[test]
    fn a_failed_write_keeps_the_list_in_memory() {
        let (mut ledger, file) = ledger();
        *file.fail.lock().unwrap() = true;
        ledger.claim(1, 80, 42, &[60000], Some(&[30000]));
        assert_eq!(file.read(), None);
        assert_eq!(ledger.held(1)[0].1.volumes, [60000]);
    }

    #[test]
    fn giving_back_moves_first_then_sets_each_channel() {
        let mut touched = Touched {
            owner: 1,
            pid: 42,
            volumes: vec![60000, 50000],
            sink: Some("speakers".into()),
        };
        let volume = Call::StreamVolume {
            index: 80,
            volumes: vec![60000, 50000],
        };
        assert_eq!(
            give_back(80, &touched, true),
            [
                Call::MoveStream {
                    index: 80,
                    sink: "speakers".into()
                },
                volume.clone(),
            ]
        );
        assert_eq!(
            give_back(80, &touched, false),
            std::slice::from_ref(&volume),
            "a sink that is gone is not moved to"
        );
        for odd_name in ["", "-h", "a\nb"] {
            touched.sink = Some(odd_name.into());
            assert_eq!(
                give_back(80, &touched, true),
                std::slice::from_ref(&volume),
                "{odd_name:?} is no device name"
            );
        }
    }

    fn crash_file(server: &str) -> MemoryFile {
        let file = MemoryFile::default();
        *file.text.lock().unwrap() = Some(format!(
            r#"{{"server":"{server}","streams":[
                {{"index":80,"pid":42,"volumes":[60000,50000],"sink":"speakers"}},
                {{"index":81,"pid":42,"volumes":[30000]}}]}}"#
        ));
        file
    }

    #[test]
    fn a_crash_list_of_the_same_server_run_waits_as_orphans_until_given_back() {
        let file = crash_file("pw|1:2");
        let mut ledger = Ledger::new(Box::new(file.clone()));
        ledger.set_server(Some("pw|1:2".into()));
        assert!(file.read().is_some(), "not overwritten before it is read");
        let left = ledger.left_over().unwrap();
        assert!(ledger.left_over().is_some(), "still there until adopted");
        ledger.adopt(left, Some("pw|1:2".into()));
        assert_eq!(ledger.left_over(), None);
        let orphans = ledger.held(ORPHAN);
        assert_eq!(orphans.len(), 2);
        assert_eq!(orphans[0].1.sink.as_deref(), Some("speakers"));
        assert!(file.read().is_some());
        ledger.release(ORPHAN, 80);
        ledger.release(ORPHAN, 81);
        assert_eq!(file.read(), None);
    }

    #[test]
    fn a_crash_list_of_another_server_run_is_dropped() {
        for server in [Some("pw|9:9".to_owned()), None] {
            let file = crash_file("pw|1:2");
            let mut ledger = Ledger::new(Box::new(file.clone()));
            let left = ledger.left_over().unwrap();
            ledger.adopt(left, server);
            assert_eq!(ledger.held(ORPHAN), []);
            assert_eq!(file.read(), None);
        }
    }

    #[test]
    fn a_listed_stream_is_still_there_with_the_same_pid_and_a_fitting_layout() {
        let touched = |volumes: Vec<u32>| Touched {
            owner: ORPHAN,
            pid: 42,
            volumes,
            sink: None,
        };
        let now = [stream(80, 42, 2), stream(81, 43, 1)];
        assert!(still_there(80, &touched(vec![1, 2]), &now));
        assert!(still_there(80, &touched(vec![1]), &now), "one for all fits");
        assert!(!still_there(80, &touched(vec![1, 2, 3]), &now));
        assert!(!still_there(81, &touched(vec![1]), &now), "another pid");
        assert!(!still_there(82, &touched(vec![1]), &now), "gone");
    }

    #[test]
    fn a_corrupt_state_file_is_no_list() {
        for text in [
            "",
            "{",
            "[]",
            r#"{"streams":[]}"#,
            r#"{"server":5,"streams":[]}"#,
            r#"{"server":"s","streams":{}}"#,
        ] {
            assert_eq!(decode(text), None, "{text:?}");
        }
        let left = decode(
            r#"{"server":"s","streams":[
                {"index":1,"pid":2,"volumes":[3]},
                {"index":-1,"pid":2,"volumes":[3]},
                {"index":2,"pid":0,"volumes":[3]},
                {"index":3,"pid":2,"volumes":[]},
                {"index":4,"pid":2,"volumes":[4294967295]},
                {"index":5,"pid":2,"volumes":["x"]},
                {"index":6,"pid":2,"volumes":[1],"sink":7},
                {"index":7,"pid":2,"volumes":[1],"sink":"--server=evil"},
                {"index":8,"pid":2,"volumes":[1],"sink":"desk"},
                "junk"]}"#,
        )
        .unwrap();
        let indexes: Vec<u32> = left.streams.keys().copied().collect();
        assert_eq!(indexes, [1, 6, 8], "an unsafe sink drops its entry");
        assert_eq!(left.streams[&6].sink, None);
        let file = MemoryFile::default();
        *file.text.lock().unwrap() = Some("garbage".into());
        let mut ledger = Ledger::new(Box::new(file.clone()));
        assert_eq!(ledger.left_over(), None);
        assert_eq!(file.read(), None, "a corrupt file is removed");
    }
}
