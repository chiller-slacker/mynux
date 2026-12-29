//! 简化 Cookie 会话存储：Set-Cookie 解析、按域/路径匹配、跨主机隔离。
//!
//! 实现范围（0.5 爬虫实用能力子集）：
//! - `Name=Value` 成对解析；`Path` / `Domain` 属性；`Max-Age` / `Expires` 解析但不做持久过期判断
//!   （进程内会话内一直保留）；`HttpOnly` 属性被忽略（本引擎不暴露脚本可读的 cookie API）。
//! - 同一 jar 内按 Domain + Path 匹配；**跨主机隔离**：与当前 URL 域不匹配的 cookie 不会被附加。
//! - 每请求可用 `Cookie` 头显式覆盖（不写入 jar）。
//!
//! 不支持：Cookie 分区（CHIPS）、`SameSite` 校验、Secure 标记强制、属性折叠多值 cookie。

use crate::url::Url;

/// 一条已存储的 cookie。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CookieEntry {
    pub name: String,
    pub value: String,
    /// 生效路径（默认 `/`）。
    pub path: String,
    /// 生效域（小写，不含前导点；空串表示 host-only）。
    pub domain: String,
    /// host-only（未显式给 Domain 属性）。
    pub host_only: bool,
}

/// 进程内 Cookie 会话。
#[derive(Clone, Debug, Default)]
pub struct CookieJar {
    entries: Vec<CookieEntry>,
}

/// 解析后的 Set-Cookie 响应头（拆出属性，便于测试与上层映射）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetCookie {
    pub name: String,
    pub value: String,
    pub path: Option<String>,
    pub domain: Option<String>,
    pub max_age: Option<u64>,
    pub expires: Option<String>,
    pub http_only: bool,
}

impl CookieJar {
    pub fn new() -> Self {
        Self::default()
    }

    /// 从一组 Set-Cookie 响应头写入 cookie（按 URL 补全默认域/路径）。
    pub fn add_response_cookies(&mut self, url: &Url, headers: &[&str]) {
        for raw in headers {
            let Some(parsed) = parse_set_cookie(raw) else {
                continue;
            };
            let domain = parsed
                .domain
                .as_deref()
                .map(|d| normalize_domain(d))
                .unwrap_or_else(|| url.host().to_string());
            let path = parsed
                .path
                .clone()
                .unwrap_or_else(|| default_path(url.path()).to_string());
            let host_only = parsed.domain.is_none();
            // 同名同域同路径覆盖旧值。
            self.entries.retain(|e| {
                !(e.name == parsed.name && e.domain == domain && e.path == path)
            });
            self.entries.push(CookieEntry {
                name: parsed.name,
                value: parsed.value,
                path,
                domain,
                host_only,
            });
        }
    }

    /// 收集应附加到 `url` 请求的 cookie，序列化为 `Cookie` 头值；无匹配返回 `None`。
    pub fn cookie_header(&self, url: &Url) -> Option<String> {
        let host = url.host();
        let mut out: Vec<String> = Vec::new();
        for e in &self.entries {
            if !domain_matches(host, &e.domain, e.host_only) {
                continue;
            }
            if !path_matches(url.path(), &e.path) {
                continue;
            }
            out.push(format!("{}={}", e.name, e.value));
        }
        if out.is_empty() {
            None
        } else {
            Some(out.join("; "))
        }
    }

    /// 当前 jar 内全部 cookie（诊断/上层映射用）。
    pub fn entries(&self) -> &[CookieEntry] {
        &self.entries
    }

