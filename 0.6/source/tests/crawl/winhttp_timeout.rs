//! WinHTTP 传输本地回环测试（仅 Windows）。
//!
//! 覆盖：WinHTTP 直连本地 mock 可正常往返；慢滴漏服务器（每隔一小段时间吐 1 字节）
//! 在请求级 deadline 总预算内受控失败，而不是无限挂起。
//!
//! 说明：会话级 `WinHttpSetTimeouts` 的接收超时是单次 recv 超时，慢滴漏可绕过；
//! 兜底由 `Deadline` 请求级总截止在读取循环内复核（见 `src/http/deadline.rs`）。

#![cfg(windows)]

mod common;

use common::TestServer;
use mynux_crawl::http::{Request, Transport, WinHttpTransport};
use mynux_crawl::{ClientConfig, ErrorKind, Url};
use std::io::Write;
use std::net::TcpListener;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[test]
fn winhttp_fast_local_loopback_ok() {
    let server = TestServer::start(Arc::new(|_p, _h| (200, Vec::new(), b"winhttp-ok".to_vec())));

    let cfg = ClientConfig::default();
    let transport = WinHttpTransport::new();
    let url = Url::parse(&server.base_url).expect("base url");
    let resp = transport
        .perform(&Request::get(url), &cfg)
        .expect("本地回环往返");
    assert_eq!(resp.status, 200);
    assert_eq!(resp.text(), "winhttp-ok");
}

/// 慢滴漏 mock：先回状态行/响应头，之后每 `drip_every` 吐 1 字节，直到连接关闭。
fn start_drip_server(
    drip_every: Duration,
    body_len: usize,
) -> (String, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind test port");
    let port = listener.local_addr().expect("local addr").port();
    let handle = std::thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        let mut head = [0u8; 2048];
        let _ = std::io::Read::read(&mut stream, &mut head);
        let resp_head = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body_len
        );
        let _ = stream.write_all(resp_head.as_bytes());
        let _ = stream.flush();
        for _ in 0..body_len {
            let _ = stream.write_all(b"a");
            let _ = stream.flush();
            std::thread::sleep(drip_every);
        }
    });
    (format!("http://127.0.0.1:{}", port), handle)
}

#[test]
fn winhttp_slow_drip_times_out_within_budget() {
    let (url, _handle) = start_drip_server(Duration::from_millis(150), 10_000);

    let mut cfg = ClientConfig::default();
    cfg.timeout = Duration::from_millis(800);
    cfg.connect_timeout = Duration::from_millis(800);

    let transport = WinHttpTransport::new();
    let url = Url::parse(&url).expect("base url");

    let start = Instant::now();
    let err = transport
        .perform(&Request::get(url), &cfg)
        .expect_err("慢滴漏应触发请求超时");
    let elapsed = start.elapsed();

    assert!(
        matches!(err.kind, ErrorKind::Timeout),
        "unexpected error: {err:?}"
    );
    // 契约预算：800ms 超时，实测应在 5s 内受控返回，而不是挂到默认 60s。
    assert!(
        elapsed < Duration::from_secs(5),
        "慢滴漏未在预算内返回，耗时 {:?}",
        elapsed
    );
    assert!(
        elapsed >= Duration::from_millis(700),
        "返回过早，耗时 {:?}",
        elapsed
    );
}

/// 对照组：同样 800ms 预算，服务器立即响应必须成功——证明超时断言不是恒真。
#[test]
fn winhttp_fast_response_within_budget_succeeds() {
    let server = TestServer::start(Arc::new(|_p, _h| (200, Vec::new(), b"fast-ok".to_vec())));

    let mut cfg = ClientConfig::default();
    cfg.timeout = Duration::from_millis(800);
    cfg.connect_timeout = Duration::from_millis(800);

    let transport = WinHttpTransport::new();
    let url = Url::parse(&server.base_url).expect("base url");
    let resp = transport
        .perform(&Request::get(url), &cfg)
        .expect("快响应对照组应成功");
    assert_eq!(resp.status, 200);
    assert_eq!(resp.text(), "fast-ok");
}
