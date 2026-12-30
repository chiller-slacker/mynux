//! 远端注册表最小 HTTP/1.1 只读下载（std-only，无第三方传输依赖）。
//!
//! 支持：明文 `http://`（回环/本机注册表场景，可由配置显式允许）；`https://`
//! 在本 std 路径返回明确错误（需 TLS 传输，沿用既有边界）。
//!
//! 安全约束：
//! - Bearer 令牌只来自配置 / 环境变量，**绝不**写入锁文件、日志、错误消息或 provenance；
//! - 重定向最多 [`FetchConfig::max_redirects`] 次；拒绝 `file://` / 非 http(s) scheme；
//!   跨域重定向不转发 `Authorization` 头；
//! - 响应体有最大字节上限，超出即报错（防 OOM）；
//! - 连接 / 读写均带超时；默认不做重试，镜像按配置顺序在传输错误 / 5xx 时回退。

use crate::error::{PackageError, PackageResult};
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

/// 远端下载配置。
#[derive(Debug, Clone)]
pub struct FetchConfig {
    /// 镜像基础 URL（主注册表失败后按序尝试）。
    pub mirrors: Vec<String>,
    /// Bearer 令牌（`Authorization: Bearer <token>`）；默认从 env 读取，不落日志。
    pub auth_token: Option<String>,
    /// 连接超时。
    pub connect_timeout: Duration,
    /// 单次读 / 写超时。
    pub io_timeout: Duration,
    /// 响应体最大字节数上限。
    pub max_body_bytes: u64,
    /// 最大重定向跳数。
    pub max_redirects: u8,
    /// 单 URL 瞬时错误重试次数（默认 0，不放大请求）。
    pub max_retries: u8,
    /// `User-Agent` 头值。
    pub user_agent: String,
}

impl Default for FetchConfig {
    fn default() -> Self {
        FetchConfig {
            mirrors: Vec::new(),
            auth_token: None,
            connect_timeout: Duration::from_secs(15),
            io_timeout: Duration::from_secs(15),
            max_body_bytes: 64 * 1024 * 1024,
            max_redirects: 5,
            max_retries: 0,
            user_agent: "mynux-package/0.5".to_string(),
        }
    }
}

impl FetchConfig {
    /// 从环境变量读取配置：
    ///
    /// - `MYNUX_REGISTRY_TOKEN`：Bearer 令牌；
    /// - `MYNUX_REGISTRY_MIRRORS`：逗号分隔的镜像基础 URL 列表；
    /// - `MYNUX_REGISTRY_TIMEOUT_MS`：连接 / 读写超时毫秒数。
    ///
    /// 令牌只存入内存配置，不参与序列化、不写入任何诊断输出。
    pub fn from_env() -> Self {
        let mut cfg = FetchConfig::default();
        if let Some(token) = std::env::var("MYNUX_REGISTRY_TOKEN").ok() {
            let token = token.trim().to_string();
            if !token.is_empty() {
                cfg.auth_token = Some(token);
            }
        }
        if let Some(mirrors) = std::env::var("MYNUX_REGISTRY_MIRRORS").ok() {
            cfg.mirrors = mirrors
                .split(',')
                .map(|s| s.trim().trim_end_matches('/').to_string())
                .filter(|s| !s.is_empty())
                .collect();
        }
        if let Ok(ms) = std::env::var("MYNUX_REGISTRY_TIMEOUT_MS") {
            if let Ok(ms) = ms.trim().parse::<u64>() {
                if ms > 0 {
                    let d = Duration::from_millis(ms.min(60_000));
                    cfg.connect_timeout = d;
                    cfg.io_timeout = d;
                }
            }
        }
        cfg
    }
}

/// 解析后的 HTTP URL（仅 http/https）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct HttpUrl {
    host: String,
    port: u16,
    path: String,
    https: bool,
}

impl HttpUrl {
    fn origin(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }
}

fn parse_http_url(url: &str) -> PackageResult<HttpUrl> {
    let (scheme, rest) = if let Some(r) = url.strip_prefix("http://") {
        ("http", r)
    } else if let Some(r) = url.strip_prefix("https://") {
        ("https", r)
    } else {
        return Err(PackageError::Network {
            url: url.to_string(),
            message: format!("不支持的 scheme（仅 http://）: {}", url),
        });
    };
    let https = scheme == "https";
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (host, port) = match authority.split_once(':') {
        Some((h, p)) => {
            let port: u16 = p.parse().map_err(|_| PackageError::Network {
                url: url.to_string(),
                message: format!("非法端口: {}", p),
            })?;
            (h.to_string(), port)
        }
        None => (authority.to_string(), 80u16),
    };
    if host.is_empty() {
        return Err(PackageError::Network {
            url: url.to_string(),
            message: "缺少主机名".to_string(),
        });
    }
    Ok(HttpUrl {
        host,
        port,
        path: if path.is_empty() {
            "/".to_string()
        } else {
            path.to_string()
        },
        https,
    })
}

