//! `mynux-crawl::lang` 桥接层测试：本地回环 mock 服务器，覆盖单页抓取、
//! 标题/链接/选择器提取、错误记录映射、请求选项（UA/超时/方法）。

mod common;

use common::TestServer;
use mynux_crawl::lang::{self, FetchOptions};
use std::sync::Arc;

const PAGE: &str = r#"<!doctype html>
<html><head><title>Bridge 测试页</title></head>
<body>
<h1 class="heading">你好</h1>
<a href="/inner">站内链接</a>
<a href="https://example.com/ext">外部链接</a>
<a href="/inner2">第二个站内</a>
<p id="note">正文段落</p>
</body></html>"#;

fn html_server() -> TestServer {
    TestServer::start(Arc::new(move |path: &str, _h: &[(&str, &str)]| {
        if path == "/favicon.ico" {
            return (404, Vec::new(), Vec::new());
        }
        (200, Vec::new(), PAGE.as_bytes().to_vec())
    }))
}

#[test]
fn fetch_maps_title_text_links() {
    let server = html_server();
    let opts = FetchOptions::default();
    let r = lang::fetch(&format!("{}/page", server.base_url), &opts);

    assert!(r.error.is_none(), "error={:?}", r.error);
    assert_eq!(r.status, Some(200));
    assert!(r.ok);
    assert_eq!(r.title.as_deref(), Some("Bridge 测试页"));
    assert!(r.text.contains("你好"));
    assert!(r.links.iter().any(|l| l.ends_with("/inner")));
    assert!(r.links.iter().any(|l| l == "https://example.com/ext"));
    assert!(r.links.iter().any(|l| l.ends_with("/inner2")));
}

#[test]
fn fetch_sends_custom_ua() {
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen_clone = seen.clone();
    let server = TestServer::start(Arc::new(move |_p, headers: &[(&str, &str)]| {
        let mut guard = seen_clone.lock().unwrap();
        guard.extend(headers.iter().map(|(k, v)| (k.to_string(), v.to_string())));
        (200, Vec::new(), b"ok".to_vec())
    }));

    let mut opts = FetchOptions::default();
    opts.user_agent = Some("mynux-lang-test/0.1".to_string());
    let _ = lang::fetch(&server.base_url, &opts);

    let guard = seen.lock().unwrap();
    let ua = guard
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("User-Agent"))
        .map(|(_, v)| v.as_str());
    assert_eq!(ua, Some("mynux-lang-test/0.1"));
}

#[test]
fn unreachable_maps_to_error_record() {
    let opts = FetchOptions::default();
    let r = lang::fetch("http://127.0.0.1:1/", &opts);
    assert!(r.status.is_none());
    assert!(!r.ok);
    assert!(r.error.is_some());
    assert!(r.error_kind.is_some());
}

#[test]
fn pure_title_and_links() {
    assert_eq!(
        lang::extract_title(PAGE),
        Some("Bridge 测试页".to_string())
    );
    let links = lang::extract_links(PAGE, "http://127.0.0.1:8080/root");
    assert!(links.iter().any(|l| l == "http://127.0.0.1:8080/inner"));
    assert!(links.iter().any(|l| l == "https://example.com/ext"));
}

#[test]
fn select_text_and_attr() {
    let h1 = lang::select_text(PAGE, "h1").unwrap();
    assert_eq!(h1, vec!["你好"]);

    let note = lang::select_text(PAGE, "#note").unwrap();
    assert_eq!(note, vec!["正文段落"]);

    let hrefs = lang::select_attr(PAGE, "a", "href").unwrap();
    assert_eq!(hrefs.len(), 3);
}

#[test]
fn invalid_selector_is_error() {
    assert!(lang::select_text(PAGE, "").is_err());
    assert!(lang::select_attr(PAGE, "h1", "class").is_ok());
}

#[test]
fn head_request_returns_no_body_text() {
    let server = html_server();
    let mut opts = FetchOptions::default();
    opts.method = "HEAD".to_string();
    let r = lang::fetch(&server.base_url, &opts);
    assert_eq!(r.status, Some(200));
    // HEAD 无响应体；标题/链接为空属于预期，不报错。
    assert!(r.error.is_none());
}
