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
#[cfg(not(windows))]
use crate::http::nix_tls::NixTlsTransport;
use crate::http::retry_after;
use crate::http::std_transport::StdTransport;
use crate::http::transport::Transport;
#[cfg(windows)]
use crate::http::winhttp::WinHttpTransport;
use crate::robots::Robots;
use crate::url::Url;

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
        let default_header_origin = current.url.clone();
        loop {
            let mut request = current.clone();
            let mut request_config = self.config.clone();
            if request.url.as_str() != default_header_origin.as_str() {
                let cross_origin = !same_origin(&default_header_origin, &request.url);
                request_config.default_headers =
                    filtered_headers(&request_config.default_headers, |name| {
                        !is_hop_by_hop_header(name) && (!cross_origin || !is_sensitive_header(name))
                    });
            }
            // robots 遵守：请求前按缓存规则判定；被禁止则不发出请求。
            if self.config.respect_robots {
                self.check_robots(&request.url)?;
            }
            self.attach_cookies(&mut request);

            let raw = self.send_with_retry_with_config(&request, &request_config)?;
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
                    // 301/302/303 的 POST 降级为 GET（303 对其他非 HEAD 方法也降级）；
                    // 307/308 必须保留原方法与请求体。
                    let rewrite_to_get = redirect_rewrites_to_get(resp.status, &current.method);
                    let method = if rewrite_to_get {
                        Method::Get
                    } else {
                        current.method.clone()
                    };
                    let mut headers = redirect_headers(&current.headers, &current.url, &next);
                    let body = if rewrite_to_get {
                        // 方法变为 GET 后，实体头不再描述一个发送中的请求体。
                        remove_headers(
                            &mut headers,
                            &["Content-Length", "Content-Type", "Transfer-Encoding"],
                        );
                        Vec::new()
                    } else {
                        current.body.clone()
                    };
                    current = Request {
                        method,
                        url: next,
                        headers,
                        body,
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
        jar.lock()
            .unwrap()
            .add_response_cookies(&resp.url, &cookies);
    }

    /// 加载并缓存目标 host 的 robots.txt；规则禁止当前路径则返回 `RobotsBlocked`。
    fn check_robots(&self, url: &Url) -> Result<(), CrawlError> {
        let authority = authority_of(url);
        self.ensure_robots(url)?;
        let robots = self.robots.lock().unwrap();
        let rules = robots.get(&authority).expect("robots cached");
        let ua = &self.config.user_agent;
        if !rules.allowed(ua, &url.path_with_query()) {
            return Err(CrawlError::robots_blocked(format!(
                "robots.txt 禁止访问 {}（host {}）",
                url, authority
            )));
        }
        Ok(())
    }

    /// 该 URL 所属 host 的 `Crawl-delay`（秒）；robots 未加载或未声明返回 `None`。
    ///
    /// `respect_robots=false` 时不读取 robots.txt，恒返回 `None`。
    /// 结果按 host 缓存，重复调用不会再发请求。
    pub fn crawl_delay_secs(&self, url: &str) -> Option<u64> {
        if !self.config.respect_robots {
            return None;
        }
        let url = Url::parse(url).ok()?;
        self.ensure_robots(&url).ok()?;
        let robots = self.robots.lock().unwrap();
        robots
            .get(&authority_of(&url))?
            .crawl_delay(&self.config.user_agent)
    }

    /// 确保 host 的 robots.txt 已加载并缓存（失败按“无限制”处理）。
    fn ensure_robots(&self, url: &Url) -> Result<(), CrawlError> {
        let authority = authority_of(url);
        if self.robots.lock().unwrap().contains_key(&authority) {
            return Ok(());
        }
        let robots = self.fetch_robots(url)?;
        self.robots.lock().unwrap().insert(authority, robots);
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
    fn send_with_retry_with_config(
        &self,
        req: &Request,
        config: &ClientConfig,
    ) -> Result<Response, CrawlError> {
        let mut attempt = 0u32;
        loop {
            match self.transport.perform(req, config) {
                Ok(resp) => {
                    let retryable_status = resp.status == 429 || resp.is_server_error();
                    if retryable_status && attempt + 1 < config.retry.max_attempts {
                        let retry_after = retry_after::parse(resp.headers.get("Retry-After"));
                        sleep(config.retry.delay(attempt, retry_after));
                        attempt += 1;
                        continue;
                    }
                    return Ok(resp);
                }
                Err(e) => {
                    if e.retryable && attempt + 1 < config.retry.max_attempts {
                        sleep(config.retry.delay(attempt, None));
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

/// Determine whether two URLs share an origin (scheme, host and effective port).
fn redirect_rewrites_to_get(status: u16, method: &Method) -> bool {
    match status {
        301 | 302 => matches!(method, Method::Post),
        303 => !matches!(method, Method::Head),
        _ => false,
    }
}

fn same_origin(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme()
        && a.host().eq_ignore_ascii_case(b.host())
        && a.port().or_else(|| a.default_port()) == b.port().or_else(|| b.default_port())
}

/// Connection-specific and authority-specific request headers must not leak
/// across redirect targets. End-to-end custom headers remain available.
fn is_hop_by_hop_header(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "host"
            | "connection"
            | "keep-alive"
            | "proxy-connection"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
    )
}

fn is_sensitive_header(name: &str) -> bool {
    is_hop_by_hop_header(name)
        || matches!(
            name.to_ascii_lowercase().as_str(),
            "authorization" | "proxy-authorization" | "cookie" | "cookie2"
        )
}

fn filtered_headers<F>(headers: &HeaderMap, mut keep: F) -> HeaderMap
where
    F: FnMut(&str) -> bool,
{
    HeaderMap::from(
        headers
            .iter()
            .filter(|(name, _)| keep(name))
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect::<Vec<_>>(),
    )
}

fn remove_headers(headers: &mut HeaderMap, names: &[&str]) {
    *headers = filtered_headers(headers, |name| {
        !names
            .iter()
            .any(|candidate| name.eq_ignore_ascii_case(candidate))
    });
}

fn redirect_headers(headers: &HeaderMap, from: &Url, to: &Url) -> HeaderMap {
    let cross_origin = !same_origin(from, to);
    filtered_headers(headers, |name| {
        !is_hop_by_hop_header(name) && (!cross_origin || !is_sensitive_header(name))
    })
}

/// host[:port] 形式的缓存键。
fn authority_of(url: &Url) -> String {
    match url.port() {
        Some(p) => format!("{}:{}", url.host(), p),
        None => url.host().to_string(),
    }
}

/// 按 `Content-Encoding` 自动解压响应体；解压失败按 `BadResponse` 归类。
/// `max_body` 限制的是解压后字节数（0=不限），解压流式累计超限即中止。
fn decode_response(mut resp: Response, max_body: usize) -> Result<Response, CrawlError> {
    let encodings = resp.headers.get_all("Content-Encoding");
    let encoding = if encodings.is_empty() {
        None
    } else {
        Some(encodings.join(", "))
    };
    let decoded = decode_body(encoding.as_deref(), &resp.body, max_body)?;
    resp.body = decoded;
    Ok(resp)
}

#[cfg(test)]
mod redirect_tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    fn stored_deflate(input: &[u8]) -> Vec<u8> {
        assert!(input.len() <= u16::MAX as usize);
        let len = input.len() as u16;
        let mut output = vec![0x01];
        output.extend_from_slice(&len.to_le_bytes());
        output.extend_from_slice(&(!len).to_le_bytes());
        output.extend_from_slice(input);
        output
    }

    fn gzip_member(payload: &[u8]) -> Vec<u8> {
        let mut member = vec![0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff];
        member.extend_from_slice(&stored_deflate(payload));
        member.extend_from_slice(&crate::http::deflate::crc32(payload).to_le_bytes());
        member.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        member
    }

    #[test]
    fn decoder_accepts_concatenated_gzip_members() {
        let mut wire = gzip_member(b"first ");
        wire.extend_from_slice(&gzip_member(b"second"));
        let mut headers = HeaderMap::new();
        headers.insert("Content-Encoding", "gzip");
        let response = Response {
            url: Url::parse("http://example.test/").unwrap(),
            status: 200,
            reason: "OK".into(),
            headers,
            body: wire,
        };
        assert_eq!(decode_response(response, 64).unwrap().body, b"first second");
    }

    #[test]
    fn decoder_applies_stacked_and_repeated_content_encodings_in_reverse_order() {
        let gzip = gzip_member(b"stacked body");
        let wire = stored_deflate(&gzip);
        let mut headers = HeaderMap::new();
        headers.append("Content-Encoding", "gzip");
        headers.append("Content-Encoding", "deflate");
        let response = Response {
            url: Url::parse("http://example.test/").unwrap(),
            status: 200,
            reason: "OK".into(),
            headers,
            body: wire.clone(),
        };
        assert_eq!(decode_response(response, 64).unwrap().body, b"stacked body");
        let mut headers = HeaderMap::new();
        headers.insert("Content-Encoding", "gzip, deflate");
        let response = Response {
            url: Url::parse("http://example.test/").unwrap(),
            status: 200,
            reason: "OK".into(),
            headers,
            body: wire,
        };
        assert_eq!(decode_response(response, 64).unwrap().body, b"stacked body");
    }

    #[test]
    fn stacked_encoding_obeys_decoded_body_limit() {
        let wire = stored_deflate(&gzip_member(b"body too large"));
        let err = decode_body(Some("gzip, deflate"), &wire, 4).unwrap_err();
        assert!(format!("{err}").contains("max_body"));
    }

    #[test]
    fn unsupported_encoding_in_stack_is_rejected() {
        let err = decode_body(Some("gzip, br"), b"compressed", 0).unwrap_err();
        assert!(format!("{err}").contains("brotli"));
    }

    fn serve_redirect_chain(responses: Vec<Vec<u8>>, requests: Arc<Mutex<Vec<Vec<u8>>>>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for response in responses {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let mut request = Vec::new();
                let mut chunk = [0u8; 1024];
                loop {
                    let Ok(n) = stream.read(&mut chunk) else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    request.extend_from_slice(&chunk[..n]);
                    if request.windows(4).any(|w| w == b"\r\n\r\n") {
                        let head_end =
                            request.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
                        let head = String::from_utf8_lossy(&request[..head_end]);
                        let content_length = head
                            .lines()
                            .find_map(|line| {
                                let (name, value) = line.split_once(':')?;
                                name.eq_ignore_ascii_case("Content-Length")
                                    .then(|| value.trim().parse::<usize>().ok())
                                    .flatten()
                            })
                            .unwrap_or(0);
                        if request.len() >= head_end + content_length {
                            break;
                        }
                    }
                }
                requests.lock().unwrap().push(request);
                stream.write_all(&response).unwrap();
                stream.flush().unwrap();
            }
        });
        format!("http://{}/", addr)
    }

    #[test]
    fn redirect_307_preserves_method_body_and_custom_headers_on_the_wire() {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let url = serve_redirect_chain(
            vec![
                b"HTTP/1.1 307 Temporary Redirect\r\nLocation: /next\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
                b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(),
            ],
            requests.clone(),
        );
        let mut config = ClientConfig::default();
        config.retry.max_attempts = 1;
        let mut headers = HeaderMap::new();
        headers.insert("X-Trace", "preserved");
        let response = Client::new(config)
            .request(Method::Put, &url, headers, b"payload".to_vec())
            .unwrap();
        assert_eq!(response.text(), "ok");
        let captured = requests.lock().unwrap();
        assert_eq!(captured.len(), 2);
        let second = String::from_utf8_lossy(&captured[1]);
        assert!(second.starts_with("PUT /next HTTP/1.1"));
        assert!(second.to_ascii_lowercase().contains("x-trace: preserved"));
        assert!(second.ends_with("payload"));
    }

    #[test]
    fn post_302_rewrites_to_get_and_drops_entity_headers_and_body() {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let url = serve_redirect_chain(
            vec![
                b"HTTP/1.1 302 Found\r\nLocation: /next\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
                b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(),
            ],
            requests.clone(),
        );
        let mut config = ClientConfig::default();
        config.retry.max_attempts = 1;
        let mut headers = HeaderMap::new();
        headers.insert("Content-Type", "application/test");
        headers.insert("X-Trace", "kept");
        let response = Client::new(config)
            .request(Method::Post, &url, headers, b"payload".to_vec())
            .unwrap();
        assert_eq!(response.text(), "ok");
        let captured = requests.lock().unwrap();
        let second = String::from_utf8_lossy(&captured[1]);
        assert!(second.starts_with("GET /next HTTP/1.1"));
        assert!(!second.to_ascii_lowercase().contains("content-type:"));
        assert!(!second.to_ascii_lowercase().contains("content-length:"));
        assert!(!second.ends_with("payload"));
    }

    #[test]
    fn redirect_method_rewrite_rules_distinguish_301_302_303_from_307_308() {
        assert!(redirect_rewrites_to_get(301, &Method::Post));
        assert!(redirect_rewrites_to_get(302, &Method::Post));
        assert!(!redirect_rewrites_to_get(301, &Method::Put));
        assert!(!redirect_rewrites_to_get(302, &Method::Delete));
        assert!(redirect_rewrites_to_get(303, &Method::Put));
        assert!(!redirect_rewrites_to_get(303, &Method::Head));
        assert!(!redirect_rewrites_to_get(307, &Method::Post));
        assert!(!redirect_rewrites_to_get(308, &Method::Put));
    }

    #[test]
    fn cross_origin_redirect_filters_sensitive_and_connection_headers() {
        let from = Url::parse("http://one.example/path").unwrap();
        let to = Url::parse("http://two.example/path").unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("Authorization", "Bearer token");
        headers.insert("Cookie", "secret=1");
        headers.insert("Host", "one.example");
        headers.insert("Connection", "keep-alive");
        headers.insert("X-Trace", "trace");
        let next = redirect_headers(&headers, &from, &to);
        assert_eq!(next.get("Authorization"), None);
        assert_eq!(next.get("Cookie"), None);
        assert_eq!(next.get("Host"), None);
        assert_eq!(next.get("Connection"), None);
        assert_eq!(next.get("X-Trace"), Some("trace"));
    }

    #[test]
    fn same_origin_redirect_keeps_auth_but_drops_connection_headers() {
        let from = Url::parse("http://example.test/path").unwrap();
        let to = Url::parse("http://example.test/next").unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("Authorization", "Bearer token");
        headers.insert("Host", "example.test");
        headers.insert("Connection", "close");
        let next = redirect_headers(&headers, &from, &to);
        assert_eq!(next.get("Authorization"), Some("Bearer token"));
        assert_eq!(next.get("Host"), None);
        assert_eq!(next.get("Connection"), None);
    }

    #[test]
    fn compressed_response_can_exceed_wire_limit_when_decoded_body_fits() {
        let plain = b"Hello Mynux crawl body! 0123456789 abcdefghijklmnopqrstuvwxyz";
        let compressed = decode_test_b64("H4sIAAAAAAAACvNIzcnJV/CtzCutUEguSizPUUjKT6lUVDAwNDI2MTUzt7BUSExKTklNS8/IzMrOyc3LLygsKi4pLSuvqKwCAICShx89AAAA");
        assert!(compressed.len() > plain.len().min(1));
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            compressed.len()
        );
        let mut wire = response.into_bytes();
        wire.extend_from_slice(&compressed);
        let (url, handle) = serve_raw_response(wire);
        let mut config = ClientConfig::default();
        config.retry.max_attempts = 1;
        config.max_body = plain.len();
        let decoded = Client::new(config).get(&url).unwrap();
        assert_eq!(decoded.body, plain);
        handle.join().unwrap();
    }

    fn decode_test_b64(s: &str) -> Vec<u8> {
        let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let clean: Vec<u8> = s.bytes().filter(|b| *b != b'=').collect();
        let mut out = Vec::new();
        let mut acc = 0u32;
        let mut bits = 0u8;
        for byte in clean {
            let value = alphabet.iter().position(|c| *c == byte).unwrap() as u32;
            acc = (acc << 6) | value;
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                out.push((acc >> bits) as u8);
                acc &= (1 << bits) - 1;
            }
        }
        out
    }

    fn serve_raw_response(response: Vec<u8>) -> (String, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 2048];
            let _ = stream.read(&mut request);
            stream.write_all(&response).unwrap();
            stream.flush().unwrap();
        });
        (format!("http://{}/", addr), handle)
    }
}
