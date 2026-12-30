//! 一次业务调用只发一次 HTTP 请求（防回退/重试路径重复请求）。
//!
//! 说明：native JIT 仅注册 echo/panic/type_error/depth/step_tick  trampoline，
//! 不含 std.crawl / std.net / 文件 / 进程等副作用 host 函数；`mynux native`
//! 先 `compile_once` 纯编译（无任何副作用），子集外 `Unsupported` 才回退 tree
//! 解释执行一次。本测试在爬虫适配层侧证明：一次 `fetch` 对回环 mock 只产生
//! 一条业务请求。

use mynux_crawl::{Client, ClientConfig};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

fn start_counting_server(hits: Arc<AtomicUsize>) -> (String, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind test port");
    let port = listener.local_addr().expect("local addr").port();
    let handle = std::thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        hits.fetch_add(1, Ordering::SeqCst);
        let mut head = [0u8; 1024];
        let _ = stream.read(&mut head);
        let body = b"once";
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(resp.as_bytes());
        let _ = stream.write_all(body);
        let _ = stream.flush();
    });
    (format!("http://127.0.0.1:{}", port), handle)
}

#[test]
fn single_fetch_issues_single_request() {
    let hits = Arc::new(AtomicUsize::new(0));
    let (url, handle) = start_counting_server(hits.clone());

    let mut cfg = ClientConfig::default();
    cfg.retry.max_attempts = 1;
    let client = Client::new(cfg);

    let resp = client.get(&url).expect("单次 fetch 成功");
    assert_eq!(resp.text(), "once");
    let _ = handle.join();

    assert_eq!(hits.load(Ordering::SeqCst), 1, "一次 fetch 只能发一条请求");
}

#[test]
fn two_explicit_fetches_issue_two_requests() {
    let hits = Arc::new(AtomicUsize::new(0));
    // 同一端口接受两次连接：spawn 循环服务。
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind test port");
    let port = listener.local_addr().expect("local addr").port();
    let hits2 = hits.clone();
    let handle = std::thread::spawn(move || {
        for _ in 0..2 {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            hits2.fetch_add(1, Ordering::SeqCst);
            let mut head = [0u8; 1024];
            let _ = stream.read(&mut head);
            let body = b"x";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.write_all(body);
            let _ = stream.flush();
        }
    });

    let mut cfg = ClientConfig::default();
    cfg.retry.max_attempts = 1;
    let client = Client::new(cfg);
    let url = format!("http://127.0.0.1:{}/", port);
    let _ = client.get(&url).expect("第一次");
    let _ = client.get(&url).expect("第二次");
    let _ = handle.join();

    assert_eq!(hits.load(Ordering::SeqCst), 2, "两次显式 fetch 各一条请求");
}
