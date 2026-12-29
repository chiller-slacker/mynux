//! 独立引擎示例：抓取单个 URL，打印状态、标题与链接。
//!
//! 目标 URL 由命令行参数或环境变量 `MYNUX_FETCH_URL` 提供；示例不内置任何公网域名。
//! 本地回环自测：`cargo run -p mynux-crawl --example crawl_basic_fetch -- http://127.0.0.1:PORT/`

use mynux_crawl::{links, parse, title, Client, ClientConfig, Url};
use std::env;

fn main() {
    let url = env::args()
        .nth(1)
        .or_else(|| env::var("MYNUX_FETCH_URL").ok())
        .unwrap_or_else(|| {
            eprintln!("usage: crawl_basic_fetch <url>（或设置 MYNUX_FETCH_URL）");
            std::process::exit(2);
        });

    let client = Client::new(ClientConfig::default());
    match client.get(&url) {
        Ok(resp) => {
            println!("GET {} -> {}", url, resp.status);
            let doc = parse(&resp.text());
            if let Some(t) = title(&doc) {
                println!("title: {}", t);
            }
            let base = match Url::parse(&url) {
                Ok(u) => u,
                Err(e) => {
                    eprintln!("invalid base url: {}", e);
                    return;
                }
            };
            let extracted = links(&doc, &base);
            if extracted.is_empty() {
                println!("links: (none)");
            } else {
                println!("links:");
                for l in extracted {
                    println!("  {} -> {}", l.raw, l.resolved);
                }
            }
        }
        Err(e) => {
            eprintln!("error: {}", e);
            std::process::exit(1);
        }
    }
}
