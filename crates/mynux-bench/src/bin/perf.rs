//! In-process performance driver for the canonical cross-language algorithm.
//!
//! This is the Mynux side of `.work/performance/run_harness`. It parses the
//! source once, runs a discardable warmup, then times `--repeats` in-process
//! executions and prints a single JSON line with per-run milliseconds.
//!
//! Usage:
//! ```text
//! mynux-perf --backend vm|treewalk [--warmup N] [--repeats N]
//! ```
//!
//! Both backends run the same `PRIME_SRC`; no child process and no filesystem
//! work is performed here, so the numbers are steady-state interpreter / VM
//! numbers, not cold-start numbers.

use std::env;
use std::path::PathBuf;
use std::time::Instant;

use mynux_parser::parse_program;
use mynux_runtime::Runtime;

#[allow(dead_code)]
#[path = "../bench.rs"]
mod bench;

fn arg(name: &str, default: &str) -> String {
    let mut it = env::args().skip(1);
    while let Some(a) = it.next() {
        if a == name {
            if let Some(v) = it.next() {
                return v;
            }
        }
    }
    default.to_string()
}

fn run_treewalk() -> Result<(Vec<f64>, String), String> {
    let src = bench::PRIME_SRC;
    let mut runs = Vec::new();
    let mut last_stdout = String::new();
    for _ in 0..arg("--repeats", "15").parse().unwrap_or(15) {
        let mut rt = Runtime::new(PathBuf::from("perf.mynux"));
        let t0 = Instant::now();
        let out = rt.run_source_captured(src, "perf").map_err(|errs| {
            errs.first()
                .map(|e| e.message.clone())
                .unwrap_or_else(|| "runtime error".into())
        })?;
        runs.push(t0.elapsed().as_secs_f64() * 1000.0);
        last_stdout = out.stdout;
    }
    Ok((runs, last_stdout))
}

fn run_vm() -> Result<(Vec<f64>, String), String> {
    let src = bench::PRIME_SRC;
    let program = parse_program(src).map_err(|e| {
        e.first()
            .map(|x| x.message.clone())
            .unwrap_or_else(|| "parse error".into())
    })?;
    let mut runs = Vec::new();
    let mut repr = String::new();
    let repeats = arg("--repeats", "15").parse().unwrap_or(15);
    for _ in 0..repeats {
        let t0 = Instant::now();
        let outcome = mynux_vm::run_program(&program).map_err(|e| e)?;
        runs.push(t0.elapsed().as_secs_f64() * 1000.0);
        repr = outcome.output;
    }
    Ok((runs, repr))
}

fn main() {
    let backend = arg("--backend", "vm");
    let warmup: usize = arg("--warmup", "3").parse().unwrap_or(3);

    // Warmup is discarded; it warms the interpreter/VM but is not measured.
    match backend.as_str() {
        "vm" => {
            let program = parse_program(bench::PRIME_SRC).expect("parse prime source");
            for _ in 0..warmup {
                let _ = mynux_vm::run_program(&program);
            }
            match run_vm() {
                Ok((runs, repr)) => emit(&backend, &runs, &repr),
                Err(e) => fail(&e),
            }
        }
        "treewalk" => {
            for _ in 0..warmup {
                let mut rt = Runtime::new(PathBuf::from("perf.mynux"));
                let _ = rt.run_source_captured(bench::PRIME_SRC, "perf");
            }
            match run_treewalk() {
                Ok((runs, repr)) => emit(&backend, &runs, &repr),
                Err(e) => fail(&e),
            }
        }
        other => fail(&format!("unknown backend: {other}")),
    }
}

fn emit(backend: &str, runs: &[f64], repr: &str) {
    let joined = runs
        .iter()
        .map(|r| format!("{r:.6}"))
        .collect::<Vec<_>>()
        .join(",");
    println!(
        "{{\"backend\":\"{}\",\"algorithm\":\"prime-pi(2000)\",\"repeats\":{},\"per_run_ms\":[{}],\"result\":{}}}",
        backend,
        runs.len(),
        joined,
        serde_json_escape(repr)
    );
}

fn fail(msg: &str) {
    eprintln!("perf error: {msg}");
    std::process::exit(1);
}

/// Minimal JSON string escape without a serde dependency.
fn serde_json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
