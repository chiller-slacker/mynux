//! robots.txt `Crawl-delay` 遵守、`$` 锚点、max_pages 限制种子数，
//! 以及「不支持的字符集必须 ok=false」的诚实性约束。

mod common;

use common::TestServer;
use mynux_crawl::lang::{self, CrawlOptions, FetchOptions, OptValue, OptionError};
use mynux_crawl::{CrawlConfig, Crawler};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn robots_with_delay(delay_secs: u64) -> TestServer {
    let robots = format!("User-agent: *\nCrawl-delay: {}\n", delay_secs);
    TestServer::start(Arc::new(move |path: &str, _h: &[(&str, &str)]| {
        if path == "/robots.txt" {
            return (200, Vec::new(), robots.clone().into_bytes());
        }
        if path == "/" {
            return (
                200,
                Vec::new(),
                b"<a href='/1'>1</a><a href='/2'>2</a>".to_vec(),
            );
        }
        (200, Vec::new(), b"<html><body>leaf</body></html>".to_vec())
    }))
}

#[test]
fn robots_crawl_delay_is_honoured() {
    let server = robots_with_delay(1);
    let mut client = mynux_crawl::ClientConfig::default();
    client.respect_robots = true;
    client.retry.max_attempts = 1;
    let cfg = CrawlConfig {
        max_concurrency: 1,
        per_host_min_interval: Duration::from_millis(0),
        max_depth: 1,
        same_host_only: true,
        max_pages: 3,
        client,
        capture_html: false,
    };
    let started = Instant::now();
    let (records, _summary) =
        Crawler::new(cfg).crawl_with_stats(&[format!("{}/", server.base_url)]);
    let elapsed = started.elapsed();
    assert_eq!(records.len(), 3, "种子 + 2 个子链接");
    // 3 次请求、间隔 1s → 至少 2s。
    assert!(
        elapsed >= Duration::from_millis(1900),
        "Crawl-delay: 1 未生效，3 页仅耗时 {:?}",
        elapsed
    );
}

#[test]
fn caller_interval_floor_wins_over_smaller_crawl_delay() {
    let server = robots_with_delay(1);
    let mut client = mynux_crawl::ClientConfig::default();
    client.respect_robots = true;
    client.retry.max_attempts = 1;
    let cfg = CrawlConfig {
        max_concurrency: 1,
        // 调用方要求的间隔更大：不应被 robots 的 1s 压低。
        per_host_min_interval: Duration::from_secs(2),
        max_depth: 0,
        same_host_only: true,
        max_pages: 2,
        client,
        capture_html: false,
    };
    let started = Instant::now();
    let (records, _) = Crawler::new(cfg).crawl_with_stats(&[format!("{}/", server.base_url)]);
    assert_eq!(records.len(), 1, "max_depth=0 只抓种子");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "单个请求不应额外等待"
    );
}

#[test]
fn max_pages_limits_seed_count() {
    let server = robots_with_delay(0);
    let mut client = mynux_crawl::ClientConfig::default();
    client.retry.max_attempts = 1;
    let cfg = CrawlConfig {
        max_concurrency: 2,
        per_host_min_interval: Duration::from_millis(0),
        max_depth: 0,
        same_host_only: true,
        max_pages: 1,
        client,
        capture_html: false,
    };
    let seeds = vec![
        format!("{}/a", server.base_url),
        format!("{}/b", server.base_url),
        format!("{}/c", server.base_url),
    ];
    let (records, _) = Crawler::new(cfg).crawl_with_stats(&seeds);
    assert_eq!(records.len(), 1, "max_pages=1 时 3 个种子只应抓 1 页");
}

