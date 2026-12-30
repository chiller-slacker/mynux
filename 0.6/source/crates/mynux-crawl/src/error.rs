//! 爬虫引擎错误类型。
//!
//! 错误按 `ErrorKind` 分类，并显式携带 `retryable` 标记，供重试策略判定。
//! 重试只针对网络/超时/TLS 握手类瞬时错误；HTTP 层的 429/5xx 由客户端在响应级别重试，
//! 不在此错误类型中混入。

use std::error::Error as StdError;
use std::fmt;

/// 错误分类。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    /// URL 语法非法。
    InvalidUrl,
    /// 当前编译/传输层不支持该 scheme（例如非 Windows 上的 HTTPS）。
    UnsupportedScheme,
    /// 网络层错误：连接被拒、重置、DNS 失败、读写中断等。
    Network,
    /// TLS 握手/证书协商错误。
    Tls,
    /// 请求/响应整体超时。
    Timeout,
    /// 超过允许的重定向次数。
    RedirectLimit,
    /// 响应体超过 `max_body` 上限。
    PayloadTooLarge,
    /// 响应无法解析（非法状态行/损坏头/非法 chunked 等）。
    BadResponse,
    /// HTML/选择器等解析失败。
    Parse,
    /// 被 robots.txt 规则禁止访问。
    RobotsBlocked,
    /// 引擎内部不一致（不应发生的状态）。
    Internal,
}

impl ErrorKind {
    /// 该类错误是否默认可重试。
    pub fn is_retryable(self) -> bool {
        matches!(
            self,
            ErrorKind::Network | ErrorKind::Timeout | ErrorKind::Tls
        )
    }
}

/// 爬虫引擎错误。
#[derive(Debug)]
pub struct CrawlError {
    pub kind: ErrorKind,
    pub message: String,
    /// 是否允许重试；默认跟随 `kind`，可被 `with_retryable` 覆盖。
    pub retryable: bool,
}

impl CrawlError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        let retryable = kind.is_retryable();
        Self {
            kind,
            message: message.into(),
            retryable,
        }
    }

    pub fn invalid_url(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::InvalidUrl, message)
    }

    pub fn unsupported_scheme(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::UnsupportedScheme, message)
    }

    pub fn network(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Network, message)
    }

    pub fn tls(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Tls, message)
    }

    pub fn timeout(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Timeout, message)
    }

    pub fn redirect_limit(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::RedirectLimit, message)
    }

    pub fn payload_too_large(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::PayloadTooLarge, message)
    }

    pub fn bad_response(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::BadResponse, message)
    }

    pub fn parse(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Parse, message)
    }

    pub fn robots_blocked(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::RobotsBlocked, message)
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Internal, message)
    }

    /// 覆盖可重试标记（例如某次网络错误经策略判定后不重试）。
    pub fn with_retryable(mut self, retryable: bool) -> Self {
        self.retryable = retryable;
        self
    }
}

impl fmt::Display for CrawlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}: {}", self.kind, self.message)
    }
}

impl StdError for CrawlError {}
