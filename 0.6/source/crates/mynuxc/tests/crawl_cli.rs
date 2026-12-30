//! `mynux crawl fetch` CLI 集成测试：本地回环服务器 + 关闭端口/非法 URL/4xx-5xx 负测。
//!
//! 不触公网；测试内自建临时 TCP 服务。CLI 内部调用 `mynux-crawl` 引擎，
//! 本层只做选项解析、错误映射与 HTTP 状态判定。

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::Command;
use std::sync::Arc;

fn mynux_exe() -> String {
    std::env::var("CARGO_BIN_EXE_mynux").expect("CARGO_BIN_EXE_mynux 未设置")
}

/// 启动一个返回固定状态码与响应体的本地回环服务，返回 base URL。
fn spawn_local_server(body: &'static str, status: u16) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind test port");
    let port = listener.local_addr().expect("local addr").port();
    let handle = std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            std::thread::spawn(move || {
                let _ = serve(&mut stream, body, status);
            });
        }
    });
    // 防止句柄被 drop；测试结束随进程退出。
    let _ = Arc::new(handle);
    format!("http://127.0.0.1:{}", port)
}

fn serve(stream: &mut std::net::TcpStream, body: &str, status: u16) -> std::io::Result<()> {
    let mut head = Vec::new();
    let mut buf = [0u8; 1024];
    while let Ok(n) = stream.read(&mut buf) {
        if n == 0 {
            break;
        }
        head.extend_from_slice(&buf[..n]);
        if let Some(pos) = head.windows(4).position(|w| w == b"\r\n\r\n") {
            head.truncate(pos + 4);
            break;
        }
    }
    let resp = format!(
        "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        status,
        reason(status),
        body.len(),
        body
    );
    stream.write_all(resp.as_bytes())?;
    stream.write_all(body.as_bytes())?;
    stream.flush()?;
    Ok(())
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        404 => "Not Found",
        500 => "Internal Server Error",
        _ => "Status",
    }
}

fn run_fetch(args: &[&str]) -> std::process::Output {
    Command::new(mynux_exe())
        .arg("crawl")
        .args(args)
        .output()
        .expect("运行 mynux crawl fetch")
}

#[test]
fn fetch_local_loopback_returns_body() {
    let base = spawn_local_server("hello-crawl-127", 200);
    let out = run_fetch(&["fetch", &format!("{}/hello", base)]);
    assert!(
        out.status.success(),
        "本地回环 fetch 应退出 0，stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("hello-crawl-127"),
        "stdout 缺响应体: {}",
        stdout
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("200"), "stderr 应含状态码: {}", stderr);
}

