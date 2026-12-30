//! 最小可用 URL 解析与相对路径解析（RFC 3986 合并规则子集）。
//!
//! 覆盖爬虫场景所需：scheme/host/port/path/query/fragment、host 归一化、
//! 绝对 URL、`//host`、`/path`、`./`、`../`、相对路径合并与查询串继承。

use crate::error::CrawlError;

/// 解析后的 URL。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Url {
    scheme: String,
    host: String,
    port: Option<u16>,
    path: String,
    query: String,
    fragment: String,
}

impl Url {
    /// 解析绝对 URL（必须含 scheme）。
    pub fn parse(input: &str) -> Result<Url, CrawlError> {
        let input = input.trim();
        if input.is_empty() {
            return Err(CrawlError::invalid_url("empty url"));
        }

        let (rest, fragment) = split_once(input, '#');
        let colon = match rest.find(':') {
            Some(i) => i,
            None => return Err(CrawlError::invalid_url("missing scheme")),
        };
        let scheme = rest[..colon].to_ascii_lowercase();
        if scheme.is_empty()
            || !scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        {
            return Err(CrawlError::invalid_url("invalid scheme"));
        }

        let after = &rest[colon + 1..];
        let (authority, path_query) = if let Some(rest) = after.strip_prefix("//") {
            let end = rest.find('/').unwrap_or(rest.len());
            (&rest[..end], &rest[end..])
        } else {
            ("", after)
        };

        let (path, query) = split_once(path_query, '?');
        let (host, port) = Self::split_authority(authority)?;
        let path = if path.is_empty() { "/" } else { path }.to_string();

        Ok(Url {
            scheme,
            host: host.to_ascii_lowercase(),
            port,
            path,
            query: query.to_string(),
            fragment: fragment.to_string(),
        })
    }

    /// 以 `base` 为基准解析相对引用。
    pub fn resolve(base: &Url, relative: &str) -> Result<Url, CrawlError> {
        let rel = relative.trim();
        if rel.is_empty() {
            return Ok(base.clone());
        }

        let (rel_no_frag, fragment) = split_once(rel, '#');
        let (rel_path, query) = split_once(rel_no_frag, '?');

        // 含独立 scheme 的绝对引用（排除 `//host` 这种 scheme-relative）。
        if rel_path.contains(':') && !rel_path.starts_with("//") {
            return Url::parse(rel);
        }

        let (scheme, host, port, path) = if rel_path.starts_with("//") {
            let parsed = Url::parse(&format!("{}:{}", base.scheme, rel_path))?;
            (parsed.scheme, parsed.host, parsed.port, parsed.path)
        } else {
            let merged = if rel_path.starts_with('/') {
                rel_path.to_string()
            } else if rel_path.is_empty() {
                // 仅查询串/片段引用：保留原路径。
                base.path.clone()
            } else {
                let dir = match base.path.rfind('/') {
                    Some(i) => &base.path[..=i],
                    None => "/",
                };
                remove_dot_segments(&format!("{}{}", dir, rel_path))
            };
            (base.scheme.clone(), base.host.clone(), base.port, merged)
        };

        // RFC 3986 §5.2.2: inherit the base query only for an empty-path
        // reference. Absolute-path, relative-path and authority references get
        // an empty query when they do not provide one themselves.
        let query = if rel_path.is_empty() && !rel_no_frag.contains('?') {
            base.query.clone()
        } else {
            query.to_string()
        };

        Ok(Url {
            scheme,
            host,
            port,
            path,
            query,
            fragment: fragment.to_string(),
        })
    }

    fn split_authority(authority: &str) -> Result<(String, Option<u16>), CrawlError> {
        // 去掉 userinfo（`user@host`）。
        let host_port = match authority.rfind('@') {
            Some(i) => &authority[i + 1..],
            None => authority,
        };

        if host_port.is_empty() {
            return Err(CrawlError::invalid_url("missing host"));
        }

        // IPv6 字面量：`[::1]:8080`。
        if let Some(open) = host_port.find('[') {
            let close = host_port
                .find(']')
                .ok_or_else(|| CrawlError::invalid_url("unclosed ipv6 literal"))?;
            let host = host_port[open + 1..close].to_string();
            let port = host_port[close + 1..].strip_prefix(':').map(|p| {
                p.parse::<u16>()
                    .map_err(|_| CrawlError::invalid_url("invalid port"))
            });
            let port = match port {
                Some(Ok(p)) => Some(p),
                Some(Err(e)) => return Err(e),
                None => None,
            };
            return Ok((host, port));
        }

        match host_port.rfind(':') {
            Some(i) => {
                let host = host_port[..i].to_string();
                let port: u16 = host_port[i + 1..]
                    .parse()
                    .map_err(|_| CrawlError::invalid_url("invalid port"))?;
                Ok((host, Some(port)))
            }
            None => Ok((host_port.to_string(), None)),
        }
    }

