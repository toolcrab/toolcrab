//! The HTTP side: the [`Http`] trait the downloads and the text requests go through, and its ureq
//! implementation.

use std::io::Read;
use std::time::Duration;

/// Time to open a connection, per attempt.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// Longest wait for the next bytes of a response. There is no overall deadline.
pub const READ_IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// The longest body [`Http::get_text`] accepts; a longer one is an error.
pub const MAX_TEXT_BYTES: u64 = 1 << 20;
/// Sent with every request, the downloads included.
pub const USER_AGENT: &str = concat!("Toolcrab/", env!("CARGO_PKG_VERSION"));
/// The `Accept` of [`Http::get_text`].
pub const TEXT_ACCEPT: &str = "application/vnd.github+json";

/// An HTTP GET that follows redirects.
pub trait Http {
    /// GETs `url`; with `from`, asks for the bytes from that offset on (`Range: bytes=from-`).
    /// `Err` is a transport failure; every HTTP status is an `Ok`.
    fn get(&self, url: &str, from: Option<u64>) -> Result<Response, String>;

    /// GETs `url` as text with [`TEXT_ACCEPT`] as the `Accept`; with `etag`, sends `If-None-Match`.
    /// `Err` is a transport failure, a body over [`MAX_TEXT_BYTES`] or a body that is not UTF-8;
    /// every HTTP status, 304 included, is an `Ok`.
    fn get_text(&self, url: &str, etag: Option<&str>) -> Result<TextResponse, String>;
}

/// The head of a response and its body.
pub struct Response {
    pub status: u16,
    /// The first byte of `Content-Range`.
    pub range_start: Option<u64>,
    /// The size of the whole file: the total of `Content-Range`, else `Content-Length` of a 200.
    pub total: Option<u64>,
    pub body: Box<dyn Read>,
}

/// The answer to [`Http::get_text`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextResponse {
    pub status: u16,
    /// The `ETag` header, as sent.
    pub etag: Option<String>,
    /// `x-ratelimit-reset`: the Unix time in seconds when the rate limit resets.
    pub rate_reset: Option<u64>,
    /// Empty for a 304.
    pub body: String,
}

/// [`Http`] over ureq with rustls. Follows up to 10 redirects; no cookies.
pub struct UreqHttp {
    agent: ureq::Agent,
}

impl UreqHttp {
    /// Refuses an `http:` URL, a redirect to one included, before it connects.
    pub fn new() -> Self {
        Self::build(true)
    }

    /// Also takes `http:` URLs: only for a local test server, never in a release build.
    pub fn allowing_http() -> Self {
        Self::build(false)
    }

    fn build(https_only: bool) -> Self {
        let agent = ureq::Agent::config_builder()
            .https_only(https_only)
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .timeout_per_read(Some(READ_IDLE_TIMEOUT))
            .http_status_as_error(false)
            .user_agent(USER_AGENT)
            .build()
            .into();
        Self { agent }
    }
}

impl Default for UreqHttp {
    fn default() -> Self {
        Self::new()
    }
}

fn header(response: &ureq::http::Response<ureq::Body>, name: &str) -> Option<String> {
    response
        .headers()
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned)
}

impl Http for UreqHttp {
    fn get(&self, url: &str, from: Option<u64>) -> Result<Response, String> {
        let mut request = self.agent.get(url);
        if let Some(from) = from {
            request = request.header("Range", format!("bytes={from}-"));
        }
        let response = request.call().map_err(|e| e.to_string())?;
        let status = response.status().as_u16();
        let (range_start, range_total) = header(&response, "content-range")
            .map(|v| content_range(&v))
            .unwrap_or_default();
        let length = header(&response, "content-length").and_then(|v| v.trim().parse().ok());
        Ok(Response {
            status,
            range_start,
            total: range_total.or(if status == 200 { length } else { None }),
            body: Box::new(response.into_body().into_reader()),
        })
    }

    fn get_text(&self, url: &str, etag: Option<&str>) -> Result<TextResponse, String> {
        let mut request = self.agent.get(url).header("Accept", TEXT_ACCEPT);
        if let Some(etag) = etag {
            request = request.header("If-None-Match", etag);
        }
        let mut response = request.call().map_err(|e| e.to_string())?;
        let etag = header(&response, "etag");
        let rate_reset = header(&response, "x-ratelimit-reset").and_then(|v| v.trim().parse().ok());
        let bytes = response
            .body_mut()
            .with_config()
            .limit(MAX_TEXT_BYTES)
            .read_to_vec()
            .map_err(|e| e.to_string())?;
        let body = String::from_utf8(bytes).map_err(|e| format!("the body is not UTF-8: {e}"))?;
        Ok(TextResponse {
            status: response.status().as_u16(),
            etag,
            rate_reset,
            body,
        })
    }
}

