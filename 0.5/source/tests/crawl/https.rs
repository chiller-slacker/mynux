//! HTTPS / TLS 相关证据测试。
//!
//! 本机无本地 TLS 测试服务器构建条件（见报告未验证边界），这里覆盖：
//! - 证书校验危险开关默认关闭；
//! - Windows 上选择 WinHTTP（系统 SChannel）后端；
//! - 不支持的 scheme 返回明确错误；
//! - 不可达 HTTPS 端点干净报错（不 panic）。
//!
//! 真实公网 HTTPS 往返为可选冒烟测试，由环境变量门控，默认不运行。

use mynux_crawl::{Client, ClientConfig, ErrorKind};

#[test]
fn tls_verification_defaults_to_enabled() {
    let cfg = ClientConfig::default();
    assert!(!cfg.danger_accept_invalid_certs);
}

#[test]
fn backend_selected_by_platform() {
    let client = Client::new(ClientConfig::default());
    #[cfg(windows)]
    assert_eq!(client.backend_name(), "std-tcp+winhttp");
    #[cfg(not(windows))]
    assert_eq!(client.backend_name(), "std-tcp+native-tls");
}

#[test]
fn unsupported_scheme_rejected() {
    let client = Client::new(ClientConfig::default());
    let err = client.get("ftp://example.com/").unwrap_err();
    assert_eq!(err.kind, ErrorKind::UnsupportedScheme);
}

#[test]
fn https_unreachable_endpoint_errors_cleanly() {
    let mut cfg = ClientConfig::default();
    cfg.retry.max_attempts = 1;
    let client = Client::new(cfg);
    let err = client.get("https://127.0.0.1:1/").unwrap_err();
    assert!(
        matches!(
            err.kind,
            ErrorKind::Tls | ErrorKind::Network | ErrorKind::Timeout
        ),
        "unexpected error: {err:?}"
    );
}

/// 可选真实 HTTPS 冒烟：`MYNUX_CRAWL_HTTPS_URL=https://...` 后单独运行。
///
/// 遵守网络红线：0 重试、10s 超时、遵守 robots；UA 由 `MYNUX_CRAWL_HTTPS_UA`
/// 覆盖为校验用标识（默认配置 UA 不带校验标识）。
#[test]
#[ignore = "opt-in: set MYNUX_CRAWL_HTTPS_URL to a reachable https URL"]
fn real_https_smoke() {
    let Ok(url) = std::env::var("MYNUX_CRAWL_HTTPS_URL") else {
        return;
    };
    let mut cfg = ClientConfig::default();
    cfg.retry.max_attempts = 1;
    cfg.timeout = std::time::Duration::from_secs(10);
    cfg.connect_timeout = std::time::Duration::from_secs(10);
    cfg.respect_robots = true;
    if let Ok(ua) = std::env::var("MYNUX_CRAWL_HTTPS_UA") {
        cfg.user_agent = ua;
    }
    let client = Client::new(cfg);
    let resp = client.get(&url).expect("real https request");
    assert!(resp.status > 0);
    println!("{} -> {}", url, resp.status);
}
