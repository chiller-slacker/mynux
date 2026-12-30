//! HTTP 请求与响应类型。

use crate::http::headers::HeaderMap;
use crate::url::Url;

/// 请求方法。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Method {
    #[default]
    Get,
    Head,
    Post,
    Put,
    Delete,
    Other(String),
}

impl Method {
    pub fn as_str(&self) -> &str {
        match self {
            Method::Get => "GET",
            Method::Head => "HEAD",
            Method::Post => "POST",
            Method::Put => "PUT",
            Method::Delete => "DELETE",
            Method::Other(s) => s.as_str(),
        }
    }
}

/// 一个出站请求。
#[derive(Clone, Debug)]
pub struct Request {
    pub method: Method,
    pub url: Url,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

impl Request {
    pub fn get(url: Url) -> Self {
        Self {
            method: Method::Get,
            url,
            headers: HeaderMap::new(),
            body: Vec::new(),
        }
    }
}

/// 一个成功拿到的响应（传输层成功返回；非 2xx 仍属于成功响应，由调用方判定）。
#[derive(Clone, Debug)]
pub struct Response {
    /// 最终响应 URL（跟随重定向后可能与请求 URL 不同）。
    pub url: Url,
    pub status: u16,
    pub reason: String,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

impl Response {
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub fn is_redirection(&self) -> bool {
        (300..400).contains(&self.status)
    }

    pub fn is_server_error(&self) -> bool {
        (500..600).contains(&self.status)
    }

    pub fn is_client_error(&self) -> bool {
        (400..500).contains(&self.status)
    }

    /// 响应体按 UTF-8 损失转字符串（非 UTF-8 时替换为 �）。
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// 按 Content-Type / `<meta charset>` 检测字符集并解码响应体。
    pub fn decoded_text(&self) -> String {
        self.decoded().text
    }

    /// 同 [`Response::decoded_text`]，但保留字符集与「不支持」标记，供上层判失败。
    pub fn decoded(&self) -> crate::http::DecodedText {
        let head = String::from_utf8_lossy(&self.body);
        let ct = self.headers.get("Content-Type");
        crate::http::decode_charset(&self.body, ct, &head)
    }

    /// 响应是否文本类（仅用于判定字符集不匹配是否致命）。
    pub fn is_textual(&self) -> bool {
        let Some(ct) = self.headers.get("Content-Type") else {
            return true;
        };
        let mime = ct
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        mime.is_empty()
            || mime.starts_with("text/")
            || mime.contains("json")
            || mime.contains("xml")
            || mime.contains("javascript")
            || mime.contains("x-www-form-urlencoded")
    }

    /// 取 Location 响应头（重定向目标，未解析）。
    pub fn location(&self) -> Option<&str> {
        self.headers.get("Location")
    }
}
