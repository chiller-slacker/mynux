//! 调试协议端到端测试：spawn `mynux-dbg`，走真实 DAP 风格 Content-Length 帧。
//!
//! 覆盖：initialize/launch/setBreakpoints/configurationDone/continue/next/stepIn/
//! stepOut/pause/stackTrace/scopes/variables/evaluate/disconnect；断言断点命中行、
//! 局部变量值、单步行号变化与函数帧进出。
//!
//! 源码行号（1-based）：
//! 1  function add a:Int b:Int {
//! 2      return a + b
//! 3  }
//! 4  （空行）
//! 5  function main {
//! 6      let x 3
//! 7      let y add x 4
//! 8      echo "y:" $y
//! 9  }

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::channel;
use std::time::Duration;

use serde_json::{json, Value};

fn bin_exe() -> String {
    std::env::var("CARGO_BIN_EXE_mynux-dbg")
        .expect("CARGO_BIN_EXE_mynux-dbg 未设置（请通过 cargo test -p mynux-tools 运行）")
}

struct Session {
    child: Child,
    rx: std::sync::mpsc::Receiver<Value>,
}

impl Session {
    fn spawn() -> Self {
        let mut child = Command::new(bin_exe())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("启动 mynux-dbg 失败");

        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = channel::<Value>();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut line = String::new();
                let mut len: usize = 0;
                loop {
                    line.clear();
                    if reader.read_line(&mut line).unwrap() == 0 {
                        return;
                    }
                    if line.trim().is_empty() {
                        break;
                    }
                    if let Some(rest) = line.strip_prefix("Content-Length:") {
                        len = rest.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0u8; len];
                Read::read_exact(&mut reader, &mut body).unwrap();
                let v: Value = serde_json::from_slice(&body).unwrap();
                if tx.send(v).is_err() {
                    return;
                }
            }
        });

        Self { child, rx }
    }

    fn send(&mut self, value: &Value) {
        let body = serde_json::to_vec(value).expect("序列化请求");
        let header = format!("Content-Length: {}\r\n\r\n", body.len());
        let stdin = self.child.stdin.as_mut().expect("stdin");
        stdin.write_all(header.as_bytes()).unwrap();
        stdin.write_all(&body).unwrap();
        stdin.flush().unwrap();
    }

    fn recv(&self) -> Value {
        self.rx
            .recv_timeout(Duration::from_secs(5))
            .expect("5 秒内未收到响应帧")
    }

    fn recv_opt(&self) -> Option<Value> {
        self.rx.recv_timeout(Duration::from_millis(400)).ok()
    }

    fn kill(mut self) {
        let _ = self.child.kill();
    }
}

const SRC: &str = r#"function add a:Int b:Int {
    return a + b
}

function main {
    let x 3
    let y add x 4
    echo "y:" $y
}
"#;

#[test]
fn debug_session_breakpoint_step_stack_variables() {
    let mut s = Session::spawn();

    // initialize
    s.send(&json!({"seq":1,"type":"request","command":"initialize","arguments":{}}));
    let resp = s.recv();
    assert_eq!(resp["success"], json!(true));

    // launch（内联源码）
    s.send(&json!({"seq":2,"type":"request","command":"launch","arguments":{"source": SRC}}));
    let resp = s.recv();
    assert_eq!(resp["success"], json!(true), "launch 失败: {:?}", resp);

    // 断点：第 7 行（let y add x 4，调用 add 的行）
    s.send(
        &json!({"seq":3,"type":"request","command":"setBreakpoints","arguments":{
            "source": {"uri": "inline://main"},
            "breakpoints": [{"line": 7}]
        }}),
    );
    let resp = s.recv();
    assert_eq!(resp["success"], json!(true));
    assert_eq!(resp["body"]["breakpoints"].as_array().unwrap().len(), 1);

    s.send(&json!({"seq":4,"type":"request","command":"configurationDone","arguments":{}}));
    let _ = s.recv();

    // continue：应在断点行 7 停下（此时第 6 行 let x 3 已执行，x 已定义）
    s.send(&json!({"seq":5,"type":"request","command":"continue","arguments":{}}));
    let resp = s.recv();
    assert_eq!(resp["success"], json!(true));
    let stopped = s.recv();
    assert_eq!(stopped["event"], "stopped");
    assert_eq!(stopped["body"]["reason"], "breakpoint");
    assert_eq!(stopped["body"]["line"], json!(7));

    // 栈帧
    s.send(&json!({"seq":6,"type":"request","command":"stackTrace","arguments":{}}));
    let resp = s.recv();
    let frames = resp["body"]["stackFrames"].as_array().unwrap();
    assert!(!frames.is_empty());
    assert_eq!(frames[0]["name"], "main");

    // 局部变量：x = 3
    s.send(&json!({"seq":7,"type":"request","command":"scopes","arguments":{"frameId":1}}));
    let _ = s.recv();
    s.send(&json!({"seq":8,"type":"request","command":"variables","arguments":{"variablesReference":1}}));
    let resp = s.recv();
    let vars = resp["body"]["variables"].as_array().unwrap();
    let x = vars
        .iter()
        .find(|v| v["name"] == json!("x"))
        .expect("变量 x");
    assert_eq!(x["value"], "3");
    assert_eq!(x["type"], "Int");

    // evaluate：x + 1 = 4
    s.send(&json!({"seq":9,"type":"request","command":"evaluate","arguments":{"frameId":1,"expression":"x + 1"}}));
    let resp = s.recv();
    assert_eq!(resp["body"]["result"], "4");

    // stepIn：从调用行进入 add 函数帧（顶层帧为 add）
    s.send(&json!({"seq":10,"type":"request","command":"stepIn","arguments":{}}));
    let resp = s.recv();
    assert_eq!(resp["success"], json!(true));
    let stopped = s.recv();
    assert_eq!(stopped["body"]["reason"], "step");
    assert_eq!(stopped["body"]["name"], "add");
    s.send(&json!({"seq":11,"type":"request","command":"stackTrace","arguments":{}}));
    let resp = s.recv();
    let frames = resp["body"]["stackFrames"].as_array().unwrap();
    assert!(frames.len() >= 2, "stepIn 后应至少有两个帧: {:?}", frames);
    assert_eq!(frames[0]["name"], "add");
    assert_eq!(frames[1]["name"], "main");

    // stepOut：回到 main 帧
    s.send(&json!({"seq":12,"type":"request","command":"stepOut","arguments":{}}));
    let resp = s.recv();
    assert_eq!(resp["success"], json!(true));
    let stopped = s.recv();
    assert_eq!(stopped["body"]["name"], "main");

    // next（StepOver）：单步跳过剩余语句；本 fixture 越过 echo 后程序结束
    s.send(&json!({"seq":13,"type":"request","command":"next","arguments":{}}));
    let resp = s.recv();
    assert_eq!(resp["success"], json!(true));
    let ended = s.recv();
    assert_eq!(ended["event"], "terminated");

    // pause：设置暂停标记（程序已结束，命令仍应正常响应）
    s.send(&json!({"seq":14,"type":"request","command":"pause","arguments":{}}));
    let resp = s.recv();
    assert_eq!(resp["success"], json!(true));

    // continue：程序已结束，再次确认终止事件
    s.send(&json!({"seq":15,"type":"request","command":"continue","arguments":{}}));
    let resp = s.recv();
    assert_eq!(resp["success"], json!(true));
    let ended = s.recv();
    assert_eq!(ended["event"], "terminated");

    s.send(&json!({"seq":16,"type":"request","command":"disconnect","arguments":{}}));
    let _ = s.recv_opt();
    s.kill();
}
