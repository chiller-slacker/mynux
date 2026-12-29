//! `std.net` — local TCP socket helpers.
//!
//! The actual sockets are owned by the Mynux `Runtime` (kept in its handle
//! registry); this module only provides the pure socket operations and the
//! handle type the registry stores.  A handle is dropped when the runtime
//! drops it (explicit `net.close` or runtime teardown), which closes the OS
//! socket via the standard `TcpListener` / `TcpStream` `Drop` impls; no
//! sockets are held in global state.
//!
//! E2E tests must use only `127.0.0.1` and ephemeral port `0`: bind on port
//! 0, read back the assigned port from `local_addr`, then connect and accept.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

/// Maximum single `recv` payload, guarding against an unbounded allocation.
pub const MAX_RECV_BYTES: i64 = 16 * 1024 * 1024;

/// A registered network handle owned by the runtime.
pub enum NetHandle {
    Listener(TcpListener),
    Stream(TcpStream),
}

impl NetHandle {
    pub fn is_listener(&self) -> bool {
        matches!(self, NetHandle::Listener(_))
    }

    pub fn is_stream(&self) -> bool {
        matches!(self, NetHandle::Stream(_))
    }
}

/// Validate a TCP port number: `0` means ephemeral and is allowed.
pub fn validate_port(port: i64) -> Result<u16, String> {
    if !(0..=65535).contains(&port) {
        return Err(format!("端口 {} 超出范围（0..=65535）", port));
    }
    Ok(port as u16)
}

/// Validate a connect timeout in milliseconds (non-negative).
pub fn validate_timeout_ms(ms: i64) -> Result<u64, String> {
    if ms < 0 {
        return Err(format!("超时时间不能为负数: {}", ms));
    }
    Ok(ms as u64)
}

/// Validate a `recv` byte cap: at least 1, at most [`MAX_RECV_BYTES`].
pub fn validate_max_bytes(n: i64) -> Result<usize, String> {
    if n < 1 {
        return Err(format!("max_bytes 至少为 1，实际 {}", n));
    }
    if n > MAX_RECV_BYTES {
        return Err(format!("max_bytes 超出上限 {}，实际 {}", MAX_RECV_BYTES, n));
    }
    Ok(n as usize)
}

/// Bind a listener to `host:port`.  `port == 0` lets the OS assign an
/// ephemeral port.
pub fn listen(host: &str, port: u16) -> Result<TcpListener, String> {
    TcpListener::bind((host, port)).map_err(|e| format!("net.listen 绑定失败: {}", e))
}

/// Return the bound `ip:port` of a listener.
pub fn local_addr(listener: &TcpListener) -> Result<String, String> {
    listener
        .local_addr()
        .map(|a| a.to_string())
        .map_err(|e| format!("net.local_addr 获取地址失败: {}", e))
}

/// Return the bound ephemeral/assigned port of a listener as a numeric `u16`.
pub fn local_port(listener: &TcpListener) -> Result<u16, String> {
    listener
        .local_addr()
        .map(|a| a.port())
        .map_err(|e| format!("net.local_port 获取端口失败: {}", e))
}

/// Apply defensive read/write timeouts so a deadlocked peer cannot hang the
/// interpreter forever.  The E2E contract (EOF -> empty text) still holds:
/// a peer that closes cleanly reads `Ok(0)` before any timeout fires.
fn set_defensive_timeouts(stream: &TcpStream) -> Result<(), String> {
    let timeout = Some(Duration::from_secs(5));
    stream
        .set_read_timeout(timeout)
        .map_err(|e| format!("net 套接字设置读超时失败: {}", e))?;
    stream
        .set_write_timeout(timeout)
        .map_err(|e| format!("net 套接字设置写超时失败: {}", e))?;
    Ok(())
}

