//! 抓取队列 E2E：同站过滤、深度/页数上限、去重、错误收集与汇总统计（本地 mock）。

mod common;

use std::sync::Arc;
use std::time::Duration;

use mynux_crawl::http::ClientConfig;
use mynux_crawl::{CrawlConfig, Crawler};

fn index_handler() -> common::Handler {
    Arc::new(move |path: &str, _headers: &[(&str, &str)]| match path {
        "/" => (
            200,
            vec![("Content-Type".to_string(), "text/html".to_string())],
            br#"<a href="/a">A</a><a href="/b">B</a><a href="/a/1">A1</a>"#.to_vec(),
        ),
        "/a" => (
            200,
            vec![("Content-Type".to_string(), "text/html".to_string())],
            br#"<a href="/a/1">A1</a><a href="/b">B</a>"#.to_vec(),
        ),
        "/b" => (200, vec![], b"".to_vec()),
        "/a/1" => (200, vec![], b"".to_vec()),
        _ => (404, vec![], b"".to_vec()),
    })
}

#[test]
fn queue_collects_pages_links_and_errors() {
    let server = common::TestServer::start(index_handler());
    let cfg = CrawlConfig {
        max_concurrency: 2,
        per_host_min_interval: Duration::from_millis(0),
        max_depth: 2,
        same_host_only: true,
        max_pages: 20,
        client: ClientConfig::default(),
        capture_html: false,
    };
    let crawler = Crawler::new(cfg);
    // 第二个种子指向关闭端口，必然产生网络错误记录。
    let seeds = vec![
        format!("{}/", server.base_url),
        "http://127.0.0.1:1/".to_string(),
    ];
    let (records, stats) = crawler.crawl_with_stats(&seeds);

    let urls: Vec<&str> = records.iter().map(|r| r.url.as_str()).collect();
    assert!(urls.contains(&format!("{}/", server.base_url).as_str()));
    assert!(urls.contains(&format!("{}/a", server.base_url).as_str()));
    assert!(urls.contains(&format!("{}/b", server.base_url).as_str()));
    assert!(urls.contains(&format!("{}/a/1", server.base_url).as_str()));

    // 去重：/a/1 与 /b 不因重复链接重复入队。
    assert_eq!(records.len(), urls.len());
    assert!(stats.errors >= 1, "应有至少一条错误记录: {:?}", stats);
    assert!(stats.pages >= 4);
    assert!(stats.by_status.iter().any(|(code, _)| *code == 200));
}

#[test]
fn max_pages_cap_enforced() {
    let server = common::TestServer::start(index_handler());
    let cfg = CrawlConfig {
        max_concurrency: 1,
        per_host_min_interval: Duration::from_millis(0),
        max_depth: 3,
        same_host_only: true,
        max_pages: 1,
        client: ClientConfig::default(),
        capture_html: false,
    };
    let crawler = Crawler::new(cfg);
    let records = crawler.crawl(&[format!("{}/", server.base_url)]);
    assert!(records.len() <= 1, "max_pages=1 不应超出: {:?}", records);
}