/// 把相对/绝对 `Location` 解析为目标 URL；拒绝非 http(s) scheme。
fn resolve_location(base: &HttpUrl, location: &str) -> PackageResult<HttpUrl> {
    let loc = location.trim();
    if let Some(rest) = loc.strip_prefix("http://") {
        let url = format!("http://{}", rest);
        return parse_http_url(&url);
    }
    if let Some(rest) = loc.strip_prefix("https://") {
        let url = format!("https://{}", rest);
        return parse_http_url(&url);
    }
    if loc.starts_with("file://") || loc.starts_with("data:") || loc.starts_with("ftp://") {
        return Err(PackageError::Network {
            url: loc.to_string(),
            message: "重定向到非 http(s) scheme 被拒绝".to_string(),
        });
    }
    // 相对路径：拼回 base 目录前缀（保守：根路径直接替换）。
    let path = if loc.starts_with('/') {
        loc.to_string()
    } else {
        let base_dir = base
            .path
            .rfind('/')
            .map(|i| &base.path[..=i])
            .unwrap_or("/");
        format!("{}{}", base_dir, loc)
    };
    Ok(HttpUrl {
        host: base.host.clone(),
        port: base.port,
        path,
        https: base.https,
    })
}

struct Response {
    status: u16,
    location: Option<String>,
    body: Vec<u8>,
}

/// 单次 HTTP GET（带重定向链与配置约束）。
fn fetch_one(url: &str, cfg: &FetchConfig) -> PackageResult<Vec<u8>> {
    let mut current = parse_http_url(url)?;
    let original_origin = current.origin();
    let mut redirects = 0u8;

    loop {
        if current.https {
            return Err(PackageError::Network {
                url: url.to_string(),
                message: "https:// 下载在本 std 路径暂不支持（需 TLS 传输）".to_string(),
            });
        }

        // 跨域重定向：剥离 Authorization，避免令牌泄露到新主机。
        let same_origin = current.origin() == original_origin;
        let auth_header = match &cfg.auth_token {
            Some(token) if same_origin => Some(format!("Bearer {}", token)),
            _ => None,
        };

        let addrs: Vec<std::net::SocketAddr> = (current.host.as_str(), current.port)
            .to_socket_addrs()
            .map_err(|e| PackageError::Network {
                url: url.to_string(),
                message: format!("地址解析失败: {}", e),
            })?
            .collect();
        let addr = addrs.first().ok_or_else(|| PackageError::Network {
            url: url.to_string(),
            message: "地址解析为空".to_string(),
        })?;
        let mut stream = TcpStream::connect_timeout(addr, cfg.connect_timeout).map_err(|e| {
            PackageError::Network {
                url: url.to_string(),
                message: format!("连接失败: {}", e),
            }
        })?;
        stream
            .set_read_timeout(Some(cfg.io_timeout))
            .map_err(|e| PackageError::Network {
                url: url.to_string(),
                message: format!("设置读超时失败: {}", e),
            })?;
        stream
            .set_write_timeout(Some(cfg.io_timeout))
            .map_err(|e| PackageError::Network {
                url: url.to_string(),
                message: format!("设置写超时失败: {}", e),
            })?;

        let authority = current.origin();
        let mut request = format!(
            "GET {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nUser-Agent: {}\r\nAccept: */*\r\n",
            current.path, authority, cfg.user_agent
        );
        if let Some(auth) = auth_header.as_ref() {
            // 令牌只进入请求头，不进入任何格式化诊断。
            request.push_str(&format!("Authorization: {}\r\n", auth));
        }
        request.push_str("\r\n");
        stream
            .write_all(request.as_bytes())
            .map_err(|e| PackageError::Network {
                url: url.to_string(),
                message: format!("发送请求失败: {}", e),
            })?;

        let resp = read_response(&stream, cfg, &current)?;

        match resp.status {
            200..=299 => return Ok(resp.body),
            301 | 302 | 303 | 307 | 308 => {
                redirects += 1;
                if redirects > cfg.max_redirects {
                    return Err(PackageError::Network {
                        url: url.to_string(),
                        message: format!("重定向超过上限 {} 次", cfg.max_redirects),
                    });
                }
                let location = resp.location.ok_or_else(|| PackageError::Network {
                    url: url.to_string(),
                    message: "重定向响应缺少 Location 头".to_string(),
                })?;
                current = resolve_location(&current, &location)?;
            }
            401 | 403 => {
                return Err(PackageError::Network {
                    url: url.to_string(),
                    message: format!(
                        "HTTP 状态 {}（鉴权被拒；令牌不会出现在本诊断）",
                        resp.status
                    ),
                });
            }
            code => {
                return Err(PackageError::Network {
                    url: url.to_string(),
                    message: format!("HTTP 状态 {}", code),
                });
            }
        }
    }
}

