//! 基于 `std::net::TcpStream` 的 HTTP/1.1 明文传输。
//!
//! 仅支持 `http://`；`https://` 由 Windows WinHTTP 传输处理，非 Windows 平台返回
//! `UnsupportedScheme`。该传输覆盖：状态行、响应头、Content-Length/chunked 响应体、
//! 连接超时、读写超时、User-Agent 与自定义请求头。

use std::io::{BufRead, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};

use crate::error::CrawlError;
use crate::http::config::ClientConfig;
use crate::http::headers::HeaderMap;
use crate::http::message::{Request, Response};
use crate::http::transport::Transport;
use crate::http::Deadline;

fn check_deadline(deadline: &Deadline) -> Result<(), CrawlError> {
    if deadline.exceeded() {
        return Err(CrawlError::timeout(format!(
            "request deadline exceeded after {:?}",
            deadline.elapsed()
        )));
    }
    Ok(())
}

/// 读满 `buf`；每轮 `read` 前复核请求 deadline，避免慢滴漏下 `read_exact` 式
/// 整段阻塞把单次读超时绕过。
fn read_full(
    reader: &mut std::io::BufReader<TcpStream>,
    buf: &mut [u8],
    deadline: &Deadline,
) -> Result<(), CrawlError> {
    let mut got = 0;
    while got < buf.len() {
        check_deadline(deadline)?;
        let n = reader
            .read(&mut buf[got..])
            .map_err(|e| map_io(e, "read body"))?;
        if n == 0 {
            return Err(CrawlError::bad_response(
                "unexpected EOF while reading body",
            ));
        }
        got += n;
    }
    Ok(())
}

/// 单次读取缓冲大小：响应体按固定块增量读取，避免按声明长度一次性预分配。
const READ_CHUNK: usize = 64 * 1024;

/// 预分配容量安全上限：即使 `max_body=0`（不限制），也不为超大声明长度一次性预留
/// 超过该值的容量；超出部分按块增量增长。
const SAFE_PREALLOC_CAP: usize = 16 * 1024 * 1024;

/// 明文 TCP 传输。
#[derive(Debug, Default)]
pub struct StdTransport;

impl StdTransport {
    pub fn new() -> Self {
        Self
    }
}

