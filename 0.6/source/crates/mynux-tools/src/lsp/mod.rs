//! LSP（Language Server Protocol）服务，JSON-RPC over stdio。
//!
//! 分帧复用 [`crate::protocol::frame`]。本波实现：
//!
//! - 生命周期：`initialize` / `initialized` / `shutdown` / `exit`；
//!   `shutdown` 后 `exit` 以 rc=0 退出；未 `shutdown` 直接 `exit` 以 rc=1 退出；
//!   `initialize` 之前收到的请求返回 `-32002`；未知带 `id` 方法返回 `-32601`；
//! - 文档同步：`textDocument/didOpen` / `didChange`（全量 syncKind=1）/ `didClose`；
//! - 真实诊断：复用 `mynux-parser::parse_program` 解析，叠加 parser 静态检查
//!   （`static_check_program`）与 resolver 借用检查（`borrow_check`），诊断位置按
//!   **UTF-16 code unit** 列号映射；
//! - `textDocument/documentSymbol`：基于共同 AST 的函数 / 类符号表；
//! - `textDocument/hover`：光标落在函数定义上时返回签名文本。
//!
//! 未引入第三方 LSP 库；JSON-RPC 帧按协议手写。

use std::collections::HashMap;

use mynux_ast::{FunctionDef, Span, Stmt};
use mynux_parser::{parse_program, static_check_program};
use mynux_resolver::borrow_check;
use serde_json::{json, Value};

use crate::protocol::frame;

const SERVER_NAME: &str = "mynux-lsp";
const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// JSON-RPC 错误码：方法未找到（LSP/JSON-RPC 标准）。
const ERR_METHOD_NOT_FOUND: i64 = -32601;
/// JSON-RPC 错误码：服务端尚未完成初始化（LSP 规范 -32002）。
const ERR_SERVER_NOT_INITIALIZED: i64 = -32002;

#[derive(Clone, Debug, Default)]
pub struct LspServer {
    docs: HashMap<String, String>,
    shutdown: bool,
    initialized: bool,
    /// 收到 `exit` 通知后记录的退出码；`None` 表示尚未收到 `exit`。
    exit_code: Option<i32>,
}

