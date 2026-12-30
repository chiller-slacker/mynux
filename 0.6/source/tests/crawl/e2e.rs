//! 端到端本地站点抓取：种子页面 → 解析标题与链接 → 同站入队。

mod common;

use common::TestServer;
use mynux_crawl::{CrawlConfig, Crawler};
use std::sync::Arc;

const INDEX: &str = r#"<!doctype html>
<html><head><title>首页</title></head><body>
<h1>欢迎</h1>
<a href="/about">关于页</a>
<a href="https://other.example.com/outside">站外链接</a>
<img src="/logo.png">
</body></html>"#;

const ABOUT: &str =
    r#"<html><head><title>关于</title></head><body><p>内容</p><a href="/">首页</a></body></html>"#;

#[test]
fn crawl_local_site_extracts_title_and_links() {
    let server = TestServer::start(Arc::new(
        move |path: &str, _h: &[(&str, &str)]| match path {
            "/" => (200, Vec::new(), INDEX.as_bytes().to_vec()),
            "/about" => (200, Vec::new(), ABOUT.as_bytes().to_vec()),
            "/logo.png" => (200, Vec::new(), Vec::new()),
            _ => (404, Vec::new(), Vec::new()),
        },
    ));

    let mut cfg = CrawlConfig {
        max_concurrency: 2,
        max_depth: 1,
        same_host_only: true,
        max_pages: 20,
        ..Default::default()
    };
    cfg.client.retry.max_attempts = 1;

    let crawler = Crawler::new(cfg);
    let records = crawler.crawl(std::slice::from_ref(&server.base_url));

    assert!(!records.is_empty());

    let index = records
        .iter()
        .find(|r| r.url.ends_with('/'))
        .expect("index record");
    assert_eq!(index.title.as_deref(), Some("首页"));
    assert!(
        index.links.iter().any(|l| l.ends_with("/about")),
        "about link resolved: {:?}",
        index.links
    );
    assert!(
        index.links.iter().any(|l| l.ends_with("/logo.png")),
        "resource link resolved: {:?}",
        index.links
    );
    // 外链仍会被解析为绝对 URL（提取层不过滤），同站策略只在入队时剔除。
    assert!(
        index.links.iter().any(|l| l.contains("other.example.com")),
        "external link resolved: {:?}",
        index.links
    );

    let about = records
        .iter()
        .find(|r| r.url.ends_with("/about"))
        .expect("about record");
    assert_eq!(about.title.as_deref(), Some("关于"));

    // 同站策略：不应出现站外记录。
    assert!(records.iter().all(|r| !r.url.contains("other.example.com")));
}
