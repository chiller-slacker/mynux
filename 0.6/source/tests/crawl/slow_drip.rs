//! 跨平台慢滴漏超时测试（明文 std TCP 路径；WinHTTP 专用用例见 `winhttp_timeout.rs`）。
//!
//! 慢滴漏服务器每隔一小段时间吐 1 字节，单次 recv 超时会被绕过；请求级 deadline
//! 必须在总预算内受控返回 `Timeout`。对照组立即响应必须成功，证明断言不是恒真。

use mynux_crawl::{Client, ClientConfig, ErrorKind};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::{Duration, Instant};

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
        let _ = stream.read(&mut head);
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

fn config_no_retry() -> ClientConfig {
    let mut cfg = ClientConfig::default();
    cfg.retry.max_attempts = 1;
    cfg
}

#[test]
fn plain_slow_drip_times_out_within_budget() {
    let (url, _handle) = start_drip_server(Duration::from_millis(150), 10_000);

    let mut cfg = config_no_retry();
    cfg.timeout = Duration::from_millis(800);
    cfg.connect_timeout = Duration::from_millis(800);
    let client = Client::new(cfg);

    let start = Instant::now();
    let err = client.get(&url).expect_err("慢滴漏应触发请求超时");
    let elapsed = start.elapsed();

    assert!(
        matches!(err.kind, ErrorKind::Timeout | ErrorKind::Network),
        "unexpected error: {err:?}"
    );
    assert!(
        elapsed < Duration::from_secs(5),
        "慢滴漏未在预算内返回，耗时 {:?}",
        elapsed
    );
}

#[test]
fn plain_fast_response_within_budget_succeeds() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind test port");
    let port = listener.local_addr().expect("local addr").port();
    let handle = std::thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        let mut head = [0u8; 2048];
        let _ = stream.read(&mut head);
        let body = b"fast-ok";
        let resp_head = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(resp_head.as_bytes());
        let _ = stream.write_all(body);
        let _ = stream.flush();
    });

    let mut cfg = config_no_retry();
    cfg.timeout = Duration::from_millis(800);
    cfg.connect_timeout = Duration::from_millis(800);
    let client = Client::new(cfg);

    let resp = client
        .get(&format!("http://127.0.0.1:{}/", port))
        .expect("快响应对照组应成功");
    assert_eq!(resp.status, 200);
    assert_eq!(resp.text(), "fast-ok");
    let _ = handle.join();
}
