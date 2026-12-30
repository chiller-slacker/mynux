//! DAP 风格调试协议健壮性端到端测试：spawn `mynux-dbg` 二进制。
//!
//! 覆盖：超大 `Content-Length` 受控退出（与 LSP 共用 `frame::read_frame`）；
//! 未知命令返回格式正确的失败响应，不崩溃。

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

fn bin_exe() -> String {
    std::env::var("CARGO_BIN_EXE_mynux-dbg")
        .expect("CARGO_BIN_EXE_mynux-dbg 未设置（请通过 cargo test -p mynux-tools 运行）")
}

fn spawn() -> Child {
    Command::new(bin_exe())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("启动 mynux-dbg 失败")
}

fn send(child: &mut Child, value: &Value) {
    let body = serde_json::to_vec(value).expect("序列化请求");
    let header = format!("Content-Length: {}\r\n\r\n", body.len());
    let stdin = child.stdin.as_mut().expect("stdin");
    stdin.write_all(header.as_bytes()).unwrap();
    stdin.write_all(&body).unwrap();
    stdin.flush().unwrap();
}

fn recv(child: &mut Child) -> Value {
    let stdout = child.stdout.as_mut().expect("stdout");
    let mut reader = BufReader::new(stdout);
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
    std::io::Read::read_exact(&mut reader, &mut body).unwrap();
    serde_json::from_slice(&body).expect("解析响应 JSON")
}

#[test]
fn oversized_header_exits_clean_and_fast() {
    let mut child = spawn();
    let header = b"Content-Length: 999999999\r\n\r\n";
    let stdin = child.stdin.as_mut().expect("stdin");
    stdin.write_all(header).unwrap();
    stdin.flush().unwrap();
    drop(child.stdin.take());

    let start = Instant::now();
    let status = child.wait().expect("等待退出");
    assert!(start.elapsed() < Duration::from_secs(5), "退出超时");
    assert_eq!(status.code(), Some(0), "畸形帧后应受控 rc=0 退出");
}

#[test]
fn unknown_command_returns_error_response() {
    let mut child = spawn();
    send(
        &mut child,
        &json!({"seq":1,"type":"request","command":"initialize","arguments":{}}),
    );
    let resp = recv(&mut child);
    assert_eq!(resp["type"], "response");
    assert_eq!(resp["success"], json!(true));

    send(
        &mut child,
        &json!({"seq":2,"type":"request","command":"noSuchCommand","arguments":{}}),
    );
    let resp = recv(&mut child);
    assert_eq!(resp["type"], "response");
    assert_eq!(resp["command"], "noSuchCommand");
    assert_eq!(resp["request_seq"], json!(2));
    assert_eq!(resp["success"], json!(false));
    assert!(resp["message"].as_str().unwrap().len() > 0);
}
