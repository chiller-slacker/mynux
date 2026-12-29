//! 爬虫 HTTP 客户端：传输选择、重定向跟随、body 上限、重试与指数退避、Cookie 会话、robots 遵守。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::thread::sleep;

use crate::error::CrawlError;
use crate::http::config::ClientConfig;
use crate::http::cookies::CookieJar;
use crate::http::deflate::decode_body;
use crate::http::headers::HeaderMap;
use crate::http::message::{Method, Request, Response};
use crate::http::retry_after;
use crate::http::std_transport::StdTransport;
use crate::http::transport::Transport;
use crate::robots::Robots;
use crate::url::Url;
#[cfg(windows)]
use crate::http::winhttp::WinHttpTransport;
#[cfg(not(windows))]
use crate::http::nix_tls::NixTlsTransport;

/// 按 scheme 路由的复合传输：明文走 std TCP；HTTPS 在 Windows 走 WinHTTP，
/// 在其他平台走 native-tls（`NixTlsTransport`）。
#[derive(Debug)]
struct Composite {
    std: StdTransport,
    #[cfg(windows)]
    winhttp: WinHttpTransport,
    #[cfg(not(windows))]
    nix_tls: NixTlsTransport,
}

impl Transport for Composite {
    fn perform(&self, request: &Request, config: &ClientConfig) -> Result<Response, CrawlError> {
        #[cfg(windows)]
        if request.url.is_https() {
            return self.winhttp.perform(request, config);
        }
        #[cfg(not(windows))]
        if request.url.is_https() {
            return self.nix_tls.perform(request, config);
        }
        self.std.perform(request, config)
    }
}

/// 同步阻塞 HTTP 客户端。
#[derive(Debug)]
pub struct Client {
    config: ClientConfig,
    transport: Composite,
    /// 进程内 Cookie 会话；`accept_cookies=false` 时为 `None`。
    jar: Option<Arc<Mutex<CookieJar>>>,
    /// 已抓取过的 `/robots.txt`（按 host 缓存）。
    robots: Mutex<HashMap<String, Robots>>,
}

impl Client {
    pub fn new(config: ClientConfig) -> Self {
        let jar = if config.accept_cookies {
            Some(Arc::new(Mutex::new(CookieJar::new())))
        } else {
            None
        };
        Self {
            transport: Composite {
                std: StdTransport::new(),
                #[cfg(windows)]
                winhttp: WinHttpTransport::new(),
                #[cfg(not(windows))]
                nix_tls: NixTlsTransport::new(),
            },
            config,
            jar,
            robots: Mutex::new(HashMap::new()),
        }
    }

    /// 复用外部 Cookie 会话（多请求共享同一 jar）。
    pub fn with_session(config: ClientConfig, jar: Arc<Mutex<CookieJar>>) -> Self {
        Self {
            transport: Composite {
                std: StdTransport::new(),
                #[cfg(windows)]
                winhttp: WinHttpTransport::new(),
                #[cfg(not(windows))]
                nix_tls: NixTlsTransport::new(),
            },
            config,
            jar: Some(jar),
            robots: Mutex::new(HashMap::new()),
        }
    }

    pub fn config(&self) -> &ClientConfig {
        &self.config
    }

