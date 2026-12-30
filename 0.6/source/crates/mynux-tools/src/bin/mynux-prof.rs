//! `mynux-prof`：profiler 二进制。
//!
//! 用法：
//! ```text
//! mynux-prof <file.mynux> [--json <out.json>]
//! ```
//! 在真 runtime 上执行程序，收集函数进入 / 退出 / 语句行事件，聚合输出
//! top 函数、调用次数、耗时占比与热点行。事件由 runtime observer 钩子回调进
//! 记录器；`mini_rt` 旧解释器路径仅保留给调试器一窗口。

use std::env;
use std::fs;
use std::path::PathBuf;

use mynux_tools::profiler::run_source;

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--version" || arg == "-V") {
        println!(concat!(
            "mynux ",
            env!("CARGO_PKG_VERSION"),
            " (tool: mynux-prof)"
        ));
        return;
    }
    if matches!(
        args.first().map(|s| s.as_str()),
        Some("--help" | "-h" | "help")
    ) {
        print_help();
        std::process::exit(0);
    }
    let mut program: Option<PathBuf> = None;
    let mut json_out: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => {
                json_out = args.get(i + 1).map(PathBuf::from);
                i += 2;
            }
            "--help" | "-h" | "help" => {
                print_help();
                std::process::exit(0);
            }
            other => {
                program = Some(PathBuf::from(other));
                i += 1;
            }
        }
    }

    let Some(path) = program else {
        eprintln!("用法：mynux-prof <file.mynux> [--json <out.json>]（帮助：mynux prof --help）");
        std::process::exit(2);
    };

    let source = match fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("mynux-prof: 无法读取 '{}': {}", path.display(), e);
            std::process::exit(2);
        }
    };

    let origin = path.to_string_lossy().to_string();
    let run = match run_source(&source, &origin) {
        Ok(run) => run,
        Err(msg) => {
            eprintln!("mynux-prof: 执行失败: {}", msg);
            std::process::exit(1);
        }
    };

    let report = run.report;

    println!("{}", report.to_text());
    if let Some(json_path) = json_out {
        if let Err(e) = fs::write(&json_path, report.to_json()) {
            eprintln!(
                "mynux-prof: 无法写 JSON 报告 '{}': {}",
                json_path.display(),
                e
            );
            std::process::exit(1);
        }
    }
}

fn print_help() {
    println!("mynux prof —— 在真实 runtime 上运行程序并输出 profiler 报告（Mynux 0.6）");
    println!();
    println!("用法：mynux prof <file.mynux> [--json <out.json>]");
    println!();
    println!("在真 runtime 上执行程序，收集函数进入/退出与语句行事件，聚合输出：");
    println!("  · top 函数（调用次数、耗时占比）");
    println!("  · 热点行");
    println!();
    println!("参数：");
    println!("  <file.mynux>       待分析的源文件（自动调用入口 main）");
    println!("  --json <out.json>  另写一份 JSON 报告到指定路径（文本报告仍输出到 stdout）");
    println!("  -h, --help         显示本帮助");
    println!();
    println!("退出码：与被执行程序一致（0 成功）；用法错误 2。");
}
