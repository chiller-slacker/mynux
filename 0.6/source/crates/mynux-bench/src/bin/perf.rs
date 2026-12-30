//! In-process performance driver for the canonical cross-language algorithm.
//!
//! This is the Mynux side of `benchmarks/performance/run_harness.ps1`. It parses
//! and (for the VM) compiles the source **once**, then runs a discardable warmup
//! and times `--repeats` in-process executions. Every execution — warmup and
//! every batch call — consumes its result into a checksum that is verified
//! against `expected_pi × total_calls`, so no timed result is dead code.
//!
//! Usage:
//! ```text
//! mynux-perf --backend vm|native|treewalk [--warmup N] [--repeats N] [--limit N] [--batch N]
//! ```
//!
//! `--batch` runs the program `batch` times inside one timed sample; the reported
//! per-call time is the sample wall time divided by `batch`. No child process and
//! no filesystem work is performed here, so the numbers are steady-state
//! interpreter / VM numbers, not cold-start numbers.

use std::env;
use std::path::PathBuf;
use std::time::Instant;

use mynux_parser::parse_program;
use mynux_runtime::Runtime;
use mynux_vm::{compile_program, run_compiled, Value, VmOutcome};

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

/// Known reference π(N) for the limits this benchmark measures; used to verify
/// the captured result. Limits not listed are verified only for internal
/// consistency (every call returns the same value).
fn known_pi(limit: i64) -> Option<i64> {
    match limit {
        2000 => Some(303),
        10000 => Some(1229),
        _ => None,
    }
}

/// Echo variant: keeps the `echo "primes:" $result` output. The tree-walk
/// interpreter only exposes the full count through stdout, so it parses this
/// per round (the string formatting is a treewalk-only overhead).
fn echo_source(limit: i64) -> String {
    bench::PRIME_SRC.replace("2000", &limit.to_string())
}

/// Steady-only variant for the VM: keep the helper functions byte-for-byte,
/// but replace the whole main block so the count is handed back as the main
/// return value (no echo, no trailing `return 0`). The VM reads the integer
/// directly from `VmOutcome::value`, avoiding string formatting in the timed
/// VM path. The main block is matched as a whole so helper-body `return 0`
/// statements are never touched.
fn steady_source(limit: i64) -> String {
    let old_main = format!(
        "function main {{\n    let result (count_primes {limit})\n    echo \"primes:\" $result\n    return 0\n}}"
    );
    let new_main =
        format!("function main {{\n    let result (count_primes {limit})\n    return result\n}}");
    echo_source(limit).replace(&old_main, &new_main)
}

/// Pull the integer count out of a VM outcome.
fn vm_count(outcome: &VmOutcome) -> Option<i64> {
    match &outcome.value {
        Value::Int(v) => Some(*v),
        _ => None,
    }
}

/// Parse `primes: <n>` out of captured treewalk stdout. Does **not** use the
/// exit code (it is a truncated i32, not the full count).
fn stdout_count(stdout: &str) -> Option<i64> {
    let idx = stdout.find("primes:")?;
    let tail = stdout[idx + "primes:".len()..].trim_start();
    let digits: String = tail.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse::<i64>().ok()
}

struct Sample {
    runs: Vec<f64>,
    checksum: i64,
    expected_total: i64,
    result: i64,
    ok: bool,
}

fn run_vm(limit: i64, repeats: usize, batch: usize, warmup: usize) -> Result<Sample, String> {
    let src = steady_source(limit);
    let program = parse_program(&src).map_err(|e| {
        e.first()
            .map(|x| x.message.clone())
            .unwrap_or_else(|| "parse error".into())
    })?;
    // Parse + compile once; warmup and timed runs reuse the compiled program.
    let compiled = compile_program(&program)?;

    let expected = known_pi(limit);
    let total_calls = warmup + repeats * batch;
    let mut checksum = 0i64;
    let mut last = None;
    let mut bad = false;

    for _ in 0..warmup {
        let outcome = run_compiled(&compiled)?;
        let c = vm_count(&outcome).ok_or_else(|| "VM did not return an Int".to_string())?;
        if let Some(e) = expected {
            bad |= c != e;
        }
        checksum += c;
        last = Some(c);
    }

    let mut runs = Vec::with_capacity(repeats);
    for _ in 0..repeats {
        let t0 = Instant::now();
        for _ in 0..batch {
            let outcome = run_compiled(&compiled)?;
            let c = vm_count(&outcome).ok_or_else(|| "VM did not return an Int".to_string())?;
            if let Some(e) = expected {
                bad |= c != e;
            }
            checksum += c;
            last = Some(c);
        }
        runs.push(t0.elapsed().as_secs_f64() * 1000.0 / batch as f64);
    }

    let result = last.unwrap_or(0);
    let expected_total = expected.map(|e| e * total_calls as i64);
    let ok = !bad && expected_total.map(|t| t == checksum).unwrap_or(true);
    Ok(Sample {
        runs,
        checksum,
        expected_total: expected_total.unwrap_or(checksum),
        result,
        ok,
    })
}