#[test]
fn fetch_out_writes_raw_body_to_file() {
    let base = spawn_local_server("file-body-xyz", 200);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir =
        std::env::temp_dir().join(format!("mynux-cli-crawl-{}-{}", std::process::id(), nanos));
    fs::create_dir_all(&dir).unwrap();
    let out_file = dir.join("body.txt");

    let out = run_fetch(&[
        "fetch",
        &format!("{}/body", base),
        "--out",
        out_file.to_str().unwrap(),
    ]);
    assert!(
        out.status.success(),
        "--out 路径应退出 0，stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.stdout.is_empty(),
        "--out 模式不应把 body 写到 stdout: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let body = fs::read_to_string(&out_file).unwrap();
    assert_eq!(body, "file-body-xyz");
}

#[test]
fn fetch_closed_port_reports_network_error() {
    // 绑定后立即释放，拿到一个无监听端口；连接应被拒。
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("local addr").port();
    drop(listener);

    let out = run_fetch(&["fetch", &format!("http://127.0.0.1:{}/", port)]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "连接被拒应退出 1，实际 {:?}",
        out.status.code()
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("mynux crawl:"),
        "stderr 缺错误前缀: {}",
        stderr
    );
}

#[test]
fn fetch_invalid_url_is_usage_error() {
    let out = run_fetch(&["fetch", "not-a-url"]);
    assert_eq!(
        out.status.code(),
        Some(2),
        "非法 URL 应退出 2，实际 {:?}",
        out.status.code()
    );
}

#[test]
fn fetch_http_404_is_nonzero_without_body_to_stdout() {
    let base = spawn_local_server("missing-page-body", 404);
    let out = run_fetch(&["fetch", &format!("{}/nope", base)]);
    assert_ne!(
        out.status.code(),
        Some(0),
        "404 响应应非零退出，实际 {:?}",
        out.status.code()
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.is_empty(), "404 响应体不应倒到 stdout: {}", stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("404"), "stderr 应含 404: {}", stderr);
    assert!(
        stderr.contains("mynux crawl:"),
        "stderr 缺错误前缀: {}",
        stderr
    );
}

#[test]
fn fetch_http_500_is_nonzero() {
    let base = spawn_local_server("boom-body", 500);
    let out = run_fetch(&["fetch", &format!("{}/boom", base)]);
    assert_ne!(
        out.status.code(),
        Some(0),
        "500 响应应非零退出，实际 {:?}",
        out.status.code()
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("500"), "stderr 应含 500: {}", stderr);
}

#[test]
fn fetch_help_prints_options_and_exit_codes() {
    let out = run_fetch(&["fetch", "--help"]);
    assert!(
        out.status.success(),
        "fetch --help 应退出 0，stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("fetch"), "帮助应含 fetch 用法: {}", stdout);
    assert!(
        stdout.contains("--max-bytes"),
        "帮助应含 --max-bytes: {}",
        stdout
    );
    assert!(stdout.contains("退出码"), "帮助应说明退出码: {}", stdout);
}

#[test]
fn crawl_help_lists_fetch() {
    let out = Command::new(mynux_exe())
        .args(["crawl", "--help"])
        .output()
        .expect("运行 mynux crawl --help");
    assert!(
        out.status.success(),
        "crawl --help 应退出 0，stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("fetch"), "帮助应列出 fetch: {}", stdout);
}

/// 启动按路径返回不同 HTML 的本地回环服务（含相对链接），用于多页编排测试。
fn spawn_link_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind link server");
    let port = listener.local_addr().expect("local addr").port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            std::thread::spawn(move || {
                let mut head = Vec::new();
                let mut buf = [0u8; 1024];
                while let Ok(n) = stream.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    head.extend_from_slice(&buf[..n]);
                    if head.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                let req = String::from_utf8_lossy(&head);
                let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                let body = match path.as_str() {
                    "/" => {
                        "<html><head><title>Home</title></head><body><h1>Home</h1><a href=\"/page2\">p2</a> <a href=\"/page3\">p3</a></body></html>"
                            .to_string()
                    }
                    "/page2" => {
                        "<html><head><title>PageTwo</title></head><body><h1>Second</h1><a href=\"/page3\">p3</a></body></html>"
                            .to_string()
                    }
                    "/page3" => {
                        "<html><head><title>PageThree</title></head><body><p>Third</p></body></html>"
                            .to_string()
                    }
                    _ => "missing".to_string(),
                };
                let status = if path == "/" || path.starts_with("/page") {
                    "200 OK"
                } else {
                    "404 Not Found"
                };
                let resp = format!(
                    "HTTP/1.1 {}\r\nContent-Length: {}\r\nConnection: close\r\nContent-Type: text/html\r\n\r\n{}",
                    status,
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            });
        }
    });
    format!("http://127.0.0.1:{}", port)
}

#[test]
fn crawl_direct_url_visits_multiple_pages() {
    let base = spawn_link_server();
    let out = run_fetch(&[&base, "--max-pages", "10", "--interval", "0"]);
    assert!(
        out.status.success(),
        "多页抓取应退出 0，stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let lines: Vec<&str> = stdout.lines().collect();
    assert!(
        lines.len() >= 2,
        "应抓取至少 2 页，实际 {}: {}",
        lines.len(),
        stdout
    );
    assert!(stdout.contains("Home"), "应含种子页标题: {}", stdout);
    assert!(
        stdout.contains("PageTwo") || stdout.contains("PageThree"),
        "应含子页: {}",
        stdout
    );
}

#[test]
fn crawl_direct_url_respects_max_pages() {
    let base = spawn_link_server();
    let out = run_fetch(&[
        &base,
        "--max-pages",
        "1",
        "--interval",
        "0",
        "--concurrency",
        "1",
    ]);
    assert!(out.status.success(), "rc={:?}", out.status.code());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        stdout.lines().count(),
        1,
        "--max-pages 1 应只输出 1 条记录: {}",
        stdout
    );
}

#[test]
fn crawl_direct_url_selector_extracts_text() {
    let base = spawn_link_server();
    let out = run_fetch(&[
        &base,
        "--max-pages",
        "2",
        "--interval",
        "0",
        "--selector",
        "h1",
    ]);
    assert!(out.status.success(), "rc={:?}", out.status.code());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("Home"),
        "selector 输出应含 h1 文本: {}",
        stdout
    );
}

#[test]
fn crawl_direct_url_bad_options_exit_2() {
    for args in [
        &["http://127.0.0.1:1/", "--max-pages", "0"][..],
        &["http://127.0.0.1:1/", "--max-pages", "abc"],
        &["http://127.0.0.1:1/", "--depth", "-1"],
        &["http://127.0.0.1:1/", "--concurrency", "0"],
        &["http://127.0.0.1:1/", "--selector", ""],
        &["http://127.0.0.1:1/", "--bogus-opt"],
        &["not-a-url"],
    ] {
        let out = run_fetch(args);
        assert_eq!(
            out.status.code(),
            Some(2),
            "参数 {:?} 应退出 2，实际 {:?}",
            args,
            out.status.code()
        );
    }
}
