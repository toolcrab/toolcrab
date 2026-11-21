//! What the volume taps changed on the audio server, so it can be given back. A stream keeps a
//! volume set on it (and the server may remember it for the app's next stream), unlike a macOS
//! tap that vanishes with the process. So every changed stream is listed here with what it had
//! before, the list is kept in a small state file while it is not empty, and a list left by a
//! crash is given back at the next start if the server still runs the same session.

use std::collections::BTreeMap;

use anyhow::Result;
use serde_json::{Value, json};

use super::pactl::{Stream, VOLUME_MAX, VOLUME_NORM};

/// Where the list is kept between runs (the real file, or memory in tests).
pub trait StateFile: Send + 'static {
    /// The file's text; `None` when there is none or it cannot be read.
    fn read(&self) -> Option<String>;
    /// Replaces the file (atomically, owner-only).
    fn write(&self, text: &str) -> Result<()>;
    /// Removes the file; a missing file is fine.
    fn remove(&self);
}

/// One changed stream and what it had before.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Touched {
    /// The tap that changed it last.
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
    /// A list from an earlier run was handled (given back or dropped).
    pub recovered: bool,
}

impl Ledger {
    pub fn new(file: Box<dyn StateFile>) -> Self {
        Self {
            file,
            server: None,
            streams: BTreeMap::new(),
            recovered: false,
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

    /// Takes stream `index` for tap `owner`. A stream another tap changed keeps what it had
    /// before that tap; a new one keeps `current`, except when `current` is what the tap is
    /// about to set: then the server gave it a volume an earlier tap set on the app's stream,
    /// and 100 % is what it had.
    pub fn claim(&mut self, owner: u64, index: u32, pid: u32, current: &[u32], target: &[u32]) {
        let touched = self.streams.entry(index).or_insert_with(|| Touched {
            owner,
            pid,
            volumes: if current.is_empty() || current == target {
                vec![VOLUME_NORM; current.len().max(1)]
            } else {
                current.to_vec()
            },
            sink: None,
        });
        touched.owner = owner;
        self.save();
    }

    /// Notes that stream `index` was moved off `sink` (only the first move counts).
    pub fn moved(&mut self, index: u32, sink: String) {
        if let Some(touched) = self.streams.get_mut(&index)
            && touched.sink.is_none()
        {
            touched.sink = Some(sink);
            self.save();
        }
    }

    /// Removes stream `index` if tap `owner` holds it, and returns what to give back.
    pub fn release(&mut self, owner: u64, index: u32) -> Option<Touched> {
        if self.streams.get(&index)?.owner != owner {
            return None;
        }
        let touched = self.streams.remove(&index);
        self.save();
        touched
    }

    fn save(&self) {
        let Some(server) = &self.server else {
            return;
        };
        if self.streams.is_empty() {
            self.file.remove();
            return;
        }
        if let Err(error) = self.file.write(&encode(server, &self.streams)) {
            eprintln!("toolcrab: cannot keep the changed app volumes: {error:#}");
        }
    }

    /// The list an earlier run left, removed from the file. `None` without one.
    pub fn take_left_over(&mut self) -> Option<LeftOver> {
        let text = self.file.read()?;
        self.file.remove();
        decode(&text)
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
                Some(Value::String(sink)) => Some(sink.clone()),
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

/// The `pactl` calls that give `touched` back to stream `index`: the sink first (when it was
/// moved and `sink_exists`), then the volumes.
pub fn give_back(index: u32, touched: &Touched, sink_exists: bool) -> Vec<Vec<String>> {
    let mut calls = Vec::new();
    if let Some(sink) = touched.sink.as_ref().filter(|_| sink_exists) {
        calls.push(vec![
            "move-sink-input".into(),
            index.to_string(),
            sink.clone(),
        ]);
    }
    let mut volume = vec!["set-sink-input-volume".into(), index.to_string()];
    volume.extend(touched.volumes.iter().map(u32::to_string));
    calls.push(volume);
    calls
}

/// What to give back of `left` now: nothing when the server is not the same session (its
/// indexes name other streams), else each stream that still exists with the same pid and the
/// same channel count.
pub fn recovery(left: &LeftOver, server: Option<&str>, streams: &[Stream]) -> Vec<(u32, Touched)> {
    if server != Some(left.server.as_str()) {
        return Vec::new();
    }
    left.streams
        .iter()
        .filter(|(index, touched)| {
            streams.iter().any(|stream| {
                stream.index == Some(**index)
                    && stream.pid() == Some(touched.pid)
                    && (touched.volumes.len() == 1
                        || touched.volumes.len() == stream.channels.len())
            })
        })
        .map(|(index, touched)| (*index, touched.clone()))
        .collect()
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
        ledger.set_server(Some("pw|1:2".into()));
        (ledger, file)
    }

    fn stream(index: u32, pid: u32, channels: usize) -> Stream {
        Stream {
            index: Some(index),
            channels: (0..channels)
                .map(|_| super::super::pactl::Channel {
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
        ledger.claim(1, 80, 42, &[60000, 50000], &[40000, 40000]);
        ledger.claim(1, 81, 42, &[65536], &[40000]);
        ledger.moved(81, "speakers".into());
        ledger.moved(81, "later".into());
        let left = decode(&file.read().unwrap()).unwrap();
        assert_eq!(left.server, "pw|1:2");
        assert_eq!(left.streams[&80].volumes, [60000, 50000]);
        assert_eq!(left.streams[&81].sink.as_deref(), Some("speakers"));
        assert_eq!(ledger.release(1, 80).unwrap().volumes, [60000, 50000]);
        assert!(file.read().is_some());
        ledger.release(1, 81).unwrap();
        assert_eq!(file.read(), None, "nothing changed any more: no file");
    }

    #[test]
    fn a_stream_already_at_the_target_had_full_volume_before() {
        let (mut ledger, _) = ledger();
        ledger.claim(1, 80, 42, &[40000, 40000], &[40000, 40000]);
        assert_eq!(ledger.get(80).unwrap().volumes, [VOLUME_NORM, VOLUME_NORM]);
        ledger.claim(1, 81, 42, &[], &[40000]);
        assert_eq!(ledger.get(81).unwrap().volumes, [VOLUME_NORM]);
    }

    #[test]
    fn a_tap_that_takes_over_a_stream_keeps_its_first_volume_and_the_old_tap_lets_go() {
        let (mut ledger, _) = ledger();
        ledger.claim(1, 80, 42, &[60000], &[30000]);
        ledger.claim(2, 80, 42, &[30000], &[20000]);
        assert_eq!(
            ledger.release(1, 80),
            None,
            "the old tap gives nothing back"
        );
        let touched = ledger.release(2, 80).unwrap();
        assert_eq!(touched.volumes, [60000]);
        assert_eq!(ledger.release(2, 80), None);
    }

    #[test]
    fn without_a_server_identity_nothing_is_written() {
        let file = MemoryFile::default();
        let mut ledger = Ledger::new(Box::new(file.clone()));
        ledger.claim(1, 80, 42, &[60000], &[30000]);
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
        ledger.claim(1, 80, 42, &[60000], &[30000]);
        assert_eq!(file.read(), None);
        assert_eq!(ledger.release(1, 80).unwrap().volumes, [60000]);
    }

    #[test]
    fn giving_back_moves_first_then_sets_each_channel() {
        let touched = Touched {
            owner: 1,
            pid: 42,
            volumes: vec![60000, 50000],
            sink: Some("speakers".into()),
        };
        assert_eq!(
            give_back(80, &touched, true),
            [
                vec!["move-sink-input", "80", "speakers"],
                vec!["set-sink-input-volume", "80", "60000", "50000"],
            ]
        );
        assert_eq!(
            give_back(80, &touched, false),
            [vec!["set-sink-input-volume", "80", "60000", "50000"]],
            "a sink that is gone is not moved to"
        );
    }

    fn left_over() -> LeftOver {
        let (mut ledger, file) = ledger();
        ledger.claim(1, 80, 42, &[60000, 50000], &[1, 1]);
        ledger.claim(1, 81, 42, &[30000], &[1]);
        ledger.claim(1, 82, 7, &[30000], &[1]);
        ledger
            .take_left_over()
            .inspect(|_| assert_eq!(file.read(), None))
            .unwrap()
    }

    #[test]
    fn a_crash_list_is_given_back_on_the_same_server_to_streams_that_are_still_the_same() {
        let left = left_over();
        let now = [stream(80, 42, 2), stream(81, 43, 1), stream(83, 7, 1)];
        let back = recovery(&left, Some("pw|1:2"), &now);
        assert_eq!(back.len(), 1, "81 belongs to another pid now, 82 is gone");
        assert_eq!(back[0].0, 80);
        assert_eq!(back[0].1.volumes, [60000, 50000]);
        let other_layout = [stream(80, 42, 6)];
        assert!(recovery(&left, Some("pw|1:2"), &other_layout).is_empty());
    }

    #[test]
    fn a_crash_list_of_another_server_run_is_dropped() {
        let left = left_over();
        let now = [stream(80, 42, 2)];
        assert!(recovery(&left, Some("pw|9:9"), &now).is_empty());
        assert!(recovery(&left, None, &now).is_empty());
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
                "junk"]}"#,
        )
        .unwrap();
        let indexes: Vec<u32> = left.streams.keys().copied().collect();
        assert_eq!(indexes, [1, 6]);
        assert_eq!(left.streams[&6].sink, None);
        let file = MemoryFile::default();
        *file.text.lock().unwrap() = Some("garbage".into());
        let mut ledger = Ledger::new(Box::new(file.clone()));
        assert_eq!(ledger.take_left_over(), None);
        assert_eq!(file.read(), None, "a corrupt file is removed");
    }
}
