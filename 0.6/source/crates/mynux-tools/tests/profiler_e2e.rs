//! Profiler 端到端测试：
//! 1. 自造事件流经引擎聚合（调用次数 / 热点行）；
//! 2. 真实解析并跑一个简单 Mynux 程序，事件进入引擎得出报告；
//! 3. 实跑 `mynux-prof` 二进制，校验文本 / JSON 输出。

use std::fs;
use std::process::{Command, Stdio};

use mynux_tools::mini_rt::Machine;
use mynux_tools::profiler::{analyze, EventRecorder, TraceEvent};

fn fixture() -> &'static str {
    r#"function add a:Int b:Int {
    return a + b
}

function main {
    let x 3
    let y add x 4
    let z add y 1
    echo "z:" $z
}
"#
}

#[test]
fn analyze_synthetic_event_stream() {
    let events = vec![
        TraceEvent::Enter {
            name: "main".into(),
            line: 5,
            at: std::time::Instant::now(),
        },
        TraceEvent::Stmt {
            line: 6,
            at: std::time::Instant::now(),
        },
        TraceEvent::Enter {
            name: "add".into(),
            line: 1,
            at: std::time::Instant::now(),
        },
        TraceEvent::Stmt {
            line: 2,
            at: std::time::Instant::now(),
        },
        TraceEvent::Exit {
            name: "add".into(),
            at: std::time::Instant::now(),
        },
        TraceEvent::Enter {
            name: "add".into(),
            line: 1,
            at: std::time::Instant::now(),
        },
        TraceEvent::Stmt {
            line: 2,
            at: std::time::Instant::now(),
        },
        TraceEvent::Exit {
            name: "add".into(),
            at: std::time::Instant::now(),
        },
        TraceEvent::Exit {
            name: "main".into(),
            at: std::time::Instant::now(),
        },
    ];
    let report = analyze(&events);
    assert_eq!(report.stmt_count, 3);

    let add = report
        .functions
        .iter()
        .find(|f| f.name == "add")
        .expect("add 函数报告");
    assert_eq!(add.calls, 2);
    assert!(add.lines.contains_key(&2));

    let main = report
        .functions
        .iter()
        .find(|f| f.name == "main")
        .expect("main 函数报告");
    assert_eq!(main.calls, 1);

    assert!(!report.hotspots.is_empty());
}

#[test]
fn real_program_run_yields_report() {
    let mut machine = Machine::new(fixture()).expect("解析 fixture");
    let recorder = EventRecorder::new();
    machine.set_recorder(recorder);
    machine.run_all().expect("执行 fixture");

    let recorder = machine.take_recorder().expect("事件记录器");
    let report = recorder.into_report();

    assert!(report.stmt_count > 0, "应有语句事件");
    let add = report
        .functions
        .iter()
        .find(|f| f.name == "add")
        .expect("add 函数报告");
    assert_eq!(add.calls, 2, "add 应被调用两次");
    let main = report
        .functions
        .iter()
        .find(|f| f.name == "main")
        .expect("main 函数报告");
    assert_eq!(main.calls, 1);
    assert!(!report.hotspots.is_empty());

    // JSON 可序列化且包含函数名
    let json = report.to_json();
    assert!(json.contains("add"));
    assert!(json.contains("main"));
}

#[test]
fn prof_binary_outputs_report() {
    let exe = std::env::var("CARGO_BIN_EXE_mynux-prof").expect("CARGO_BIN_EXE_mynux-prof 未设置");

    let dir = std::env::temp_dir().join("mynux-prof-e2e");
    fs::create_dir_all(&dir).unwrap();
    let src_path = dir.join("fixture.mynux");
    fs::write(&src_path, fixture()).unwrap();
    let json_path = dir.join("report.json");

    let output = Command::new(&exe)
        .arg(&src_path)
        .arg("--json")
        .arg(&json_path)
        .stdin(Stdio::null())
        .output()
        .expect("运行 mynux-prof");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Functions"), "文本报告缺函数段");
    assert!(stdout.contains("add"), "文本报告缺 add");
    assert!(stdout.contains("Hotspots"), "文本报告缺热点段");

    let json_text = fs::read_to_string(&json_path).expect("读取 JSON 报告");
    let report: serde_json::Value = serde_json::from_str(&json_text).expect("JSON 合法");
    let functions = report["functions"].as_array().unwrap();
    assert!(functions.iter().any(|f| f["name"] == "add"));
    assert!(functions.iter().any(|f| f["name"] == "main"));
}