    /// 清空会话。
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

/// 解析单个 `Set-Cookie` 头值；非法（无 `Name=Value`）返回 `None`。
pub fn parse_set_cookie(raw: &str) -> Option<SetCookie> {
    let mut parts = raw.split(';');
    let pair = parts.next()?.trim();
    let eq = pair.find('=')?;
    let name = pair[..eq].trim().to_string();
    let value = pair[eq + 1..].trim().to_string();
    if name.is_empty() {
        return None;
    }

    let mut path = None;
    let mut domain = None;
    let mut max_age = None;
    let mut expires = None;
    let mut http_only = false;

    for attr in parts {
        let attr = attr.trim();
        let (k, v) = match attr.find('=') {
            Some(i) => (attr[..i].trim(), Some(attr[i + 1..].trim())),
            None => (attr, None),
        };
        match k.to_ascii_lowercase().as_str() {
            "path" => path = v.map(str::to_string),
            "domain" => domain = v.map(str::to_string),
            "max-age" => {
                max_age = v.and_then(|s| s.parse::<u64>().ok());
            }
            "expires" => expires = v.map(str::to_string),
            "httponly" => http_only = true,
            _ => {}
        }
    }

    Some(SetCookie {
        name,
        value,
        path,
        domain,
        max_age,
        expires,
        http_only,
    })
}

fn normalize_domain(d: &str) -> String {
    let d = d.trim_matches('.').to_ascii_lowercase();
    d
}

fn default_path(url_path: &str) -> &str {
    // RFC 6265：默认路径为请求路径去掉最后一段。
    match url_path.rfind('/') {
        Some(i) if i > 0 => &url_path[..i],
        _ => "/",
    }
}

/// 域匹配：host-only 要求精确相等；域 cookie 允许子域后缀匹配。
fn domain_matches(host: &str, domain: &str, host_only: bool) -> bool {
    if host_only {
        return host == domain;
    }
    host == domain || host.ends_with(&format!(".{}", domain))
}

/// 路径匹配：cookie 路径等于请求路径，或为其目录前缀（下一段以 `/` 分隔）。
fn path_matches(request_path: &str, cookie_path: &str) -> bool {
    if cookie_path == "/" {
        return true;
    }
    if request_path == cookie_path {
        return true;
    }
    request_path.starts_with(cookie_path)
        && request_path[cookie_path.len()..].starts_with('/')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_basic_set_cookie() {
        let c = parse_set_cookie("sid=abc123; Path=/; HttpOnly; Max-Age=3600").unwrap();
        assert_eq!(c.name, "sid");
        assert_eq!(c.value, "abc123");
        assert_eq!(c.path.as_deref(), Some("/"));
        assert_eq!(c.max_age, Some(3600));
        assert!(c.http_only);
    }

    #[test]
    fn parse_rejects_empty_name() {
        assert!(parse_set_cookie("=v").is_none());
        assert!(parse_set_cookie("nokey").is_none());
    }

    #[test]
    fn jar_attaches_and_isolates_by_host() {
        let mut jar = CookieJar::new();
        let url = Url::parse("http://a.example.com/shop/item").unwrap();
        jar.add_response_cookies(
            &url,
            &["sid=abc; Path=/shop; Domain=example.com", "ui=dark; Path=/"],
        );
        let req = Url::parse("http://a.example.com/shop/checkout").unwrap();
        let h = jar.cookie_header(&req).unwrap();
        assert!(h.contains("sid=abc"));
        assert!(h.contains("ui=dark"));

        // 跨主机隔离：b.example.com 不带 a 的 host-only 风格 cookie；域 cookie 仍按域匹配。
        let other = Url::parse("http://other.org/shop/checkout").unwrap();
        assert!(jar.cookie_header(&other).is_none());
    }

    #[test]
    fn path_scope_filters_cookie() {
        let mut jar = CookieJar::new();
        let url = Url::parse("http://x.com/a/b").unwrap();
        jar.add_response_cookies(&url, &["n=1; Path=/a"]);
        let in_scope = Url::parse("http://x.com/a/c").unwrap();
        assert!(jar.cookie_header(&in_scope).is_some());
        let out_scope = Url::parse("http://x.com/b/c").unwrap();
        assert!(jar.cookie_header(&out_scope).is_none());
    }

    #[test]
    fn same_name_overwritten_on_domain_path() {
        let mut jar = CookieJar::new();
        let url = Url::parse("http://x.com/").unwrap();
        jar.add_response_cookies(&url, &["k=1; Path=/"]);
        jar.add_response_cookies(&url, &["k=2; Path=/"]);
        let h = jar.cookie_header(&url).unwrap();
        assert_eq!(h, "k=2");
    }
}
