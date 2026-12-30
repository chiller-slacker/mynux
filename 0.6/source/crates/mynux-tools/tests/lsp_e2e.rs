//! LSP 服务端到端测试：spawn `mynux-lsp` 二进制，走真实 Content-Length 帧。
//!
//! 覆盖：initialize/initialized/shutdown/exit 生命周期、didOpen/didChange 同步、
//! 真实 parser 诊断（正例无诊断、负例诊断位置/消息）、documentSymbol 与 hover。

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};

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

const GOOD_SRC: &str = r#"function add a b {
    return a + b
}

function main {
    let x 3
    echo "x:" $x
}
"#;

const BAD_SRC: &str = r#"function main {
    echo "hi"
"#;

#[test]
fn lifecycle_and_diagnostics_and_symbols() {
    let mut child = spawn();

    // initialize
    send(
        &mut child,
        &json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}),
    );
    let resp = recv(&mut child);
    assert_eq!(resp["id"], json!(1));
    assert_eq!(
        resp["result"]["capabilities"]["documentSymbolProvider"],
        json!(true)
    );
    assert_eq!(resp["result"]["capabilities"]["hoverProvider"], json!(true));

    // initialized 通知
    send(
        &mut child,
        &json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
    );

    // didOpen 正例：无诊断
    send(
        &mut child,
        &json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
            "textDocument": {"uri": "file:///good.mynux", "text": GOOD_SRC}
        }}),
    );
    let diag = recv(&mut child);
    assert_eq!(diag["method"], "textDocument/publishDiagnostics");
    assert_eq!(diag["params"]["diagnostics"].as_array().unwrap().len(), 0);

    // documentSymbol：两个函数
    send(
        &mut child,
        &json!({"jsonrpc":"2.0","id":2,"method":"textDocument/documentSymbol",
            "params":{"textDocument":{"uri":"file:///good.mynux"}}}),
    );
    let sym = recv(&mut child);
    let symbols = sym["result"].as_array().expect("symbol 数组");
    let names: Vec<&str> = symbols
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"add"));
    assert!(names.contains(&"main"));
    for s in symbols {
        assert_eq!(s["kind"], json!(12));
    }

    // hover：落在 main 定义行（第 5 行，0-based 4）
    send(
        &mut child,
        &json!({"jsonrpc":"2.0","id":3,"method":"textDocument/hover",
            "params":{"textDocument":{"uri":"file:///good.mynux"},"position":{"line":4,"character":2}}}),
    );
    let hover = recv(&mut child);
    let contents = hover["result"]["contents"]["value"]
        .as_str()
        .expect("hover 内容");
    assert!(contents.contains("main"));

    // didChange 负例：诊断位置 / 消息真实来自 parser
    send(
        &mut child,
        &json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
            "textDocument": {"uri": "file:///good.mynux"},
            "contentChanges": [{"text": BAD_SRC}]
        }}),
    );
    let diag = recv(&mut child);
    let diagnostics = diag["params"]["diagnostics"].as_array().unwrap();
    assert!(!diagnostics.is_empty(), "坏程序必须产生 parser 诊断");
    let d = &diagnostics[0];
    assert!(d["message"].as_str().unwrap().len() > 0);
    let start = &d["range"]["start"];
    assert!(start["line"].as_u64().unwrap() < 100);
    assert!(start["character"].as_u64().unwrap() < 100);

    // shutdown / exit
    send(
        &mut child,
        &json!({"jsonrpc":"2.0","id":4,"method":"shutdown","params":{}}),
    );
    let _ = recv(&mut child);
    send(
        &mut child,
        &json!({"jsonrpc":"2.0","method":"exit","params":{}}),
    );

    child.wait().expect("等待 mynux-lsp 退出");
}
