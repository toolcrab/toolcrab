//! Record streams: capture PCM from a source, or from a single sink input via its sink's monitor.
//!
//! A [`RecordStream`] owns its [`Connection`]: one connection carries one stream, so a reader
//! blocked in [`RecordStream::read`] never holds up anything else. Open one connection per meter.

use std::io::{Read, Write};
use std::time::{Duration, Instant};

use crate::connection::{Connection, Event, ReadTimeout, command};
use crate::error::{Error, Result};
use crate::tagstruct::{
    ChannelMap, ChannelVolume, FormatInfo, Proplist, SampleSpec, TagReader, Volume,
};

/// The source to record from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// The server's default source.
    Default,
    /// A source by index.
    Index(u32),
    /// A source by name.
    Name(String),
}

/// What to record and how.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordParams {
    /// Source to record from; for one sink input, its sink's monitor source.
    pub source: Source,
    /// Record only this sink input (it must play to the monitored sink).
    pub direct_on_input: Option<u32>,
    /// Requested sample spec.
    pub sample_spec: SampleSpec,
    /// Channel map; `None` picks mono / stereo for 1 / 2 channels and auxiliary positions otherwise.
    pub channel_map: Option<ChannelMap>,
    /// Maximum buffer length in bytes; `u32::MAX` lets the server choose.
    pub max_length: u32,
    /// Bytes per delivered fragment; `u32::MAX` lets the server choose.
    pub fragment_size: u32,
    /// Let the server size its buffers to reach `fragment_size` latency.
    pub adjust_latency: bool,
    /// Deliver peak values instead of samples (the server resamples to the requested rate).
    pub peak_detect: bool,
    /// Start paused.
    pub start_corked: bool,
    /// Stream properties, e.g. `media.name`.
    pub properties: Proplist,
}

impl RecordParams {
    /// Server-chosen buffering, no flags, no properties.
    pub fn new(source: Source, sample_spec: SampleSpec) -> Self {
        RecordParams {
            source,
            direct_on_input: None,
            sample_spec,
            channel_map: None,
            max_length: u32::MAX,
            fragment_size: u32::MAX,
            adjust_latency: false,
            peak_detect: false,
            start_corked: false,
            properties: Proplist::new(),
        }
    }

    fn channel_map(&self) -> ChannelMap {
        const AUX0: u8 = 12;
        self.channel_map
            .clone()
            .unwrap_or_else(|| match self.sample_spec.channels {
                1 => ChannelMap::mono(),
                2 => ChannelMap::stereo(),
                n => ChannelMap((0..n).map(|i| AUX0 + i).collect()),
            })
    }
}

/// An open record stream and the connection it lives on.
#[derive(Debug)]
pub struct RecordStream<S> {
    conn: Connection<S>,
    channel: u32,
    index: u32,
    max_length: u32,
    fragment_size: u32,
    sample_spec: SampleSpec,
    channel_map: ChannelMap,
    source_index: u32,
    source_name: Option<String>,
    suspended: bool,
    latency_usec: u64,
    format: FormatInfo,
    killed: bool,
}

impl<S: Read + Write> RecordStream<S> {
    /// Creates the stream on `conn`, which it then owns.
    pub fn open(mut conn: Connection<S>, params: &RecordParams) -> Result<Self> {
        let map = params.channel_map();
        let (index, name) = match &params.source {
            Source::Default => (None, None),
            Source::Index(i) => (Some(*i), None),
            Source::Name(n) => (None, Some(n.as_str())),
        };
        let body = conn.request(command::CREATE_RECORD_STREAM, |w| {
            w.put_sample_spec(&params.sample_spec)
                .put_channel_map(&map)
                .put_index(index)
                .put_string(name)
                .put_u32(params.max_length)
                .put_bool(params.start_corked)
                .put_u32(params.fragment_size)
                .put_bool(false) // no_remap_channels
                .put_bool(false) // no_remix_channels
                .put_bool(false) // fix_format
                .put_bool(false) // fix_rate
                .put_bool(false) // fix_channels
                .put_bool(false) // dont_move
                .put_bool(false) // variable_rate
                .put_bool(params.peak_detect)
                .put_bool(params.adjust_latency)
                .put_proplist(&params.properties)
                .put_index(params.direct_on_input)
                .put_bool(false) // early_requests
                .put_bool(false) // dont_inhibit_auto_suspend
                .put_bool(false) // fail_on_suspend
                .put_u8(0) // formats offered: none, use the sample spec
                .put_cvolume(&ChannelVolume(vec![
                    Volume::NORM;
                    usize::from(params.sample_spec.channels)
                ]))
                .put_bool(false) // muted
                .put_bool(false) // volume_set
                .put_bool(false) // muted_set
                .put_bool(false) // relative_volume
                .put_bool(false); // passthrough
        })?;
        let mut r = TagReader::new(&body);
        Ok(RecordStream {
            channel: r.read_u32()?,
            index: r.read_u32()?,
            max_length: r.read_u32()?,
            fragment_size: r.read_u32()?,
            sample_spec: r.read_sample_spec()?,
            channel_map: r.read_channel_map()?,
            source_index: r.read_u32()?,
            source_name: r.read_string()?,
            suspended: r.read_bool()?,
            latency_usec: r.read_usec()?,
            format: r.read_format_info()?,
            killed: false,
            conn,
        })
    }

