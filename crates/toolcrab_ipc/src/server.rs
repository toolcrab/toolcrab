//! The IPC server inside the app. One thread accepts connections; every connection gets
//! its own short-lived thread, so a slow client never blocks the others.

use std::io::{BufReader, Write};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::Result;
use serde_json::Value;
use toolcrab_core::{Caller, CallerId, Command, CommandError};

use crate::lines::{Line, read_line, skip_rest_of_line};
use crate::protocol::{MAX_REQUEST_BYTES, Response, answer, codes};
use crate::transport::{self, Endpoint, Listener, Stream, Trust, Waker};

/// A connection that sends nothing (or does not read its answer) for this long is closed.
const IO_TIMEOUT: Duration = Duration::from_secs(5);

/// Runs one command. Called on a connection thread, so it must be thread-safe.
pub type Handler = Arc<dyn Fn(Command, CallerId) -> Result<Value, CommandError> + Send + Sync>;

/// Decides how a fresh connection is treated, from its peer.
type Check = Arc<dyn Fn(&Stream) -> Trust + Send + Sync>;

/// Another instance answers on the endpoint.
#[derive(Debug)]
pub struct AlreadyRunning;

impl std::fmt::Display for AlreadyRunning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("toolcrab is already running")
    }
}

impl std::error::Error for AlreadyRunning {}

/// Listens while it exists. Dropping it stops listening and removes the socket file, if any.
pub struct Server {
    endpoint: Endpoint,
    stop: Arc<Stop>,
    waker: Waker,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    /// Listens on `endpoint`. A Unix socket file gets mode 0600 and its directory is created;
    /// a file left by a crashed run is replaced. A named pipe is open only to the current user.
    /// If a live instance answers there, the error is an `AlreadyRunning`. A peer that is not this
    /// program counts as an unnamed agent; the user is checked by the server on a socket (another
    /// user is closed out) and by the access list on a pipe.
    pub fn start(endpoint: &Endpoint, handler: Handler) -> Result<Server> {
        Self::start_checked(endpoint, handler, Arc::new(transport::checker()))
    }

    fn start_checked(endpoint: &Endpoint, handler: Handler, check: Check) -> Result<Server> {
        let listener = transport::listen(endpoint)?;
        let waker = listener.waker();
        let stop = Arc::new(Stop::default());
        let thread = {
            let stop = stop.clone();
            thread::spawn(move || accept_loop(listener, handler, check, &stop))
        };
        Ok(Server {
            endpoint: endpoint.clone(),
            stop,
            waker,
            thread: Some(thread),
        })
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.set();
        self.waker.wake();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        transport::remove(&self.endpoint);
    }
}

/// A flag the accept thread can also sleep on.
#[derive(Default)]
struct Stop {
    set: Mutex<bool>,
    changed: Condvar,
}

impl Stop {
    fn set(&self) {
        *self.set.lock().unwrap() = true;
        self.changed.notify_all();
    }

    fn is_set(&self) -> bool {
        *self.set.lock().unwrap()
    }

    /// Sleeps for `duration` or until the flag is set; returns whether it is set.
    fn sleep(&self, duration: Duration) -> bool {
        let set = self.set.lock().unwrap();
        let (set, _) = self
            .changed
            .wait_timeout_while(set, duration, |set| !*set)
            .unwrap();
        *set
    }
}

/// The pause after `failures` accept errors in a row: none, then 50 ms doubling up to 1 s.
fn backoff(failures: u32) -> Duration {
    if failures == 0 {
        return Duration::ZERO;
    }
    let factor = 1u32.checked_shl(failures - 1).unwrap_or(u32::MAX);
    Duration::from_millis(50)
        .saturating_mul(factor)
        .min(Duration::from_secs(1))
}