impl LspServer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_shutdown(&self) -> bool {
        self.shutdown
    }

    /// 收到 `exit` 后应使用的进程退出码；`None` 表示主循环尚未被 `exit` 终止。
    pub fn exit_code(&self) -> Option<i32> {
        self.exit_code
    }

    /// 处理一条 JSON-RPC 消息，返回需要写回的响应 / 通知序列。
    pub fn handle(&mut self, msg: &Value) -> Vec<Value> {
        let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
        let id = msg.get("id").cloned();
        let params = msg.get("params").cloned().unwrap_or(Value::Null);

        // `exit` 是通知：按 LSP 规范，未 shutdown 直接退出 rc=1，否则 rc=0。
        if method == "exit" {
            self.exit_code = Some(if self.shutdown { 0 } else { 1 });
            return Vec::new();
        }

        if method == "initialize" {
            self.initialized = true;
            return self.respond(
                id,
                json!({
                    "capabilities": {
                        "textDocumentSync": 1,
                        "documentSymbolProvider": true,
                        "hoverProvider": true,
                    },
                    "serverInfo": { "name": SERVER_NAME, "version": SERVER_VERSION },
                }),
            );
        }

        // `initialize` 之前的其他请求：规范要求 -32002；通知不回复。
        if !self.initialized {
            if let Some(id) = id {
                return self.respond_error(
                    id,
                    ERR_SERVER_NOT_INITIALIZED,
                    "Server not initialized: send 'initialize' first".to_string(),
                );
            }
            return Vec::new();
        }

        match method {
            "initialized" => Vec::new(),
            "shutdown" => {
                self.shutdown = true;
                self.respond(id, Value::Null)
            }
            "textDocument/didOpen" => self.did_open(&params),
            "textDocument/didChange" => self.did_change(&params),
            "textDocument/didClose" => self.did_close(&params),
            "textDocument/documentSymbol" => self.document_symbol(&params, id),
            "textDocument/hover" => self.hover(&params, id),
            other => {
                if let Some(id) = id {
                    self.respond_error(
                        id,
                        ERR_METHOD_NOT_FOUND,
                        format!("Method not found: '{other}'"),
                    )
                } else {
                    // 未知通知：不回复、不崩溃。
                    Vec::new()
                }
            }
        }
    }

    // ------------------------------------------------------------------
    // 文档同步
    // ------------------------------------------------------------------

    fn did_open(&mut self, params: &Value) -> Vec<Value> {
        let Some(doc) = params.get("textDocument") else {
            return Vec::new();
        };
        let uri = doc
            .get("uri")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let text = doc
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        self.docs.insert(uri.clone(), text);
        self.publish_diagnostics(&uri)
    }

    fn did_change(&mut self, params: &Value) -> Vec<Value> {
        let Some(doc) = params.get("textDocument") else {
            return Vec::new();
        };
        let uri = doc
            .get("uri")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        // 全量同步（syncKind=1）：取最后一个变更的文本整体替换；本波不做增量合并。
        let text = params
            .get("contentChanges")
            .and_then(Value::as_array)
            .and_then(|arr| arr.last())
            .and_then(|c| c.get("text"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        self.docs.insert(uri.clone(), text);
        self.publish_diagnostics(&uri)
    }

    fn did_close(&mut self, params: &Value) -> Vec<Value> {
        let Some(doc) = params.get("textDocument") else {
            return Vec::new();
        };
        let uri = doc
            .get("uri")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        self.docs.remove(&uri);
        vec![json!({
            "jsonrpc": "2.0",
            "method": "textDocument/publishDiagnostics",
            "params": { "uri": uri, "diagnostics": [] },
        })]
    }

    fn publish_diagnostics(&mut self, uri: &str) -> Vec<Value> {
        let Some(text) = self.docs.get(uri).cloned() else {
            return Vec::new();
        };
        let mut diagnostics: Vec<Value> = Vec::new();
        match parse_program(&text) {
            Ok(program) => {
                for d in static_check_program(&program) {
                    // Only real errors are severity=1: warnings (e.g. a literal
                    // return type mismatch that `run` may catch) must not paint
                    // the file red in editors.
                    let severity = match d.severity {
                        mynux_parser::StaticSeverity::Error => 1,
                        mynux_parser::StaticSeverity::Warning => 2,
                    };
                    diagnostics.push(diagnostic_json(
                        &format!("[{}] {}", d.code(), d.message),
                        &text,
                        d.span,
                        severity,
                        "mynux-parser/static",
                    ));
                }
                for d in borrow_check(&program) {
                    diagnostics.push(diagnostic_json(
                        &d.message,
                        &text,
                        d.span,
                        2,
                        "mynux-resolver/borrow",
                    ));
                }
            }
            Err(errs) => {
                for e in errs {
                    diagnostics.push(diagnostic_json(
                        &e.message,
                        &text,
                        e.span,
                        1,
                        "mynux-parser",
                    ));
                }
            }
        }
        vec![json!({
            "jsonrpc": "2.0",
            "method": "textDocument/publishDiagnostics",
            "params": { "uri": uri, "diagnostics": diagnostics },
        })]
    }

    // ------------------------------------------------------------------
    // documentSymbol
    // ------------------------------------------------------------------

    fn document_symbol(&mut self, params: &Value, id: Option<Value>) -> Vec<Value> {
        let uri = params
            .get("textDocument")
            .and_then(|d| d.get("uri"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let Some(text) = self.docs.get(uri).cloned() else {
            return self.respond(id, json!([]));
        };
        let symbols = match parse_program(&text) {
            Ok(program) => program
                .items
                .iter()
                .filter_map(|s| stmt_symbol(s, &text))
                .collect(),
            Err(_) => Vec::new(),
        };
        self.respond(id, json!(symbols))
    }

    fn hover(&mut self, params: &Value, id: Option<Value>) -> Vec<Value> {
        let uri = params
            .get("textDocument")
            .and_then(|d| d.get("uri"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let line = params
            .get("position")
            .and_then(|p| p.get("line"))
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32
            + 1;
        let Some(text) = self.docs.get(uri).cloned() else {
            return self.respond(id, Value::Null);
        };
        let Ok(program) = parse_program(&text) else {
            return self.respond(id, Value::Null);
        };
        let found = program
            .items
            .iter()
            .filter_map(|s| match s {
                Stmt::Function(f) => Some(f),
                _ => None,
            })
            .find(|f| f.span.line == line);
        let Some(f) = found else {
            return self.respond(id, Value::Null);
        };
        let contents = format_signature(f);
        self.respond(
            id,
            json!({ "contents": { "kind": "markdown", "value": contents } }),
        )
    }

    // ------------------------------------------------------------------
    // 消息构造
    // ------------------------------------------------------------------

    fn respond(&mut self, id: Option<Value>, result: Value) -> Vec<Value> {
        let Some(id) = id else { return Vec::new() };
        vec![json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": result,
        })]
    }

    fn respond_error(&mut self, id: Value, code: i64, message: String) -> Vec<Value> {
        vec![json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": code, "message": message },
        })]
    }

    pub fn write_responses<W: std::io::Write>(
        &mut self,
        w: &mut W,
        responses: Vec<Value>,
    ) -> std::io::Result<()> {
        for resp in responses {
            let body = serde_json::to_vec(&resp)?;
            frame::write_frame(w, &body)?;
        }
        Ok(())
    }

    pub fn read_request<R: std::io::BufRead>(r: &mut R) -> Option<Value> {
        match frame::read_frame(r) {
            Ok(bytes) => serde_json::from_slice::<Value>(&bytes).ok(),
            Err(_) => None,
        }
    }
}

// ----------------------------------------------------------------------
// 符号表
// ----------------------------------------------------------------------

fn stmt_symbol(stmt: &Stmt, src: &str) -> Option<Value> {
    match stmt {
        Stmt::Function(f) => Some(function_symbol(f, src)),
        Stmt::Class(c) => Some(json!({
            "name": c.name,
            "kind": 5,
            "range": span_range(src, &c.span),
            "selectionRange": span_range(src, &c.span),
            "detail": "class",
            "children": c.methods.iter().map(|m| function_symbol(m, src)).collect::<Vec<_>>(),
        })),
        _ => None,
    }
}

fn function_symbol(f: &FunctionDef, src: &str) -> Value {
    let params = f
        .params
        .iter()
        .map(|p| p.name.clone())
        .collect::<Vec<_>>()
        .join(", ");
    json!({
        "name": f.name,
        "kind": 12,
        "range": span_range(src, &f.span),
        "selectionRange": span_range(src, &f.span),
        "detail": format!("({})", params),
    })
}

/// Real Mynux declaration syntax: `function foo a:Int b:Int returns:Int`.
/// No parentheses or commas — the parenthesis/comma form the hover used to
/// print does not parse, so it misled every editor user.
fn format_signature(f: &FunctionDef) -> String {
    let mut sig = String::from("function ");
    sig.push_str(&f.name);
    if !f.type_params.is_empty() {
        sig.push('<');
        let names: Vec<&str> = f.type_params.iter().map(|p| p.name.as_str()).collect();
        sig.push_str(&names.join(", "));
        sig.push('>');
    }
    for p in &f.params {
        sig.push(' ');
        sig.push_str(&p.name);
        if let Some(ty) = &p.ty {
            sig.push(':');
            sig.push_str(ty);
        }
    }
    if let Some(ret) = &f.returns {
        sig.push_str(" returns:");
        sig.push_str(ret);
    }
    format!("`{}`", sig)
}

// ----------------------------------------------------------------------
// 位置映射（UTF-16 code units）
// ----------------------------------------------------------------------

/// 每行在源码中的字节起始偏移（按 `\n` 分行）。
fn line_starts(src: &str) -> Vec<usize> {
    let mut starts = vec![0usize];
    for (i, b) in src.bytes().enumerate() {
        if b == b'\n' {
            starts.push(i + 1);
        }
    }
    starts
}

/// 行内字节偏移 -> UTF-16 code unit 列号：BMP 字符 1 单元，增补平面字符 2 单元。
fn utf16_col(line: &str, byte_offset: usize) -> u64 {
    line.char_indices()
        .take_while(|(i, _)| *i < byte_offset)
        .map(|(_, c)| c.len_utf16() as u64)
        .sum()
}

/// 将 AST `Span` 映射为 LSP `Range`（0-based，UTF-16 code unit 列号）。
fn span_range(src: &str, span: &Span) -> Value {
    let line_idx = span.line.saturating_sub(1) as usize;
    let starts = line_starts(src);
    let line_start = starts.get(line_idx).copied().unwrap_or(0);
    let line_text = src.split('\n').nth(line_idx).unwrap_or("");

    // 兼容未填充字节偏移的旧 span：退回 1-based 列号。
    let (start_off, end_off) = if span.start == 0 && span.end == 0 {
        (span.col.saturating_sub(1) as usize, span.col as usize)
    } else {
        (
            span.start.saturating_sub(line_start),
            span.end.saturating_sub(line_start),
        )
    };

    let start_col = utf16_col(line_text, start_off);
    let mut end_col = utf16_col(line_text, end_off);
    if end_col <= start_col {
        end_col = start_col + 1;
    }
    json!({
        "start": { "line": line_idx as u64, "character": start_col },
        "end": { "line": line_idx as u64, "character": end_col },
    })
}

fn diagnostic_json(message: &str, src: &str, span: Span, severity: u64, source: &str) -> Value {
    json!({
        "severity": severity,
        "range": span_range(src, &span),
        "message": message,
        "source": source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_column_chinese_and_emoji() {
        // 行：`let 你好🌍 = 1`
        // 字节偏移：`let ` = 4；`你`(3B) `好`(3B) `🌍`(4B)；
        // UTF-16：`你`=1, `好`=1, `🌍`=2。
        let line = "let 你好🌍 = 1";
        // `let ` 之后第一个字符 `你` 起点列 = 4。
        assert_eq!(utf16_col(line, 4), 4);
        // `你好` 之后（字节 10）：列 4 + 1 + 1 = 6。
        assert_eq!(utf16_col(line, 10), 6);
        // `🌍` 之后（字节 14）：列 6 + 2 = 8。
        assert_eq!(utf16_col(line, 14), 8);
    }

    #[test]
    fn pre_initialize_request_gets_32002() {
        let mut server = LspServer::new();
        let resp = server.handle(&json!({
            "jsonrpc": "2.0", "id": 7, "method": "textDocument/didOpen",
            "params": {}
        }));
        let err = resp[0]["error"].clone();
        assert_eq!(err["code"], json!(ERR_SERVER_NOT_INITIALIZED));
        assert_eq!(resp[0]["id"], json!(7));
    }

    #[test]
    fn unknown_request_gets_32601() {
        let mut server = LspServer::new();
        server.handle(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}));
        let resp = server.handle(&json!({
            "jsonrpc": "2.0", "id": 9, "method": "nonexistent/method", "params": {}
        }));
        let err = resp[0]["error"].clone();
        assert_eq!(err["code"], json!(ERR_METHOD_NOT_FOUND));
        assert_eq!(resp[0]["id"], json!(9));
    }

    #[test]
    fn oversized_header_read_request_is_none_fast() {
        // 分配前校验失败：read_frame Err → read_request None，不做第二次读取。
        let bytes = b"Content-Length: 999999999\r\n\r\n";
        let mut cur = std::io::Cursor::new(&bytes[..]);
        assert!(LspServer::read_request(&mut cur).is_none());
    }

    #[test]
    fn eof_read_request_is_none() {
        let mut cur = std::io::Cursor::new(b"");
        assert!(LspServer::read_request(&mut cur).is_none());
    }

    #[test]
    fn emoji_diagnostic_range_uses_utf16_surrogate_pair() {
        let mut server = LspServer::new();
        server.handle(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}));
        let src = "function main {\n    🌍\n}\n";
        let out = server.handle(&json!({
            "jsonrpc":"2.0","method":"textDocument/didOpen",
            "params":{"textDocument":{"uri":"file:///e.mynux","text":src}}
        }));
        let diags = out[0]["params"]["diagnostics"].as_array().unwrap();
        let d = diags
            .iter()
            .find(|d| d["message"].as_str().unwrap().contains("🌍"))
            .expect("emoji 位置诊断");
        // 行首 4 个空格；emoji 起点列 4，增补平面字符占 2 个 UTF-16 单元（end=6）。
        assert_eq!(d["range"]["start"]["character"], json!(4));
        assert_eq!(d["range"]["end"]["character"], json!(6));
    }

    #[test]
    fn chinese_diagnostic_range_uses_utf16_code_units() {
        let mut server = LspServer::new();
        server.handle(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}));
        let src = "function main {\n    let 你好 = 🌍\n}\n";
        let out = server.handle(&json!({
            "jsonrpc":"2.0","method":"textDocument/didOpen",
            "params":{"textDocument":{"uri":"file:///c.mynux","text":src}}
        }));
        let diags = out[0]["params"]["diagnostics"].as_array().unwrap();
        let d = diags
            .iter()
            .find(|d| d["message"].as_str().unwrap().contains("let 值无效"))
            .expect("中文行内诊断");
        // 4 空格 + `let`(3) + 空格 + 你(1) + 好(1) + 空格 = 11（0-based）；`=` 单列。
        assert_eq!(d["range"]["start"]["character"], json!(11));
        assert_eq!(d["range"]["end"]["character"], json!(12));
    }

    #[test]
    fn static_and_borrow_diagnostics_are_reported() {
        let mut server = LspServer::new();
        server.handle(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}));

        // resolver 借用检查：const 重赋值
        let borrow_src = "function main {\n    const a 1\n    set a 2\n}\n";
        let out = server.handle(&json!({
            "jsonrpc":"2.0","method":"textDocument/didOpen",
            "params":{"textDocument":{"uri":"file:///b.mynux","text":borrow_src}}
        }));
        let diags = out[0]["params"]["diagnostics"].as_array().unwrap();
        assert!(diags.iter().any(|d| d["source"] == "mynux-resolver/borrow"));

        // parser 静态检查：声明返回类型但缺 return。用**非空**函数体，
        // 因为空函数体是有意无操作（见 docs/总体大纲 11 节）。
        let static_src = "function f x:Int returns:Int {\n    echo $x\n}\n";
        let out = server.handle(&json!({
            "jsonrpc":"2.0","method":"textDocument/didOpen",
            "params":{"textDocument":{"uri":"file:///s.mynux","text":static_src}}
        }));
        let diags = out[0]["params"]["diagnostics"].as_array().unwrap();
        assert!(diags.iter().any(|d| d["source"] == "mynux-parser/static"));
    }

    #[test]
    fn hover_signature_uses_real_mynux_syntax() {
        let mut server = LspServer::new();
        server.handle(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}));
        let src = "function foo a:Int b:Int returns:Int {\n    return a + b\n}\n";
        server.handle(&json!({
            "jsonrpc":"2.0","method":"textDocument/didOpen",
            "params":{"textDocument":{"uri":"file:///h.mynux","text":src}}
        }));
        let out = server.handle(&json!({
            "jsonrpc":"2.0","id":2,"method":"textDocument/hover",
            "params":{"textDocument":{"uri":"file:///h.mynux"},"position":{"line":0,"character":10}}
        }));
        let value = out[0]["result"]["contents"]["value"].as_str().unwrap();
        assert_eq!(value, "`function foo a:Int b:Int returns:Int`");
        assert!(!value.contains('('), "签名不应使用括号调用形式: {value}");
        assert!(!value.contains(','), "签名不应使用逗号: {value}");
    }

    #[test]
    fn interface_method_signature_is_not_an_error() {
        let mut server = LspServer::new();
        server.handle(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}));
        let src = "interface Named {\n    method name returns:Text\n}\n";
        let out = server.handle(&json!({
            "jsonrpc":"2.0","method":"textDocument/didOpen",
            "params":{"textDocument":{"uri":"file:///i.mynux","text":src}}
        }));
        let diags = out[0]["params"]["diagnostics"].as_array().unwrap();
        assert!(
            !diags.iter().any(|d| d["severity"] == json!(1)),
            "接口方法签名不应作为错误诊断: {diags:?}"
        );
    }

    #[test]
    fn warning_severity_is_two_not_one() {
        let mut server = LspServer::new();
        server.handle(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}));
        // Literal return type mismatch is a runtime catchable error: warning only.
        let src =
            "function f returns:Text {\n    return 1\n}\nfunction main {\n    echo \"x\"\n}\n";
        let out = server.handle(&json!({
            "jsonrpc":"2.0","method":"textDocument/didOpen",
            "params":{"textDocument":{"uri":"file:///w.mynux","text":src}}
        }));
        let diags = out[0]["params"]["diagnostics"].as_array().unwrap();
        let d = diags
            .iter()
            .find(|d| d["message"].as_str().unwrap().contains("E1202"))
            .expect("返回类型不符诊断");
        assert_eq!(d["severity"], json!(2));
    }

    #[test]
    fn exit_without_shutdown_code_1_and_shutdown_code_0() {
        let mut server = LspServer::new();
        server.handle(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}));
        // 未 shutdown 直接 exit → rc=1
        server.handle(&json!({"jsonrpc":"2.0","method":"exit","params":{}}));
        assert_eq!(server.exit_code(), Some(1));

        let mut server = LspServer::new();
        server.handle(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}));
        server.handle(&json!({"jsonrpc":"2.0","id":2,"method":"shutdown","params":{}}));
        server.handle(&json!({"jsonrpc":"2.0","method":"exit","params":{}}));
        assert_eq!(server.exit_code(), Some(0));
    }
}
