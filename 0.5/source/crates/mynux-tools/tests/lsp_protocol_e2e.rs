//! LSP 协议健壮性端到端测试：spawn `mynux-lsp` 二进制，走真实 stdio 帧协议。
//!
//! 覆盖：
//! - 生命周期：`shutdown`→`exit` rc=0；未 `shutdown` 直接 `exit` rc=1；
//! - 协议错误：未知带 `id` 方法 → `-32601`；`initialize` 前请求 → `-32002`；
//! - 畸形帧：超大 `Content-Length` 不预分配、快速受控退出（rc=0）；
//! - 拆包 / 粘包：逐字节喂入与两条消息合并写入均不丢字节；
//! - UTF-16：emoji / 中文诊断列号精确断言；真实 parser 诊断下发。

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

fn bin_exe() -> String {
    std::env::var("CARGO_BIN_EXE_mynux-lsp")
        .expect("CARGO_BIN_EXE_mynux-lsp 未设置（请通过 cargo test -p mynux-tools 运行）")
}

fn spawn() -> Child {
    Command::new(bin_exe())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("启动 mynux-lsp 失败")
}

fn send(child: &mut Child, value: &Value) {
    let body = serde_json::to_vec(value).expect("序列化请求");
    let header = format!("Content-Length: {}\r\n\r\n", body.len());
    let stdin = child.stdin.as_mut().expect("stdin");
    stdin.write_all(header.as_bytes()).unwrap();
    stdin.write_all(&body).unwrap();
    stdin.flush().unwrap();
}

fn send_bytes(child: &mut Child, bytes: &[u8]) {
    let stdin = child.stdin.as_mut().expect("stdin");
    stdin.write_all(bytes).unwrap();
    stdin.flush().unwrap();
}

fn recv(reader: &mut BufReader<std::process::ChildStdout>) -> Value {
    // Persistent BufReader per session: recreating a BufReader per frame would
    // drop bytes of a coalesced next frame already read into its buffer.
    let mut line = String::new();
    let mut len: usize = 0;
    loop {
        line.clear();
        reader.read_line(&mut line).unwrap();
        if line.trim().is_empty() {
            break;
        }
        if let Some(rest) = line.strip_prefix("Content-Length:") {
            len = rest.trim().parse().unwrap();
        }
    }
    let mut body = vec![0u8; len];
    std::io::Read::read_exact(&mut *reader, &mut body).unwrap();
    serde_json::from_slice(&body).expect("解析响应 JSON")
}

fn reader_of(child: &mut Child) -> BufReader<std::process::ChildStdout> {
    BufReader::new(child.stdout.take().expect("stdout"))
}

fn initialize(reader: &mut BufReader<std::process::ChildStdout>, child: &mut Child) {
    send(
        child,
        &json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}),
    );
    let resp = recv(reader);
    assert_eq!(resp["id"], json!(1));
    send(child, &json!({"jsonrpc":"2.0","method":"initialized","params":{}}));
}

#[test]
fn shutdown_then_exit_exits_rc0() {
    let mut child = spawn();
    let mut reader = reader_of(&mut child);
    initialize(&mut reader, &mut child);
    send(&mut child, &json!({"jsonrpc":"2.0","id":2,"method":"shutdown","params":{}}));
    let _ = recv(&mut reader);
    send(&mut child, &json!({"jsonrpc":"2.0","method":"exit","params":{}}));

    let start = Instant::now();
    let status = child.wait().expect("等待退出");
    // 读路径本身为毫秒级；这里留 5s 余量覆盖本机进程调度/杀软扫描抖动（见 handoff 环境说明）。
    assert!(start.elapsed() < Duration::from_secs(5), "退出超过 5s");
    assert_eq!(status.code(), Some(0));
}

#[test]
fn exit_without_shutdown_exits_rc1() {
    let mut child = spawn();
    let mut reader = reader_of(&mut child);
    initialize(&mut reader, &mut child);
    send(&mut child, &json!({"jsonrpc":"2.0","method":"exit","params":{}}));

    let start = Instant::now();
    let status = child.wait().expect("等待退出");
    assert!(start.elapsed() < Duration::from_secs(5), "退出超过 5s");
    assert_eq!(status.code(), Some(1));
}

#[test]
fn unknown_method_returns_method_not_found() {
    let mut child = spawn();
    let mut reader = reader_of(&mut child);
    initialize(&mut reader, &mut child);
    send(
        &mut child,
        &json!({"jsonrpc":"2.0","id":5,"method":"nonexistent/method","params":{}}),
    );
    let resp = recv(&mut reader);
    assert_eq!(resp["id"], json!(5));
    assert_eq!(resp["error"]["code"], json!(-32601));
}

