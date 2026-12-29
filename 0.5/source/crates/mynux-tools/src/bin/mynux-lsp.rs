//! `mynux-lsp`：LSP 服务二进制，JSON-RPC over stdio（Content-Length 分帧）。

use std::io::{stdin, stdout, BufReader};

use mynux_tools::lsp::LspServer;

fn main() {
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
