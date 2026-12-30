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
    /// HTTP 方法：`GET` / `HEAD` / `POST` / `PUT` / `DELETE` / 其他（大小写不敏感）。
    pub method: String,
    /// 请求体原始字节；`Some` 时即使为空也会发送 `Content-Length: 0` 以外的方法体语义。
    pub body: Option<Vec<u8>>,
    /// 便捷的 `application/x-www-form-urlencoded` 体（`data` 选项），优先级低于 `body`。
    pub data: Option<String>,
    /// 便捷的 `Content-Type` 覆盖（`content_type` 选项）。
    pub content_type: Option<String>,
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
            body: None,
            data: None,
            content_type: None,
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

/// `crawl.fetch` 结果 Map 的键清单（顺序即插入顺序）。
///
/// run / vm / native 三后端都必须按这份清单构造结果，测试侧也据此锁定：
/// 任何字段增删都会让 `fetch_result_key_list_is_locked` 失败，而不是等到
/// 用户在用 `vm` 时才发现某个字段取不到。
pub const FETCH_RESULT_KEYS: &[&str] = &[
    "url",
    "status",
    "ok",
    "title",
    "description",
    "text",
    "bytes",
    "links",
    "headers",
    "cookies",
    "charset",
    "unsupported_encoding",
    "error",
    "error_kind",
];

/// `std.crawl` 的公开成员清单，三后端共用同一份。
pub const CRAWL_EXPORTS: &[&str] = &[
    "fetch",
    "fetch_opts",
    "head",
    "title",
    "links",
    "select",
    "select_attr",
    "meta",
    "robots_allowed",
    "entities",
    "crawl",
    "crawl_stats",
];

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
    /// 解码后的正文文本；非文本字符集解码失败时为空串且 `ok=false`。
    pub text: String,
    /// 原始响应体字节（解压后、字符集解码前）；二进制下载用。
    pub bytes: Vec<u8>,
    pub links: Vec<String>,
    pub headers: Vec<(String, String)>,
    /// 会话内回写到的 cookie（name, value）。
    pub cookies: Vec<(String, String)>,
    /// 检测到的字符集标签（小写）。
    pub charset: String,
    /// 检测到但本引擎未完整支持的字符集（如 big5）。
    pub unsupported_encoding: Option<String>,
    pub error: Option<String>,
    /// 引擎错误分类名（`classify_error` 输出），无错误时为 `None`。
    pub error_kind: Option<String>,
}

impl FetchResult {
    /// 是否拿到 2xx/3xx 状态（CLI 退出码判定用）。
    pub fn status_is_ok(&self) -> bool {
        matches!(self.status, Some(s) if (200..400).contains(&s))
    }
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
        "GET" => Method::Get,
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

/// 组装出站请求头：自定义头优先，其次是便捷 `content_type`，最后是 `Cookie`。
fn build_headers(opts: &FetchOptions) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for (k, v) in &opts.headers {
        headers.append(k.clone(), v.clone());
    }
    if let Some(ct) = &opts.content_type {
        if headers.get("Content-Type").is_none() {
            headers.append("Content-Type", ct.clone());
        }
    }
    if let Some(cookie) = &opts.cookie {
        headers.insert("Cookie", cookie.clone());
    }
    headers
}

/// 请求体：`body`（字节）优先，其次 `data`（按 urlencoded 文本发送）。
fn resolve_body(opts: &FetchOptions) -> Vec<u8> {
    if let Some(body) = &opts.body {
        return body.clone();
    }
    if let Some(data) = &opts.data {
        return data.as_bytes().to_vec();
    }
    Vec::new()
}

/// 发起一次抓取。传输/网络/TLS/超时错误收敛到结果的 `error` 字段，
/// 不向上抛；本地配置问题（如非法方法已兜底为 Other）由调用方判定。
pub fn fetch(url: &str, opts: &FetchOptions) -> FetchResult {
    let cfg = build_config(opts);
    let client = Client::new(cfg);
    let method = method_from(&opts.method);
    let mut headers = build_headers(opts);
    let body = resolve_body(opts);
    // `data` 未显式指定 content_type 时按表单语义补默认值。
    if opts.content_type.is_none()
        && headers.get("Content-Type").is_none()
        && opts.data.is_some()
        && !body.is_empty()
    {
        headers.append("Content-Type", "application/x-www-form-urlencoded");
    }

    match client.request(method, url, headers, body) {
        Ok(resp) => map_ok(resp, &client),
        Err(e) => map_err(url, e),
    }
}