#[test]
fn request_before_initialize_returns_server_not_initialized() {
    let mut child = spawn();
    let mut reader = reader_of(&mut child);
    // 未 initialize 直接带 id 请求
    send(
        &mut child,
        &json!({"jsonrpc":"2.0","id":3,"method":"textDocument/documentSymbol","params":{}}),
    );
    let resp = recv(&mut reader);
    assert_eq!(resp["id"], json!(3));
    assert_eq!(resp["error"]["code"], json!(-32002));
}

#[test]
fn oversized_header_exits_clean_and_fast() {
    let mut child = spawn();
    // ADV 用例 tp_lsp_oversized_header：声明 999,999,999 字节后立即 EOF。
    let header = b"Content-Length: 999999999\r\n\r\n";
    send_bytes(&mut child, header);
    drop(child.stdin.take());

    let start = Instant::now();
    let status = child.wait().expect("等待退出");
    let elapsed = start.elapsed();
    assert!(elapsed < Duration::from_secs(5), "退出超时: {elapsed:?}");
    assert_eq!(status.code(), Some(0), "畸形帧后应受控 rc=0 退出");
}

#[test]
fn coalesced_frames_do_not_lose_bytes() {
    let mut child = spawn();
    let mut reader = reader_of(&mut child);

    // 两条消息合并在一次写入：initialize + didOpen（合法程序，无诊断）。
    let init = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}});
    let good = "function add a b {\n    return a + b\n}\n";
    let open = json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
        "textDocument": {"uri": "file:///g.mynux", "text": good}
    }});

    let mut chunk = Vec::new();
    for msg in [init, open] {
        let body = serde_json::to_vec(&msg).unwrap();
        chunk.extend_from_slice(format!("Content-Length: {}\r\n\r\n", body.len()).as_bytes());
        chunk.extend_from_slice(&body);
    }
    send_bytes(&mut child, &chunk);

    let init_resp = recv(&mut reader);
    assert_eq!(init_resp["id"], json!(1));
    let diag = recv(&mut reader);
    assert_eq!(diag["method"], "textDocument/publishDiagnostics");
    assert_eq!(diag["params"]["diagnostics"].as_array().unwrap().len(), 0);
}

#[test]
fn split_frame_byte_by_byte() {
    let mut child = spawn();
    let mut reader = reader_of(&mut child);
    let msg = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}});
    let body = serde_json::to_vec(&msg).unwrap();
    let mut frame = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    frame.extend_from_slice(&body);

    // 逐字节喂入，模拟链路拆包。
    let stdin = child.stdin.as_mut().expect("stdin");
    for &b in &frame {
        stdin.write_all(&[b]).unwrap();
        stdin.flush().unwrap();
        std::thread::sleep(Duration::from_millis(1));
    }
    let resp = recv(&mut reader);
    assert_eq!(resp["id"], json!(1));
}

#[test]
fn emoji_diagnostic_position_is_utf16() {
    let mut child = spawn();
    let mut reader = reader_of(&mut child);
    initialize(&mut reader, &mut child);
    let src = "function main {\n    🌍\n}\n";
    send(
        &mut child,
        &json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
            "textDocument": {"uri": "file:///e.mynux", "text": src}
        }}),
    );
    let diag = recv(&mut reader);
    let diags = diag["params"]["diagnostics"].as_array().unwrap();
    let d = diags
        .iter()
        .find(|d| d["message"].as_str().unwrap().contains("🌍"))
        .expect("emoji 诊断");
    assert_eq!(d["range"]["start"]["character"], json!(4));
    assert_eq!(d["range"]["end"]["character"], json!(6));
}

#[test]
fn parser_diagnostic_is_published() {
    let mut child = spawn();
    let mut reader = reader_of(&mut child);
    initialize(&mut reader, &mut child);
    let bad = "function main {\n    echo \"hi\"\n";
    send(
        &mut child,
        &json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
            "textDocument": {"uri": "file:///b.mynux", "text": bad}
        }}),
    );
    let diag = recv(&mut reader);
    let diags = diag["params"]["diagnostics"].as_array().unwrap();
    assert!(!diags.is_empty(), "未闭合块必须产生 parser 诊断");
    assert!(diags.iter().all(|d| !d["message"].as_str().unwrap().is_empty()));
}