    /// Blocks until the next chunk of samples arrives and returns it.
    ///
    /// Chunks have no fixed size. Fails with [`Error::StreamKilled`] once the server killed
    /// the stream. Suspend, move and buffer notifications for this stream update its getters
    /// ([`RecordStream::suspended`], [`RecordStream::source_index`], ...); other server events
    /// are kept for [`Connection::next_event`].
    pub fn read(&mut self) -> Result<Vec<u8>> {
        loop {
            self.check_alive()?;
            let ch = self.channel;
            let e = self.conn.next_event_matching(|e| is_ours(e, ch))?;
            if let Some(chunk) = self.absorb(e)? {
                return Ok(chunk);
            }
        }
    }

    fn check_alive(&self) -> Result<()> {
        if self.killed {
            Err(Error::StreamKilled)
        } else {
            Ok(())
        }
    }

    fn absorb(&mut self, e: Event) -> Result<Option<Vec<u8>>> {
        match e {
            Event::Data { payload, .. } => return Ok(Some(payload)),
            Event::RecordStreamSuspended { suspended, .. } => self.suspended = suspended,
            Event::RecordStreamMoved {
                source_index,
                source_name,
                suspended,
                max_length,
                fragment_size,
                latency_usec,
                ..
            } => {
                self.source_index = source_index;
                self.source_name = source_name;
                self.suspended = suspended;
                self.max_length = max_length;
                self.fragment_size = fragment_size;
                self.latency_usec = latency_usec;
            }
            Event::RecordBufferAttrChanged {
                max_length,
                fragment_size,
                latency_usec,
                ..
            } => {
                self.max_length = max_length;
                self.fragment_size = fragment_size;
                self.latency_usec = latency_usec;
            }
            _ => {
                self.killed = true;
                return Err(Error::StreamKilled);
            }
        }
        Ok(None)
    }

    /// Deletes the stream on the server and gives the connection back.
    pub fn close(mut self) -> Result<Connection<S>> {
        if !self.killed {
            let ch = self.channel;
            self.conn.request(command::DELETE_RECORD_STREAM, |w| {
                w.put_u32(ch);
            })?;
            self.conn.discard_events(|e| is_ours(e, ch));
        }
        Ok(self.conn)
    }

    /// The connection the stream lives on.
    pub fn connection(&mut self) -> &mut Connection<S> {
        &mut self.conn
    }

    /// The channel the server delivers data on.
    pub fn channel(&self) -> u32 {
        self.channel
    }

    /// The server's index of this stream (a source output).
    pub fn index(&self) -> u32 {
        self.index
    }

    /// Buffer length the server chose (or last changed it to), in bytes.
    pub fn max_length(&self) -> u32 {
        self.max_length
    }

    /// Fragment size the server chose (or last changed it to), in bytes.
    pub fn fragment_size(&self) -> u32 {
        self.fragment_size
    }

    /// Sample spec of the delivered data.
    pub fn sample_spec(&self) -> SampleSpec {
        self.sample_spec
    }

    /// Channel map of the delivered data.
    pub fn channel_map(&self) -> &ChannelMap {
        &self.channel_map
    }

    /// Index of the source recorded (updated when the server moves the stream).
    pub fn source_index(&self) -> u32 {
        self.source_index
    }

    /// Name of the source recorded (updated when the server moves the stream).
    pub fn source_name(&self) -> Option<&str> {
        self.source_name.as_deref()
    }

    /// Whether the source is suspended, as last reported by the server.
    pub fn suspended(&self) -> bool {
        self.suspended
    }

    /// Source latency at creation, then the configured latency the server last reported, in
    /// microseconds.
    pub fn latency_usec(&self) -> u64 {
        self.latency_usec
    }

