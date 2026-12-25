//! Shared in-process HTTP/1.1 mock server for PulseScribe integration tests.
//!
//! Supports both `Content-Length` and `Transfer-Encoding: chunked` request bodies and drains
//! client EOF before closing the socket so Windows `reqwest` clients do not hit `ECONNRESET`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

/// Parsed HTTP/1.1 request captured by a local mock server.
#[derive(Debug, Clone)]
pub struct CapturedHttpRequest {
    pub method: String,
    pub target: String,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

impl CapturedHttpRequest {
    /// Lossily decode the captured body bytes as UTF-8.
    pub fn body_text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// Look up a request header value case-insensitively.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }
}

/// Canned HTTP/1.1 response returned by a local mock server.
#[derive(Debug, Clone)]
pub struct MockHttpResponse {
    pub status: u16,
    pub content_type: &'static str,
    pub body: Vec<u8>,
}

impl MockHttpResponse {
    pub fn new(status: u16, content_type: &'static str, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            content_type,
            body: body.into(),
        }
    }

    pub fn ok_json(body: impl Into<Vec<u8>>) -> Self {
        Self::new(200, "application/json", body)
    }

    pub fn ok_text(body: impl Into<Vec<u8>>) -> Self {
        Self::new(200, "text/plain; charset=utf-8", body)
    }

    pub fn error(status: u16, body: impl Into<Vec<u8>>) -> Self {
        Self::new(status, "application/json", body)
    }
}

/// Spawn a single-request HTTP/1.1 mock server on `127.0.0.1:0`.
///
/// Returns `(format!("http://{addr}/v1"), rx)` where `rx` receives the captured request
/// before the response is written back to the client.
pub async fn spawn_http_mock(
    response: MockHttpResponse,
) -> (String, oneshot::Receiver<CapturedHttpRequest>) {
    let (tx, rx) = oneshot::channel();
    let mut tx = Some(tx);
    let mut response = Some(response);
    let (url, _handle) = spawn_http_server(1, move |req| {
        if let Some(tx) = tx.take() {
            let _ = tx.send(req);
        }
        response.take().expect("single-request mock invoked once")
    })
    .await;
    (url, rx)
}

/// Spawn a multi-request HTTP/1.1 mock server serving `responses` in order on `127.0.0.1:0`.
pub async fn spawn_http_sequence_mock(
    responses: Vec<MockHttpResponse>,
) -> (String, Arc<Mutex<Vec<CapturedHttpRequest>>>, JoinHandle<()>) {
    let captured = Arc::new(Mutex::new(Vec::new()));
    let captured_task = Arc::clone(&captured);
    let count = responses.len();
    let mut iter = responses.into_iter();
    let (url, handle) = spawn_http_server(count, move |req| {
        pulsescribe_core::lock_unpoisoned(&captured_task).push(req);
        iter.next().expect("sequence mock response count matches")
    })
    .await;
    (url, captured, handle)
}

/// Spawn an HTTP/1.1 mock server handling up to `max_requests` connections via `handler`.
pub async fn spawn_http_server<F>(max_requests: usize, mut handler: F) -> (String, JoinHandle<()>)
where
    F: FnMut(CapturedHttpRequest) -> MockHttpResponse + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback HTTP mock server");
    let addr = listener.local_addr().expect("mock listener local_addr");

    let handle = tokio::spawn(async move {
        for _ in 0..max_requests {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let req = read_http_request(&mut socket).await;
            let resp = handler(req);
            write_http_response(&mut socket, &resp).await;
        }
    });

    (format!("http://{addr}/v1"), handle)
}

/// Read one complete HTTP/1.1 request (`Content-Length` or `Transfer-Encoding: chunked`).
pub async fn read_http_request(socket: &mut TcpStream) -> CapturedHttpRequest {
    let mut raw = Vec::new();
    let mut buf = [0_u8; 4096];
    let header_end = loop {
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        let n = socket.read(&mut buf).await.expect("read HTTP headers");
        assert!(n > 0, "connection closed before HTTP headers completed");
        raw.extend_from_slice(&buf[..n]);
    };

    let head = String::from_utf8_lossy(&raw[..header_end]);
    let mut lines = head.split("\r\n");
    let request_line = lines.next().expect("HTTP request line");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().expect("HTTP method").to_string();
    let target = parts.next().expect("HTTP target").to_string();

    let mut headers = HashMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }

    let is_chunked = headers
        .get("transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
    let buffered = raw[header_end + 4..].to_vec();

    let body = if is_chunked {
        read_chunked_body(socket, buffered).await
    } else if let Some(len) = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
    {
        let mut body = buffered;
        while body.len() < len {
            let n = socket.read(&mut buf).await.expect("read HTTP body");
            assert!(
                n > 0,
                "connection closed before HTTP body completed ({} of {len} bytes read)",
                body.len()
            );
            body.extend_from_slice(&buf[..n]);
        }
        body.truncate(len);
        body
    } else {
        Vec::new()
    };

    CapturedHttpRequest {
        method,
        target,
        headers,
        body,
    }
}

