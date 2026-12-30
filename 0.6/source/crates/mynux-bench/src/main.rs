//! Mynux performance benchmark (guide 7.1, six metric groups).
//!
//! Usage:
//! ```text
//! mynux-bench [--samples N] [--warmup N] [--out-dir DIR] [--exe PATH]
//!             [--no-cleanup]
//! ```
//!
//! Reports are written to `benchmarks/results/` as JSON + CSV. Temporary
//! scripts live in a Mynux-specific subdir of the system temp directory and
//! are removed on exit.

mod bench;
mod report;
mod stats;

use std::env;
use std::path::PathBuf;

use bench::{BenchConfig, Metric, Status, ALLOC_N, FUNC_CALL_N};

fn repo_root() -> PathBuf {
    // CARGO_MANIFEST_DIR = <root>/crates/mynux-bench
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest
        .parent()
        .and_then(|p| p.parent())
        .map(|p| p.to_path_buf())
        .unwrap_or(manifest)
}

fn resolve_exe(root: &std::path::Path) -> Option<PathBuf> {
    if let Some(v) = env::var_os("MYNUX_EXE") {
        let p = PathBuf::from(v);
        if p.is_file() {
            return Some(p);
        }
    }
    for name in ["mynux.exe", "mynuxc.exe", "mynux"] {
        let p = root.join(name);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

struct Args {
    samples: usize,
    warmup: usize,
    out_dir: Option<PathBuf>,
    exe: Option<PathBuf>,
    cleanup: bool,
}

fn parse_args() -> Args {
    let mut args = Args {
        samples: 15,
        warmup: 3,
        out_dir: None,
        exe: None,
        cleanup: true,
    };
    let mut it = env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--samples" => args.samples = it.next().and_then(|v| v.parse().ok()).unwrap_or(15),
            "--warmup" => args.warmup = it.next().and_then(|v| v.parse().ok()).unwrap_or(3),
            "--out-dir" => args.out_dir = it.next().map(PathBuf::from),
            "--exe" => args.exe = it.next().map(PathBuf::from),
            "--no-cleanup" => args.cleanup = false,
            "-h" | "--help" => {
                println!("mynux-bench [--samples N] [--warmup N] [--out-dir DIR] [--exe PATH] [--no-cleanup]");
                std::process::exit(0);
            }
            other => {
                eprintln!("未知参数: {other}");
                std::process::exit(2);
            }
        }
    }
    args
}

/// Append derived per-call / throughput rows next to their base metric.
fn add_derived(metrics: &mut Vec<Metric>) {
    let mut extras: Vec<Metric> = Vec::new();
    for m in metrics.iter() {
        if m.samples.is_empty() {
            continue;
        }
        match m.id.as_str() {
            "func-call-treewalk" | "func-call-vm" => {
                let unit = "µs/call";
                let samples: Vec<f64> = m
                    .samples
                    .iter()
                    .map(|ms| ms * 1000.0 / FUNC_CALL_N as f64)
                    .collect();
                extras.push(Metric {
                    id: format!("{}-percall", m.id),
                    title: format!("{} (per call)", m.title),
                    category: m.category,
                    backend: m.backend,
                    unit,
                    status: m.status,
                    reason: m.reason.clone(),
                    note: format!("派生指标：整段墙钟 / {FUNC_CALL_N} 次调用，单位 µs/call。"),
                    samples,
                });
            }
            "alloc-object-treewalk" => {
                let samples: Vec<f64> = m
                    .samples
                    .iter()
                    .map(|ms| ALLOC_N as f64 / (ms / 1000.0))
                    .collect();
                extras.push(Metric {
                    id: format!("{}-throughput", m.id),
                    title: format!("{} (allocation rate)", m.title),
                    category: m.category,
                    backend: m.backend,
                    unit: "objects/s",
                    status: m.status,
                    reason: m.reason.clone(),
                    note: format!(
                        "派生指标：{ALLOC_N} 个保留对象 / 分配耗时（秒）。GC 未实现，不含回收。"
                    ),
                    samples,
                });
            }
            "alloc-list-treewalk" => {
                let samples: Vec<f64> = m
                    .samples
                    .iter()
                    .map(|ms| ALLOC_N as f64 / (ms / 1000.0))
                    .collect();
                extras.push(Metric {
                    id: format!("{}-throughput", m.id),
                    title: format!("{} (allocation rate)", m.title),
                    category: m.category,
                    backend: m.backend,
                    unit: "elements/s",
                    status: m.status,
                    reason: m.reason.clone(),
                    note: format!("派生指标：{ALLOC_N} 个列表元素 / 分配耗时（秒）。"),
                    samples,
                });
            }
            _ => {}
        }
    }
    metrics.append(&mut extras);
}