/// Connect to `host:port`.  A `timeout_ms` of `0` uses an immediate connect;
/// otherwise the connect attempt is bounded by the given timeout.
pub fn connect(host: &str, port: u16, timeout_ms: u64) -> Result<TcpStream, String> {
    let addr = std::net::ToSocketAddrs::to_socket_addrs(&(host, port))
        .map_err(|e| format!("net.connect 地址解析失败: {}", e))?
        .next()
        .ok_or_else(|| format!("net.connect 无法解析地址 {}:{}", host, port))?;
    let stream = if timeout_ms == 0 {
        TcpStream::connect(addr).map_err(|e| format!("net.connect 连接失败: {}", e))?
    } else {
        TcpStream::connect_timeout(&addr, Duration::from_millis(timeout_ms))
            .map_err(|e| format!("net.connect 连接失败: {}", e))?
    };
    set_defensive_timeouts(&stream)?;
    Ok(stream)
}

/// Accept one inbound connection on a listener.
pub fn accept(listener: &TcpListener) -> Result<TcpStream, String> {
    let (stream, _addr) = listener
        .accept()
        .map_err(|e| format!("net.accept 接受连接失败: {}", e))?;
    set_defensive_timeouts(&stream)?;
    Ok(stream)
}

/// Write the whole text to the stream, returning the number of bytes sent.
pub fn send(stream: &mut TcpStream, text: &str) -> Result<usize, String> {
    let bytes = text.as_bytes();
    stream
        .write_all(bytes)
        .map_err(|e| format!("net.send 写入失败: {}", e))?;
    Ok(bytes.len())
}

/// Read up to `max_bytes` from the stream.  `Ok(None)` means EOF (peer
/// closed); the decoded payload must be valid UTF-8, otherwise an explicit
/// error is returned.
pub fn recv(stream: &mut TcpStream, max_bytes: usize) -> Result<Option<String>, String> {
    let mut buf = vec![0u8; max_bytes];
    let n = stream
        .read(&mut buf)
        .map_err(|e| format!("net.recv 读取失败: {}", e))?;
    if n == 0 {
        return Ok(None);
    }
    let bytes = &buf[..n];
    String::from_utf8(bytes.to_vec())
        .map(Some)
        .map_err(|_| "net.recv 收到非法 UTF-8 序列".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_validation() {
        assert_eq!(validate_port(0).unwrap(), 0);
        assert_eq!(validate_port(65535).unwrap(), 65535);
        assert!(validate_port(65536).is_err());
        assert!(validate_port(-1).is_err());
    }

    #[test]
    fn max_bytes_validation() {
        assert!(validate_max_bytes(1).is_ok());
        assert!(validate_max_bytes(0).is_err());
        assert!(validate_max_bytes(MAX_RECV_BYTES + 1).is_err());
    }

    #[test]
    fn loopback_listen_connect_send_recv_close() {
        let listener = listen("127.0.0.1", 0).unwrap();
        let addr = local_addr(&listener).unwrap();
        let (host, port) = addr.rsplit_once(':').unwrap();
        let port: u16 = port.parse().unwrap();
        // `local_port` reports the same assigned ephemeral port numerically.
        assert_eq!(local_port(&listener).unwrap(), port);
        assert!(port > 0);

        let mut client = connect(host, port, 2000).unwrap();
        let mut server = accept(&listener).unwrap();

        let sent = send(&mut client, "ping").unwrap();
        assert_eq!(sent, 4);
        let received = recv(&mut server, 1024).unwrap().unwrap();
        assert_eq!(received, "ping");

        let sent = send(&mut server, "pong").unwrap();
        assert_eq!(sent, 4);
        let received = recv(&mut client, 1024).unwrap().unwrap();
        assert_eq!(received, "pong");

        // Dropping the handles closes the sockets.
        drop(client);
        drop(server);
        drop(listener);
    }

    #[test]
    fn recv_eof_is_none() {
        let listener = listen("127.0.0.1", 0).unwrap();
        let addr = local_addr(&listener).unwrap();
        let (host, port) = addr.rsplit_once(':').unwrap();
        let port: u16 = port.parse().unwrap();
        let client = connect(host, port, 2000).unwrap();
        let mut server = accept(&listener).unwrap();
        drop(client);
        // Read on the server side after the peer closed => EOF.
        assert!(recv(&mut server, 16).unwrap().is_none());
        drop(server);
        drop(listener);
    }
}