/// 把响应映射为 `FetchResult`（`crawl.head` 与 `fetch` 共用）。
fn map_ok(resp: Response, client: &Client) -> FetchResult {
    let ct = resp.headers.get("Content-Type").map(|s| s.to_string());
    let head = String::from_utf8_lossy(&resp.body);
    let decoded = crate::http::decode_charset(&resp.body, ct.as_deref(), &head);
    let is_textual = is_textual_content_type(ct.as_deref());
    let doc = parse(&decoded.text);
    let meta = meta(&doc);
    let links = links(&doc, &resp.url)
        .into_iter()
        .map(|l| l.resolved)
        .collect();
    let headers = resp
        .headers
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let charset_problem = decoded.unsupported.clone();
    // 文本响应遇到不支持的字符集时明确失败，避免调用方静默吞下乱码。
    let ok = resp.is_success() && (charset_problem.is_none() || !is_textual);
    let (error, error_kind) = match (&charset_problem, resp.is_success()) {
        (Some(label), true) if is_textual => (
            Some(format!("不支持的字符集 '{}'：正文无法可靠解码", label)),
            Some("unsupported_encoding".to_string()),
        ),
        _ => (None, None),
    };
    FetchResult {
        url: resp.url.as_str(),
        status: Some(resp.status),
        ok,
        title: meta.title.clone().or_else(|| title(&doc)),
        description: meta.description,
        text: decoded.text,
        bytes: resp.body.clone(),
        links,
        headers,
        cookies: client.current_cookies(),
        charset: decoded.charset,
        unsupported_encoding: charset_problem,
        error,
        error_kind,
    }
}

