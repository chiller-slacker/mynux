//! TLS 握手/证书校验往返示例（供本地自签证书负测与正对照使用）。
//!
//! 环境变量：
//! - `TLS_URL`：必填，要访问的 `https://host:port/` 地址。
//! - `TLS_DANGER=1`：关闭证书校验（对照实验组）；默认关闭校验开关。
//! - `TLS_UA`：可选，覆盖 User-Agent。
//!
//! 退出码：0 = 请求成功；2 = TLS 握手/证书错误（默认校验拒绝）；1 = 其它错误。
//!
//! 运行：`cargo run -p mynux-crawl --example crawl_tls_roundtrip --offline`

use mynux_crawl::{Client, ClientConfig, ErrorKind};
use std::env;
use std::time::Duration;

fn main() {
    let Ok(url) = env::var("TLS_URL") else {
        eprintln!("TLS_URL 未设置");
        std::process::exit(1);
    };

    let mut cfg = ClientConfig::default();
    cfg.retry.max_attempts = 1;
    cfg.timeout = Duration::from_secs(10);
    cfg.connect_timeout = Duration::from_secs(10);
    if env::var("TLS_DANGER").ok().as_deref() == Some("1") {
        cfg.danger_accept_invalid_certs = true;
    }
    if let Ok(ua) = env::var("TLS_UA") {
        cfg.user_agent = ua;
    }

    let client = Client::new(cfg);
    match client.get(&url) {
        Ok(resp) => {
            println!("OK {} -> {}", url, resp.status);
            std::process::exit(0);
        }
        Err(e) => {
            eprintln!("ERR {} -> {:?}: {}", url, e.kind, e);
            match e.kind {
                ErrorKind::Tls => std::process::exit(2),
                _ => std::process::exit(1),
            }
        }
    }
}