fn print_table(metrics: &[Metric]) {
    println!(
        "{:<32} {:<17} {:<13} {:>3} {:>10} {:>10} {:>10}  {}",
        "id", "category", "backend", "n", "median", "p95", "p99", "unit/status"
    );
    println!("{:-<120}", "");
    for m in metrics {
        let st = stats::summarize(&m.samples);
        let med = if st.n > 0 {
            format!("{:.3}", st.median)
        } else {
            "-".into()
        };
        let p95 = if st.n > 0 {
            format!("{:.3}", st.p95)
        } else {
            "-".into()
        };
        let p99 = if st.n > 0 {
            format!("{:.3}", st.p99)
        } else {
            "-".into()
        };
        let status = match m.status {
            Status::Ok => "ok".to_string(),
            Status::Skipped => format!("skip: {}", m.reason),
            Status::Failed => format!("FAIL: {}", m.reason),
        };
        println!(
            "{:<32} {:<17} {:<13} {:>3} {:>10} {:>10} {:>10}  {} [{}]",
            m.id, m.category, m.backend, st.n, med, p95, p99, m.unit, status
        );
    }
}

fn main() {
    if std::env::args()
        .skip(1)
        .any(|arg| arg == "--version" || arg == "-V")
    {
        println!(concat!(
            "mynux ",
            env!("CARGO_PKG_VERSION"),
            " (tool: mynux-bench)"
        ));
        return;
    }
    // 解释器求值/编译可能有递归，调试构建帧较大；在一个大栈线程里跑基准，
    // 避免主线程默认栈深度导致的误报式栈溢出。
    let child = std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(run_inner)
        .expect("无法创建基准线程");
    let code = child.join().unwrap_or(1);
    std::process::exit(code);
}

fn run_inner() -> i32 {
    let args = parse_args();
    let root = repo_root();
    bench::prepend_posix_path(&root);

    let temp_dir = env::temp_dir().join(format!("mynux-bench-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&temp_dir);

    let exe = args.exe.or_else(|| resolve_exe(&root));
    let cfg = BenchConfig {
        samples: args.samples,
        warmup: args.warmup,
        repo_root: root.clone(),
        exe: exe.clone(),
        temp_dir: temp_dir.clone(),
    };

    let mut metrics = bench::run_all(&cfg);
    add_derived(&mut metrics);

    let out_dir = args
        .out_dir
        .unwrap_or_else(|| root.join("benchmarks").join("results"));
    let meta = report::ReportMeta {
        samples: args.samples,
        warmup: args.warmup,
        repo_root: root.clone(),
        exe,
        temp_dir: temp_dir.clone(),
    };

    print_table(&metrics);

    let code = match report::write_reports(&metrics, &meta, &out_dir) {
        Ok((json, csv)) => {
            println!("\n报告已写入:");
            println!("  JSON: {}", json.display());
            println!("  CSV:  {}", csv.display());
            0
        }
        Err(e) => {
            eprintln!("\n报告写入失败: {e}");
            1
        }
    };

    if args.cleanup {
        let _ = std::fs::remove_dir_all(&temp_dir);
    } else {
        println!("\n保留临时目录: {}", temp_dir.display());
    }
    code
}
