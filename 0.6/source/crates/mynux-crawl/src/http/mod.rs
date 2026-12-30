//! HTTP 客户端子系统。

mod charset;
mod client;
mod config;
mod cookies;
mod deadline;
mod deflate;
mod headers;
mod message;
mod retry_after;
mod std_transport;
mod transport;
#[cfg(windows)]
mod winhttp;
#[cfg(windows)]
pub use winhttp::WinHttpTransport;
#[cfg(not(windows))]
mod nix_tls;

pub use charset::{charset_from_content_type, decode_body as decode_charset, DecodedText};
pub use client::Client;
pub use config::{ClientConfig, RetryPolicy};
pub use cookies::{parse_set_cookie, CookieEntry, CookieJar, SetCookie};
pub(crate) use deadline::Deadline;
pub use deflate::decode_body;
pub use headers::HeaderMap;
pub use message::{Method, Request, Response};
pub use retry_after::parse as parse_retry_after;
pub use std_transport::StdTransport;
pub use transport::Transport;
