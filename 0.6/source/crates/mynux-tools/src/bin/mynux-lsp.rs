//! `mynux-lsp`：LSP 服务二进制，JSON-RPC over stdio（Content-Length 分帧）。

use std::io::{stdin, stdout, BufReader};

use mynux_tools::lsp::LspServer;

fn main() {
    // `--help` 必须在读 stdin 之前处理：否则会立刻 EOF 静默退出（rc=0，
    // 没有任何输出），用户拿不到任何帮助。
    if let Some(arg) = std::env::args().nth(1) {
        if matches!(arg.as_str(), "--version" | "-V") {
            println!(concat!(
                "mynux ",
                env!("CARGO_PKG_VERSION"),
                " (tool: mynux-lsp)"
            ));
            return;
        }
        if matches!(arg.as_str(), "--help" | "-h" | "help") {
            print_help();
            std::process::exit(0);
        }
    }
    let mut server = LspServer::new();
    let mut reader = BufReader::new(stdin());
    let mut out = stdout();

    while let Some(msg) = LspServer::read_request(&mut reader) {
        let responses = server.handle(&msg);
        if server.write_responses(&mut out, responses).is_err() {
            break;
        }
        if let Some(code) = server.exit_code() {
            std::process::exit(code);
        }
    }
    // 帧读取出错 / EOF：按既有约定受控退出；未收到 `exit` 时退出码为 0。
    std::process::exit(server.exit_code().unwrap_or(0));
}

fn print_help() {
    println!("mynux lsp —— LSP 语言服务（JSON-RPC over stdio，Mynux 0.6）");
    println!();
    println!("用法：mynux lsp");
    println!();
    println!("从 stdin 读取 JSON-RPC 请求（Content-Length 分帧），向 stdout 写响应。");
    println!("由编辑器/IDE 作为语言服务器进程启动，通常不手工运行。");
    println!();
    println!("能力：文档同步、诊断（词法/语法/名字检查）、转到定义、补全；");
    println!("  具体能力与限制见 docs/next/调试器与LSP契约.md。");
    println!();
    println!("  -h, --help   显示本帮助");
    println!("退出码：收到 exit 通知后 0；帧读取出错/EOF 时受控退出。");
}
