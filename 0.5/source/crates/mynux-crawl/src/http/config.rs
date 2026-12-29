//! 客户端配置：超时、重定向、body 上限、重试退避、TLS 危险开关。

use std::time::Duration;

/// 重试策略：仅作用于可重试的网络/超时/TLS 错误，以及响应级别的 429/5xx。
#[derive(Clone, Debug)]
pub struct RetryPolicy {
    /// 总尝试次数（含首次）。
    pub max_attempts: u32,
    /// 首次重试前的基础退避。
    pub base_delay: Duration,
    /// 单次退避上限。
    pub max_delay: Duration,
    /// 退避倍率（2.0 表示指数翻倍）。
    pub factor: f64,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_attempts: 3,
            base_delay: Duration::from_millis(200),
            max_delay: Duration::from_secs(10),
            factor: 2.0,
        }
    }
}

impl RetryPolicy {
    /// 计算第 `attempt` 次重试（0 起）前的等待时长。
    ///
    /// `retry_after` 为响应头 `Retry-After`（秒值或日期）换算出的等待时长；
    /// 一旦存在，优先采用它，但不超过 `max_delay` 上限。
    pub fn delay(&self, attempt: u32, retry_after: Option<Duration>) -> Duration {
        let exponential = self.base_delay.as_millis() as f64 * self.factor.powi(attempt as i32);
        let mut delay = Duration::from_millis(exponential.max(1.0) as u64);
        if let Some(ra) = retry_after {
            delay = ra;
        }
        delay = delay.min(self.max_delay);
        delay
    }
}

/// HTTP 客户端配置。
#[derive(Clone, Debug)]
pub struct ClientConfig {
    /// 整体请求超时（含连接、发送、接收）。
    pub timeout: Duration,
    /// 连接建立超时。
    pub connect_timeout: Duration,
    /// 允许跟随的最大重定向次数；`follow_redirects=false` 时不跟随。
    pub max_redirects: u8,
    /// 响应体字节上限；`0` 表示不限制。
    pub max_body: usize,
    /// 默认 User-Agent。
    pub user_agent: String,
    /// 附加默认请求头。
    pub default_headers: crate::http::headers::HeaderMap,
    pub retry: RetryPolicy,
    /// 是否跟随重定向。
    pub follow_redirects: bool,
    /// 【危险开关】是否接受无效服务器证书。**默认关闭**；仅在显式配置时才生效。
    /// 本引擎不会默认关闭证书校验。
    pub danger_accept_invalid_certs: bool,
    /// 是否在请求前遵守 `/robots.txt` 规则（默认关闭，由调用方显式开启）。
    pub respect_robots: bool,
    /// 是否维护进程内 Cookie 会话并自动附加/回写 cookie（默认开启）。
    pub accept_cookies: bool,
}

impl Default for ClientConfig {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(15),
            connect_timeout: Duration::from_secs(10),
            max_redirects: 5,
            max_body: 10 * 1024 * 1024,
            user_agent: "mynux-crawl/0.5 (+independent-engine)".to_string(),
            default_headers: crate::http::headers::HeaderMap::new(),
            retry: RetryPolicy::default(),
            follow_redirects: true,
            danger_accept_invalid_certs: false,
            respect_robots: false,
            accept_cookies: true,
        }
    }
}
