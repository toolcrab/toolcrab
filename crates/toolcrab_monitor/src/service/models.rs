//! Loaded local models from Ollama and LM Studio: read-only GETs to their loopback ports, and
//! the pure parsing of the answers. Any failure means "this runner has no models".
//!
//! The requests only list models; nothing here may load, unload or change one.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::time::Duration;

use serde_json::Value;

use super::snapshot::{Model, Runner};

pub const OLLAMA_PORT: u16 = 11434;
pub const OLLAMA_PATH: &str = "/api/ps";
pub const LM_STUDIO_PORT: u16 = 1234;
pub const LM_STUDIO_PATH: &str = "/api/v0/models";

/// Connecting and each read give up after this.
pub const TIMEOUT: Duration = Duration::from_millis(300);
/// A longer answer is not read.
pub const MAX_RESPONSE: usize = 1024 * 1024;

/// The loaded models of both runners (Ollama first).
pub fn loaded_models() -> Vec<Model> {
    let mut models = Vec::new();
    if let Some(body) = get(OLLAMA_PORT, OLLAMA_PATH) {
        models.extend(parse_ollama(&body));
    }
    if let Some(body) = get(LM_STUDIO_PORT, LM_STUDIO_PATH) {
        models.extend(parse_lm_studio(&body));
    }
    models
}

/// The body of `GET <path>` on 127.0.0.1:`port`, when the answer is a complete 200 within
/// the limits. HTTP/1.0 with `Connection: close`, so the server sends a plain body to the end
/// of the connection (no chunks); redirects are not followed.
fn get(port: u16, path: &str) -> Option<String> {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = TcpStream::connect_timeout(&address, TIMEOUT).ok()?;
    stream.set_read_timeout(Some(TIMEOUT)).ok()?;
    stream.set_write_timeout(Some(TIMEOUT)).ok()?;
    let request = format!(
        "GET {path} HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\nAccept: application/json\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).ok()?;
    let mut response = Vec::new();
    stream
        .take(MAX_RESPONSE as u64 + 1)
        .read_to_end(&mut response)
        .ok()?;
    body_of(&response).map(str::to_string)
}

/// The body of a raw HTTP response: only for status 200, a complete header, at most
/// [`MAX_RESPONSE`] bytes in all and valid UTF-8.
pub fn body_of(response: &[u8]) -> Option<&str> {
    if response.len() > MAX_RESPONSE {
        return None;
    }
    let end = response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&response[..end]).ok()?;
    let status = head.lines().next()?;
    let mut parts = status.split_whitespace();
    let version = parts.next()?;
    if !version.starts_with("HTTP/1.") || parts.next()? != "200" {
        return None;
    }
    std::str::from_utf8(&response[end + 4..]).ok()
}

/// Ollama's `/api/ps`: `{"models": [{"name", "size", "size_vram", …}]}` (every listed model
/// is loaded).
pub fn parse_ollama(body: &str) -> Vec<Model> {
    let Ok(json) = serde_json::from_str::<Value>(body) else {
        return Vec::new();
    };
    entries(&json, "models")
        .iter()
        .filter_map(|entry| {
            Some(Model {
                runner: Runner::Ollama,
                name: name(entry, "name").or_else(|| name(entry, "model"))?,
                size_bytes: entry["size"].as_u64(),
            })
        })
        .collect()
}

/// LM Studio's `/api/v0/models`: `{"data": [{"id", "state", …}]}`; only `state == "loaded"`.
/// It gives no size.
pub fn parse_lm_studio(body: &str) -> Vec<Model> {
    let Ok(json) = serde_json::from_str::<Value>(body) else {
        return Vec::new();
    };
    entries(&json, "data")
        .iter()
        .filter(|entry| entry["state"].as_str() == Some("loaded"))
        .filter_map(|entry| {
            Some(Model {
                runner: Runner::LmStudio,
                name: name(entry, "id")?,
                size_bytes: None,
            })
        })
        .collect()
}

fn entries<'a>(json: &'a Value, key: &str) -> &'a [Value] {
    json.get(key)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// A non-empty name without surrounding whitespace.
