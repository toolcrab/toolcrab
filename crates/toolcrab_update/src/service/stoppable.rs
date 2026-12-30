//! [`Http`] for one download that a cancel ends at once, also while the network hangs.

use std::io::{self, Cursor, Read};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::thread;
use std::time::Duration;

use toolcrab_fetch::{Http, Response, TextResponse};

/// A wait for the network looks at the cancel flag this often.
const LOOK_EVERY: Duration = Duration::from_millis(50);
const CHUNK: usize = 64 << 10;

/// Each request runs on a thread of its own, which touches no file. After a cancel nobody waits
/// for it: it ends by itself, at the latest at the network's own time limit.
pub struct Stoppable {
    http: Arc<dyn Http + Send + Sync>,
    stop: Stop,
}

impl Stoppable {
    pub fn new(http: Arc<dyn Http + Send + Sync>, cancel: Arc<AtomicBool>) -> Self {
        let stop = Stop {
            cancel,
            stopped: Arc::default(),
        };
        Self { http, stop }
    }

    /// `cancel` is set, or ended a wait before it was reset.
    pub fn stopped(&self) -> bool {
        self.stop.stopped()
    }
}

#[derive(Clone)]
struct Stop {
    cancel: Arc<AtomicBool>,
    stopped: Arc<AtomicBool>,
}

impl Stop {
    fn stopped(&self) -> bool {
        if self.cancel.load(Ordering::SeqCst) {
            self.stopped.store(true, Ordering::SeqCst);
        }
        self.stopped.load(Ordering::SeqCst)
    }

    /// The next message of a request's thread; an error once stopped, even when one is there.
    fn wait<T>(&self, messages: &Receiver<T>) -> Result<T, String> {
        loop {
            let message = messages.recv_timeout(LOOK_EVERY);
            if self.stopped() {
                return Err("cancelled".into());
            }
            match message {
                Ok(message) => return Ok(message),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    return Err("the request ended without an answer".into());
                }
            }
        }
    }
}

fn on_thread(request: impl FnOnce() + Send + 'static) -> Result<(), String> {
    thread::Builder::new()
        .name("toolcrab-update-net".into())
        .spawn(request)
        .map(drop)
        .map_err(|e| e.to_string())
}

impl Http for Stoppable {
    fn get(&self, url: &str, from: Option<u64>) -> Result<Response, String> {
        let (http, url) = (self.http.clone(), url.to_string());
        let (head_tx, head) = mpsc::sync_channel(1);
        let (chunk_tx, chunks) = mpsc::sync_channel(1);
        on_thread(move || match http.get(&url, from) {
            Ok(response) => {
                let head = (response.status, response.range_start, response.total);
                if head_tx.send(Ok(head)).is_ok() {
                    pump(response.body, &chunk_tx);
                }
            }
            Err(error) => {
                let _ = head_tx.send(Err(error));
            }
        })?;
        let (status, range_start, total) = self.stop.wait(&head)??;
        Ok(Response {
            status,
            range_start,
            total,
            body: Box::new(Body {
                chunks,
                chunk: Cursor::default(),
                stop: self.stop.clone(),
            }),
        })
    }

    fn get_text(&self, url: &str, etag: Option<&str>) -> Result<TextResponse, String> {
        let (http, url) = (self.http.clone(), url.to_string());
        let etag = etag.map(str::to_string);
        let (answer_tx, answer) = mpsc::sync_channel(1);
        on_thread(move || {
            let _ = answer_tx.send(http.get_text(&url, etag.as_deref()));
        })?;
        self.stop.wait(&answer)?
    }
}

/// Sends `body` in chunks, an empty one at its end, until the end, an error or a receiver gone.
fn pump(mut body: Box<dyn Read>, chunks: &SyncSender<io::Result<Vec<u8>>>) {
    let mut buf = vec![0; CHUNK];
    loop {
        let read = match body.read(&mut buf) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            read => read.map(|n| buf[..n].to_vec()),
        };
        let last = !matches!(&read, Ok(chunk) if !chunk.is_empty());
        if chunks.send(read).is_err() || last {
            return;
        }
    }
}