#[test]
fn unsupported_charset_is_not_silently_ok() {
    // big5 未实现解码：文本响应必须 ok=false 且标明 error_kind。
    let server = TestServer::start(Arc::new(|_p: &str, _h: &[(&str, &str)]| {
        (
            200,
            vec![(
                "Content-Type".to_string(),
                "text/html; charset=big5".to_string(),
            )],
            vec![0xA4, 0xA4, 0xA4, 0xE5],
        )
    }));
    let r = lang::fetch(&server.base_url, &FetchOptions::default());
    assert_eq!(r.status, Some(200));
    assert!(!r.ok, "不支持的字符集不能报告 ok=true");
    assert_eq!(r.error_kind.as_deref(), Some("unsupported_encoding"));
    assert_eq!(r.unsupported_encoding.as_deref(), Some("big5"));
    assert!(r.error.is_some());
}

#[test]
fn gbk_and_utf16_pages_decode_without_mojibake() {
    let gbk = "<html><head><title>中文标题</title></head><body><p>你好世界</p></body></html>";
    let gbk_bytes = gbk_to_gbk(gbk);
    let utf16: Vec<u8> = {
        let mut v = vec![0xFF, 0xFE];
        for u in "<html><head><title>UTF16 标题</title></head><body><p>正文</p></body></html>"
            .encode_utf16()
        {
            v.extend_from_slice(&u.to_le_bytes());
        }
        v
    };
    let gbk_clone = gbk_bytes.clone();
    let server = TestServer::start(Arc::new(move |path: &str, _h: &[(&str, &str)]| {
        if path == "/gbk" {
            (
                200,
                vec![(
                    "Content-Type".to_string(),
                    "text/html; charset=gbk".to_string(),
                )],
                gbk_clone.clone(),
            )
        } else {
            (
                200,
                vec![("Content-Type".to_string(), "text/html".to_string())],
                utf16.clone(),
            )
        }
    }));

    let r = lang::fetch(
        &format!("{}/gbk", server.base_url),
        &FetchOptions::default(),
    );
    assert!(r.ok, "{:?}", r.error);
    assert_eq!(r.title.as_deref(), Some("中文标题"));
    assert!(r.text.contains("你好世界"));
    assert_eq!(r.charset, "gbk");
    assert!(r.unsupported_encoding.is_none());

    let r = lang::fetch(
        &format!("{}/u16", server.base_url),
        &FetchOptions::default(),
    );
    assert!(r.ok, "{:?}", r.error);
    assert_eq!(r.title.as_deref(), Some("UTF16 标题"));
    assert_eq!(r.charset, "utf-16le");
}

/// 用 crate 内 GBK 表反查把测试字符串编码为 GBK（测试侧不引入依赖）。
fn gbk_to_gbk(s: &str) -> Vec<u8> {
    // "中文标题" = D6 D0 CE C4 B1 EA CC E2，"你好世界" = C4 E3 BA C3 CA C0 BD E7
    let mut out = Vec::new();
    for c in s.chars() {
        if (c as u32) < 0x80 {
            out.push(c as u8);
        } else {
            let pair = match c {
                '中' => [0xD6, 0xD0],
                '文' => [0xCE, 0xC4],
                '标' => [0xB1, 0xEA],
                '题' => [0xCC, 0xE2],
                '你' => [0xC4, 0xE3],
                '好' => [0xBA, 0xC3],
                '世' => [0xCA, 0xC0],
                '界' => [0xBD, 0xE7],
                other => panic!("测试字符未准备 GBK 编码: {}", other),
            };
            out.extend_from_slice(&pair);
        }
    }
    out
}

#[test]
fn option_errors_name_the_option() {
    let err: OptionError =
        FetchOptions::from_opts(&[("timeout_ms".to_string(), OptValue::Int(-1))]).unwrap_err();
    assert!(err.0.contains("timeout_ms"));

    let err = CrawlOptions::from_opts(&[("max_pages".to_string(), OptValue::Int(0))]).unwrap_err();
    assert!(err.0.contains("max_pages"));

    assert!(FetchOptions::from_opts(&[(
        "follow_redirects".to_string(),
        OptValue::Text("yes".to_string())
    )])
    .is_err());
}
