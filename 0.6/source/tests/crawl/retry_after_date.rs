//! `Retry-After` HTTP-date 解析测试：秒值、RFC 1123 / RFC 850 / asctime。

mod common;

use mynux_crawl::http::parse_retry_after;
use std::time::Duration;

#[test]
fn seconds_value() {
    assert_eq!(parse_retry_after(Some("30")), Some(Duration::from_secs(30)));
    assert_eq!(parse_retry_after(Some("0")), Some(Duration::from_secs(0)));
}

#[test]
fn rfc1123_http_date_future() {
    // 2099-10-21 07:28:00 GMT，远在未来；解析成功且等待时长为正。
    let d = parse_retry_after(Some("Wed, 21 Oct 2099 07:28:00 GMT")).expect("RFC 1123 日期可解析");
    assert!(d > Duration::from_secs(3600 * 24 * 365 * 30), "d={:?}", d);
}

#[test]
fn rfc850_http_date_future() {
    let d =
        parse_retry_after(Some("Wednesday, 21-Oct-99 07:28:00 GMT")).expect("RFC 850 日期可解析");
    assert!(d > Duration::from_secs(3600 * 24 * 365 * 30));
}

#[test]
fn asctime_date_future() {
    let d = parse_retry_after(Some("Wed Oct 21 07:28:00 2099")).expect("asctime 可解析");
    assert!(d > Duration::from_secs(3600 * 24 * 365 * 30));
}

#[test]
fn past_date_clamped_to_zero() {
    let d = parse_retry_after(Some("Wed, 21 Oct 2015 07:28:00 GMT")).expect("历史日期可解析");
    assert_eq!(d, Duration::from_secs(0));
}

#[test]
fn invalid_and_empty() {
    assert_eq!(parse_retry_after(Some("not-a-date")), None);
    assert_eq!(parse_retry_after(Some("")), None);
    assert_eq!(parse_retry_after(None), None);
}

#[test]
fn engine_respects_http_date_retry_after() {
    // 集成：429 带 HTTP-date Retry-After，策略解析不报错且能进入等待。
    use common::TestServer;
    use mynux_crawl::{Client, ClientConfig, RetryPolicy};
    use std::sync::{Arc, Mutex};

    let hits = Arc::new(Mutex::new(0u32));
    let h = hits.clone();
    let server = TestServer::start(Arc::new(move |_p, _hd| {
        let mut n = h.lock().unwrap();
        *n += 1;
        if *n == 1 {
            (
                429,
                vec![(
                    "Retry-After".to_string(),
                    "Wed, 21 Oct 2099 07:28:00 GMT".to_string(),
                )],
                b"slow".to_vec(),
            )
        } else {
            (200, Vec::new(), b"ok".to_vec())
        }
    }));

    let mut cfg = ClientConfig::default();
    cfg.retry = RetryPolicy {
        max_attempts: 2,
        base_delay: Duration::from_millis(5),
        max_delay: Duration::from_millis(50),
        factor: 2.0,
    };
    // 未来日期会被封顶到 max_delay，不会真实睡几十年。
    let client = Client::new(cfg);
    let resp = client.get(&server.base_url).expect("重试后成功");
    assert_eq!(resp.status, 200);
    assert_eq!(*hits.lock().unwrap(), 2);
}
