//! 语言/运行时桥接层：把引擎类型收敛为可被 stdmod 映射的纯 Rust 数据结构。
//!
//! 这里只做“纯逻辑 + 引擎调用”，不依赖 Mynux `Value`；VM/native 后端后续接线时
//! 直接消费本模块的公开函数与结构体即可（共享 API 清单见 wave3 交接）。

use std::time::Duration;

use crate::crawl::{classify_error, CrawlConfig, Crawler};
use crate::error::CrawlError;
use crate::html::{decode_entities, links, meta, parse, title, Selector};
use crate::http::{Client, ClientConfig, HeaderMap, Method, Response};
use crate::robots::is_allowed;
use crate::url::Url;

/// 单页抓取选项（对应 `ClientConfig` 的语言可见子集）。
#[derive(Clone, Debug)]
pub struct FetchOptions {
    /// HTTP 方法：`GET` / `HEAD`（大小写不敏感）。
    pub method: String,
    /// 整体超时毫秒；`<=0` 用引擎默认 15000。
    pub timeout_ms: i64,
    /// 连接超时毫秒；`<=0` 用引擎默认 10000。
    pub connect_timeout_ms: i64,
    /// 响应体字节上限；`0` 不限，`<0` 用引擎默认 10 MiB。
    pub max_body: i64,
    /// 覆盖默认 User-Agent。
    pub user_agent: Option<String>,
    /// 是否跟随重定向。
    pub follow_redirects: bool,
    /// 最大重定向次数。
    pub max_redirects: i64,
    /// 【危险】是否接受无效服务器证书。默认 false，证书校验开启。
    pub danger_accept_invalid_certs: bool,
    /// 是否遵守 `/robots.txt` 规则（默认关闭）。
    pub respect_robots: bool,
    /// 是否维护并自动回写 Cookie 会话（默认开启）。
    pub accept_cookies: bool,
    /// 每请求显式覆盖 `Cookie` 头（不写入会话）。
    pub cookie: Option<String>,
    /// 附加请求头。
    pub headers: Vec<(String, String)>,
    /// 最大尝试次数（含首次）；`<1` 用引擎默认 3。
    pub max_attempts: i64,
}

impl Default for FetchOptions {
    fn default() -> Self {
        Self {
            method: "GET".to_string(),
            timeout_ms: 0,
            connect_timeout_ms: 0,
            max_body: -1,
            user_agent: None,
            follow_redirects: true,
            max_redirects: 5,
            danger_accept_invalid_certs: false,
            respect_robots: false,
            accept_cookies: true,
            cookie: None,
            headers: Vec::new(),
            max_attempts: 3,
        }
    }
}

/// 页面 meta 摘要。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LangMeta {
    pub title: Option<String>,
    pub description: Option<String>,
    pub canonical: Option<String>,
}

/// 单页抓取结果（对应 `CrawlRecord` + 响应元信息）。
#[derive(Clone, Debug)]
pub struct FetchResult {
    pub url: String,
    /// 传输失败时为 `None`。
    pub status: Option<u16>,
    pub ok: bool,
    pub title: Option<String>,
    pub description: Option<String>,
    pub text: String,
    pub links: Vec<String>,
    pub headers: Vec<(String, String)>,
    /// 会话内回写到的 cookie（name, value）。
    pub cookies: Vec<(String, String)>,
    /// 检测到的字符集标签（小写）。
    pub charset: String,
    /// 检测到但本引擎未完整支持的字符集（如 gbk/utf-16）。
    pub unsupported_encoding: Option<String>,
    pub error: Option<String>,
    /// 引擎错误分类名（`classify_error` 输出），无错误时为 `None`。
    pub error_kind: Option<String>,
}

/// 端到端抓取编排选项。
#[derive(Clone, Debug)]
pub struct CrawlOptions {
    pub max_concurrency: i64,
    /// 同一 host 两次请求最小间隔毫秒。
    pub interval_ms: i64,
    pub max_depth: i64,
    pub same_host_only: bool,
    pub max_pages: i64,
    pub client: FetchOptions,
}