impl Transport for StdTransport {
    fn perform(&self, request: &Request, config: &ClientConfig) -> Result<Response, CrawlError> {
        if !request.url.is_http() {
            return Err(CrawlError::unsupported_scheme(format!(
                "scheme '{}' is not supported by the std transport (http only; HTTPS requires the WinHTTP backend on Windows)",
                request.url.scheme()
            )));
        }

        let host = request.url.host().to_string();
        let port = request
            .url
            .port()
            .or_else(|| request.url.default_port())
            .unwrap_or(80);

        let addr = (host.as_str(), port)
            .to_socket_addrs()
            .map_err(|e| map_io(e, "resolve"))?
            .next()
            .ok_or_else(|| CrawlError::network(format!("no address for {}:{}", host, port)))?;
        let stream = TcpStream::connect_timeout(&addr, config.connect_timeout)
            .map_err(|e| map_io(e, "connect"))?;
        stream
            .set_read_timeout(Some(config.timeout))
            .map_err(|e| CrawlError::timeout(format!("set read timeout: {}", e)))?;
        stream
            .set_write_timeout(Some(config.timeout))
            .map_err(|e| CrawlError::timeout(format!("set write timeout: {}", e)))?;

        let target = {
            let mut p = request.url.path().to_string();
            if !request.url.query().is_empty() {
                p.push('?');
                p.push_str(request.url.query());
            }
            if p.is_empty() {
                "/".to_string()
            } else {
                p
            }
        };

        let mut head = String::new();
        head.push_str(&format!(
            "{} {} HTTP/1.1\r\n",
            request.method.as_str(),
            target
        ));
        let host_header = if let Some(p) = request.url.port() {
            format!("{}:{}", host, p)
        } else {
            host.clone()
        };
        head.push_str(&format!("Host: {}\r\n", host_header));
        head.push_str(&format!("User-Agent: {}\r\n", config.user_agent));

        for (k, v) in config.default_headers.iter() {
            head.push_str(&format!("{}: {}\r\n", k, v));
        }
        for (k, v) in request.headers.iter() {
            head.push_str(&format!("{}: {}\r\n", k, v));
        }
        if !request.body.is_empty() {
            head.push_str(&format!("Content-Length: {}\r\n", request.body.len()));
        }
        head.push_str("Connection: close\r\n\r\n");

        let mut stream = stream;
        stream
            .write_all(head.as_bytes())
            .map_err(|e| map_io(e, "write request head"))?;
        if !request.body.is_empty() {
            stream
                .write_all(&request.body)
                .map_err(|e| map_io(e, "write request body"))?;
        }

        let mut reader = std::io::BufReader::new(stream);

        // 状态行
        let mut status_line = String::new();
        reader
            .read_line(&mut status_line)
            .map_err(|e| map_io(e, "read status line"))?;
        let status_line = status_line.trim_end_matches("\r\n").to_string();
        let mut parts = status_line.splitn(3, ' ');
        let _version = parts.next();
        let status_raw = parts
            .next()
            .ok_or_else(|| CrawlError::bad_response("missing status code"))?;
        let reason = parts.next().unwrap_or("").to_string();
        let status: u16 = status_raw.parse().map_err(|_| {
            CrawlError::bad_response(format!("invalid status code: {}", status_raw))
        })?;

        // 响应头
        let mut headers = HeaderMap::new();
        loop {
            let mut line = String::new();
            reader
                .read_line(&mut line)
                .map_err(|e| map_io(e, "read header"))?;
            let line = line.trim_end_matches("\r\n").to_string();
            if line.is_empty() {
                break;
            }
            if let Some(colon) = line.find(':') {
                let name = line[..colon].trim().to_string();
                let value = line[colon + 1..].trim().to_string();
                headers.append(name, value);
            }
        }

        let deadline = Deadline::new(config.timeout);
        // HEAD 与 204/304 按 RFC 7230 不带响应体：即使服务端误发 Content-Length，
        // 也必须不去读，否则会一直等到 EOF 而报 `unexpected EOF while reading body`。
        let bodyless = matches!(request.method, crate::http::Method::Head)
            || status == 204
            || status == 304
            || (100..200).contains(&status);
        let body = if bodyless {
            Vec::new()
        } else {
            read_body(&mut reader, &headers, config.max_body, &deadline)?
        };

        Ok(Response {
            url: request.url.clone(),
            status,
            reason,
            headers,
            body,
        })
    }
}

/// 在已累积 `current` 字节后再读 `incoming` 字节，是否超出 `max_body`（0=不限）。
fn enforce_limit(current: &[u8], incoming: usize, max_body: usize) -> Result<(), CrawlError> {
    if max_body > 0 && current.len() + incoming > max_body {
        return Err(CrawlError::payload_too_large(format!(
            "body {} bytes exceeds max_body {}",
            current.len() + incoming,
            max_body
        )));
    }
    Ok(())
}

fn is_compressed_encoding(headers: &HeaderMap) -> bool {
    headers
        .get_all("Content-Encoding")
        .into_iter()
        .flat_map(|value| value.split(','))
        .map(|encoding| encoding.trim().to_ascii_lowercase())
        .any(|encoding| {
            matches!(
                encoding.as_str(),
                "gzip" | "x-gzip" | "deflate" | "x-deflate"
            )
        })
}