fn accept_loop(listener: Listener, handler: Handler, check: Check, stop: &Stop) {
    let mut failures: u32 = 0;
    loop {
        let stream = listener.accept();
        if stop.is_set() {
            return;
        }
        match stream {
            Ok(stream) => {
                failures = 0;
                let (handler, check) = (handler.clone(), check.clone());
                thread::spawn(move || serve(stream, &handler, &check));
            }
            Err(error) => {
                eprintln!("toolcrab: ipc accept failed: {error}");
                failures = failures.saturating_add(1);
                if stop.sleep(backoff(failures)) {
                    return;
                }
            }
        }
    }
}

/// Closes, or answers every request line of one connection as `check` trusts its peer, until
/// it closes or goes quiet.
fn serve(stream: Stream, handler: &Handler, check: &Check) {
    let trust = check(&stream);
    if trust == Trust::Close {
        return;
    }
    let as_unnamed_agent = |command, _claimed| {
        let caller = CallerId {
            kind: Caller::Mcp,
            agent: None,
        };
        handler(command, caller)
    };
    let handler: &dyn Fn(Command, CallerId) -> Result<Value, CommandError> =
        if trust == Trust::Trusted {
            handler.as_ref()
        } else {
            &as_unnamed_agent
        };
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    let Ok(mut writer) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(stream);
    loop {
        let (response, keep_open) = match read_line(&mut reader, MAX_REQUEST_BYTES) {
            Ok(Line::Request(line)) => (answer(&line, handler), true),
            Ok(Line::TooLong) => {
                // The client may still be writing; read past its line so it can finish and
                // read our answer.
                let line_ended = skip_rest_of_line(&mut reader);
                let message = format!("a request line may have at most {MAX_REQUEST_BYTES} bytes");
                (
                    Response::failure(codes::REQUEST_TOO_LARGE, message),
                    line_ended,
                )
            }
            Ok(Line::End) | Err(_) => return,
        };
        let mut bytes = serde_json::to_vec(&response).expect("responses are plain JSON");
        bytes.push(b'\n');
        if writer.write_all(&bytes).is_err() || !keep_open {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::Request;
    use crate::{NotRunning, send};
    use serde_json::json;
    use std::io::{BufRead, Read};
    use std::time::Instant;
    use toolcrab_core::ErrorCode;

    fn echo_handler() -> Handler {
        Arc::new(|command: Command, caller: CallerId| {
            match command.name.as_str() {
                "caller" => {
                    let agent = caller.agent.as_ref().map(toolcrab_core::AgentLabel::as_str);
                    return Ok(json!({ "kind": caller.kind, "agent": agent }));
                }
                "fail" => return Err(CommandError::new(ErrorCode::Failed, "it failed")),
                "panic" => panic!("handler panicked on purpose"),
                "slow" => thread::sleep(Duration::from_millis(300)),
                _ => {}
            }
            Ok(json!({ "name": command.name, "args": command.args }))
        })
    }

    /// A fresh endpoint and the guard that keeps it valid while it is used.
    #[cfg(unix)]
    fn endpoint(name: &str) -> (toolcrab_core::testing::TempDir, Endpoint) {
        let dir = crate::test_dir(name);
        let endpoint = Endpoint::UnixPath(dir.join("t.sock"));
        (dir, endpoint)
    }

    #[cfg(windows)]
    fn endpoint(name: &str) -> ((), Endpoint) {
        let id = std::process::id();
        (
            (),
            Endpoint::Pipe(format!(r"\\.\pipe\toolcrab-test-{id}-{name}")),
        )
    }

    fn open(endpoint: &Endpoint) -> Stream {
        transport::connect(endpoint).unwrap()
    }

    /// The next `count` answer lines on `stream`.
    fn answers(stream: Stream, count: usize) -> Vec<Response> {
        BufReader::new(stream)
            .lines()
            .take(count)
            .map(|line| serde_json::from_str(&line.unwrap()).unwrap())
            .collect()
    }

    /// A connection that got one answer, so a connection thread serves it, and then stays quiet.
    fn served(endpoint: &Endpoint) -> Stream {
        let mut stream = open(endpoint);
        stream
            .write_all(b"{\"version\":1,\"command\":\"x\"}\n")
            .unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert!(line.contains("\"ok\":true"), "{line}");
        stream
    }

    /// Sends `bytes`, which end with a newline, on a fresh connection and returns the answer.
    fn first_answer(endpoint: &Endpoint, bytes: &[u8]) -> Response {
        let mut stream = open(endpoint);
        stream.write_all(bytes).unwrap();
        answers(stream, 1).remove(0)
    }

    #[test]
    fn round_trip() {
        let (_guard, endpoint) = endpoint("round");
        let _server = Server::start(&endpoint, echo_handler()).unwrap();
        let response = send(&endpoint, &Request::new("a.b", json!({ "x": "日本" }))).unwrap();
        assert_eq!(
            response,
            Response::success(json!({ "name": "a.b", "args": { "x": "日本" } }))
        );
    }

    #[test]
    fn an_agent_label_reaches_the_handler() {
        let (_guard, endpoint) = endpoint("label");
        let _server = Server::start(&endpoint, echo_handler()).unwrap();
        let mut request = Request::new("caller", json!({}));
        request.caller = toolcrab_core::Caller::Mcp;
        let unnamed = send(&endpoint, &request).unwrap();
        assert_eq!(
            unnamed.result,
            Some(json!({ "kind": "mcp", "agent": null }))
        );
        request.agent = Some("claude_code".into());
        let named = send(&endpoint, &request).unwrap();
        assert_eq!(
            named.result,
            Some(json!({ "kind": "mcp", "agent": "claude_code" }))
        );
    }

    #[test]
    fn a_connection_not_trusted_counts_as_an_unnamed_agent_whatever_it_claims() {
        let mut request = Request::new("caller", json!({}));
        request.agent = Some("claude_code".into());
        for (trust, expected) in [
            (Trust::Trusted, json!({ "kind": "cli", "agent": null })),
            (Trust::Untrusted, json!({ "kind": "mcp", "agent": null })),
        ] {
            let (_guard, endpoint) = endpoint("trust");
            let check: Check = Arc::new(move |_: &Stream| trust);
            let _server = Server::start_checked(&endpoint, echo_handler(), check).unwrap();
            request.caller = toolcrab_core::Caller::Cli;
            assert_eq!(send(&endpoint, &request).unwrap().result, Some(expected));
            request.caller = toolcrab_core::Caller::Mcp;
            let claimed = if trust == Trust::Trusted {
                json!({ "kind": "mcp", "agent": "claude_code" })
            } else {
                json!({ "kind": "mcp", "agent": null })
            };
            assert_eq!(send(&endpoint, &request).unwrap().result, Some(claimed));
        }
    }

    #[test]
    fn a_connection_to_close_gets_no_answer() {
        let (_guard, endpoint) = endpoint("close");
        let check: Check = Arc::new(|_: &Stream| Trust::Close);
        let calls = Arc::new(Mutex::new(0));
        let handler: Handler = {
            let calls = calls.clone();
            Arc::new(move |_: Command, _: CallerId| {
                *calls.lock().unwrap() += 1;
                Ok(json!({}))
            })
        };
        let _server = Server::start_checked(&endpoint, handler, check).unwrap();
        // The close can reach the client before, during or after its write: any error will do.
        assert!(send(&endpoint, &Request::new("x", json!({}))).is_err());
        assert_eq!(*calls.lock().unwrap(), 0, "the handler never ran");
    }

    #[test]
    fn handler_error_reaches_the_client() {
        let (_guard, endpoint) = endpoint("fail");
        let _server = Server::start(&endpoint, echo_handler()).unwrap();
        let response = send(&endpoint, &Request::new("fail", json!({}))).unwrap();
        assert_eq!(response, Response::failure("failed", "it failed"));
    }

    #[test]
    fn wrong_version_gets_a_clear_error() {
        let (_guard, endpoint) = endpoint("version");
        let _server = Server::start(&endpoint, echo_handler()).unwrap();
        let mut request = Request::new("a.b", json!({}));
        request.version = 2;
        let response = send(&endpoint, &request).unwrap();
        assert_eq!(response.error.unwrap().code, codes::VERSION_MISMATCH);
    }

    #[test]
    fn malformed_json_gets_bad_request_and_connection_stays_usable() {
        let (_guard, endpoint) = endpoint("malformed");
        let _server = Server::start(&endpoint, echo_handler()).unwrap();
        let mut stream = open(&endpoint);
        stream
            .write_all(b"{oops\n{\"version\":1,\"command\":\"a\"}\n")
            .unwrap();
        let lines = answers(stream, 2);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].error.as_ref().unwrap().code, codes::BAD_REQUEST);
        assert!(lines[1].ok);
    }

    #[test]
    fn line_at_the_size_limit_is_accepted() {
        let (_guard, endpoint) = endpoint("at-limit");
        let _server = Server::start(&endpoint, echo_handler()).unwrap();
        let prefix = r#"{"version":1,"command":"x","args":{"p":""#;
        let suffix = r#""}}"#;
        let padding = "a".repeat(MAX_REQUEST_BYTES - prefix.len() - suffix.len());
        let line = format!("{prefix}{padding}{suffix}");
        assert_eq!(line.len(), MAX_REQUEST_BYTES);
        let response = first_answer(&endpoint, format!("{line}\n").as_bytes());
        assert!(response.ok, "{:?}", response.error);
        assert_eq!(response.result.unwrap()["args"]["p"], padding);
    }

    #[test]
    fn line_one_byte_over_the_limit_is_refused() {
        let (_guard, endpoint) = endpoint("over-limit");
        let _server = Server::start(&endpoint, echo_handler()).unwrap();
        let line = "a".repeat(MAX_REQUEST_BYTES + 1);
        let response = first_answer(&endpoint, format!("{line}\n").as_bytes());
        assert_eq!(response.error.unwrap().code, codes::REQUEST_TOO_LARGE);
    }

    #[test]
    fn connection_stays_usable_after_an_oversized_line() {
        let (_guard, endpoint) = endpoint("after-big");
        let _server = Server::start(&endpoint, echo_handler()).unwrap();
        let mut stream = open(&endpoint);
        let mut bytes = vec![b'x'; 2 * MAX_REQUEST_BYTES];
        bytes.extend(b"\n{\"version\":1,\"command\":\"next\"}\n");
        stream.write_all(&bytes).unwrap();
        let lines = answers(stream, 2);
        assert_eq!(lines.len(), 2);
        assert_eq!(
            lines[0].error.as_ref().unwrap().code,
            codes::REQUEST_TOO_LARGE
        );
        assert_eq!(lines[1].result.as_ref().unwrap()["name"], "next");
    }

    #[test]
    fn oversized_request_through_send_gets_the_error_answer() {
        let (_guard, endpoint) = endpoint("send-big");
        let _server = Server::start(&endpoint, echo_handler()).unwrap();
        let request = Request::new("x", json!({ "p": "a".repeat(MAX_REQUEST_BYTES) }));
        let response = send(&endpoint, &request).unwrap();
        assert_eq!(response.error.unwrap().code, codes::REQUEST_TOO_LARGE);
    }

    #[test]
    fn silent_client_does_not_block_others() {
        let (_guard, endpoint) = endpoint("silent");
        let _server = Server::start(&endpoint, echo_handler()).unwrap();
        let _silent = open(&endpoint);
        let started = Instant::now();
        assert!(send(&endpoint, &Request::new("x", json!({}))).unwrap().ok);
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn silent_client_is_disconnected_after_the_timeout() {
        let (_guard, endpoint) = endpoint("timeout");
        let _server = Server::start(&endpoint, echo_handler()).unwrap();
        let stream = open(&endpoint);
        let started = Instant::now();
        let mut rest = Vec::new();
        BufReader::new(stream).read_to_end(&mut rest).unwrap();
        let waited = started.elapsed();
        assert!(rest.is_empty());
        assert!(
            waited >= IO_TIMEOUT - Duration::from_millis(100),
            "{waited:?}"
        );
        assert!(waited < IO_TIMEOUT + Duration::from_secs(2), "{waited:?}");
    }

    #[test]
    fn panicking_handler_closes_only_that_connection() {
        let (_guard, endpoint) = endpoint("panic");
        let _server = Server::start(&endpoint, echo_handler()).unwrap();
        let error = send(&endpoint, &Request::new("panic", json!({}))).unwrap_err();
        assert!(error.to_string().contains("without an answer"), "{error:#}");
        assert!(send(&endpoint, &Request::new("x", json!({}))).unwrap().ok);
    }

    #[test]
    fn concurrent_clients_each_get_their_own_answer() {
        let (_guard, endpoint) = endpoint("concurrent");
        let _server = Server::start(&endpoint, echo_handler()).unwrap();
        let started = Instant::now();
        let clients: Vec<_> = (0..20)
            .map(|i| {
                let endpoint = endpoint.clone();
                thread::spawn(move || {
                    let response =
                        send(&endpoint, &Request::new("slow", json!({ "i": i }))).unwrap();
                    response.result.unwrap()["args"]["i"].as_i64().unwrap()
                })
            })
            .collect();
        let mut answers: Vec<i64> = clients.into_iter().map(|c| c.join().unwrap()).collect();
        answers.sort();
        assert_eq!(answers, (0..20).collect::<Vec<_>>());
        // 20 × 300 ms one after another would take 6 s.
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn stopped_server_is_not_running_and_its_endpoint_can_be_used_again() {
        let (_guard, endpoint) = endpoint("stop");
        let server = Server::start(&endpoint, echo_handler()).unwrap();
        assert!(send(&endpoint, &Request::new("x", json!({}))).unwrap().ok);
        let started = Instant::now();
        drop(server);
        assert!(started.elapsed() < Duration::from_secs(1));
        let error = send(&endpoint, &Request::new("x", json!({}))).unwrap_err();
        assert!(error.is::<NotRunning>(), "{error:#}");
        let _again = Server::start(&endpoint, echo_handler()).unwrap();
        assert!(send(&endpoint, &Request::new("x", json!({}))).unwrap().ok);
    }

    #[test]
    fn server_stops_at_once_while_a_client_stays_connected() {
        for i in 0..50 {
            let (_guard, endpoint) = endpoint(&format!("stop-busy-{i}"));
            let server = Server::start(&endpoint, echo_handler()).unwrap();
            let _quiet = served(&endpoint);
            let started = Instant::now();
            drop(server);
            let took = started.elapsed();
            assert!(took < Duration::from_millis(500), "round {i}: {took:?}");
        }
    }

    #[test]
    fn server_starts_again_right_after_a_stop() {
        let (_guard, endpoint) = endpoint("restart");
        for _ in 0..3 {
            let server = Server::start(&endpoint, echo_handler()).unwrap();
            assert!(send(&endpoint, &Request::new("x", json!({}))).unwrap().ok);
            drop(server);
        }
    }

    #[test]
    fn server_starts_again_while_a_client_of_the_old_one_stays_connected() {
        let (_guard, endpoint) = endpoint("restart-busy");
        let server = Server::start(&endpoint, echo_handler()).unwrap();
        let quiet = served(&endpoint);
        drop(server);
        let started = Instant::now();
        let _again = Server::start(&endpoint, echo_handler()).unwrap();
        let took = started.elapsed();
        assert!(took < IO_TIMEOUT + Duration::from_secs(1), "{took:?}");
        assert!(send(&endpoint, &Request::new("x", json!({}))).unwrap().ok);
        drop(quiet);
    }

    #[test]
    fn accept_backoff_doubles_from_50_ms_up_to_1_s() {
        let ms = |failures| backoff(failures).as_millis();
        assert_eq!(ms(0), 0);
        assert_eq!(ms(1), 50);
        assert_eq!(ms(2), 100);
        assert_eq!(ms(3), 200);
        assert_eq!(ms(5), 800);
        assert_eq!(ms(6), 1000);
        assert_eq!(ms(7), 1000);
        assert_eq!(ms(32), 1000);
        assert_eq!(ms(33), 1000);
        assert_eq!(ms(u32::MAX), 1000);
    }

    #[test]
    fn stop_wakes_a_long_sleep_at_once() {
        let stop = Arc::new(Stop::default());
        assert!(!stop.sleep(Duration::from_millis(10)));
        let sleeper = {
            let stop = stop.clone();
            thread::spawn(move || stop.sleep(Duration::from_secs(30)))
        };
        let started = Instant::now();
        thread::sleep(Duration::from_millis(50));
        stop.set();
        assert!(sleeper.join().unwrap());
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(stop.is_set());
        assert!(
            stop.sleep(Duration::from_secs(30)),
            "a set flag returns at once"
        );
    }

    #[test]
    fn second_server_on_a_live_endpoint_fails_and_first_keeps_working() {
        let (_guard, endpoint) = endpoint("second");
        let _first = Server::start(&endpoint, echo_handler()).unwrap();
        let error = Server::start(&endpoint, echo_handler()).err().unwrap();
        assert!(error.is::<AlreadyRunning>());
        assert_eq!(error.to_string(), "toolcrab is already running");
        assert!(send(&endpoint, &Request::new("x", json!({}))).unwrap().ok);
    }

    #[test]
    fn client_without_server_reports_not_running() {
        let (_guard, endpoint) = endpoint("no-server");
        let error = send(&endpoint, &Request::new("x", json!({}))).unwrap_err();
        assert!(error.is::<NotRunning>());
    }

    #[test]
    fn several_requests_on_one_connection() {
        let (_guard, endpoint) = endpoint("many");
        let _server = Server::start(&endpoint, echo_handler()).unwrap();
        let mut stream = open(&endpoint);
        for i in 0..3 {
            stream
                .write_all(format!("{{\"version\":1,\"command\":\"c{i}\"}}\n").as_bytes())
                .unwrap();
        }
        let names: Vec<String> = answers(stream, 3)
            .into_iter()
            .map(|response| response.result.unwrap()["name"].as_str().unwrap().into())
            .collect();
        assert_eq!(names, ["c0", "c1", "c2"]);
    }

    #[test]
    fn crlf_requests_are_answered_with_plain_newlines() {
        let (_guard, endpoint) = endpoint("crlf");
        let _server = Server::start(&endpoint, echo_handler()).unwrap();
        let mut stream = open(&endpoint);
        stream
            .write_all(
                b"{\"version\":1,\"command\":\"a\"}\r\n{\"version\":1,\"command\":\"b\"}\r\n",
            )
            .unwrap();
        let mut reader = BufReader::new(stream);
        let mut names = Vec::new();
        for _ in 0..2 {
            let mut line = Vec::new();
            reader.read_until(b'\n', &mut line).unwrap();
            assert!(!line.contains(&b'\r'), "{line:?}");
            let response: Response = serde_json::from_slice(&line).unwrap();
            names.push(
                response.result.unwrap()["name"]
                    .as_str()
                    .unwrap()
                    .to_string(),
            );
        }
        assert_eq!(names, ["a", "b"]);
    }

    /// What only a socket has: a file, its mode, half-closed connections.
    #[cfg(unix)]
    mod sockets {
        use super::*;
        use crate::test_dir;
        use std::fs;
        use std::os::unix::fs::PermissionsExt;
        use std::os::unix::net::{UnixListener, UnixStream};
        use std::path::Path;

        /// Sends raw bytes, closes the sending side and returns the first answer line, if any.
        fn raw(path: &Path, bytes: &[u8]) -> Option<Response> {
            let mut stream = UnixStream::connect(path).unwrap();
            stream.write_all(bytes).unwrap();
            stream.shutdown(std::net::Shutdown::Write).unwrap();
            let mut reply = Vec::new();
            BufReader::new(stream)
                .read_until(b'\n', &mut reply)
                .unwrap();
            (!reply.is_empty()).then(|| serde_json::from_slice(&reply).unwrap())
        }

        fn socket_path(endpoint: &Endpoint) -> &Path {
            match endpoint {
                Endpoint::UnixPath(path) => path,
                Endpoint::Pipe(_) => unreachable!("tests here use sockets"),
            }
        }

        #[test]
        fn last_line_without_newline_is_answered() {
            let (_dir, endpoint) = endpoint("no-newline");
            let _server = Server::start(&endpoint, echo_handler()).unwrap();
            let response = raw(socket_path(&endpoint), br#"{"version":1,"command":"x"}"#)
                .expect("the server closed the connection without an answer");
            assert!(response.ok, "{:?}", response.error);
        }

        #[test]
        fn huge_line_without_newline_is_refused() {
            let (_dir, endpoint) = endpoint("huge");
            let _server = Server::start(&endpoint, echo_handler()).unwrap();
            let response = raw(socket_path(&endpoint), &vec![b'x'; 3 * MAX_REQUEST_BYTES]);
            assert_eq!(
                response.unwrap().error.unwrap().code,
                codes::REQUEST_TOO_LARGE
            );
            // The server still serves others.
            assert!(send(&endpoint, &Request::new("x", json!({}))).unwrap().ok);
        }

        #[test]
        fn socket_file_is_private_and_removed_on_drop() {
            let (_dir, endpoint) = endpoint("mode");
            let path = socket_path(&endpoint).to_path_buf();
            let server = Server::start(&endpoint, echo_handler()).unwrap();
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
            drop(server);
            assert!(!path.exists());
        }

        #[test]
        fn stale_socket_file_is_replaced() {
            let (_dir, endpoint) = endpoint("stale");
            let path = socket_path(&endpoint);
            // A bound socket whose listener is gone: what a crashed run leaves behind.
            drop(UnixListener::bind(path).unwrap());
            assert!(path.exists());
            assert!(
                send(&endpoint, &Request::new("x", json!({})))
                    .unwrap_err()
                    .is::<NotRunning>()
            );
            let _server = Server::start(&endpoint, echo_handler()).unwrap();
            assert!(send(&endpoint, &Request::new("x", json!({}))).unwrap().ok);
        }

        #[test]
        fn plain_file_at_the_socket_path_is_replaced() {
            let (_dir, endpoint) = endpoint("plain-file");
            fs::write(socket_path(&endpoint), b"junk").unwrap();
            let _server = Server::start(&endpoint, echo_handler()).unwrap();
            assert!(send(&endpoint, &Request::new("x", json!({}))).unwrap().ok);
        }

        #[test]
        fn missing_directory_is_created() {
            let tmp = test_dir("mkdir");
            let endpoint = Endpoint::UnixPath(tmp.join("a").join("t.sock"));
            let _server = Server::start(&endpoint, echo_handler()).unwrap();
            assert!(send(&endpoint, &Request::new("x", json!({}))).unwrap().ok);
        }

        #[test]
        fn too_long_socket_path_is_an_error_not_a_panic() {
            let tmp = test_dir("long");
            let endpoint = Endpoint::UnixPath(tmp.join("x".repeat(120)));
            let error = Server::start(&endpoint, echo_handler()).err().unwrap();
            assert!(
                error.to_string().starts_with("cannot listen on"),
                "{error:#}"
            );
        }

        #[test]
        fn named_pipe_is_unsupported_here() {
            let pipe = Endpoint::Pipe(r"\\.\pipe\toolcrab".into());
            let error = Server::start(&pipe, echo_handler()).err().unwrap();
            assert_eq!(
                error.to_string(),
                "named pipes are not available on this system"
            );
            let error = send(&pipe, &Request::new("x", json!({}))).unwrap_err();
            assert!(!error.is::<NotRunning>());
            assert_eq!(
                format!("{error:#}"),
                r"cannot connect to \\.\pipe\toolcrab: named pipes are not available on this system"
            );
            let error = Endpoint::user_pipe("toolcrab").unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::Unsupported);
        }
    }
}
