//! 本地 HTTP 服务器上的客户端行为测试：状态、头、body、UA、自定义头、重定向、body 上限、超时。

mod common;

use common::TestServer;
use mynux_crawl::{Client, ClientConfig, HeaderMap, Method};
use std::sync::Arc;
use std::time::Duration;

fn config_no_retry() -> ClientConfig {
    let mut cfg = ClientConfig::default();
    cfg.retry.max_attempts = 1;
    cfg
}

#[test]
fn fetch_status_headers_and_body() {
    let server = TestServer::start(Arc::new(|path: &str, _headers: &[(&str, &str)]| {
        let body = format!("path={}", path);
        (200, Vec::new(), body.into_bytes())
    }));

    let client = Client::new(config_no_retry());
    let resp = client.get(&format!("{}/hello", server.base_url)).unwrap();
    assert_eq!(resp.status, 200);
    assert_eq!(resp.text(), "path=/hello");
}

#[test]
fn sends_user_agent_and_custom_headers() {
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen_clone = seen.clone();
    let server = TestServer::start(Arc::new(move |_path, headers: &[(&str, &str)]| {
        let mut guard = seen_clone.lock().unwrap();
        for (k, v) in headers {
            guard.push((k.to_string(), v.to_string()));
        }
        (200, Vec::new(), b"ok".to_vec())
    }));

    let mut headers = HeaderMap::new();
    headers.insert("X-Test", "hello-world");
    let client = Client::new(config_no_retry());
    let resp = client
        .request(Method::Get, &server.base_url, headers, Vec::new())
        .unwrap();
    assert_eq!(resp.status, 200);

    let guard = seen.lock().unwrap();
    let ua = guard
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("User-Agent"))
        .map(|(_, v)| v.as_str());
    assert!(ua.unwrap_or("").contains("mynux-crawl"), "UA: {:?}", ua);
    let custom = guard
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("X-Test"))
        .map(|(_, v)| v.as_str());
    assert_eq!(custom, Some("hello-world"));
}

#[test]
fn follows_redirect_chain() {
    let server = TestServer::start(Arc::new(|path: &str, _h: &[(&str, &str)]| match path {
        "/" => (
            302,
            vec![("Location".to_string(), "/final".to_string())],
            Vec::new(),
        ),
        "/final" => (200, Vec::new(), b"final-body".to_vec()),
        _ => (404, Vec::new(), Vec::new()),
    }));

    let client = Client::new(config_no_retry());
    let resp = client.get(&server.base_url).unwrap();
    assert_eq!(resp.status, 200);
    assert_eq!(resp.text(), "final-body");
    assert!(resp.url.path().ends_with("/final"));
}

#[test]
fn relative_location_resolves_against_current_path() {
    let server = TestServer::start(Arc::new(|path: &str, _h: &[(&str, &str)]| match path {
        "/docs/old" => (
            302,
            vec![("Location".to_string(), "./new".to_string())],
            Vec::new(),
        ),
        "/docs/new" => (200, Vec::new(), b"rel-body".to_vec()),
        _ => (404, Vec::new(), Vec::new()),
    }));

    let client = Client::new(config_no_retry());
    let resp = client
        .get(&format!("{}/docs/old", server.base_url))
        .unwrap();
    assert_eq!(resp.status, 200);
    assert_eq!(resp.text(), "rel-body");
    assert_eq!(resp.url.path(), "/docs/new");
}

#[test]
fn redirect_limit_exceeded() {
    let server = TestServer::start(Arc::new(|path: &str, _h: &[(&str, &str)]| {
        let next = match path {
            "/a" => "/b",
            "/b" => "/c",
            _ => "/a",
        };
        (
            302,
            vec![("Location".to_string(), next.to_string())],
            Vec::new(),
        )
    }));

    let mut cfg = config_no_retry();
    cfg.max_redirects = 1;
    let client = Client::new(cfg);
    let err = client.get(&format!("{}/a", server.base_url)).unwrap_err();
    assert_eq!(mynux_crawl::ErrorKind::RedirectLimit, err.kind);
}

#[test]
fn body_limit_enforced() {
    let server = TestServer::start(Arc::new(|_p, _h| (200, Vec::new(), vec![b'x'; 1024])));

    let mut cfg = config_no_retry();
    cfg.max_body = 100;
    let client = Client::new(cfg);
    let err = client.get(&server.base_url).unwrap_err();
    assert_eq!(mynux_crawl::ErrorKind::PayloadTooLarge, err.kind);
}

#[test]
fn client_error_status_is_response_not_error() {
    let server = TestServer::start(Arc::new(|_p, _h| (404, Vec::new(), b"nope".to_vec())));
    let client = Client::new(config_no_retry());
    let resp = client.get(&server.base_url).unwrap();
    assert_eq!(resp.status, 404);
    assert!(resp.is_client_error());
}

#[test]
fn timeout_is_reported_as_error() {
    let server = TestServer::start(Arc::new(|_p, _h| {
        std::thread::sleep(Duration::from_millis(600));
        (200, Vec::new(), b"late".to_vec())
    }));

    let mut cfg = config_no_retry();
    cfg.timeout = Duration::from_millis(120);
    cfg.connect_timeout = Duration::from_millis(120);
    let client = Client::new(cfg);
    let err = client.get(&server.base_url).unwrap_err();
    assert!(
        matches!(
            err.kind,
            mynux_crawl::ErrorKind::Timeout | mynux_crawl::ErrorKind::Network
        ),
        "unexpected error: {err:?}"
    );
}
