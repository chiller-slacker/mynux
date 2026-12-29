//! 有界并发与每主机限速测试。

mod common;

use common::TestServer;
use mynux_crawl::{CrawlConfig, Crawler};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[test]
fn concurrency_bounded_and_per_host_spaced() {
    let in_flight = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let stamps = Arc::new(Mutex::new(Vec::new()));

    let server = {
        let in_flight = in_flight.clone();
        let peak = peak.clone();
        let stamps = stamps.clone();
        TestServer::start(Arc::new(move |_p, _h| {
            let cur = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            peak.fetch_max(cur, Ordering::SeqCst);
            stamps.lock().unwrap().push(Instant::now());
            std::thread::sleep(Duration::from_millis(20));
            in_flight.fetch_sub(1, Ordering::SeqCst);
            (200, Vec::new(), b"<html></html>".to_vec())
        }))
    };

    let seeds: Vec<String> = (0..16)
        .map(|i| format!("{}/page/{}", server.base_url, i))
        .collect();

    let mut cfg = CrawlConfig {
        max_concurrency: 6,
        per_host_min_interval: Duration::from_millis(80),
        max_depth: 0,
        max_pages: 100,
        ..Default::default()
    };
    cfg.client.retry.max_attempts = 1;

    let crawler = Crawler::new(cfg);
    let records = crawler.crawl(&seeds);

    assert_eq!(records.len(), 16, "all pages fetched");
    assert!(
        peak.load(Ordering::SeqCst) <= 6,
        "peak concurrency {} exceeds bound 6",
        peak.load(Ordering::SeqCst)
    );

    let mut stamps = stamps.lock().unwrap().clone();
    stamps.sort();
    for pair in stamps.windows(2) {
        let gap = pair[1].duration_since(pair[0]);
        assert!(
            gap >= Duration::from_millis(70),
            "per-host gap {:?} below interval",
            gap
        );
    }
}
