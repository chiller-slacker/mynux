//! `mynux lsp|debug|prof` 子命令转发集成测试：经 `mynux` 可执行文件代理同目录工具二进制，
//! 校验 stdio 帧路线、退出码透传与报告输出。
//!
//! 不联网；帧格式复用工具侧 Content-Length 分帧（见 `crates/mynux-tools/src/protocol/frame.rs`）。

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Command, Stdio};

fn mynux_exe() -> String {
    std::env::var("CARGO_BIN_EXE_mynux").expect("CARGO_BIN_EXE_mynux 未设置")
}

fn write_frame(w: &mut dyn Write, body: &[u8]) {
    let header = format!("Content-Length: {}\r\n\r\n", body.len());
    w.write_all(header.as_bytes()).unwrap();
    w.write_all(body).unwrap();
    w.flush().unwrap();
}

fn read_frame(r: &mut dyn BufRead) -> Vec<u8> {
    let mut line = String::new();
    let mut len: usize = 0;
    loop {
        line.clear();
        r.read_line(&mut line).unwrap();
        if line.trim().is_empty() {
            break;
        }
        if let Some(rest) = line.strip_prefix("Content-Length:") {
            len = rest.trim().parse().unwrap();
        }
    }
    let mut body = vec![0u8; len];
    Read::read_exact(r, &mut body).unwrap();
    body
}

fn spawn_forward(args: &[&str]) -> Child {
    Command::new(mynux_exe())
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("启动 mynux 转发子命令失败")
}

#[test]
fn lsp_forwards_initialize_shutdown_frames() {
    let mut child = spawn_forward(&["lsp"]);

    let init = br#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}"#;
    write_frame(child.stdin.as_mut().unwrap(), init);
    let body = read_frame(&mut BufReader::new(child.stdout.as_mut().unwrap()));
    let text = String::from_utf8_lossy(&body);
    assert!(text.contains("serverInfo"), "initialize 响应缺 serverInfo: {}", text);
    assert!(text.contains("mynux-lsp"), "响应应回传服务名: {}", text);

    let shutdown = br#"{"jsonrpc":"2.0","id":2,"method":"shutdown"}"#;
    write_frame(child.stdin.as_mut().unwrap(), shutdown);
    let body = read_frame(&mut BufReader::new(child.stdout.as_mut().unwrap()));
    let text = String::from_utf8_lossy(&body);
    assert!(text.contains("null"), "shutdown 响应应为 null: {}", text);

    let exit = br#"{"jsonrpc":"2.0","method":"exit"}"#;
    write_frame(child.stdin.as_mut().unwrap(), exit);
    let status = child.wait().expect("等待 lsp 子进程退出");
    assert!(
        status.success(),
        "lsp 转发应透传退出码 0，实际 {:?}",
        status.code()
    );
}

#[test]
fn debug_forwards_initialize_head_frame() {
    let mut child = spawn_forward(&["debug"]);

    let init = br#"{"seq":1,"type":"request","command":"initialize","arguments":{}}"#;
    write_frame(child.stdin.as_mut().unwrap(), init);
    let body = read_frame(&mut BufReader::new(child.stdout.as_mut().unwrap()));
    let text = String::from_utf8_lossy(&body);
    assert!(
        text.contains("\"command\":\"initialize\""),
        "调试响应应回显 command: {}",
        text
    );
    assert!(text.contains("\"success\":true"), "initialize 应成功: {}", text);

    let disconnect = br#"{"seq":2,"type":"request","command":"disconnect","arguments":{}}"#;
    write_frame(child.stdin.as_mut().unwrap(), disconnect);
    let status = child.wait().expect("等待 debug 子进程退出");
    assert!(
        status.success(),
        "debug 转发应透传退出码 0，实际 {:?}",
        status.code()
    );
}

#[test]
fn prof_outputs_report_via_forward() {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "mynux-cli-prof-{}-{}",
        std::process::id(),
        nanos
    ));
    fs::create_dir_all(&dir).unwrap();
    let src = dir.join("fixture.mynux");
    fs::write(
        &src,
        r#"function add a:Int b:Int {
    return a + b
}

function main {
    let x 3
    let y add x 4
    let z add y 1
    echo "z:" $z
}
"#,
    )
    .unwrap();
    let json_path = dir.join("report.json");

    let out = Command::new(mynux_exe())
        .arg("prof")
        .arg(&src)
        .arg("--json")
        .arg(&json_path)
        .output()
        .expect("运行 mynux prof");
    assert!(
        out.status.success(),
        "prof 转发应退出 0，stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("add"), "文本报告缺 add: {}", text);
    assert!(text.contains("main"), "文本报告缺 main: {}", text);
    assert!(json_path.is_file(), "JSON 报告应落盘");
    let json_text = fs::read_to_string(&json_path).unwrap();
    assert!(
        json_text.contains("add") && json_text.contains("main"),
        "JSON 报告缺函数: {}",
        json_text
    );
}

#[test]
fn debug_missing_sibling_binary_reports_controlled_error() {
    // 把 mynux 副本放到空临时目录：同目录找不到 mynux-dbg，应受控报错 rc=1，不 panic。
    let exe = mynux_exe();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "mynux-cli-fwd-{}-{}",
        std::process::id(),
        nanos
    ));
    fs::create_dir_all(&dir).unwrap();
    let copied = dir.join(if cfg!(windows) { "mynux.exe" } else { "mynux" });
    fs::copy(&exe, &copied).unwrap();

    let out = Command::new(&copied)
        .arg("debug")
        .output()
        .expect("启动副本 mynux debug");
    assert_eq!(
        out.status.code(),
        Some(1),
        "缺兄弟 bin 应 rc=1，实际 {:?}",
        out.status.code()
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("mynux-dbg"),
        "stderr 应指出缺 mynux-dbg: {}",
        stderr
    );
    assert!(!stderr.contains("panicked"), "不应 panic: {}", stderr);
}

#[test]
fn prof_forwards_nonzero_exit_code() {
    // 真实 prof bin 对缺失文件退出 2；转发层应原样透传非零退出码。
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "mynux-cli-prof-nf-{}-{}",
        std::process::id(),
        nanos
    ));
    fs::create_dir_all(&dir).unwrap();
    let missing = dir.join("nope.mynux");

    let out = Command::new(mynux_exe())
        .arg("prof")
        .arg(&missing)
        .output()
        .expect("运行 mynux prof 缺失文件");
    assert_eq!(
        out.status.code(),
        Some(2),
        "prof 缺文件应转发 rc=2，实际 {:?}",
        out.status.code()
    );
}
