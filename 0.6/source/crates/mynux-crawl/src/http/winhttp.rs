//! Windows 原生 WinHTTP 传输（仅 `cfg(windows)` 编译）。
//!
//! 经系统 `winhttp.dll` 走 SChannel 完成 TLS；证书校验默认开启，
//! 仅当 `ClientConfig::danger_accept_invalid_certs` 显式为 true 时才忽略证书错误。
//! 非 Windows 平台不编译本模块。

#[cfg(windows)]
use std::ffi::c_void;
#[cfg(windows)]
use std::ptr;

#[cfg(windows)]
use windows_sys::Win32::Foundation::GetLastError;
#[cfg(windows)]
use windows_sys::Win32::Networking::WinHttp as wh;

use crate::error::CrawlError;
use crate::http::config::ClientConfig;
use crate::http::headers::HeaderMap;
use crate::http::message::{Request, Response};
use crate::http::transport::Transport;
use crate::http::Deadline;
use crate::url::Url;

/// WinHTTP 传输句柄包装，Drop 时关闭句柄。
#[cfg(windows)]
struct Handle(*mut c_void);

#[cfg(windows)]
impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                wh::WinHttpCloseHandle(self.0);
            }
        }
    }
}

/// Windows WinHTTP 传输。
#[derive(Debug, Default)]
pub struct WinHttpTransport;

#[cfg(windows)]
impl WinHttpTransport {
    pub fn new() -> Self {
        Self
    }
}

#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    v
}

#[cfg(windows)]
fn object_name(url: &Url) -> String {
    let mut p = url.path().to_string();
    if !url.query().is_empty() {
        p.push('?');
        p.push_str(url.query());
    }
    if p.is_empty() {
        "/".to_string()
    } else {
        p
    }
}

#[cfg(windows)]
fn map_err(what: &str, code: u32) -> CrawlError {
    match code {
        wh::ERROR_WINHTTP_TIMEOUT => {
            CrawlError::timeout(format!("{}: WinHTTP timeout (error {})", what, code))
        }
        wh::ERROR_WINHTTP_SECURE_FAILURE => {
            CrawlError::tls(format!("{}: TLS/secure failure (error {})", what, code))
        }
        wh::ERROR_WINHTTP_CANNOT_CONNECT => {
            CrawlError::network(format!("{}: cannot connect (error {})", what, code))
        }
        other => CrawlError::network(format!("{}: WinHTTP error {}", what, other)),
    }
}

#[cfg(windows)]
unsafe fn set_dword(handle: *mut c_void, option: u32, value: u32) -> Result<(), CrawlError> {
    let ok = wh::WinHttpSetOption(handle, option, &value as *const u32 as *const c_void, 4);
    if ok == 0 {
        Err(map_err("WinHttpSetOption", GetLastError()))
    } else {
        Ok(())
    }
}

#[cfg(windows)]
unsafe fn query_status(handle: *mut c_void) -> Result<u16, CrawlError> {
    let mut code: u32 = 0;
    let mut len: u32 = std::mem::size_of::<u32>() as u32;
    let ok = wh::WinHttpQueryHeaders(
        handle,
        wh::WINHTTP_QUERY_STATUS_CODE | wh::WINHTTP_QUERY_FLAG_NUMBER,
        ptr::null(),
        &mut code as *mut u32 as *mut c_void,
        &mut len,
        ptr::null_mut(),
    );
    if ok == 0 {
        Err(map_err("WinHttpQueryHeaders(status)", GetLastError()))
    } else {
        Ok(code as u16)
    }
}