/// 粗略判定 Content-Type 是否文本类（仅用于决定字符集不匹配是否致命）。
fn is_textual_content_type(ct: Option<&str>) -> bool {
    let Some(ct) = ct else { return true };
    let mime = ct
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if mime.is_empty() {
        return true;
    }
    mime.starts_with("text/")
        || mime.contains("json")
        || mime.contains("xml")
        || mime.contains("javascript")
        || mime.contains("x-www-form-urlencoded")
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
        bytes: Vec::new(),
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
pub fn select_attr(html: &str, selector: &str, attr: &str) -> Result<Vec<String>, CrawlError> {
    if attr.trim().is_empty() {
        return Err(CrawlError::parse("empty attribute name"));
    }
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
pub fn crawl_seeds_with_stats(
    seeds: &[String],
    opts: &CrawlOptions,
) -> (Vec<LangRecord>, LangStats) {
    let client = build_config(&opts.client);
    let cfg = CrawlConfig {
        max_concurrency: opts.max_concurrency.max(1) as usize,
        per_host_min_interval: Duration::from_millis(opts.interval_ms.max(0) as u64),
        max_depth: opts.max_depth.max(0) as usize,
        same_host_only: opts.same_host_only,
        max_pages: opts.max_pages.max(0) as usize,
        client,
        // 语言层不需要回带 HTML；`--selector` 由 CLI 直接设置该开关。
        capture_html: false,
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

// ---------------------------------------------------------------------------
// 语言层选项解析（run / vm / native 共用同一套校验与默认值）
// ---------------------------------------------------------------------------

/// 与后端无关的选项值：各后端把 `Value` 折成本枚举后交给这里统一校验。
#[derive(Clone, Debug, PartialEq)]
pub enum OptValue {
    Text(String),
    Int(i64),
    Float(f64),
    Bool(bool),
    List(Vec<OptValue>),
    Map(Vec<(String, OptValue)>),
    Null,
    /// 其他类型，携带后端给出的类型名，用于错误文案。
    Other(String),
}

impl OptValue {
    fn type_name(&self) -> String {
        match self {
            OptValue::Text(_) => "Text".into(),
            OptValue::Int(_) => "Int".into(),
            OptValue::Float(_) => "Float".into(),
            OptValue::Bool(_) => "Bool".into(),
            OptValue::List(_) => "List".into(),
            OptValue::Map(_) => "Map".into(),
            OptValue::Null => "Null".into(),
            OptValue::Other(t) => t.clone(),
        }
    }
}

/// 选项校验失败（对应语言侧 TypeError）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OptionError(pub String);

impl std::fmt::Display for OptionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// 选项取值器：逐键读取并按类型/范围校验，未知名忽略（向前兼容）。
struct Options<'a> {
    entries: &'a [(String, OptValue)],
}

impl<'a> Options<'a> {
    fn new(entries: &'a [(String, OptValue)]) -> Self {
        Self { entries }
    }

    fn raw(&self, key: &str) -> Option<&OptValue> {
        self.entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    fn text(&self, key: &str) -> Result<Option<String>, OptionError> {
        match self.raw(key) {
            None => Ok(None),
            Some(OptValue::Text(t)) => Ok(Some(t.clone())),
            Some(other) => Err(self.type_err(key, "Text", other)),
        }
    }

    fn bool(&self, key: &str) -> Result<Option<bool>, OptionError> {
        match self.raw(key) {
            None => Ok(None),
            Some(OptValue::Bool(b)) => Ok(Some(*b)),
            Some(other) => Err(self.type_err(key, "Bool", other)),
        }
    }

    /// 整数项：接受 Int，或值为整数的 Float；拒绝负数或越界（`min..=max`）。
    fn int_in(&self, key: &str, min: i64, max: i64) -> Result<Option<i64>, OptionError> {
        match self.raw(key) {
            None => Ok(None),
            Some(OptValue::Int(i)) => {
                if *i < min || *i > max {
                    return Err(OptionError(format!(
                        "crawl 选项 '{}' 超出范围：需要 {}..={} 的整数，实际 {}",
                        key, min, max, i
                    )));
                }
                Ok(Some(*i))
            }
            Some(OptValue::Float(f)) => {
                if !f.is_finite() || f.fract() != 0.0 || *f < min as f64 || *f > max as f64 {
                    return Err(OptionError(format!(
                        "crawl 选项 '{}' 需要 {}..={} 的整数，实际 {}",
                        key, min, max, f
                    )));
                }
                Ok(Some(*f as i64))
            }
            Some(other) => Err(self.type_err(key, "Int", other)),
        }
    }

    fn type_err(&self, key: &str, want: &str, got: &OptValue) -> OptionError {
        OptionError(format!(
            "crawl 选项 '{}' 需要 {}，实际为 {}",
            key,
            want,
            got.type_name()
        ))
    }

    /// 请求头表：`{ "Name": "value" }`，值允许 Int/Float/Bool 并自动转文本。
    fn headers(&self, key: &str) -> Result<Option<Vec<(String, String)>>, OptionError> {
        match self.raw(key) {
            None => Ok(None),
            Some(OptValue::Map(m)) => {
                let mut out = Vec::with_capacity(m.len());
                for (name, value) in m {
                    let text = match value {
                        OptValue::Text(t) => t.clone(),
                        OptValue::Int(i) => i.to_string(),
                        OptValue::Float(f) => f.to_string(),
                        OptValue::Bool(b) => b.to_string(),
                        other => {
                            return Err(OptionError(format!(
                                "crawl 选项 '{}' 的表头 '{}' 需要 Text/Int/Float/Bool，实际为 {}",
                                key,
                                name,
                                other.type_name()
                            )))
                        }
                    };
                    if name.trim().is_empty() {
                        return Err(OptionError(format!("crawl 选项 '{}' 含空表头名", key)));
                    }
                    out.push((name.clone(), text));
                }
                Ok(Some(out))
            }
            Some(other) => Err(self.type_err(key, "Map", other)),
        }
    }
}

impl FetchOptions {
    /// 从语言层选项表构造并校验。任何已知键的类型/范围错误都返回 `OptionError`。
    pub fn from_opts(entries: &[(String, OptValue)]) -> Result<Self, OptionError> {
        let o = Options::new(entries);
        let mut opts = FetchOptions::default();

        if let Some(m) = o.text("method")? {
            let up = m.trim().to_ascii_uppercase();
            if up.is_empty() {
                return Err(OptionError("crawl 选项 'method' 不能为空".to_string()));
            }
            if !up
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b == b'-' || b == b'_')
            {
                return Err(OptionError(format!(
                    "crawl 选项 'method' 不是合法 HTTP 方法：'{}'",
                    m
                )));
            }
            opts.method = up;
        }
        if let Some(n) = o.int_in("timeout_ms", 0, 24 * 60 * 60 * 1000)? {
            opts.timeout_ms = n;
        }
        if let Some(n) = o.int_in("connect_timeout_ms", 0, 24 * 60 * 60 * 1000)? {
            opts.connect_timeout_ms = n;
        }
        if let Some(n) = o.int_in("max_body", 0, i64::from(u32::MAX))? {
            opts.max_body = n;
        }
        if let Some(ua) = o.text("user_agent")? {
            opts.user_agent = Some(ua);
        }
        if let Some(b) = o.bool("follow_redirects")? {
            opts.follow_redirects = b;
        }
        if let Some(n) = o.int_in("max_redirects", 0, 255)? {
            opts.max_redirects = n;
        }
        if let Some(b) = o.bool("danger_accept_invalid_certs")? {
            opts.danger_accept_invalid_certs = b;
        }
        if let Some(b) = o.bool("respect_robots")? {
            opts.respect_robots = b;
        }
        if let Some(b) = o.bool("accept_cookies")? {
            opts.accept_cookies = b;
        }
        if let Some(c) = o.text("cookie")? {
            opts.cookie = Some(c);
        }
        if let Some(n) = o.int_in("max_attempts", 1, 16)? {
            opts.max_attempts = n;
        }
        if let Some(ct) = o.text("content_type")? {
            opts.content_type = Some(ct);
        }
        if let Some(data) = o.text("data")? {
            opts.data = Some(data);
        }
        match o.raw("body") {
            None | Some(OptValue::Null) => {}
            Some(OptValue::Text(t)) => opts.body = Some(t.as_bytes().to_vec()),
            Some(OptValue::List(items)) => {
                // 字节列表 [0..255] 也接受，便于构造二进制请求体。
                let mut bytes = Vec::with_capacity(items.len());
                for item in items {
                    match item {
                        OptValue::Int(i) if (0..=255).contains(i) => bytes.push(*i as u8),
                        other => {
                            return Err(OptionError(format!(
                                "crawl 选项 'body' 的字节列表元素需要 0..=255 的 Int，实际为 {}",
                                other.type_name()
                            )))
                        }
                    }
                }
                opts.body = Some(bytes);
            }
            Some(other) => {
                return Err(OptionError(format!(
                    "crawl 选项 'body' 需要 Text 或字节 List，实际为 {}",
                    other.type_name()
                )))
            }
        }
        if let Some(h) = o.headers("headers")? {
            opts.headers = h;
        }
        Ok(opts)
    }
}

impl CrawlOptions {
    /// 从语言层选项表构造编排选项（同时解析其中的抓取选项）。
    pub fn from_opts(entries: &[(String, OptValue)]) -> Result<Self, OptionError> {
        let client = FetchOptions::from_opts(entries)?;
        let o = Options::new(entries);
        let mut opts = CrawlOptions {
            client,
            ..Default::default()
        };
        if let Some(n) = o.int_in("max_concurrency", 1, 64)? {
            opts.max_concurrency = n;
        }
        if let Some(n) = o.int_in("interval_ms", 0, 60 * 60 * 1000)? {
            opts.interval_ms = n;
        }
        if let Some(n) = o.int_in("max_depth", 0, 64)? {
            opts.max_depth = n;
        }
        if let Some(b) = o.bool("same_host_only")? {
            opts.same_host_only = b;
        }
        if let Some(n) = o.int_in("max_pages", 1, 100_000)? {
            opts.max_pages = n;
        }
        Ok(opts)
    }
}

#[cfg(test)]
mod option_tests {
    use super::*;

    fn text(k: &str, v: &str) -> (String, OptValue) {
        (k.to_string(), OptValue::Text(v.to_string()))
    }
    fn int(k: &str, v: i64) -> (String, OptValue) {
        (k.to_string(), OptValue::Int(v))
    }

    #[test]
    fn defaults_when_empty() {
        let o = FetchOptions::from_opts(&[]).unwrap();
        assert_eq!(o.method, "GET");
        assert_eq!(o.max_attempts, 3);
        assert!(o.body.is_none());
    }

    #[test]
    fn method_is_upper_and_validated() {
        let o = FetchOptions::from_opts(&[text("method", "post")]).unwrap();
        assert_eq!(o.method, "POST");
        assert!(FetchOptions::from_opts(&[text("method", "GE T")]).is_err());
        assert!(FetchOptions::from_opts(&[text("method", "")]).is_err());
    }

    #[test]
    fn negative_and_wrong_types_are_errors() {
        assert!(FetchOptions::from_opts(&[int("timeout_ms", -1)]).is_err());
        assert!(FetchOptions::from_opts(&[int("max_body", -5)]).is_err());
        assert!(FetchOptions::from_opts(&[int("max_redirects", 999)]).is_err());
        assert!(FetchOptions::from_opts(&[int("max_attempts", 0)]).is_err());
        assert!(FetchOptions::from_opts(&[text("follow_redirects", "yes")]).is_err());
        assert!(FetchOptions::from_opts(&[text("timeout_ms", "1000")]).is_err());
        assert!(FetchOptions::from_opts(&[int("respect_robots", 1)]).is_err());
    }

    #[test]
    fn error_names_the_offending_option() {
        let e = FetchOptions::from_opts(&[int("timeout_ms", -1)]).unwrap_err();
        assert!(e.0.contains("timeout_ms"), "{}", e.0);
        assert!(e.0.contains("范围"), "{}", e.0);
    }

    #[test]
    fn body_and_data_and_content_type() {
        let o = FetchOptions::from_opts(&[
            text("method", "POST"),
            text("body", "a=1"),
            text("content_type", "application/x-www-form-urlencoded"),
        ])
        .unwrap();
        assert_eq!(o.body.as_deref(), Some(b"a=1".as_slice()));
        assert_eq!(
            o.content_type.as_deref(),
            Some("application/x-www-form-urlencoded")
        );

        let o = FetchOptions::from_opts(&[text("data", "x=2")]).unwrap();
        assert_eq!(o.data.as_deref(), Some("x=2"));
    }

    #[test]
    fn headers_map_accepts_scalars() {
        let o = FetchOptions::from_opts(&[(
            "headers".to_string(),
            OptValue::Map(vec![
                ("X-A".into(), OptValue::Text("1".into())),
                ("X-B".into(), OptValue::Int(2)),
            ]),
        )])
        .unwrap();
        assert_eq!(o.headers.len(), 2);
        assert_eq!(o.headers[1], ("X-B".to_string(), "2".to_string()));

        let bad = FetchOptions::from_opts(&[(
            "headers".to_string(),
            OptValue::Map(vec![("X-C".into(), OptValue::List(vec![]))]),
        )]);
        assert!(bad.is_err());
    }

    #[test]
    fn crawl_options_validate_ranges() {
        assert!(CrawlOptions::from_opts(&[int("max_concurrency", 0)]).is_err());
        assert!(CrawlOptions::from_opts(&[int("max_pages", 0)]).is_err());
        assert!(CrawlOptions::from_opts(&[int("interval_ms", -1)]).is_err());
        let o = CrawlOptions::from_opts(&[int("max_pages", 1), int("max_depth", 3)]).unwrap();
        assert_eq!(o.max_pages, 1);
        assert_eq!(o.max_depth, 3);
    }
}

#[cfg(test)]
mod language_api_tests {
    use super::select_attr;

    #[test]
    fn select_attr_rejects_blank_attribute_names() {
        for attr in ["", " ", "\t"] {
            assert!(select_attr("<p>x</p>", "p", attr).is_err());
        }
        assert_eq!(select_attr("<p id='x'>x</p>", "p", "id").unwrap(), ["x"]);
    }
}