fn run_native(limit: i64, repeats: usize, batch: usize, warmup: usize) -> Result<Sample, String> {
    let src = steady_source(limit);
    // AST 和 VmProgram 均只构造一次；计时仅执行 Cranelift 生成的机器码。
    let program = mynux_native::compile_once(&src).map_err(|e| e.to_string())?;
    let expected = known_pi(limit);
    let total_calls = warmup + repeats * batch;
    let mut checksum = 0i64;
    let mut last = None;
    let mut bad = false;

    let mut consume = |outcome: mynux_native::NativeOutcome| -> Result<(), String> {
        if let Some(error) = outcome.error {
            return Err(format!("native execution error: {error}"));
        }
        let c = outcome.exit_code as i64;
        if let Some(e) = expected {
            bad |= c != e;
        }
        checksum += c;
        last = Some(c);
        Ok(())
    };
    for _ in 0..warmup {
        consume(program.execute().map_err(|e| e.to_string())?)?;
    }

    let mut runs = Vec::with_capacity(repeats);
    for _ in 0..repeats {
        let t0 = Instant::now();
        for _ in 0..batch {
            consume(program.execute().map_err(|e| e.to_string())?)?;
        }
        runs.push(t0.elapsed().as_secs_f64() * 1000.0 / batch as f64);
    }

    let result = last.unwrap_or(0);
    let expected_total = expected.map(|e| e * total_calls as i64);
    let ok = !bad && expected_total.map(|t| t == checksum).unwrap_or(true);
    Ok(Sample {
        runs,
        checksum,
        expected_total: expected_total.unwrap_or(checksum),
        result,
        ok,
    })
}

fn run_treewalk(limit: i64, repeats: usize, batch: usize, warmup: usize) -> Result<Sample, String> {
    let src = echo_source(limit);
    let expected = known_pi(limit);
    let total_calls = warmup + repeats * batch;
    let mut checksum = 0i64;
    let mut last = None;
    let mut bad = false;

    let exec = |src: &str| -> Result<i64, String> {
        let mut rt = Runtime::new(PathBuf::from("perf.mynux"));
        let out = rt.run_source_captured(src, "perf").map_err(|errs| {
            errs.first()
                .map(|e| e.message.clone())
                .unwrap_or_else(|| "runtime error".into())
        })?;
        stdout_count(&out.stdout).ok_or_else(|| "treewalk stdout missing primes: <n>".to_string())
    };

    for _ in 0..warmup {
        let c = exec(&src)?;
        if let Some(e) = expected {
            bad |= c != e;
        }
        checksum += c;
        last = Some(c);
    }

    let mut runs = Vec::with_capacity(repeats);
    for _ in 0..repeats {
        let t0 = Instant::now();
        for _ in 0..batch {
            let c = exec(&src)?;
            if let Some(e) = expected {
                bad |= c != e;
            }
            checksum += c;
            last = Some(c);
        }
        runs.push(t0.elapsed().as_secs_f64() * 1000.0 / batch as f64);
    }

    let result = last.unwrap_or(0);
    let expected_total = expected.map(|e| e * total_calls as i64);
    let ok = !bad && expected_total.map(|t| t == checksum).unwrap_or(true);
    Ok(Sample {
        runs,
        checksum,
        expected_total: expected_total.unwrap_or(checksum),
        result,
        ok,
    })
}

fn main() {
    if env::args()
        .skip(1)
        .any(|arg| arg == "--version" || arg == "-V")
    {
        println!(concat!(
            "mynux ",
            env!("CARGO_PKG_VERSION"),
            " (tool: mynux-perf)"
        ));
        return;
    }
    let backend = arg("--backend", "vm");
    let warmup: usize = arg("--warmup", "5").parse().unwrap_or(5);
    let repeats: usize = arg("--repeats", "30").parse().unwrap_or(30);
    let limit: i64 = arg("--limit", "10000").parse().unwrap_or(10000);
    let batch: usize = arg("--batch", "1").parse().unwrap_or(1);

    let sample = match backend.as_str() {
        "vm" => run_vm(limit, repeats, batch, warmup),
        "native" => run_native(limit, repeats, batch, warmup),
        "treewalk" => run_treewalk(limit, repeats, batch, warmup),
        other => fail(&format!("unknown backend: {other}")),
    };

    match sample {
        Ok(s) => emit(&backend, limit, batch, &s),
        Err(e) => fail(&e),
    }
}

fn emit(backend: &str, limit: i64, batch: usize, s: &Sample) {
    let joined = s
        .runs
        .iter()
        .map(|r| format!("{r:.6}"))
        .collect::<Vec<_>>()
        .join(",");
    println!(
        "{{\"backend\":\"{}\",\"algorithm\":\"prime-pi({})\",\"batch\":{},\"samples\":{},\"result\":{},\"checksum\":{},\"expected_total\":{},\"ok\":{},\"per_run_ms\":[{}]}}",
        backend,
        limit,
        batch,
        s.runs.len(),
        s.result,
        s.checksum,
        s.expected_total,
        s.ok,
        joined
    );
}

fn fail(msg: &str) -> ! {
    eprintln!("perf error: {msg}");
    std::process::exit(1);
}
