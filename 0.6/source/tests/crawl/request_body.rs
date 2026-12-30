//! 请求体（POST/data/body）、HEAD 与 204 无响应体、自定义头与 content_type。

mod common;

use common::TestServer;
use mynux_crawl::lang::{self, FetchOptions};
use std::sync::Arc;

/// 回显「方法 + Content-Length + Content-Type + 请求体」的 mock 服务。
fn echo_server() -> TestServer {
    TestServer::start(Arc::new(|_path: &str, headers: &[(&str, &str)]| {
        let get = |name: &str| {
            headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.to_string())
                .unwrap_or_default()
        };
        let body = format!(
            "cl={} ct={} x={}",
            get("Content-Length"),
            get("Content-Type"),
            get("X-Test")
        );
        (200, Vec::new(), body.into_bytes())
    }))
}

#[test]
fn post_body_is_sent_with_content_length() {
    let server = echo_server();
    let mut opts = FetchOptions::default();
    opts.method = "POST".to_string();
    opts.body = Some(b"a=1&b=2".to_vec());
    opts.content_type = Some("application/x-www-form-urlencoded".to_string());
    let r = lang::fetch(&server.base_url, &opts);
    assert!(r.error.is_none(), "error={:?}", r.error);
    assert_eq!(r.status, Some(200));
    assert!(
        r.text.contains("cl=7"),
        "Content-Length 必须是 7，实际: {}",
        r.text
    );
    assert!(r.text.contains("ct=application/x-www-form-urlencoded"));
}

#[test]
fn data_option_sends_urlencoded_form() {
    let server = echo_server();
    let mut opts = FetchOptions::default();
    opts.method = "POST".to_string();
    opts.data = Some("x=2&y=3".to_string());
    let r = lang::fetch(&server.base_url, &opts);
    assert!(r.text.contains("cl=7"), "{}", r.text);
    assert!(
        r.text.contains("ct=application/x-www-form-urlencoded"),
        "data 未指定 content_type 时应补表单默认值: {}",
        r.text
    );
}

#[test]
fn custom_headers_reach_the_server() {
    let server = echo_server();
    let mut opts = FetchOptions::default();
    opts.headers = vec![("X-Test".to_string(), "hello".to_string())];
    let r = lang::fetch(&server.base_url, &opts);
    assert!(r.text.contains("x=hello"), "{}", r.text);
}

#[test]
fn put_and_delete_methods_carry_body() {
    let server = echo_server();
    for m in ["PUT", "DELETE"] {
        let mut opts = FetchOptions::default();
        opts.method = m.to_string();
        opts.body = Some(b"payload".to_vec());
        let r = lang::fetch(&server.base_url, &opts);
        assert!(r.text.contains("cl=7"), "{} 未发送请求体: {}", m, r.text);
    }
}

#[test]
fn head_does_not_read_body() {
    // mock 服务对 HEAD 也声明 Content-Length 但立即关闭；读取 body 会得到
    // `unexpected EOF while reading body`。
    let server = TestServer::start(Arc::new(|_p: &str, _h: &[(&str, &str)]| {
        (200, Vec::new(), b"<html><body>body</body></html>".to_vec())
    }));
    let mut opts = FetchOptions::default();
    opts.method = "HEAD".to_string();
    let r = lang::fetch(&server.base_url, &opts);
    assert!(r.error.is_none(), "HEAD 不应读 body: {:?}", r.error);
    assert_eq!(r.status, Some(200));
    assert!(r.bytes.is_empty());
}

#[test]
fn status_204_has_no_body() {
    let server = TestServer::start(Arc::new(|_p: &str, _h: &[(&str, &str)]| {
        (204, Vec::new(), Vec::new())
    }));
    let r = lang::fetch(&server.base_url, &FetchOptions::default());
    assert!(r.error.is_none(), "{:?}", r.error);
    assert_eq!(r.status, Some(204));
    assert!(r.bytes.is_empty());
}

#[test]
fn binary_body_bytes_are_preserved_exactly() {
    // 非 UTF-8 字节必须原样保留在 `bytes` 里，`text` 才允许出现替换符。
    let raw: Vec<u8> = (0u8..=255).collect();
    let raw_clone = raw.clone();
    let server = TestServer::start(Arc::new(move |_p: &str, _h: &[(&str, &str)]| {
        (
            200,
            vec![(
                "Content-Type".to_string(),
                "application/octet-stream".to_string(),
            )],
            raw_clone.clone(),
        )
    }));
    let r = lang::fetch(&server.base_url, &FetchOptions::default());
    assert_eq!(r.bytes, raw, "字节必须逐字节一致");
    assert!(r.text.contains('\u{FFFD}'), "text 为损失解码");
    assert!(r.ok);
}
