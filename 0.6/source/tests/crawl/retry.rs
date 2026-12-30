//! 重试与退避测试：仅重试网络/5xx/429，尊重 Retry-After，非重试状态不重试。

mod common;

use common::TestServer;
use mynux_crawl::{Client, ClientConfig, ErrorKind, RetryPolicy};
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn cfg_fast_retry() -> ClientConfig {
    let mut cfg = ClientConfig::default();
    cfg.retry.max_attempts = 3;
    cfg.retry.base_delay = Duration::from_millis(5);
    cfg.retry.max_delay = Duration::from_millis(50);
    cfg
}

#[test]
fn retries_5xx_until_success() {
    let hits = Arc::new(Mutex::new(0u32));
    let h = hits.clone();
    let server = TestServer::start(Arc::new(move |_p, _hd| {
        let mut n = h.lock().unwrap();
        *n += 1;
        if *n < 3 {
            (503, Vec::new(), b"busy".to_vec())
        } else {
            (200, Vec::new(), b"ok".to_vec())
        }
    }));

    let client = Client::new(cfg_fast_retry());
    let resp = client.get(&server.base_url).unwrap();
    assert_eq!(resp.status, 200);
    assert_eq!(*hits.lock().unwrap(), 3);
}

#[test]
fn retries_429_and_respects_retry_after() {
    let hits = Arc::new(Mutex::new(0u32));
    let h = hits.clone();
    let server = TestServer::start(Arc::new(move |_p, _hd| {
        let mut n = h.lock().unwrap();
        *n += 1;
        if *n == 1 {
            (
                429,
                vec![("Retry-After".to_string(), "0".to_string())],
                b"slow".to_vec(),
            )
        } else {
            (200, Vec::new(), b"ok".to_vec())
        }
    }));

    let client = Client::new(cfg_fast_retry());
    let resp = client.get(&server.base_url).unwrap();
    assert_eq!(resp.status, 200);
    assert_eq!(*hits.lock().unwrap(), 2);
}

#[test]
fn does_not_retry_4xx() {
    let hits = Arc::new(Mutex::new(0u32));
    let h = hits.clone();
    let server = TestServer::start(Arc::new(move |_p, _hd| {
        *h.lock().unwrap() += 1;
        (404, Vec::new(), b"nope".to_vec())
    }));

    let client = Client::new(cfg_fast_retry());
    let resp = client.get(&server.base_url).unwrap();
    assert_eq!(resp.status, 404);
    assert_eq!(*hits.lock().unwrap(), 1);
}

#[test]
fn network_error_is_retryable_then_exhausts() {
    let mut cfg = cfg_fast_retry();
    cfg.retry.max_attempts = 2;
    let client = Client::new(cfg);
    // 连接到一个几乎必然拒绝的本地端口。
    let err = client.get("http://127.0.0.1:1/").unwrap_err();
    assert!(err.retryable);
    assert!(matches!(
        err.kind,
        ErrorKind::Network | ErrorKind::Timeout | ErrorKind::Tls
    ));
}

#[test]
fn backoff_schedule_and_cap() {
    let policy = RetryPolicy {
        max_attempts: 3,
        base_delay: Duration::from_millis(200),
        max_delay: Duration::from_secs(10),
        factor: 2.0,
    };
    assert_eq!(policy.delay(0, None), Duration::from_millis(200));
    assert_eq!(policy.delay(1, None), Duration::from_millis(400));
    assert_eq!(policy.delay(2, None), Duration::from_millis(800));
    // Retry-After 优先。
    assert_eq!(
        policy.delay(0, Some(Duration::from_secs(5))),
        Duration::from_secs(5)
    );
    // 退避不超过上限。
    assert_eq!(policy.delay(10, None), Duration::from_secs(10));
}
