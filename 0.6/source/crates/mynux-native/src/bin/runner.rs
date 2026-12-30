//! Native runner / benchmark binary for the Cranelift JIT backend.
//!
//! Compiles a supported Mynux source once, then executes the compiled entry
//! point repeatedly (warmup plus a steady-state sample set). It records the
//! first-run outcome, per-run timings, median / p95, and per-function machine
//! code evidence, writing raw results under `.work/native/`.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use mynux_native::{compile_once, NativeOutcome, CRANELIFT_VERSION};

/// Prime benchmark with limit 2000 (matches `mynux_bench::PRIME_SRC`).
const PRIME_2000: &str = r#"
function is_prime n:Int returns:Int {
    if n < 2 {
        return 0
    }
    if n % 2 == 0 {
        if n == 2 {
            return 1
        }
        return 0
    }
    let i 3
    while i * i <= n {
        if n % i == 0 {
            return 0
        }
        set i i + 2
    }
    return 1
}

function count_primes n:Int returns:Int {
    let c 0
    let x 2
    while x <= n {
        if (is_prime x) == 1 {
            set c c + 1
        }
        set x x + 1
    }
    return c
}

function main {
    let result (count_primes 2000)
    echo "primes:" $result
    return 0
}
"#;

/// Prime benchmark with limit 10000 (matches `benchmarks/performance/algo/prime.mynux`).
const PRIME_10000: &str = r#"
function is_prime n:Int returns:Int {
    if n < 2 {
        return 0
    }
    if n % 2 == 0 {
        if n == 2 {
            return 1
        }
        return 0
    }
    let i 3
    while i * i <= n {
        if n % i == 0 {
            return 0
        }
        set i i + 2
    }
    return 1
}

function count_primes n:Int returns:Int {
    let c 0
    let x 2
    while x <= n {
        if (is_prime x) == 1 {
            set c c + 1
        }
        set x x + 1
    }
    return c
}

function main {
    let result (count_primes 10000)
    echo "primes:" $result
    return 0
}
"#;

#[derive(Clone)]
struct BenchResult {
    name: String,
    outcome: NativeOutcome,
    warmup: usize,
    samples_ms: Vec<f64>,
    median_ms: f64,
    p95_ms: f64,
    evidence: Vec<(String, usize, usize, usize)>,
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    let n = sorted.len();
    if n == 1 {
        return sorted[0];
    }
    let idx = ((p / 100.0) * (n as f64 - 1.0)).round() as usize;
    sorted[idx.min(n - 1)]
}

fn run_bench(name: &str, src: &str, warmup: usize, samples: usize) -> Result<BenchResult, String> {
    let program = compile_once(src).map_err(|e| e.to_string())?;

    // Warmup runs are discarded from steady-state statistics.
    for _ in 0..warmup {
        let _ = program.execute().map_err(|e| e.to_string())?;
    }

    let first = program.execute().map_err(|e| e.to_string())?;

    let mut times = Vec::with_capacity(samples);
    for _ in 0..samples {
        let start = Instant::now();
        let outcome = program.execute().map_err(|e| e.to_string())?;
        let elapsed = start.elapsed().as_secs_f64() * 1000.0;
        times.push(elapsed);
        // The compiled entry is deterministic; later runs must match the first.
        if outcome.stdout != first.stdout || outcome.error != first.error {
            return Err(format!(
                "nondeterministic native run: first {:?}, later {:?}",
                first, outcome
            ));
        }
    }

    let mut sorted = times.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let median_ms = percentile(&sorted, 50.0);
    let p95_ms = percentile(&sorted, 95.0);

    let evidence = program
        .evidence()
        .iter()
        .map(|e| (e.name.clone(), e.code_bytes, e.relocs, e.addr))
        .collect();

    Ok(BenchResult {
        name: name.to_owned(),
        outcome: first,
        warmup,
        samples_ms: times,
        median_ms,
        p95_ms,
        evidence,
    })
}

