//! `mynux-dbg`：DAP 风格调试会话二进制，JSON 消息 over stdio（Content-Length 分帧）。

use std::io::{stdin, stdout, BufReader};

use serde_json::Value;

use mynux_tools::debug::DebugSession;

fn main() {
    // 同 `mynux-lsp`：`--help` 必须在进入 DAP 主循环（读 stdin）之前处理。
    if let Some(arg) = std::env::args().nth(1) {
        if matches!(arg.as_str(), "--version" | "-V") {
            println!(concat!(
                "mynux ",
                env!("CARGO_PKG_VERSION"),
                " (tool: mynux-dbg)"
            ));
            return;
        }
        if matches!(arg.as_str(), "--help" | "-h" | "help") {
            print_help();
            std::process::exit(0);
        }
    }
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

fn print_help() {
    println!("mynux debug —— DAP 风格调试会话（JSON 消息 over stdio，Mynux 0.6）");
    println!();
    println!("用法：mynux debug");
    println!();
    println!("从 stdin 读取 DAP 请求（Content-Length 分帧），向 stdout 写响应。");
    println!("由编辑器/IDE 作为调试适配器启动，通常不手工运行。");
    println!();
    println!("程序路径与断点经 DAP launch / setBreakpoints 请求传入；");
    println!("  后端能力与子集限制见 docs/next/调试器与LSP契约.md。");
    println!();
    println!("  -h, --help   显示本帮助");
    println!("退出码：收到 disconnect 后 0；帧读取出错/EOF 时受控退出。");
}
