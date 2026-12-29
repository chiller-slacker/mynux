//! HTTP 客户端子系统。

mod charset;
mod cookies;
mod deadline;
mod deflate;
mod headers;
mod message;
mod config;
mod retry_after;
mod transport;
mod std_transport;
mod client;
#[cfg(windows)]
mod winhttp;
#[cfg(windows)]
pub use winhttp::WinHttpTransport;
#[cfg(not(windows))]
mod nix_tls;

pub(crate) use deadline::Deadline;
pub use charset::{decode_body as decode_charset, charset_from_content_type, DecodedText};
pub use cookies::{parse_set_cookie, CookieEntry, CookieJar, SetCookie};
pub use deflate::decode_body;
pub use headers::HeaderMap;
pub use message::{Method, Request, Response};
pub use retry_after::parse as parse_retry_after;
pub use transport::Transport;
pub use config::{ClientConfig, RetryPolicy};
pub use client::Client;
pub use std_transport::StdTransport;