fn name(entry: &Value, key: &str) -> Option<String> {
    let name = entry.get(key)?.as_str()?.trim();
    (!name.is_empty()).then(|| name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ollama_lists_names_and_sizes() {
        let body = r#"{"models":[
            {"name":"example-chat:7b","model":"example-chat:7b","size":4815162342,"size_vram":4000000000},
            {"model":"tiny-coder:1b"},
            {"name":"  ","size":5},
            {"name":42},
            {"name":"huge","size":18446744073709551615},
            {"name":"negative","size":-1}
        ]}"#;
        let models = parse_ollama(body);
        let shown: Vec<(&str, Option<u64>)> = models
            .iter()
            .map(|model| (model.name.as_str(), model.size_bytes))
            .collect();
        assert_eq!(
            shown,
            [
                ("example-chat:7b", Some(4_815_162_342)),
                ("tiny-coder:1b", None),
                ("huge", Some(u64::MAX)),
                ("negative", None),
            ]
        );
        assert!(models.iter().all(|model| model.runner == Runner::Ollama));
    }

    #[test]
    fn lm_studio_lists_only_loaded_models_without_a_size() {
        let body = r#"{"object":"list","data":[
            {"id":"vendor/model-a","state":"loaded","type":"llm"},
            {"id":"vendor/model-b","state":"not-loaded"},
            {"id":"vendor/model-c"},
            {"id":"","state":"loaded"},
            {"id":7,"state":"loaded"},
            {"id":"vendor/embed","state":"loaded","type":"embeddings"}
        ]}"#;
        let models = parse_lm_studio(body);
        let names: Vec<&str> = models.iter().map(|model| model.name.as_str()).collect();
        assert_eq!(names, ["vendor/model-a", "vendor/embed"]);
        assert!(models.iter().all(|model| model.size_bytes.is_none()));
    }

    #[test]
    fn empty_wrong_and_garbage_answers_have_no_models() {
        for body in [
            "",
            "{}",
            "null",
            "[]",
            "not json",
            r#"{"models":null}"#,
            r#"{"models":{}}"#,
            r#"{"models":[]}"#,
            r#"{"data":"x"}"#,
            r#"{"data":[1,2,"x",null]}"#,
        ] {
            assert!(parse_ollama(body).is_empty(), "{body}");
            assert!(parse_lm_studio(body).is_empty(), "{body}");
        }
    }

    #[test]
    fn a_response_gives_its_body_only_when_it_is_a_complete_200() {
        assert_eq!(
            body_of(b"HTTP/1.1 200 OK\r\nContent-Type: x\r\n\r\n{\"a\":1}"),
            Some("{\"a\":1}")
        );
        assert_eq!(body_of(b"HTTP/1.0 200 OK\r\n\r\n"), Some(""), "no body");
        assert_eq!(body_of(b"HTTP/1.1 404 Not Found\r\n\r\n{}"), None);
        assert_eq!(
            body_of(b"HTTP/1.1 301 Moved\r\nLocation: http://x\r\n\r\n"),
            None,
            "no redirects"
        );
        assert_eq!(
            body_of(b"HTTP/1.1 200 OK\r\nContent-Type: x"),
            None,
            "the header never ends"
        );
        assert_eq!(body_of(b"SSH-2.0-OpenSSH\r\n\r\n"), None, "not HTTP");
        assert_eq!(body_of(b"HTTP/2 200\r\n\r\n{}"), None, "only HTTP/1.x");
        assert_eq!(body_of(b""), None);
        assert_eq!(
            body_of(b"HTTP/1.1 200 OK\r\n\r\n\xff\xfe"),
            None,
            "invalid UTF-8"
        );
        let mut oversize = b"HTTP/1.1 200 OK\r\n\r\n".to_vec();
        oversize.resize(MAX_RESPONSE + 1, b' ');
        assert_eq!(body_of(&oversize), None, "over the cap");
        oversize.truncate(MAX_RESPONSE);
        assert!(body_of(&oversize).is_some(), "exactly at the cap");
    }

    #[test]
    fn a_closed_port_answers_nothing_quickly() {
        use std::net::TcpListener;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let started = std::time::Instant::now();
        assert_eq!(get(port, "/"), None);
        assert!(started.elapsed() < TIMEOUT * 4);
    }

    #[test]
    fn a_local_server_is_read_and_its_request_is_a_read_only_get() {
        use std::net::TcpListener;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 512];
            let read = stream.read(&mut request).unwrap();
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}")
                .unwrap();
            String::from_utf8_lossy(&request[..read]).to_string()
        });
        assert_eq!(get(port, "/api/ps").as_deref(), Some("{}"));
        let request = server.join().unwrap();
        assert!(request.starts_with("GET /api/ps HTTP/1.0\r\n"), "{request}");
        assert!(request.contains("Connection: close"));
    }

    #[test]
    fn a_silent_server_times_out() {
        use std::net::TcpListener;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            std::thread::sleep(TIMEOUT * 3);
            drop(stream);
        });
        let started = std::time::Instant::now();
        assert_eq!(get(port, "/"), None);
        assert!(started.elapsed() < TIMEOUT * 3, "{:?}", started.elapsed());
        server.join().unwrap();
    }
}