    /// scheme（小写）。
    pub fn scheme(&self) -> &str {
        &self.scheme
    }

    /// host（小写）。
    pub fn host(&self) -> &str {
        &self.host
    }

    /// 限速/去重用的 host 键（小写 host，不含端口）。
    pub fn host_key(&self) -> &str {
        &self.host
    }

    pub fn port(&self) -> Option<u16> {
        self.port
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    /// 路径 + `?查询串`（robots 判定需带查询串，否则 `/*.pdf$` 之类规则失效）。
    pub fn path_with_query(&self) -> String {
        if self.query.is_empty() {
            self.path.clone()
        } else {
            format!("{}?{}", self.path, self.query)
        }
    }

    pub fn is_http(&self) -> bool {
        self.scheme == "http"
    }

    pub fn is_https(&self) -> bool {
        self.scheme == "https"
    }

    /// 归一化后的完整 URL（丢弃 fragment，避免片段造成重复抓取）。
    pub fn as_str(&self) -> String {
        let port = match self.port {
            Some(p) => format!(":{}", p),
            None => String::new(),
        };
        let mut out = format!("{}://{}{}{}", self.scheme, self.host, port, self.path);
        if !self.query.is_empty() {
            out.push('?');
            out.push_str(&self.query);
        }
        out
    }

    /// 默认端口（http 80 / https 443，其余为 None）。
    pub fn default_port(&self) -> Option<u16> {
        match self.scheme.as_str() {
            "http" => Some(80),
            "https" => Some(443),
            _ => None,
        }
    }
}

impl std::fmt::Display for Url {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.as_str())
    }
}

fn split_once(input: &str, delim: char) -> (&str, &str) {
    match input.find(delim) {
        Some(i) => (&input[..i], &input[i + 1..]),
        None => (input, ""),
    }
}

/// 移除路径中的 `.` / `..` 段（RFC 3986 §5.2.4 的简化实现）。
fn remove_dot_segments(path: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    let mut result = out.join("/");
    if path.starts_with('/') {
        result.insert(0, '/');
    }
    if result.is_empty() {
        result = "/".to_string();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_basic() {
        let u = Url::parse("https://Example.com:8080/a/b?x=1#frag").unwrap();
        assert_eq!(u.scheme(), "https");
        assert_eq!(u.host(), "example.com");
        assert_eq!(u.port(), Some(8080));
        assert_eq!(u.path(), "/a/b");
        assert_eq!(u.query(), "x=1");
    }

    #[test]
    fn resolve_cases() {
        let base = Url::parse("https://example.com/docs/a/index.html?old=1").unwrap();
        let cases = [
            ("../b.html", "https://example.com/docs/b.html"),
            ("./c.html", "https://example.com/docs/a/c.html"),
            ("/root.html", "https://example.com/root.html"),
            ("/root.html?new=2", "https://example.com/root.html?new=2"),
            ("https://other.com/x", "https://other.com/x"),
            ("//cdn.example.com/lib.js", "https://cdn.example.com/lib.js"),
            (
                "//cdn.example.com/lib.js?v=2",
                "https://cdn.example.com/lib.js?v=2",
            ),
            ("?y=2", "https://example.com/docs/a/index.html?y=2"),
            ("?", "https://example.com/docs/a/index.html"),
            ("#frag", "https://example.com/docs/a/index.html?old=1"),
            ("?#frag", "https://example.com/docs/a/index.html"),
            ("relative", "https://example.com/docs/a/relative"),
            (
                "relative?new=3",
                "https://example.com/docs/a/relative?new=3",
            ),
        ];
        for (rel, expected) in cases {
            let got = Url::resolve(&base, rel).unwrap().as_str();
            assert_eq!(got, expected, "rel={}", rel);
        }
    }
}
