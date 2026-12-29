//! 集成测试共用的本地 HTTP 测试服务器（不依赖公网）。

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::thread::JoinHandle;

/// 请求处理器：入参为路径与请求头，返回 (状态码, 响应头, 响应体)。
pub type Handler =
    Arc<dyn Fn(&str, &[(&str, &str)]) -> (u16, Vec<(String, String)>, Vec<u8>) + Send + Sync>;

/// 本地阻塞 HTTP 服务器。
pub struct TestServer {
    pub base_url: String,
    _handle: JoinHandle<()>,
}

impl TestServer {
    /// 绑定 127.0.0.1 随机端口并后台服务。
    pub fn start(handler: Handler) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test port");
        let port = listener.local_addr().expect("local addr").port();
        let handle = std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let handler = handler.clone();
                std::thread::spawn(move || {
                    let _ = serve(&mut stream, &handler);
                });
            }
        });
        Self {
            base_url: format!("http://127.0.0.1:{}", port),
            _handle: handle,
        }
    }
}

fn serve(
    stream: &mut std::net::TcpStream,
    handler: &Handler,
) -> std::io::Result<()> {
    let mut head = Vec::new();
    let mut buf = [0u8; 1024];
    while let Ok(n) = stream.read(&mut buf) {
        if n == 0 {
            break;
        }
        head.extend_from_slice(&buf[..n]);
        if let Some(pos) = find_subsequence(&head, b"\r\n\r\n") {
            head.truncate(pos + 4);
            break;
        }
    }

    let head_str = String::from_utf8_lossy(&head);
    let mut lines = head_str.split("\r\n");
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let _method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("/").to_string();

    let mut headers: Vec<(&str, &str)> = Vec::new();
    for line in lines.by_ref() {
        if line.is_empty() {
            break;
        }
        if let Some(colon) = line.find(':') {
            headers.push((line[..colon].trim(), line[colon + 1..].trim()));
        }
    }

    let (status, extra_headers, body) = handler(&path, &headers);
    let reason = reason_phrase(status);

    let mut resp = String::new();
    resp.push_str(&format!("HTTP/1.1 {} {}\r\n", status, reason));
    for (k, v) in &extra_headers {
        resp.push_str(&format!("{}: {}\r\n", k, v));
    }
    resp.push_str(&format!("Content-Length: {}\r\n", body.len()));
    resp.push_str("Connection: close\r\n\r\n");
    stream.write_all(resp.as_bytes())?;
    stream.write_all(&body)?;
    stream.flush()?;
    Ok(())
}

fn find_subsequence(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|w| w == needle)
}

fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        307 => "Temporary Redirect",
        404 => "Not Found",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Status",
    }
}
