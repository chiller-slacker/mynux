//! Mynux 0.5 爬虫**独立引擎**。
//!
//! 本 crate 是爬虫工作包的独立引擎层：HTTP/HTTPS 客户端、HTML 容错解析、
//! 选择器、链接提取、限速与有界并发抓取。语言侧命令/API 契约见
//! `docs/next/爬虫引擎契约与验证.md`。
//!
//! # 模块概览
//!
//! - [`http`]：HTTP 客户端、配置、传输抽象、Cookie 会话与重试退避。
//! - [`url`]：URL 解析与相对路径解析。
//! - [`html`]：节点树、容错解析、选择器、标题/链接/meta 提取。
//! - [`crawl`]：有界 worker 并发池、每主机限速、抓取编排。
//! - [`robots`]：robots.txt 解析与规则匹配。

pub mod crawl;
pub mod error;
pub mod html;
pub mod http;
pub mod lang;
pub mod robots;
pub mod url;

pub use crawl::{CrawlConfig, CrawlRecord, Crawler, RateLimiter};
pub use error::{CrawlError, ErrorKind};
pub use html::{
    canonical, decode_entities, description, links, meta, parse, title, Document, ExtractedLink,
    LinkKind, MetaInfo, Node, NodeId, NodeKind, Selector,
};
pub use http::{
    parse_set_cookie, Client, ClientConfig, CookieEntry, CookieJar, HeaderMap, Method, Request,
    Response, RetryPolicy, SetCookie, Transport,
};
pub use robots::{is_allowed, Robots};
pub use url::Url;