struct Body {
    chunks: Receiver<io::Result<Vec<u8>>>,
    chunk: Cursor<Vec<u8>>,
    stop: Stop,
}

impl Read for Body {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let read = self.chunk.read(buf)?;
        if read > 0 {
            return Ok(read);
        }
        self.chunk = Cursor::new(self.stop.wait(&self.chunks).map_err(io::Error::other)??);
        self.chunk.read(buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Serves its chunks in turn, an `Err` as a failed read.
    struct Script(Vec<Result<Vec<u8>, io::ErrorKind>>);

    impl Read for Script {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.0.is_empty() {
                return Ok(0);
            }
            let chunk = self.0.remove(0)?;
            buf[..chunk.len()].copy_from_slice(&chunk);
            Ok(chunk.len())
        }
    }

    struct OneBody(fn() -> Script);

    impl Http for OneBody {
        fn get(&self, _: &str, from: Option<u64>) -> Result<Response, String> {
            Ok(Response {
                status: 206,
                range_start: from,
                total: Some(9),
                body: Box::new((self.0)()),
            })
        }

        fn get_text(&self, _: &str, _: Option<&str>) -> Result<TextResponse, String> {
            panic!("a request that dies")
        }
    }

    fn stoppable(body: fn() -> Script) -> (Stoppable, Arc<AtomicBool>) {
        let cancel = Arc::new(AtomicBool::new(false));
        (
            Stoppable::new(Arc::new(OneBody(body)), cancel.clone()),
            cancel,
        )
    }

    #[test]
    fn the_head_and_the_bytes_pass_through_unchanged() {
        let (http, _) = stoppable(|| {
            Script(vec![
                Ok(b"abc".to_vec()),
                Err(io::ErrorKind::Interrupted),
                Ok(vec![7; CHUNK]),
                Ok(b"z".to_vec()),
            ])
        });
        let mut response = http.get("u", Some(4)).unwrap();
        assert_eq!(
            (response.status, response.range_start, response.total),
            (206, Some(4), Some(9))
        );
        let mut two = [0; 2];
        assert_eq!(response.body.read(&mut two).unwrap(), 2);
        assert_eq!(&two, b"ab", "a chunk longer than the buffer is kept");
        let mut rest = Vec::new();
        response.body.read_to_end(&mut rest).unwrap();
        assert_eq!(rest, [b"c".as_slice(), &[7; CHUNK], b"z"].concat());
        assert!(!http.stopped());
    }

    #[test]
    fn a_read_error_keeps_its_kind_after_the_bytes_before_it() {
        let (http, _) = stoppable(|| {
            Script(vec![
                Ok(b"abc".to_vec()),
                Err(io::ErrorKind::ConnectionReset),
            ])
        });
        let mut body = http.get("u", None).unwrap().body;
        let mut got = Vec::new();
        let error = body.read_to_end(&mut got).unwrap_err();
        assert_eq!(
            (got.as_slice(), error.kind()),
            (b"abc".as_slice(), io::ErrorKind::ConnectionReset)
        );
    }

    #[test]
    fn a_stop_stays_after_the_flag_is_reset() {
        let (http, cancel) = stoppable(|| Script(vec![Ok(b"abc".to_vec())]));
        let mut body = http.get("u", None).unwrap().body;
        cancel.store(true, Ordering::SeqCst);
        assert!(body.read(&mut [0; 8]).is_err());
        cancel.store(false, Ordering::SeqCst);
        assert!(http.stopped());
        let error = body.read(&mut [0; 8]).unwrap_err();
        assert_ne!(
            error.kind(),
            io::ErrorKind::Interrupted,
            "a reader would try again"
        );
    }

    #[test]
    fn a_request_that_dies_is_an_error_not_a_hang() {
        let (http, _) = stoppable(|| Script(vec![]));
        assert!(http.get_text("u", None).is_err());
        assert!(!http.stopped());
    }
}