fn read_body(
    reader: &mut std::io::BufReader<TcpStream>,
    headers: &HeaderMap,
    max_body: usize,
    deadline: &Deadline,
) -> Result<Vec<u8>, CrawlError> {
    let te = headers.get("Transfer-Encoding").unwrap_or_default();
    // Content-Length describes compressed wire bytes when Content-Encoding is
    // present. Apply max_body to those bytes only for identity/unknown encodings;
    // decode_response enforces the same limit on expanded bytes for gzip/deflate.
    // Permit compressed payloads to exceed the decoded budget while keeping an
    // independent wire-size ceiling against unbounded compressed input.
    let wire_limit = if is_compressed_encoding(headers) && max_body > 0 {
        max_body.saturating_mul(2).saturating_add(1024 * 1024)
    } else {
        max_body
    };
    if te.eq_ignore_ascii_case("chunked") {
        return read_chunked(reader, wire_limit, deadline);
    }

    if let Some(cl) = headers.get("Content-Length") {
        let len: usize = cl
            .trim()
            .parse()
            .map_err(|_| CrawlError::bad_response(format!("invalid Content-Length: {}", cl)))?;
        // Identity 数据可在读取前按声明长度拦截；压缩体按传输大小受有界缓冲保护，
        // 其解压后字节上限由 decode_body 增量执行。
        if wire_limit > 0 && len > wire_limit {
            return Err(CrawlError::payload_too_large(format!(
                "declared body {} bytes exceeds max_body {}",
                len, wire_limit
            )));
        }
        let prealloc_cap = if is_compressed_encoding(headers) {
            READ_CHUNK
        } else {
            SAFE_PREALLOC_CAP
        };
        let mut buf = Vec::with_capacity(len.min(prealloc_cap));
        let mut remaining = len;
        while remaining > 0 {
            let take = READ_CHUNK.min(remaining);
            let mut chunk = vec![0u8; take];
            read_full(reader, &mut chunk, deadline)?;
            enforce_limit(&buf, take, wire_limit)?;
            buf.extend_from_slice(&chunk);
            remaining -= take;
        }
        return Ok(buf);
    }

    // 无长度信息：读到 EOF，按块增量检查。
    let mut buf = Vec::with_capacity(READ_CHUNK.min(SAFE_PREALLOC_CAP));
    let mut chunk = [0u8; READ_CHUNK];
    loop {
        check_deadline(deadline)?;
        let n = reader
            .read(&mut chunk)
            .map_err(|e| map_io(e, "read body to end"))?;
        if n == 0 {
            break;
        }
        enforce_limit(&buf, n, wire_limit)?;
        buf.extend_from_slice(&chunk[..n]);
    }
    Ok(buf)
}

fn read_chunked(
    reader: &mut std::io::BufReader<TcpStream>,
    max_body: usize,
    deadline: &Deadline,
) -> Result<Vec<u8>, CrawlError> {
    let mut out = Vec::with_capacity(READ_CHUNK.min(SAFE_PREALLOC_CAP));
    loop {
        check_deadline(deadline)?;
        let mut line = String::new();
        reader
            .read_line(&mut line)
            .map_err(|e| map_io(e, "read chunk size"))?;
        let size_hex = line.trim().split(';').next().unwrap_or_default();
        let size = usize::from_str_radix(size_hex, 16)
            .map_err(|_| CrawlError::bad_response(format!("invalid chunk size: {}", line)))?;
        if size == 0 {
            //  trailers 直到空行
            loop {
                let mut trailer = String::new();
                reader
                    .read_line(&mut trailer)
                    .map_err(|e| map_io(e, "read trailer"))?;
                if trailer.trim().is_empty() {
                    break;
                }
            }
            break;
        }
        // 整块进入前先判定上限；块内再按子块增量复核，避免按 size 一次性预分配。
        enforce_limit(&out, size, max_body)?;
        let mut remaining = size;
        while remaining > 0 {
            let take = READ_CHUNK.min(remaining);
            let mut chunk = vec![0u8; take];
            read_full(reader, &mut chunk, deadline)?;
            enforce_limit(&out, take, max_body)?;
            out.extend_from_slice(&chunk);
            remaining -= take;
        }
        let mut crlf = [0u8; 2];
        reader
            .read_exact(&mut crlf)
            .map_err(|e| map_io(e, "read chunk CRLF"))?;
    }
    Ok(out)
}

fn map_io(e: std::io::Error, what: &str) -> CrawlError {
    use std::io::ErrorKind::*;
    match e.kind() {
        TimedOut | WouldBlock => CrawlError::timeout(format!("{}: {}", what, e)),
        _ => CrawlError::network(format!("{}: {}", what, e)),
    }
}