#[cfg(windows)]
unsafe fn query_raw_headers(handle: *mut c_void) -> Result<HeaderMap, CrawlError> {
    // 第一次调用探所需缓冲区长度；ERROR_INSUFFICIENT_BUFFER(122) 属正常流程。
    let mut len: u32 = 0;
    let _ = wh::WinHttpQueryHeaders(
        handle,
        wh::WINHTTP_QUERY_RAW_HEADERS_CRLF,
        ptr::null(),
        ptr::null_mut(),
        &mut len,
        ptr::null_mut(),
    );
    if len == 0 {
        return Ok(HeaderMap::new());
    }
    let mut buf = vec![0u16; (len as usize) / 2 + 1];
    let mut len2 = len;
    let ok = wh::WinHttpQueryHeaders(
        handle,
        wh::WINHTTP_QUERY_RAW_HEADERS_CRLF,
        ptr::null(),
        buf.as_mut_ptr() as *mut c_void,
        &mut len2,
        ptr::null_mut(),
    );
    if ok == 0 {
        return Err(map_err("WinHttpQueryHeaders(headers)", GetLastError()));
    }
    let text = String::from_utf16_lossy(&buf[..(len2 as usize) / 2]);
    let mut headers = HeaderMap::new();
    for line in text.split('\r') {
        let line = line.trim_matches('\n');
        if line.is_empty() {
            continue;
        }
        // 第一段是状态行（HTTP/1.1 200 OK），跳过。
        if let Some(colon) = line.find(':') {
            let name = line[..colon].trim().to_string();
            let value = line[colon + 1..].trim().to_string();
            headers.append(name, value);
        }
    }
    Ok(headers)
}

/// 单次读取缓冲大小：与 std 路径一致，按块增量累积并增量判定上限。
#[cfg(windows)]
const READ_CHUNK: usize = 64 * 1024;

#[cfg(windows)]
unsafe fn read_body(
    handle: *mut c_void,
    max_body: usize,
    deadline: &Deadline,
) -> Result<Vec<u8>, CrawlError> {
    let mut out = Vec::new();
    loop {
        // 请求级总截止：会话接收超时只约束单次 recv，慢滴漏需由这里兜底。
        if deadline.exceeded() {
            return Err(CrawlError::timeout(format!(
                "request deadline exceeded after {:?}",
                deadline.elapsed()
            )));
        }
        let mut avail: u32 = 0;
        let ok = wh::WinHttpQueryDataAvailable(handle, &mut avail);
        if ok == 0 {
            return Err(map_err("WinHttpQueryDataAvailable", GetLastError()));
        }
        if avail == 0 {
            break;
        }
        // 单次缓冲按 READ_CHUNK 封顶，避免按超大可用量一次性预分配。
        let take = (avail as usize).min(READ_CHUNK);
        let mut chunk = vec![0u8; take];
        let mut read: u32 = 0;
        let ok = wh::WinHttpReadData(
            handle,
            chunk.as_mut_ptr() as *mut c_void,
            take as u32,
            &mut read,
        );
        if ok == 0 {
            return Err(map_err("WinHttpReadData", GetLastError()));
        }
        let read = read as usize;
        if max_body > 0 && out.len() + read > max_body {
            return Err(CrawlError::payload_too_large(format!(
                "body {} bytes exceeds max_body {}",
                out.len() + read,
                max_body
            )));
        }
        out.extend_from_slice(&chunk[..read]);
        if read == 0 {
            break;
        }
    }
    Ok(out)
}