    /// Format of the delivered data.
    pub fn format(&self) -> &FormatInfo {
        &self.format
    }
}

impl<S: Read + Write + ReadTimeout> RecordStream<S> {
    /// Like [`RecordStream::read`], but gives up after about `timeout` and returns `Ok(None)`;
    /// a chunk half received by then is completed by the next call.
    pub fn read_timeout(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>> {
        let until = Instant::now().checked_add(timeout);
        let mut left = timeout;
        loop {
            self.check_alive()?;
            let ch = self.channel;
            let Some(e) = self
                .conn
                .next_event_matching_timeout(|e| is_ours(e, ch), left)?
            else {
                return Ok(None);
            };
            if let Some(chunk) = self.absorb(e)? {
                return Ok(Some(chunk));
            }
            if let Some(until) = until {
                left = until.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Ok(None);
                }
            }
        }
    }
}

fn is_ours(e: &Event, ch: u32) -> bool {
    matches!(e,
        Event::Data { channel, .. }
        | Event::RecordStreamKilled { channel }
        | Event::RecordStreamSuspended { channel, .. }
        | Event::RecordStreamMoved { channel, .. }
        | Event::RecordBufferAttrChanged { channel, .. }
        if *channel == ch)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tagstruct::{SampleFormat, TagWriter};
    use crate::test_util::*;
    use std::time::Duration;

    const SPEC: SampleSpec = SampleSpec {
        format: SampleFormat::S16Le,
        channels: 1,
        rate: 32000,
    };

    fn create_reply(w: &mut TagWriter) {
        w.put_u32(4)
            .put_u32(99)
            .put_u32(65536)
            .put_u32(1920)
            .put_sample_spec(&SPEC)
            .put_channel_map(&ChannelMap::mono())
            .put_u32(70)
            .put_string(Some("sink7.monitor"))
            .put_bool(false)
            .put_usec(30_000)
            .put_format_info(&FormatInfo {
                encoding: 1,
                properties: Proplist::new(),
            });
    }

    fn params() -> RecordParams {
        let mut p = RecordParams::new(Source::Index(70), SPEC);
        p.direct_on_input = Some(12);
        p.fragment_size = 1920;
        p.adjust_latency = true;
        p.properties.set_str(Proplist::MEDIA_NAME, "meter");
        p
    }

    fn open(rest: Vec<u8>) -> RecordStream<Peer> {
        let mut script = reply(2, create_reply);
        script.extend(rest);
        RecordStream::open(connected(35, script), &params()).unwrap()
    }

    #[test]
    fn create_request_has_every_field_in_order() {
        let s = open(Vec::new());
        let sent = sent_commands(&s.conn.get_ref().output);
        let (cmd, tag, body) = &sent[2];
        assert_eq!((*cmd, *tag), (command::CREATE_RECORD_STREAM, 2));
        let mut r = TagReader::new(body);
        assert_eq!(r.read_sample_spec().unwrap(), SPEC);
        assert_eq!(r.read_channel_map().unwrap(), ChannelMap::mono());
        assert_eq!(r.read_index().unwrap(), Some(70));
        assert_eq!(r.read_string().unwrap(), None);
        assert_eq!(r.read_u32().unwrap(), u32::MAX);
        assert!(!r.read_bool().unwrap());
        assert_eq!(r.read_u32().unwrap(), 1920);
        for _ in 0..7 {
            assert!(!r.read_bool().unwrap());
        }
        assert!(!r.read_bool().unwrap(), "peak_detect");
        assert!(r.read_bool().unwrap(), "adjust_latency");
        assert_eq!(r.read_proplist().unwrap().media_name(), Some("meter"));
        assert_eq!(r.read_index().unwrap(), Some(12));
        for _ in 0..3 {
            assert!(!r.read_bool().unwrap());
        }
        assert_eq!(r.read_u8().unwrap(), 0);
        assert_eq!(r.read_cvolume().unwrap(), ChannelVolume(vec![Volume::NORM]));
        for _ in 0..5 {
            assert!(!r.read_bool().unwrap());
        }
        assert!(r.is_empty());
    }

    #[test]
    fn source_by_name_and_default_are_encoded() {
        for (source, index, name) in [
            (Source::Name("mon".into()), None, Some("mon".to_string())),
            (Source::Default, None, None),
        ] {
            let p = RecordParams::new(source, SPEC);
            let s = RecordStream::open(connected(35, reply(2, create_reply)), &p).unwrap();
            let sent = sent_commands(&s.conn.get_ref().output);
            let mut r = TagReader::new(&sent[2].2);
            r.read_sample_spec().unwrap();
            r.read_channel_map().unwrap();
            assert_eq!(r.read_index().unwrap(), index);
            assert_eq!(r.read_string().unwrap(), name);
        }
    }

    #[test]
    fn default_channel_maps_follow_the_channel_count() {
        let p = |channels| RecordParams::new(Source::Default, SampleSpec { channels, ..SPEC });
        assert_eq!(p(1).channel_map(), ChannelMap::mono());
        assert_eq!(p(2).channel_map(), ChannelMap::stereo());
        assert_eq!(p(3).channel_map(), ChannelMap(vec![12, 13, 14]));
        let mut explicit = p(2);
        explicit.channel_map = Some(ChannelMap(vec![2, 1]));
        assert_eq!(explicit.channel_map(), ChannelMap(vec![2, 1]));
    }

    #[test]
    fn create_reply_fields_are_exposed() {
        let s = open(Vec::new());
        assert_eq!(s.channel(), 4);
        assert_eq!(s.index(), 99);
        assert_eq!(s.max_length(), 65536);
        assert_eq!(s.fragment_size(), 1920);
        assert_eq!(s.sample_spec(), SPEC);
        assert_eq!(s.channel_map(), &ChannelMap::mono());
        assert_eq!(s.source_index(), 70);
        assert_eq!(s.source_name(), Some("sink7.monitor"));
        assert!(!s.suspended());
        assert_eq!(s.latency_usec(), 30_000);
        assert_eq!(s.format().encoding, 1);
    }

    #[test]
    fn short_create_reply_is_a_protocol_error() {
        let script = reply(2, |w| {
            w.put_u32(4).put_u32(99);
        });
        let e = RecordStream::open(connected(35, script), &params()).unwrap_err();
        assert!(matches!(e, Error::Protocol(_)));
    }

    #[test]
    fn create_error_is_a_server_error() {
        let e = RecordStream::open(connected(35, error(2, 5)), &params()).unwrap_err();
        assert!(matches!(e, Error::Server(crate::ServerError(5))));
    }

    #[test]
    fn read_returns_own_memblocks_and_keeps_other_events() {
        let mut rest = data(4, &[1, 0, 2, 0]);
        rest.extend(data(8, &[9]));
        rest.extend(control(command::SUBSCRIBE_EVENT, u32::MAX, |w| {
            w.put_u32(2).put_u32(3);
        }));
        rest.extend(data(4, &[]));
        rest.extend(data(4, &[3, 0]));
        let mut s = open(rest);
        assert_eq!(s.read().unwrap(), [1, 0, 2, 0]);
        assert_eq!(s.read().unwrap(), Vec::<u8>::new());
        assert_eq!(s.read().unwrap(), [3, 0]);
        let conn = s.connection();
        assert!(matches!(
            conn.next_event().unwrap(),
            Event::Data { channel: 8, .. }
        ));
        assert_eq!(
            conn.next_event().unwrap(),
            Event::Subscription(crate::SubscriptionEvent::from_raw(2, 3))
        );
    }

    #[test]
    fn memblocks_queued_during_a_request_are_read_first() {
        let mut script = data(4, &[7]);
        script.extend(reply(2, create_reply));
        script.extend(data(4, &[8]));
        let mut s = RecordStream::open(connected(35, script), &params()).unwrap();
        assert_eq!(s.read().unwrap(), [7]);
        assert_eq!(s.read().unwrap(), [8]);
    }

    #[test]
    fn killed_stream_stops_reading_and_close_skips_delete() {
        let mut rest = data(4, &[1]);
        rest.extend(control(command::RECORD_STREAM_KILLED, u32::MAX, |w| {
            w.put_u32(5);
        }));
        rest.extend(control(command::RECORD_STREAM_KILLED, u32::MAX, |w| {
            w.put_u32(4);
        }));
        let mut s = open(rest);
        assert_eq!(s.read().unwrap(), [1]);
        assert!(matches!(s.read(), Err(Error::StreamKilled)));
        assert!(matches!(s.read(), Err(Error::StreamKilled)));
        let mut conn = s.close().unwrap();
        assert_eq!(sent_commands(&conn.get_ref().output).len(), 3);
        assert_eq!(
            conn.next_event().unwrap(),
            Event::RecordStreamKilled { channel: 5 }
        );
    }

    #[test]
    fn close_deletes_the_stream_and_drops_its_late_data() {
        let mut rest = data(4, &[1]);
        rest.extend(data(9, &[2]));
        rest.extend(reply(3, |_| {}));
        let s = open(rest);
        let mut conn = s.close().unwrap();
        let sent = sent_commands(&conn.get_ref().output);
        assert_eq!((sent[3].0, sent[3].1), (command::DELETE_RECORD_STREAM, 3));
        assert_eq!(TagReader::new(&sent[3].2).read_u32().unwrap(), 4);
        assert!(matches!(
            conn.next_event().unwrap(),
            Event::Data { channel: 9, .. }
        ));
        assert!(matches!(conn.next_event(), Err(Error::Io(_))));
    }

    #[test]
    fn connection_closed_while_reading_is_io() {
        let mut s = open(Vec::new());
        assert!(matches!(s.read(), Err(Error::Io(_))));
    }

    fn suspended_event(channel: u32, suspended: bool) -> Vec<u8> {
        control(command::RECORD_STREAM_SUSPENDED, u32::MAX, |w| {
            w.put_u32(channel).put_bool(suspended);
        })
    }

    #[test]
    fn status_notifications_update_the_stream_and_others_stay_queued() {
        let mut rest = suspended_event(4, true);
        rest.extend(suspended_event(8, true));
        rest.extend(control(command::RECORD_STREAM_MOVED, u32::MAX, |w| {
            w.put_u32(4)
                .put_u32(71)
                .put_string(Some("other.monitor"))
                .put_bool(true)
                .put_u32(1000)
                .put_u32(200)
                .put_usec(5000);
        }));
        rest.extend(data(4, &[1]));
        rest.extend(control(
            command::RECORD_BUFFER_ATTR_CHANGED,
            u32::MAX,
            |w| {
                w.put_u32(4).put_u32(2000).put_u32(400).put_usec(6000);
            },
        ));
        rest.extend(suspended_event(4, false));
        rest.extend(data(4, &[2]));
        let mut s = open(rest);
        assert_eq!(s.read().unwrap(), [1]);
        assert!(s.suspended());
        assert_eq!(
            (s.source_index(), s.source_name()),
            (71, Some("other.monitor"))
        );
        assert_eq!(
            (s.max_length(), s.fragment_size(), s.latency_usec()),
            (1000, 200, 5000)
        );
        assert_eq!(s.read().unwrap(), [2]);
        assert!(!s.suspended());
        assert_eq!(
            (s.max_length(), s.fragment_size(), s.latency_usec()),
            (2000, 400, 6000)
        );
        assert_eq!(
            s.connection().next_event().unwrap(),
            Event::RecordStreamSuspended {
                channel: 8,
                suspended: true
            }
        );
    }

    #[test]
    fn read_timeout_returns_none_then_completes_a_half_received_chunk() {
        let mut s = open(Vec::new());
        s.conn.get_mut().stall_at_end = true;
        assert_eq!(s.read_timeout(Duration::from_millis(1)).unwrap(), None);
        let chunk = data(4, &[5, 6, 7, 8]);
        s.conn.get_mut().push_input(&chunk[..21]);
        assert_eq!(s.read_timeout(Duration::ZERO).unwrap(), None);
        assert_eq!(s.conn.rx_pending(), 21);
        s.conn.get_mut().push_input(&chunk[21..]);
        assert_eq!(
            s.read_timeout(Duration::from_secs(1)).unwrap(),
            Some(vec![5, 6, 7, 8])
        );
    }

    #[test]
    fn read_timeout_skips_status_events_and_reports_a_kill() {
        let mut rest = suspended_event(4, true);
        rest.extend(data(4, &[1]));
        rest.extend(suspended_event(4, false));
        rest.extend(control(command::RECORD_STREAM_KILLED, u32::MAX, |w| {
            w.put_u32(4);
        }));
        let mut s = open(rest);
        s.conn.get_mut().stall_at_end = true;
        assert_eq!(
            s.read_timeout(Duration::from_secs(1)).unwrap(),
            Some(vec![1])
        );
        assert!(s.suspended());
        assert!(matches!(
            s.read_timeout(Duration::from_secs(1)),
            Err(Error::StreamKilled)
        ));
        assert!(!s.suspended());
        assert!(matches!(
            s.read_timeout(Duration::ZERO),
            Err(Error::StreamKilled)
        ));
    }

    #[test]
    fn read_timeout_gives_up_when_only_status_events_arrive() {
        let rest = (0..3)
            .flat_map(|i| suspended_event(4, i % 2 == 0))
            .collect();
        let mut s = open(rest);
        s.conn.get_mut().stall_at_end = true;
        assert_eq!(s.read_timeout(Duration::from_millis(5)).unwrap(), None);
        assert!(s.suspended());
    }
}
