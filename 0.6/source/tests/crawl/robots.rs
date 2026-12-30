//! robots.txt 规则匹配与客户端遵守（本地 mock，不触公网）。

mod common;

use std::sync::{Arc, Mutex};

use mynux_crawl::http::{Client, ClientConfig};
use mynux_crawl::lang::robots_allowed;
use mynux_crawl::{CrawlError, ErrorKind};

#[test]
fn pure_robots_allow_disallow() {
    let robots = "User-agent: *\nDisallow: /admin\nAllow: /admin/public\n";
    assert!(!robots_allowed(robots, "bot", "/admin"));
    assert!(robots_allowed(robots, "bot", "/admin/public"));
    assert!(robots_allowed(robots, "bot", "/about"));
}

#[test]
fn client_skips_blocked_path_without_requesting() {
    let seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_h = seen.clone();

    let handler: common::Handler = Arc::new(move |path: &str, _headers: &[(&str, &str)]| {
        seen_h.lock().unwrap().push(path.to_string());
        match path {
            "/robots.txt" => (
                200,
                vec![("Content-Type".to_string(), "text/plain".to_string())],
                b"User-agent: *\nDisallow: /admin\n".to_vec(),
            ),
            "/admin" => (
                200,
                vec![("Content-Type".to_string(), "text/html".to_string())],
                b"<p>secret</p>".to_vec(),
            ),
            _ => (
                200,
                vec![("Content-Type".to_string(), "text/html".to_string())],
                b"<p>ok</p>".to_vec(),
            ),
        }
    });
    let server = common::TestServer::start(handler);

    let mut cfg = ClientConfig::default();
    cfg.respect_robots = true;
    let client = Client::new(cfg);

    // 允许路径正常抓取。
    let ok = client.get(&format!("{}/public", server.base_url));
    assert!(ok.is_ok());

    // 被禁止路径返回明确的 robots 错误，且不真正请求该路径。
    let blocked = client.get(&format!("{}/admin", server.base_url));
    match blocked {
        Err(CrawlError {
            kind: ErrorKind::RobotsBlocked,
            ..
        }) => {}
        other => panic!("期望 RobotsBlocked，得到 {:?}", other),
    }

    let seen = seen.lock().unwrap();
    assert!(seen.contains(&"/robots.txt".to_string()));
    assert!(seen.contains(&"/public".to_string()));
    assert!(!seen.contains(&"/admin".to_string()));
}