impl Default for CrawlOptions {
    fn default() -> Self {
        Self {
            max_concurrency: 4,
            interval_ms: 100,
            max_depth: 2,
            same_host_only: true,
            max_pages: 100,
            client: FetchOptions::default(),
        }
    }
}

/// 端到端抓取的单页记录。
#[derive(Clone, Debug)]
pub struct LangRecord {
    pub url: String,
    pub status: Option<u16>,
    pub title: Option<String>,
    pub links: Vec<String>,
    pub error: Option<String>,
    pub error_kind: Option<String>,
}

/// 端到端抓取汇总。
#[derive(Clone, Debug, Default)]
pub struct LangStats {
    pub pages: usize,
    pub errors: usize,
    pub blocked: usize,
    pub by_status: Vec<(u16, usize)>,
}

fn method_from(method: &str) -> Method {
    match method.trim().to_ascii_uppercase().as_str() {
        "HEAD" => Method::Head,
        "POST" => Method::Post,
        "PUT" => Method::Put,
        "DELETE" => Method::Delete,
        other => Method::Other(other.to_string()),
    }
}

fn build_config(opts: &FetchOptions) -> ClientConfig {
    let mut cfg = ClientConfig::default();
    if opts.timeout_ms > 0 {
        cfg.timeout = Duration::from_millis(opts.timeout_ms as u64);
    }
    if opts.connect_timeout_ms > 0 {
        cfg.connect_timeout = Duration::from_millis(opts.connect_timeout_ms as u64);
    }
    if opts.max_body >= 0 {
        cfg.max_body = opts.max_body as usize;
    }
    if let Some(ua) = &opts.user_agent {
        cfg.user_agent = ua.clone();
    }
    cfg.follow_redirects = opts.follow_redirects;
    if opts.max_redirects >= 0 {
        cfg.max_redirects = opts.max_redirects.min(255) as u8;
    }
    cfg.danger_accept_invalid_certs = opts.danger_accept_invalid_certs;
    cfg.respect_robots = opts.respect_robots;
    cfg.accept_cookies = opts.accept_cookies;
    if opts.max_attempts >= 1 {
        cfg.retry.max_attempts = opts.max_attempts.min(16) as u32;
    }
    cfg
}

/// 发起一次 GET/HEAD 抓取。传输/网络/TLS/超时错误收敛到结果的 `error` 字段，
/// 不向上抛；本地配置问题（如非法方法已兜底为 Other）由调用方判定。
pub fn fetch(url: &str, opts: &FetchOptions) -> FetchResult {
    let cfg = build_config(opts);
    let mut headers = HeaderMap::new();
    for (k, v) in &opts.headers {
        headers.append(k.clone(), v.clone());
    }
    if let Some(cookie) = &opts.cookie {
        headers.insert("Cookie", cookie.clone());
    }
    let client = Client::new(cfg);
    let method = method_from(&opts.method);

    match client.request(method, url, headers, Vec::new()) {
        Ok(resp) => map_ok(resp, &client),
        Err(e) => map_err(url, e),
    }
}

fn map_ok(resp: Response, client: &Client) -> FetchResult {
    let head = String::from_utf8_lossy(&resp.body);
    let ct = resp.headers.get("Content-Type");
    let decoded = crate::http::decode_charset(&resp.body, ct, &head);
    let doc = parse(&decoded.text);
    let meta = meta(&doc);
    let links = links(&doc, &resp.url).into_iter().map(|l| l.resolved).collect();
    let headers = resp
        .headers
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    FetchResult {
        url: resp.url.as_str(),
        status: Some(resp.status),
        ok: resp.is_success(),
        title: meta.title.clone().or_else(|| title(&doc)),
        description: meta.description,
        text: decoded.text,
        links,
        headers,
        cookies: client.current_cookies(),
        charset: decoded.charset,
        unsupported_encoding: decoded.unsupported,
        error: None,
        error_kind: None,
    }
}

