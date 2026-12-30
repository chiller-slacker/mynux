//! `max_body` 增量限流测试：超大声明 Content-Length、chunked 逐步超限、正好边界，
//! 以及正常 body / chunked 解码回归。全部使用本地回环 mock，不依赖公网。

use mynux_crawl::{Client, ClientConfig, ErrorKind};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread::JoinHandle;

fn config_no_retry() -> ClientConfig {
    let mut cfg = ClientConfig::default();
    cfg.retry.max_attempts = 1;
    cfg
}

/// 启动一次性本地 mock：读取请求头后直接回写预先构造的原始响应字节。
fn start_raw(response: Vec<u8>) -> (String, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind test port");
    let port = listener.local_addr().expect("local addr").port();
    let handle = std::thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        // 读掉请求头（本 mock 不读请求体）。
        let mut buf = [0u8; 1024];
        let _ = stream.read(&mut buf);
        let _ = stream.write_all(&response);
        let _ = stream.flush();
    });
    (format!("http://127.0.0.1:{}", port), handle)
}

/// 构造 Content-Length 响应。
fn content_length_response(body: &[u8], declared_len: Option<usize>) -> Vec<u8> {
    let len = declared_len.unwrap_or(body.len());
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        len
    );
    let mut out = head.into_bytes();
    out.extend_from_slice(body);
    out
}

/// 构造 chunked 响应；每个元素为一个 chunk 的数据。
fn chunked_response(chunks: &[&[u8]]) -> Vec<u8> {
    let mut out =
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n".to_vec();
    for chunk in chunks {
        out.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
        out.extend_from_slice(chunk);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"0\r\n\r\n");
    out
}

#[test]
fn oversized_declared_content_length_rejected_before_body_read() {
    // 声明 100000 字节，实际只发 10 字节；max_body=100，应在读取声明长度时即拒绝。
    let body = b"0123456789".to_vec();
    let resp = content_length_response(&body, Some(100_000));
    let (url, _h) = start_raw(resp);

    let mut cfg = config_no_retry();
    cfg.max_body = 100;
    let client = Client::new(cfg);

    let err = client.get(&url).unwrap_err();
    assert_eq!(err.kind, ErrorKind::PayloadTooLarge);
}

#[test]
fn chunked_body_growing_past_limit_rejected_mid_stream() {
    // 两个各 60 字节的 chunk，累积 120 > max_body=100；第二个 chunk 进入前即应中止。
    let a = vec![b'a'; 60];
    let b = vec![b'b'; 60];
    let resp = chunked_response(&[&a, &b]);
    let (url, _h) = start_raw(resp);

    let mut cfg = config_no_retry();
    cfg.max_body = 100;
    let client = Client::new(cfg);

    let err = client.get(&url).unwrap_err();
    assert_eq!(err.kind, ErrorKind::PayloadTooLarge);
}

#[test]
fn body_exactly_at_limit_is_accepted() {
    // 正好等于 max_body：边界内允许。
    let body = vec![b'x'; 100];
    let resp = content_length_response(&body, None);
    let (url, _h) = start_raw(resp);

    let mut cfg = config_no_retry();
    cfg.max_body = 100;
    let client = Client::new(cfg);

    let resp = client.get(&url).unwrap();
    assert_eq!(resp.status, 200);
    assert_eq!(resp.body.len(), 100);
}

#[test]
fn body_one_byte_over_limit_rejected() {
    // Content-Length 声明 101 字节，max_body=100，应在读取阶段拒绝。
    let body = vec![b'x'; 101];
    let resp = content_length_response(&body, None);
    let (url, _h) = start_raw(resp);

    let mut cfg = config_no_retry();
    cfg.max_body = 100;
    let client = Client::new(cfg);

    let err = client.get(&url).unwrap_err();
    assert_eq!(err.kind, ErrorKind::PayloadTooLarge);
}

#[test]
fn normal_chunked_body_is_decoded() {
    // 回归：正常 chunked 响应按块拼接，正文完整可读。
    let resp = chunked_response(&[b"hello", b" ", b"world"]);
    let (url, _h) = start_raw(resp);

    let mut cfg = config_no_retry();
    cfg.max_body = 0; // 不限
    let client = Client::new(cfg);

    let resp = client.get(&url).unwrap();
    assert_eq!(resp.status, 200);
    assert_eq!(resp.text(), "hello world");
}

#[test]
fn chunked_body_exactly_at_limit_is_accepted() {
    // chunked 边界：累积正好等于 max_body，允许通过。
    let a = vec![b'a'; 40];
    let b = vec![b'b'; 60];
    let resp = chunked_response(&[&a, &b]);
    let (url, _h) = start_raw(resp);

    let mut cfg = config_no_retry();
    cfg.max_body = 100;
    let client = Client::new(cfg);

    let resp = client.get(&url).unwrap();
    assert_eq!(resp.status, 200);
    assert_eq!(resp.body.len(), 100);
}
