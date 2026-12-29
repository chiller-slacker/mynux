//! `mynux-dbg`：DAP 风格调试会话二进制，JSON 消息 over stdio（Content-Length 分帧）。

use std::io::{stdin, stdout, BufReader};

use serde_json::Value;

use mynux_tools::debug::DebugSession;

fn main() {
    let mut session = DebugSession::new();
    let mut reader = BufReader::new(stdin());
    let mut out = stdout();

    while let Some(msg) = DebugSession::read_request(&mut reader) {
        let responses = session.handle(&msg);
        if session.write_responses(&mut out, responses).is_err() {
            break;
        }
        if msg.get("command").and_then(Value::as_str) == Some("disconnect") {
            break;
        }
    }
    // 帧错误 / EOF / disconnect 后立即退出：不再进行第二次 stdin 读，也不等待
    // 输出流关闭；退出码 0（与 LSP 主循环一致，见契约 §2）。
    std::process::exit(0);
}