fn json_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn write_json(path: &Path, result: &BenchResult) -> Result<(), String> {
    let samples: Vec<String> = result
        .samples_ms
        .iter()
        .map(|v| format!("{v:.6}"))
        .collect();
    let evidence: Vec<String> = result
        .evidence
        .iter()
        .map(|(name, bytes, relocs, addr)| {
            format!(
                r#"{{"function":"{}","code_bytes":{},"relocs":{},"addr":"{:#x}"}}"#,
                json_escape(name),
                bytes,
                relocs,
                addr
            )
        })
        .collect();
    let error_json = result
        .outcome
        .error
        .as_ref()
        .map(|e| format!(r#""{}""#, json_escape(e)))
        .unwrap_or_else(|| "null".to_owned());
    let body = format!(
        r#"{{"backend":"cranelift-jit","cranelift_version":"{}","name":"{}","exit_code":{},"stdout":"{}","error":{},"samples":{},"median_ms":{:.6},"p95_ms":{:.6},"warmup":{},"evidence":{}}}"#,
        CRANELIFT_VERSION,
        json_escape(&result.name),
        result.outcome.exit_code,
        json_escape(&result.outcome.stdout.trim_end()),
        error_json,
        format!("[{}]", samples.join(",")),
        result.median_ms,
        result.p95_ms,
        result.warmup,
        format!("[{}]", evidence.join(",")),
    );
    fs::write(path, body).map_err(|e| e.to_string())
}

fn write_summary(path: &Path, results: &[BenchResult]) -> Result<(), String> {
    let mut md = String::new();
    md.push_str("# Native Cranelift JIT backend — run report\n\n");
    md.push_str(&format!("- Cranelift version: `{CRANELIFT_VERSION}`\n"));
    md.push_str(
        "- Backend: genuine JIT-generated x86_64 machine code (no tree-walk / VM execution)\n\n",
    );
    for r in results {
        md.push_str(&format!("## {}\n\n", r.name));
        md.push_str(&format!("- stdout: `{}`\n", r.outcome.stdout.trim_end()));
        md.push_str(&format!("- exit code: {}\n", r.outcome.exit_code));
        if let Some(err) = &r.outcome.error {
            md.push_str(&format!("- error: `{err}`\n"));
        }
        md.push_str(&format!("- samples: {}\n", r.samples_ms.len()));
        md.push_str(&format!("- median: {:.6} ms\n", r.median_ms));
        md.push_str(&format!("- p95: {:.6} ms\n\n", r.p95_ms));
        md.push_str("| function | code bytes | relocs | entry address |\n");
        md.push_str("|---|---:|---:|---|\n");
        for (name, bytes, relocs, addr) in &r.evidence {
            md.push_str(&format!(
                "| `{name}` | {bytes} | {relocs} | `{addr:#x}` |\n"
            ));
        }
        md.push('\n');
    }
    fs::write(path, md).map_err(|e| e.to_string())
}

fn out_dir() -> PathBuf {
    let manifest = env!("CARGO_MANIFEST_DIR");
    PathBuf::from(manifest)
        .join("../../.work/native")
        .canonicalize()
        .unwrap_or_else(|_| PathBuf::from(".work/native"))
}

fn main() -> Result<(), String> {
    if std::env::args()
        .skip(1)
        .any(|arg| arg == "--version" || arg == "-V")
    {
        println!(concat!(
            "mynux ",
            env!("CARGO_PKG_VERSION"),
            " (tool: mynux-native-run)"
        ));
        return Ok(());
    }
    let out = out_dir();
    fs::create_dir_all(&out).map_err(|e| e.to_string())?;

    let warmup = std::env::var("NATIVE_WARMUP")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(3);
    let samples = std::env::var("NATIVE_SAMPLES")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(30);

    let results = vec![
        run_bench("primes 2000 (PRIME_SRC)", PRIME_2000, warmup, samples)?,
        run_bench("primes 10000 (prime.mynux)", PRIME_10000, warmup, samples)?,
    ];

    for r in &results {
        let file = out.join(format!(
            "{}.json",
            r.name.replace(' ', "_").replace('/', "_")
        ));
        write_json(&file, r)?;
        println!(
            "[{}] stdout={:?} median={:.6}ms p95={:.6}ms -> {}",
            r.name,
            r.outcome.stdout.trim_end(),
            r.median_ms,
            r.p95_ms,
            file.display()
        );
    }

    let summary = out.join("summary.md");
    write_summary(&summary, &results)?;
    println!("summary -> {}", summary.display());
    Ok(())
}
