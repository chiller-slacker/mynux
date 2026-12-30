//! Runtime wave-3 in-process micro benchmarks (B 领域).
//!
//! Five steady-state tree-walk scenarios, each a fresh `Runtime` (same lifecycle
//! as `run_treewalk_once` in `bench.rs`): loop arithmetic, fib recursion,
//! string concatenation, list push, and function call.  The captured stdout
//! carries a checksum token so the timed work is never optimized away.
//!
//! Usage:
//! ```text
//! mynux-rt-wave3 [--samples N] [--warmup N] [--out FILE]
//! ```
//!
//! Emits one JSON object per scenario with median / p95 / p99 in milliseconds and
//! the captured checksum value, so a semantic regression shows up as a changed
//! checksum rather than a dead-code-disappearing number.

use std::path::PathBuf;
use std::time::Instant;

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
    echo "fib:" (fib 12)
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
    let items (collections.list)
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
    ]
}

fn run_once(src: &str) -> Result<(f64, String), String> {
    let mut rt = Runtime::new(PathBuf::from("wave3.mynux"));
    let t0 = Instant::now();
    let out = rt.run_source_captured(src, "wave3").map_err(|errs| {
        errs.first()
            .map(|e| e.message.clone())
            .unwrap_or_else(|| "runtime error".into())
    })?;
    Ok((t0.elapsed().as_secs_f64() * 1000.0, out.stdout))
}

fn median(v: &[f64]) -> f64 {
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.partial_cmp(b).unwrap());
    s[s.len() / 2]
}

fn quantile(v: &[f64], q: f64) -> f64 {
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
            " (tool: mynux-rt-wave3)"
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

    let mut records: Vec<String> = Vec::new();
    for sc in scenarios() {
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
                    eprintln!("{}: FAIL {e}", sc.id);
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
        let raw = times
            .iter()
            .map(|t| format!("{:.6}", t))
            .collect::<Vec<_>>()
            .join(",");
        let rec = format!(
            "{{\"id\":\"{}\",\"ok\":{},\"median_ms\":{:.4},\"p95_ms\":{:.4},\"p99_ms\":{:.4},\"n\":{},\"stdout\":\"{}\",\"checksum_ok\":{},\"samples\":[{}]}}",
            sc.id,
            ok,
            median(&times),
            quantile(&times, 0.95),
            quantile(&times, 0.99),
            times.len(),
            token.replace('\\', "\\\\").replace('"', "\\\""),
            has_token,
            raw,
        );
        records.push(rec.clone());
        println!("{rec}");
    }

    if let Some(path) = out {
        let body = format!("{}\n", records.join("\n"));
        let _ = std::fs::write(&path, body);
        println!("报告写入: {path}");
    }
}
