//! VM wave-3 in-process micro benchmarks (E 领域：VM / 字节码后端).
//!
//! 与 `rt_wave3.rs`（B 领域树遍历）同构的稳态场景，这里同时跑 tree-walk 与
//! bytecode VM 两个后端，输出同一机器上的 VM vs run 对照中位数 / p95 / p99。
//! 捕获的 stdout 带检查和 token，保证被测工作不会被当作死代码消除。
//!
//! Usage:
//! ```text
//! mynux-vm-wave3 [--samples N] [--warmup N] [--out FILE]
//! ```
//!
//! 每个场景输出一行 JSON：`{"id":...,"backend":...,"ok":...,"median_ms":...,"p95_ms":...,
//! "p99_ms":...,"n":...,"stdout":...,"checksum_ok":...}`。

use std::path::PathBuf;
use std::time::Instant;

use mynux_parser::parse_program;
use mynux_runtime::Runtime;

const LOOP_SRC: &str = r#"
function main {
    let i 0
    let sum 0
    while i < 20000 {
        set sum sum + (i % 7)
        set i i + 1
    }
    echo "sum:" $sum
    return 0
}
"#;

const FIB_SRC: &str = r#"
function fib n:Int returns:Int {
    if n <= 1 {
        return n
    }
    return (fib (n - 1)) + (fib (n - 2))
}

function main {
    echo "fib:" (fib 10)
    return 0
}
"#;

const STR_SRC: &str = r#"
function main {
    let s ""
    let i 0
    while i < 2000 {
        set s s + "ab"
        set i i + 1
    }
    echo "len:" (s.len)
    return 0
}
"#;

const LIST_SRC: &str = r#"
import std.collections

function main {
    let items collections.list 0
    let i 0
    while i < 2000 {
        collections.push $items $i
        set i i + 1
    }
    echo "len:" (collections.len $items)
    return 0
}
"#;

const CALL_SRC: &str = r#"
function add a:Int b:Int returns:Int {
    return a + b
}

function main {
    let s 0
    let i 0
    while i < 5000 {
        set s (add $i 1)
        set i i + 1
    }
    echo "s:" $s
    return 0
}
"#;

/// 标准库调用热点：循环内反复 sort + join，覆盖 collections / text 自由函数分派。
const STDLIB_SRC: &str = r#"
import std.collections
import std.text

function main {
    let nums collections.list 9 3 7 1 8 2 6 4 5
    let i 0
    let acc ""
    while i < 500 {
        let srt collections.sort $nums
        set acc (text.join $srt ",")
        set i i + 1
    }
    echo "len:" (text.len $acc)
    return 0
}
"#;

struct Scenario {
    id: &'static str,
    src: &'static str,
    expected_token: &'static str,
}

fn scenarios() -> Vec<Scenario> {
    vec![
        Scenario {
            id: "loop-arith",
            src: LOOP_SRC,
            expected_token: "sum:",
        },
        Scenario {
            id: "fib-recursion",
            src: FIB_SRC,
            expected_token: "fib:",
        },
        Scenario {
            id: "string-build",
            src: STR_SRC,
            expected_token: "len:",
        },
        Scenario {
            id: "list-push",
            src: LIST_SRC,
            expected_token: "len:",
        },
        Scenario {
            id: "func-call",
            src: CALL_SRC,
            expected_token: "s:",
        },
        Scenario {
            id: "stdlib-call",
            src: STDLIB_SRC,
            expected_token: "len:",
        },
    ]
}

fn run_treewalk_once(src: &str) -> Result<(f64, String), String> {
    let mut rt = Runtime::new(PathBuf::from("wave3-vm.mynux"));
    let t0 = Instant::now();
    let out = rt.run_source_captured(src, "wave3-vm").map_err(|errs| {
        errs.first()
            .map(|e| e.message.clone())
            .unwrap_or_else(|| "runtime error".into())
    })?;
    Ok((t0.elapsed().as_secs_f64() * 1000.0, out.stdout))
}

fn run_vm_once(src: &str) -> Result<(f64, String), String> {
    let program = parse_program(src).map_err(|e| {
        e.first()
            .map(|x| x.message.clone())
            .unwrap_or_else(|| "parse error".into())
    })?;
    let t0 = Instant::now();
    let out = mynux_vm::run_program_detailed(&program).map_err(|e| e.message)?;
    Ok((t0.elapsed().as_secs_f64() * 1000.0, out.output))
}

fn median(v: &[f64]) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.partial_cmp(b).unwrap());
    s[s.len() / 2]
}

fn quantile(v: &[f64], q: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let idx = ((s.len() as f64 - 1.0) * q).round() as usize;
    s[idx]
}

fn main() {
    if std::env::args()
        .skip(1)
        .any(|arg| arg == "--version" || arg == "-V")
    {
        println!(concat!(
            "mynux ",
            env!("CARGO_PKG_VERSION"),
            " (tool: mynux-vm-wave3)"
        ));
        return;
    }
    let mut samples: usize = 20;
    let mut warmup: usize = 3;
    let mut out: Option<String> = None;
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--samples" => samples = it.next().and_then(|v| v.parse().ok()).unwrap_or(20),
            "--warmup" => warmup = it.next().and_then(|v| v.parse().ok()).unwrap_or(3),
            "--out" => out = it.next(),
            other => {
                eprintln!("未知参数: {other}");
                std::process::exit(2);
            }
        }
    }

    let backends: [(&str, fn(&str) -> Result<(f64, String), String>); 2] = [
        ("tree-walk", run_treewalk_once),
        ("bytecode-vm", run_vm_once),
    ];

    let mut records: Vec<String> = Vec::new();
    for sc in scenarios() {
        for (backend, run_once) in backends {
            for _ in 0..warmup {
                let _ = run_once(sc.src);
            }
            let mut times: Vec<f64> = Vec::new();
            let mut last_stdout = String::new();
            let mut ok = true;
            for _ in 0..samples {
                match run_once(sc.src) {
                    Ok((ms, stdout)) => {
                        times.push(ms);
                        last_stdout = stdout;
                    }
                    Err(e) => {
                        ok = false;
                        eprintln!("{}/{backend}: FAIL {e}", sc.id);
                        break;
                    }
                }
            }
            let token = if ok {
                last_stdout.trim().to_string()
            } else {
                String::from("ERROR")
            };
            let has_token = last_stdout.contains(sc.expected_token);
            let rec = format!(
                "{{\"id\":\"{}\",\"backend\":\"{}\",\"ok\":{},\"median_ms\":{:.4},\"p95_ms\":{:.4},\"p99_ms\":{:.4},\"n\":{},\"stdout\":\"{}\",\"checksum_ok\":{}}}",
                sc.id,
                backend,
                ok,
                median(&times),
                quantile(&times, 0.95),
                quantile(&times, 0.99),
                times.len(),
                token.replace('\\', "\\\\").replace('"', "\\\""),
                has_token,
            );
            records.push(rec.clone());
            println!("{rec}");
        }
    }

    if let Some(path) = out {
        let body = format!("{}\n", records.join("\n"));
        let _ = std::fs::write(&path, body);
        println!("报告写入: {path}");
    }
}
