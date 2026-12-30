//! 非 Windows（Linux/macOS）HTTPS 传输（`cfg(not(windows))`）。
//!
//! 经 `native-tls`（Linux 通常为 OpenSSL、macOS 为 Security-Framework）在
//! 普通 `std::net::TcpStream` 上完成 TLS 握手与加密读写；证书校验默认开启，
//! 仅当 `ClientConfig::danger_accept_invalid_certs` 显式置位时才关闭校验。
//!
//! **跨平台验证状态**：本模块在 Windows 本机被 `cfg(not(windows))` 整体排除，
//! 未在 Windows 编译运行；需在 Kali/Ubuntu/macOS 上按 `docs/next/handoffs`
//! 提供的脚本复验。Linux 构建依赖系统 TLS 库（`libssl-dev` / pkg-config）。

use std::io::{BufRead, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};

use crate::error::CrawlError;
use crate::http::config::ClientConfig;
use crate::http::headers::HeaderMap;
use crate::http::message::{Request, Response};
use crate::http::transport::Transport;
use crate::http::Deadline;

/// 非 Windows TLS 传输。
#[derive(Debug, Default)]
pub struct NixTlsTransport;

impl NixTlsTransport {
    pub fn new() -> Self {
        Self
    }
}

fn map_err(what: &str, e: &std::io::Error) -> CrawlError {
    match e.kind() {
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => {
            CrawlError::timeout(format!("{}: {}", what, e))
        }
        _ => CrawlError::network(format!("{}: {}", what, e)),
    }
}

impl Transport for NixTlsTransport {
    fn perform(&self, request: &Request, config: &ClientConfig) -> Result<Response, CrawlError> {
        if !request.url.is_https() {
            return Err(CrawlError::unsupported_scheme(format!(
                "scheme '{}' 仅支持 https（明文 http 走 std TCP 传输）",
                request.url.scheme()
            )));
        }

        let host = request.url.host().to_string();
        let port = request
            .url
            .port()
            .or_else(|| request.url.default_port())
            .unwrap_or(443);

        let addr = (host.as_str(), port)
            .to_socket_addrs()
            .map_err(|e| CrawlError::network(format!("resolve: {}", e)))?
            .next()
            .ok_or_else(|| CrawlError::network(format!("no address for {}:{}", host, port)))?;
        let stream = TcpStream::connect_timeout(&addr, config.connect_timeout)
            .map_err(|e| map_err("connect", &e))?;
        stream
            .set_read_timeout(Some(config.timeout))
            .map_err(|e| CrawlError::timeout(format!("set read timeout: {}", e)))?;
        stream
            .set_write_timeout(Some(config.timeout))
            .map_err(|e| CrawlError::timeout(format!("set write timeout: {}", e)))?;

        let mut builder = native_tls::TlsConnector::builder();
        if config.danger_accept_invalid_certs {
            builder.danger_accept_invalid_certs(true);
        }
        let connector = builder
            .build()
            .map_err(|e| CrawlError::tls(format!("TLS 连接器初始化失败: {}", e)))?;

        let mut tls = connector
            .connect(&host, stream)
            .map_err(|e| CrawlError::tls(format!("TLS 握手失败: {}", e)))?;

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
        head.push_str(&format!("Host: {}\r\n", host));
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

        tls.write_all(head.as_bytes())
            .map_err(|e| map_err("write request head", &e))?;
        if !request.body.is_empty() {
            tls.write_all(&request.body)
                .map_err(|e| map_err("write request body", &e))?;
        }
        tls.flush().map_err(|e| map_err("flush request", &e))?;

        // 读状态行 + 头（与 std 传输同构；TLS 流上按字节行解析）。
        let mut reader = std::io::BufReader::new(tls);
        let mut status_line = String::new();
        reader
            .read_line(&mut status_line)
            .map_err(|e| map_err("read status line", &e))?;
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

        let mut headers = HeaderMap::new();
        loop {
            let mut line = String::new();
            reader
                .read_line(&mut line)
                .map_err(|e| map_err("read header", &e))?;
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

        // 读 body 到 EOF（连接 close 语义）。
        // 增量限流：max_body 在读取过程中累计判定；请求级 deadline 防慢滴漏绕过单次读超时。
        let deadline = Deadline::new(config.timeout);
        let mut body = Vec::new();
        let mut chunk = [0u8; 64 * 1024];
        loop {
            if deadline.exceeded() {
                return Err(CrawlError::timeout(format!(
                    "request deadline exceeded after {:?}",
                    deadline.elapsed()
                )));
            }
            let n = reader
                .read(&mut chunk)
                .map_err(|e| map_err("read body to end", &e))?;
            if n == 0 {
                break;
            }
            if config.max_body > 0 && body.len() + n > config.max_body {
                return Err(CrawlError::payload_too_large(format!(
                    "body {} bytes exceeds max_body {}",
                    body.len() + n,
                    config.max_body
                )));
            }
            body.extend_from_slice(&chunk[..n]);
        }

        Ok(Response {
            url: request.url.clone(),
            status,
            reason,
            headers,
            body,
        })
    }
}
