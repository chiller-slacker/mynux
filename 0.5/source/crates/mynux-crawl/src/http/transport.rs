//! 传输层抽象：具体传输（std TCP / Windows WinHTTP）对客户端屏蔽。

use crate::error::CrawlError;
use crate::http::config::ClientConfig;
use crate::http::message::{Request, Response};

/// 传输层：把一个请求发出去并拿到响应。
pub trait Transport: Send + Sync + std::fmt::Debug {
    fn perform(&self, request: &Request, config: &ClientConfig) -> Result<Response, CrawlError>;
}