fn read_response(
    mut stream: &TcpStream,
    cfg: &FetchConfig,
    _url: &HttpUrl,
) -> PackageResult<Response> {
    let mut head_buf: Vec<u8> = Vec::new();
    let mut byte = [0u8; 1];
    let mut header_end: Option<usize> = None;
    // 逐字节读头，直到 \r\n\r\n；头部分量上限 16KiB，防畸形服务端耗尽。
    while head_buf.len() < 16 * 1024 {
        let n = stream.read(&mut byte)?;
        if n == 0 {
            break;
        }
        head_buf.push(byte[0]);
        if head_buf.len() >= 4 && &head_buf[head_buf.len() - 4..] == b"\r\n\r\n" {
            header_end = Some(head_buf.len() - 4);
            break;
        }
    }
    let header_end = header_end.ok_or_else(|| PackageError::Network {
        url: _url.path.clone(),
        message: "响应缺少头部分隔符".to_string(),
    })?;

    let head = String::from_utf8_lossy(&head_buf[..header_end]).into_owned();
    let mut lines = head.lines();
    let status_line = lines.next().unwrap_or("").trim();
    let code: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);

    let mut location: Option<String> = None;
    let mut content_length: Option<u64> = None;
    for line in lines {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let k = k.trim().to_ascii_lowercase();
        let v = v.trim().to_string();
        match k.as_str() {
            "location" => location = Some(v),
            "content-length" => {
                if let Ok(n) = v.parse::<u64>() {
                    content_length = Some(n);
                }
            }
            _ => {}
        }
    }

    if let Some(cl) = content_length {
        if cl > cfg.max_body_bytes {
            return Err(PackageError::Network {
                url: _url.path.clone(),
                message: format!("响应体 {} 字节超过上限 {} 字节", cl, cfg.max_body_bytes),
            });
        }
    }

    // 读体：带上限分块读取。
    let mut body: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    while body.len() as u64 <= cfg.max_body_bytes {
        let n = stream.read(&mut chunk).map_err(|e| PackageError::Network {
            url: _url.path.clone(),
            message: format!("读取响应失败: {}", e),
        })?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    if body.len() as u64 > cfg.max_body_bytes {
        return Err(PackageError::Network {
            url: _url.path.clone(),
            message: format!("响应体超过上限 {} 字节", cfg.max_body_bytes),
        });
    }

    Ok(Response {
        status: code,
        location,
        body,
    })
}

/// 远端注册表字节下载器（std 最小 HTTP/1.1 GET）。
///
/// 错误归一化为 [`PackageError::Network`]；传输层不依赖第三方 crate。
/// 待 `mynux-crawl` 稳定后可在不改 `RegistrySource` 接口的前提下换回 crawl 传输。
#[derive(Debug, Clone)]
pub struct RemoteFetcher {
    config: FetchConfig,
}

impl RemoteFetcher {
    pub fn new() -> Self {
        RemoteFetcher {
            config: FetchConfig::from_env(),
        }
    }

    pub fn with_config(config: FetchConfig) -> Self {
        RemoteFetcher { config }
    }

    pub fn config(&self) -> &FetchConfig {
        &self.config
    }

    /// GET 一个完整 URL，返回响应体字节；非 2xx 或传输错误归一化为 `Network`。
    pub fn get(&self, url: &str) -> PackageResult<Vec<u8>> {
        fetch_one(url, &self.config)
    }

    /// 以 `base + rel` 为目标下载；主 base 失败（传输错误 / 5xx）后按镜像顺序回退。
    ///
    /// 4xx（含 401/403）直接返回，不回退镜像。
    pub fn fetch(&self, base: &str, rel: &str) -> PackageResult<Vec<u8>> {
        let mut bases: Vec<&str> = vec![base.trim_end_matches('/')];
        bases.extend(self.config.mirrors.iter().map(|m| m.trim_end_matches('/')));

        let mut last_err: Option<PackageError> = None;
        for b in bases {
            let url = format!("{}/{}", b, rel.trim_start_matches('/'));
            match fetch_one(&url, &self.config) {
                Ok(bytes) => return Ok(bytes),
                Err(e) => {
                    let retriable = match &e {
                        PackageError::Network { message, .. } => {
                            message.starts_with("HTTP 状态 5") || message.starts_with("连接失败")
                        }
                        _ => false,
                    };
                    if !retriable {
                        return Err(e);
                    }
                    last_err = Some(e);
                }
            }
        }
        Err(last_err.unwrap_or_else(|| PackageError::Network {
            url: base.to_string(),
            message: "全部注册表来源均不可用".to_string(),
        }))
    }
}

impl Default for RemoteFetcher {
    fn default() -> Self {
        Self::new()
    }
}