fn map_err(url: &str, e: CrawlError) -> FetchResult {
    let kind = classify_error(&e).to_string();
    FetchResult {
        url: url.to_string(),
        status: None,
        ok: false,
        title: None,
        description: None,
        text: String::new(),
        links: Vec::new(),
        headers: Vec::new(),
        cookies: Vec::new(),
        charset: "utf-8".to_string(),
        unsupported_encoding: None,
        error: Some(e.to_string()),
        error_kind: Some(kind),
    }
}

/// 解析 HTML 文档标题；无 `<title>` 或为空返回 `None`。
pub fn extract_title(html: &str) -> Option<String> {
    let doc = parse(html);
    title(&doc)
}

/// 提取标题、描述、canonical。
pub fn extract_meta(html: &str) -> LangMeta {
    let doc = parse(html);
    let m = meta(&doc);
    LangMeta {
        title: m.title,
        description: m.description,
        canonical: m.canonical,
    }
}

/// 提取全部链接并解析为绝对 URL；base 非法时返回空列表。
pub fn extract_links(html: &str, base_url: &str) -> Vec<String> {
    let Ok(base) = Url::parse(base_url) else {
        return Vec::new();
    };
    let doc = parse(html);
    links(&doc, &base).into_iter().map(|l| l.resolved).collect()
}

/// 选择器命中元素的拼接文本（文档顺序，实体解码 + 空白归一化）。选择器非法返回 `Parse` 错误。
pub fn select_text(html: &str, selector: &str) -> Result<Vec<String>, CrawlError> {
    let sel = Selector::parse(selector)?;
    let doc = parse(html);
    Ok(sel
        .select(&doc)
        .into_iter()
        .map(|id| doc.text_normalized(id))
        .filter(|t| !t.is_empty())
        .collect())
}

/// 选择器命中元素上指定属性的值列表（文档顺序，实体解码）。
pub fn select_attr(
    html: &str,
    selector: &str,
    attr: &str,
) -> Result<Vec<String>, CrawlError> {
    let sel = Selector::parse(selector)?;
    let doc = parse(html);
    Ok(sel
        .select(&doc)
        .into_iter()
        .filter_map(|id| {
            doc.node(id)
                .and_then(|n| n.attr(attr))
                .map(|v| decode_entities(v.trim()))
        })
        .collect())
}

/// 解码文本中的 HTML 实体（纯函数）。
pub fn decode_text(text: &str) -> String {
    decode_entities(text)
}

/// robots.txt 规则判定（纯函数）：`ua` 访问 `path` 是否被允许。
pub fn robots_allowed(robots_text: &str, ua: &str, path: &str) -> bool {
    is_allowed(robots_text, ua, path)
}

/// 端到端抓取：种子队列、有界并发、按 host 限速、同站过滤；返回记录列表。
pub fn crawl_seeds(seeds: &[String], opts: &CrawlOptions) -> Vec<LangRecord> {
    crawl_seeds_with_stats(seeds, opts).0
}

/// 端到端抓取：返回记录列表与汇总统计。
pub fn crawl_seeds_with_stats(seeds: &[String], opts: &CrawlOptions) -> (Vec<LangRecord>, LangStats) {
    let client = build_config(&opts.client);
    let cfg = CrawlConfig {
        max_concurrency: opts.max_concurrency.max(1) as usize,
        per_host_min_interval: Duration::from_millis(opts.interval_ms.max(0) as u64),
        max_depth: opts.max_depth.max(0) as usize,
        same_host_only: opts.same_host_only,
        max_pages: opts.max_pages.max(0) as usize,
        client,
    };
    let crawler = Crawler::new(cfg);
    let (records, summary) = crawler.crawl_with_stats(seeds);
    let records: Vec<LangRecord> = records
        .into_iter()
        .map(|r| LangRecord {
            url: r.url,
            status: r.status,
            title: r.title,
            links: r.links,
            error: r.error,
            error_kind: r.error_kind,
        })
        .collect();
    let stats = LangStats {
        pages: summary.pages,
        errors: summary.errors,
        blocked: summary.blocked,
        by_status: summary.by_status,
    };
    (records, stats)
}