    /// 传输后端名称（诊断/测试用）。
    pub fn backend_name(&self) -> &'static str {
        #[cfg(windows)]
        {
            "std-tcp+winhttp"
        }
        #[cfg(not(windows))]
        {
            "std-tcp+native-tls"
        }
    }

    /// 当前会话内 cookie（诊断/上层映射用）。
    pub fn current_cookies(&self) -> Vec<(String, String)> {
        match &self.jar {
            Some(jar) => jar
                .lock()
                .unwrap()
                .entries()
                .iter()
                .map(|e| (e.name.clone(), e.value.clone()))
                .collect(),
            None => Vec::new(),
        }
    }

    /// 发起 GET 请求。
    pub fn get(&self, url: &str) -> Result<Response, CrawlError> {
        let url = Url::parse(url)?;
        let req = Request::get(url);
        self.execute(req)
    }

    /// 发起带方法/请求头/请求体的请求。
    pub fn request(
        &self,
        method: Method,
        url: &str,
        headers: HeaderMap,
        body: Vec<u8>,
    ) -> Result<Response, CrawlError> {
        let url = Url::parse(url)?;
        let req = Request {
            method,
            url,
            headers,
            body,
        };
        self.execute(req)
    }

    fn execute(&self, mut current: Request) -> Result<Response, CrawlError> {
        let mut redirects = 0u8;
        loop {
            // robots 遵守：请求前按缓存规则判定；被禁止则不发出请求。
            if self.config.respect_robots {
                self.check_robots(&current.url)?;
            }
            self.attach_cookies(&mut current);

            let raw = self.send_with_retry(&current)?;
            let resp = decode_response(raw, self.config.max_body)?;
            self.store_cookies(&resp);

            if self.config.follow_redirects && resp.is_redirection() {
                if let Some(loc) = resp.location() {
                    if redirects >= self.config.max_redirects {
                        return Err(CrawlError::redirect_limit(format!(
                            "redirect limit {} reached at {}",
                            self.config.max_redirects, current.url
                        )));
                    }
                    let next = Url::resolve(&current.url, loc)?;
                    // 301/302/303 通常降级为 GET；307/308 保留原方法与请求体。
                    let method = match resp.status {
                        301..=303 if !matches!(current.method, Method::Head) => Method::Get,
                        _ => current.method.clone(),
                    };
                    current = Request {
                        method,
                        url: next,
                        headers: HeaderMap::new(),
                        body: Vec::new(),
                    };
                    redirects += 1;
                    continue;
                }
            }

            if self.config.max_body > 0 && resp.body.len() > self.config.max_body {
                return Err(CrawlError::payload_too_large(format!(
                    "body {} bytes exceeds max_body {}",
                    resp.body.len(),
                    self.config.max_body
                )));
            }
            return Ok(resp);
        }
    }

    /// 把会话 cookie 附加到请求；请求已显式带 `Cookie` 头时不覆盖。
    fn attach_cookies(&self, req: &mut Request) {
        let Some(jar) = &self.jar else { return };
        if req.headers.get("Cookie").is_some() {
            return;
        }
        if let Some(cookie) = jar.lock().unwrap().cookie_header(&req.url) {
            req.headers.insert("Cookie", cookie);
        }
    }

    /// 从响应 `Set-Cookie` 头回写会话。
    fn store_cookies(&self, resp: &Response) {
        let Some(jar) = &self.jar else { return };
        let cookies: Vec<&str> = resp.headers.get_all("Set-Cookie");
        if cookies.is_empty() {
            return;
        }
        jar.lock().unwrap().add_response_cookies(&resp.url, &cookies);
    }

    /// 加载并缓存目标 host 的 robots.txt；规则禁止当前路径则返回 `RobotsBlocked`。
    fn check_robots(&self, url: &Url) -> Result<(), CrawlError> {
        let authority = match url.port() {
            Some(p) => format!("{}:{}", url.host(), p),
            None => url.host().to_string(),
        };
        let loaded = self.robots.lock().unwrap().contains_key(&authority);
        if !loaded {
            let robots = self.fetch_robots(url)?;
            self.robots.lock().unwrap().insert(authority.clone(), robots);
        }
        let robots = self.robots.lock().unwrap();
        let rules = robots.get(&authority).expect("robots cached");
        let ua = &self.config.user_agent;
        if !rules.allowed(ua, url.path()) {
            return Err(CrawlError::robots_blocked(format!(
                "robots.txt 禁止访问 {}（host {}）",
                url, authority
            )));
        }
        Ok(())
    }

    /// 直接经传输层抓取 `/robots.txt`（不走 execute，避免 robots 递归）。
    /// 抓取失败、404、5xx 均按“无限制”处理（标准宽松口径）。
    fn fetch_robots(&self, url: &Url) -> Result<Robots, CrawlError> {
        let authority = match url.port() {
            Some(p) => format!("{}:{}", url.host(), p),
            None => url.host().to_string(),
        };
        let robots_url = match Url::parse(&format!("{}://{}/robots.txt", url.scheme(), authority)) {
            Ok(u) => u,
            Err(_) => return Ok(Robots::default()),
        };
        let req = Request {
            method: Method::Get,
            url: robots_url,
            headers: HeaderMap::new(),
            body: Vec::new(),
        };
        match self.transport.perform(&req, &self.config) {
            Ok(resp) if resp.is_success() || resp.is_redirection() => {
                let text = resp.text();
                Ok(Robots::parse(&text))
            }
            _ => Ok(Robots::default()),
        }
    }

    /// 传输层重试 + 响应级别重试（429/5xx）。
    fn send_with_retry(&self, req: &Request) -> Result<Response, CrawlError> {
        let mut attempt = 0u32;
        loop {
            match self.transport.perform(req, &self.config) {
                Ok(resp) => {
                    let retryable_status = resp.status == 429 || resp.is_server_error();
                    if retryable_status && attempt + 1 < self.config.retry.max_attempts {
                        let retry_after = retry_after::parse(resp.headers.get("Retry-After"));
                        sleep(self.config.retry.delay(attempt, retry_after));
                        attempt += 1;
                        continue;
                    }
                    return Ok(resp);
                }
                Err(e) => {
                    if e.retryable && attempt + 1 < self.config.retry.max_attempts {
                        sleep(self.config.retry.delay(attempt, None));
                        attempt += 1;
                        continue;
                    }
                    return Err(e);
                }
            }
        }
    }
}

impl Default for Client {
    fn default() -> Self {
        Self::new(ClientConfig::default())
    }
}

/// 按 `Content-Encoding` 自动解压响应体；解压失败按 `BadResponse` 归类。
/// `max_body` 限制的是解压后字节数（0=不限），解压流式累计超限即中止。
fn decode_response(mut resp: Response, max_body: usize) -> Result<Response, CrawlError> {
    let encoding = resp.headers.get("Content-Encoding");
    let decoded = decode_body(encoding, &resp.body, max_body)?;
    resp.body = decoded;
    Ok(resp)
}