/// The start and the total of a `Content-Range` value: `bytes 10-99/100`, `bytes */100`.
fn content_range(value: &str) -> (Option<u64>, Option<u64>) {
    let Some((range, total)) = value
        .trim()
        .strip_prefix("bytes ")
        .and_then(|v| v.split_once('/'))
    else {
        return (None, None);
    };
    let start = range.split_once('-').and_then(|(s, _)| s.parse().ok());
    (start, total.parse().ok())
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::net::TcpListener;
    use std::thread::{self, JoinHandle};

    use super::*;

    /// Answers one request on a local port with `head` (status line and headers, without the
    /// blank line) and `body`; joins to the raw request it received.
    fn serve(head: &str, body: Vec<u8>) -> (String, JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/releases", listener.local_addr().unwrap());
        let head = format!(
            "{head}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut buf = [0; 1024];
            while !request.ends_with(b"\r\n\r\n") {
                let n = stream.read(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                request.extend_from_slice(&buf[..n]);
            }
            // The client may hang up once it has seen too much.
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body);
            let _ = stream.flush();
            String::from_utf8(request).unwrap()
        });
        (url, handle)
    }

    /// The request's header lines, lowercased names, without the request line.
    fn headers(request: &str) -> Vec<(String, String)> {
        request
            .lines()
            .skip(1)
            .filter_map(|line| line.split_once(':'))
            .map(|(name, value)| (name.to_ascii_lowercase(), value.trim().to_owned()))
            .collect()
    }

    fn value<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
        headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    #[test]
    fn a_200_carries_the_body_and_the_etag_and_sends_the_fixed_headers() {
        let (url, server) = serve(
            "HTTP/1.1 200 OK\r\nETag: W/\"abc\"\r\nContent-Type: application/json",
            br#"[{"tag_name":"v1"}]"#.to_vec(),
        );
        let response = UreqHttp::allowing_http().get_text(&url, None).unwrap();
        assert_eq!(
            response,
            TextResponse {
                status: 200,
                etag: Some("W/\"abc\"".into()),
                rate_reset: None,
                body: r#"[{"tag_name":"v1"}]"#.into(),
            }
        );
        let request = server.join().unwrap();
        assert!(
            request.starts_with("GET /releases HTTP/1.1\r\n"),
            "{request}"
        );
        let headers = headers(&request);
        let agent = format!("Toolcrab/{}", env!("CARGO_PKG_VERSION"));
        assert_eq!(value(&headers, "user-agent"), Some(agent.as_str()));
        assert_eq!(
            value(&headers, "accept"),
            Some("application/vnd.github+json")
        );
        assert_eq!(value(&headers, "if-none-match"), None);
        let mut names: Vec<&str> = headers.iter().map(|(n, _)| n.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, ["accept", "host", "user-agent"], "{request}");
    }

    #[test]
    fn an_etag_is_sent_as_if_none_match_and_a_304_is_a_status() {
        let (url, server) = serve("HTTP/1.1 304 Not Modified\r\nETag: \"abc\"", Vec::new());
        let response = UreqHttp::allowing_http()
            .get_text(&url, Some("\"abc\""))
            .unwrap();
        assert_eq!(response.status, 304);
        assert_eq!(response.etag.as_deref(), Some("\"abc\""));
        assert_eq!(response.body, "");
        let headers = headers(&server.join().unwrap());
        assert_eq!(value(&headers, "if-none-match"), Some("\"abc\""));
        assert_eq!(value(&headers, "user-agent"), Some(USER_AGENT));
    }

    #[test]
    fn a_rate_limited_answer_exposes_the_reset_time() {
        for status in ["403 Forbidden", "429 Too Many Requests"] {
            let (url, server) = serve(
                &format!(
                    "HTTP/1.1 {status}\r\nx-ratelimit-remaining: 0\r\nX-RateLimit-Reset: 1764417600"
                ),
                br#"{"message":"API rate limit exceeded"}"#.to_vec(),
            );
            let response = UreqHttp::allowing_http().get_text(&url, None).unwrap();
            assert_eq!(response.status.to_string(), status[..3]);
            assert_eq!(response.rate_reset, Some(1_764_417_600));
            assert!(response.body.contains("rate limit"));
            server.join().unwrap();
        }
    }

    #[test]
    fn a_reset_header_that_is_not_a_number_is_none() {
        let (url, server) = serve(
            "HTTP/1.1 403 Forbidden\r\nX-RateLimit-Reset: soon",
            Vec::new(),
        );
        let response = UreqHttp::allowing_http().get_text(&url, None).unwrap();
        assert_eq!((response.status, response.rate_reset), (403, None));
        server.join().unwrap();
    }

    #[test]
    fn a_server_error_is_a_status_with_its_body() {
        let (url, server) = serve("HTTP/1.1 500 Internal Server Error", b"oops".to_vec());
        let response = UreqHttp::allowing_http().get_text(&url, None).unwrap();
        assert_eq!((response.status, response.body.as_str()), (500, "oops"));
        assert_eq!((response.etag, response.rate_reset), (None, None));
        server.join().unwrap();
    }

    #[test]
    fn a_body_exactly_at_the_cap_is_read_whole() {
        let body = vec![b'a'; MAX_TEXT_BYTES as usize];
        let (url, server) = serve("HTTP/1.1 200 OK", body.clone());
        let response = UreqHttp::allowing_http().get_text(&url, None).unwrap();
        assert_eq!(response.body.len() as u64, MAX_TEXT_BYTES);
        assert_eq!(response.body.as_bytes(), body);
        server.join().unwrap();
    }

    #[test]
    fn a_body_one_byte_over_the_cap_is_an_error() {
        let (url, server) = serve("HTTP/1.1 200 OK", vec![b'a'; MAX_TEXT_BYTES as usize + 1]);
        let result = UreqHttp::allowing_http().get_text(&url, None);
        assert!(result.is_err(), "{:?}", result.map(|r| r.body.len()));
        server.join().unwrap();
    }

    #[test]
    fn a_body_that_is_not_utf8_is_an_error() {
        let (url, server) = serve("HTTP/1.1 200 OK", vec![b'{', 0xff, 0xfe, b'}']);
        let error = UreqHttp::allowing_http().get_text(&url, None).unwrap_err();
        assert!(error.contains("UTF-8"), "{error}");
        server.join().unwrap();
    }

    #[test]
    fn a_refused_connection_is_an_error() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/releases", listener.local_addr().unwrap());
        drop(listener);
        let http = UreqHttp::allowing_http();
        assert!(http.get_text(&url, None).is_err());
        assert!(http.get(&url, None).is_err());
    }

    #[test]
    fn a_binary_get_sends_the_user_agent_and_the_range() {
        let (url, server) = serve(
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 4-9/10",
            b"456789".to_vec(),
        );
        let mut response = UreqHttp::allowing_http().get(&url, Some(4)).unwrap();
        assert_eq!(
            (response.status, response.range_start, response.total),
            (206, Some(4), Some(10))
        );
        let mut body = Vec::new();
        response.body.read_to_end(&mut body).unwrap();
        assert_eq!(body, b"456789");
        let headers = headers(&server.join().unwrap());
        assert_eq!(value(&headers, "user-agent"), Some(USER_AGENT));
        assert_eq!(value(&headers, "range"), Some("bytes=4-"));
        assert_eq!(value(&headers, "accept"), Some("*/*"));
    }

    #[test]
    fn a_redirect_is_followed_with_the_same_headers() {
        let (target, final_server) = serve("HTTP/1.1 200 OK", b"done".to_vec());
        let (url, first_server) = serve(
            &format!("HTTP/1.1 302 Found\r\nLocation: {target}"),
            Vec::new(),
        );
        let response = UreqHttp::allowing_http()
            .get_text(&url, Some("\"e\""))
            .unwrap();
        assert_eq!((response.status, response.body.as_str()), (200, "done"));
        first_server.join().unwrap();
        let headers = headers(&final_server.join().unwrap());
        assert_eq!(value(&headers, "user-agent"), Some(USER_AGENT));
        assert_eq!(value(&headers, "accept"), Some(TEXT_ACCEPT));
        assert_eq!(value(&headers, "if-none-match"), Some("\"e\""));
    }

    #[test]
    fn the_default_client_refuses_http_before_it_connects() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}/releases", listener.local_addr().unwrap());
        let http = UreqHttp::new();
        for error in [
            http.get(&url, None).err(),
            http.get(&url, Some(4)).err(),
            http.get_text(&url, None).err(),
        ] {
            let error = error.expect("an http URL is refused");
            assert!(error.contains("https only"), "{error}");
        }
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock,
            "no connection was made"
        );
    }

    #[test]
    fn the_default_client_refuses_a_scheme_that_is_only_http_by_case_or_prefix() {
        let http = UreqHttp::new();
        for url in ["HTTP://127.0.0.1:1/x", "http://127.0.0.1:1/https://x"] {
            let error = http.get(url, None).err().expect(url);
            assert!(error.contains("https only"), "{url}: {error}");
        }
    }

    #[test]
    fn content_range_values() {
        assert_eq!(content_range("bytes 10-99/100"), (Some(10), Some(100)));
        assert_eq!(content_range(" bytes 0-0/1 "), (Some(0), Some(1)));
        assert_eq!(content_range("bytes */885098"), (None, Some(885_098)));
        assert_eq!(content_range("bytes 10-99/*"), (Some(10), None));
        assert_eq!(content_range("items 1-2/3"), (None, None));
        assert_eq!(content_range(""), (None, None));
    }
}