async fn read_until_crlf(socket: &mut TcpStream, buf: &mut Vec<u8>, cursor: usize) -> usize {
    let mut tmp = [0_u8; 4096];
    loop {
        if let Some(rel) = buf[cursor..].windows(2).position(|w| w == b"\r\n") {
            return cursor + rel;
        }
        let n = socket.read(&mut tmp).await.expect("read chunked line");
        assert!(n > 0, "unexpected EOF reading chunked HTTP body");
        buf.extend_from_slice(&tmp[..n]);
    }
}

async fn read_chunked_body(socket: &mut TcpStream, mut buffered: Vec<u8>) -> Vec<u8> {
    let mut decoded = Vec::new();
    let mut tmp = [0_u8; 4096];
    let mut cursor = 0_usize;

    loop {
        let line_end = read_until_crlf(socket, &mut buffered, cursor).await;
        let size_str = std::str::from_utf8(&buffered[cursor..line_end])
            .expect("UTF-8 chunk size")
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let chunk_size = usize::from_str_radix(size_str, 16).expect("hex chunk size");
        cursor = line_end + 2;

        if chunk_size == 0 {
            // Consume optional trailer header lines and the final empty CRLF (RFC 9112 section 7.1).
            loop {
                let trailer_end = read_until_crlf(socket, &mut buffered, cursor).await;
                let is_empty = trailer_end == cursor;
                cursor = trailer_end + 2;
                if is_empty {
                    break;
                }
            }
            return decoded;
        }

        while buffered.len() < cursor + chunk_size + 2 {
            let n = socket.read(&mut tmp).await.expect("read chunk payload");
            assert!(n > 0, "unexpected EOF in chunked payload");
            buffered.extend_from_slice(&tmp[..n]);
        }
        decoded.extend_from_slice(&buffered[cursor..cursor + chunk_size]);
        cursor += chunk_size + 2;
    }
}

fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "Response",
    }
}

/// Write an HTTP/1.1 response, flush, shut down write half, and drain peer EOF up to 500 ms.
pub async fn write_http_response(socket: &mut TcpStream, response: &MockHttpResponse) {
    let header = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        response.status,
        reason_phrase(response.status),
        response.content_type,
        response.body.len()
    );
    let _ = socket.write_all(header.as_bytes()).await;
    let _ = socket.write_all(&response.body).await;
    let _ = socket.flush().await;
    let _ = socket.shutdown().await;
    let mut drain = [0_u8; 64];
    let _ = tokio::time::timeout(Duration::from_millis(500), async {
        while matches!(socket.read(&mut drain).await, Ok(n) if n > 0) {}
    })
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn captures_content_length_request_and_headers() {
        let (base_url, rx) = spawn_http_mock(MockHttpResponse::ok_json(r#"{"ok":true}"#)).await;
        let client = crate::build_http_client().unwrap();

        let resp = client
            .post(format!("{base_url}/echo"))
            .header("X-Custom-Token", "secret-123")
            .body("hello content-length")
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
        assert_eq!(resp.text().await.unwrap(), r#"{"ok":true}"#);

        let captured = rx.await.unwrap();
        assert_eq!(captured.method, "POST");
        assert_eq!(captured.target, "/v1/echo");
        assert_eq!(captured.header("x-custom-token"), Some("secret-123"));
        assert_eq!(captured.header("X-CUSTOM-TOKEN"), Some("secret-123"));
        assert_eq!(captured.body_text(), "hello content-length");
    }

    #[tokio::test]
    async fn decodes_chunked_transfer_encoding_request_with_extensions_and_trailers() {
        let (base_url, rx) = spawn_http_mock(MockHttpResponse::ok_text("chunked-ok")).await;
        let addr = base_url
            .strip_prefix("http://")
            .unwrap()
            .strip_suffix("/v1")
            .unwrap();

        let mut stream = TcpStream::connect(addr).await.unwrap();
        let raw_req = concat!(
            "POST /v1/upload HTTP/1.1\r\n",
            "Host: localhost\r\n",
            "Transfer-Encoding: chunked\r\n",
            "\r\n",
            "5;ext=1\r\nhello\r\n",
            "6\r\n world\r\n",
            "0\r\n",
            "X-Trailer: done\r\n",
            "\r\n",
        );
        stream.write_all(raw_req.as_bytes()).await.unwrap();
        stream.flush().await.unwrap();

        let mut raw_resp = String::new();
        stream.read_to_string(&mut raw_resp).await.unwrap();
        assert!(raw_resp.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(raw_resp.ends_with("\r\n\r\nchunked-ok"));

        let captured = rx.await.unwrap();
        assert_eq!(captured.method, "POST");
        assert_eq!(captured.target, "/v1/upload");
        assert_eq!(captured.body_text(), "hello world");
    }

    #[tokio::test]
    #[should_panic(expected = "before HTTP body completed")]
    async fn rejects_truncated_content_length_body_on_early_eof() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let client = tokio::spawn(async move {
            let mut stream = TcpStream::connect(addr).await.unwrap();
            stream
                .write_all(b"POST /v1/echo HTTP/1.1\r\nContent-Length: 10\r\n\r\nabc")
                .await
                .unwrap();
            let _ = stream.shutdown().await;
        });

        let (mut server, _) = listener.accept().await.unwrap();
        let _ = read_http_request(&mut server).await;
        let _ = client.await;
    }
}