#[cfg(windows)]
impl Transport for WinHttpTransport {
    fn perform(&self, request: &Request, config: &ClientConfig) -> Result<Response, CrawlError> {
        if !(request.url.is_http() || request.url.is_https()) {
            return Err(CrawlError::unsupported_scheme(format!(
                "scheme '{}' is not supported",
                request.url.scheme()
            )));
        }

        let agent = wide(&config.user_agent);
        let deadline = Deadline::new(config.timeout);
        let session = unsafe {
            wh::WinHttpOpen(
                agent.as_ptr(),
                wh::WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                ptr::null(),
                ptr::null(),
                0,
            )
        };
        if session.is_null() {
            return Err(map_err("WinHttpOpen", unsafe { GetLastError() }));
        }
        let session = Handle(session);

        // 会话级超时（毫秒）：解析/连接/发送/接收。
        let resolve_ms: i32 = config.connect_timeout.as_millis() as i32;
        let connect_ms: i32 = config.connect_timeout.as_millis() as i32;
        let send_ms: i32 = config.timeout.as_millis() as i32;
        let receive_ms: i32 = config.timeout.as_millis() as i32;
        let ok = unsafe {
            wh::WinHttpSetTimeouts(session.0, resolve_ms, connect_ms, send_ms, receive_ms)
        };
        if ok == 0 {
            return Err(map_err("WinHttpSetTimeouts", unsafe { GetLastError() }));
        }

        let host = wide(request.url.host());
        let port = request
            .url
            .port()
            .or_else(|| request.url.default_port())
            .unwrap_or(if request.url.is_https() { 443 } else { 80 });
        let connect = unsafe { wh::WinHttpConnect(session.0, host.as_ptr(), port, 0) };
        if connect.is_null() {
            return Err(map_err("WinHttpConnect", unsafe { GetLastError() }));
        }
        let connect = Handle(connect);

        let verb = wide(request.method.as_str());
        let object = wide(&object_name(&request.url));
        let flags = if request.url.is_https() {
            wh::WINHTTP_FLAG_SECURE
        } else {
            0
        };
        let req = unsafe {
            wh::WinHttpOpenRequest(
                connect.0,
                verb.as_ptr(),
                object.as_ptr(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                flags,
            )
        };
        if req.is_null() {
            return Err(map_err("WinHttpOpenRequest", unsafe { GetLastError() }));
        }
        let req = Handle(req);

        unsafe {
            // 不自动跟随重定向，由客户端层按 max_redirects 统一处理。
            set_dword(
                req.0,
                wh::WINHTTP_OPTION_REDIRECT_POLICY,
                wh::WINHTTP_OPTION_REDIRECT_POLICY_NEVER,
            )?;
            // 证书校验：默认 0（校验）；危险开关开启时才叠加忽略标志。
            let mut sec: u32 = 0;
            if config.danger_accept_invalid_certs {
                sec = wh::SECURITY_FLAG_IGNORE_UNKNOWN_CA
                    | wh::SECURITY_FLAG_IGNORE_CERT_CN_INVALID
                    | wh::SECURITY_FLAG_IGNORE_CERT_DATE_INVALID
                    | wh::SECURITY_FLAG_IGNORE_CERT_WRONG_USAGE;
            }
            set_dword(req.0, wh::WINHTTP_OPTION_SECURITY_FLAGS, sec)?;
        }

        // 请求头（默认头 + 自定义头）。
        let mut block = String::new();
        for (k, v) in config.default_headers.iter() {
            block.push_str(&format!("{}: {}\r\n", k, v));
        }
        for (k, v) in request.headers.iter() {
            block.push_str(&format!("{}: {}\r\n", k, v));
        }
        if !block.is_empty() {
            let wb = wide(&block);
            let ok = unsafe {
                wh::WinHttpAddRequestHeaders(
                    req.0,
                    wb.as_ptr(),
                    (wb.len() as u32).saturating_sub(1),
                    wh::WINHTTP_ADDREQ_FLAG_ADD,
                )
            };
            if ok == 0 {
                return Err(map_err("WinHttpAddRequestHeaders", unsafe {
                    GetLastError()
                }));
            }
        }

        let body = request.body.as_slice();
        let ok = unsafe {
            wh::WinHttpSendRequest(
                req.0,
                ptr::null(),
                0,
                if body.is_empty() {
                    ptr::null()
                } else {
                    body.as_ptr() as *const c_void
                },
                body.len() as u32,
                body.len() as u32,
                0,
            )
        };
        if ok == 0 {
            return Err(map_err("WinHttpSendRequest", unsafe { GetLastError() }));
        }

        let ok = unsafe { wh::WinHttpReceiveResponse(req.0, ptr::null_mut()) };
        if ok == 0 {
            return Err(map_err("WinHttpReceiveResponse", unsafe { GetLastError() }));
        }

        let status = unsafe { query_status(req.0)? };
        let headers = unsafe { query_raw_headers(req.0)? };
        // HEAD 与 204/304 无响应体，不读（否则 WinHttpReadData 会等超时）。
        let bodyless = matches!(request.method, crate::http::Method::Head)
            || status == 204
            || status == 304
            || (100..200).contains(&status);
        let body = if bodyless {
            Vec::new()
        } else {
            unsafe { read_body(req.0, config.max_body, &deadline)? }
        };

        Ok(Response {
            url: request.url.clone(),
            status,
            reason: String::new(),
            headers,
            body,
        })
    }
}
