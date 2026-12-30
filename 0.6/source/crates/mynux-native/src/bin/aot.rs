//! AOT front-end binary: `mynux-aot <src.mynux> -o <out.exe>`.
//!
//! Produces a standalone PE32+ (Windows) or static ELF64 (Linux) executable
//! with the same native subset the JIT backend accepts. Out-of-subset programs
//! are rejected at build time; no interpreter fallback is embedded.

use std::fs;
use std::process::ExitCode;

use mynux_native::{compile_aot_exe, AotOptions};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if args
        .iter()
        .skip(1)
        .any(|arg| arg == "--version" || arg == "-V")
    {
        println!(concat!(
            "mynux ",
            env!("CARGO_PKG_VERSION"),
            " (tool: mynux-aot)"
        ));
        return ExitCode::SUCCESS;
    }
    let mut src: Option<&str> = None;
    let mut out: Option<&str> = None;
    let mut max_steps: Option<usize> = None;
    let mut explain = false;

    if args.len() < 2 || matches!(args[1].as_str(), "--help" | "-h" | "help") {
        print_help();
        return if args.len() < 2 {
            ExitCode::from(2)
        } else {
            ExitCode::SUCCESS
        };
    }

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "-o" | "--output" => {
                out = args.get(i + 1).map(|s| s.as_str());
                i += 2;
            }
            "--max-steps" => {
                max_steps = args.get(i + 1).and_then(|s| s.parse::<usize>().ok());
                i += 2;
            }
            "--explain" => {
                explain = true;
                i += 1;
            }
            "--help" | "-h" | "help" => {
                print_help();
                return ExitCode::SUCCESS;
            }
            other if other.starts_with('-') => {
                eprintln!("mynux-aot: 未知选项 `{other}`（帮助：mynux aot --help）");
                return ExitCode::from(2);
            }
            other => {
                // 与 `run`/`vm`/`native` 一致：位置参数按顺序吃 src，其后是脚本参数
                // （脚本 argv 尚未接入前接受并忽略，不报错）。
                if src.is_none() {
                    src = Some(other);
                }
                i += 1;
            }
        }
    }

    let Some(src_path) = src else {
        eprintln!("用法: mynux-aot <src.mynux> -o <out.exe> [--max-steps N] [--explain]");
        return ExitCode::from(2);
    };
    let Some(out_path) = out else {
        eprintln!("mynux-aot: 必须用 `-o <out.exe>` 指定产物路径");
        return ExitCode::from(2);
    };

    let source = match fs::read_to_string(src_path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("mynux-aot: 无法读取 `{src_path}`: {e}");
            return ExitCode::from(1);
        }
    };

    let opts = AotOptions {
        max_steps: max_steps.unwrap_or(mynux_native::MAX_NATIVE_STEPS),
        explain,
    };

    // AOT 后端里任何 panic（例如超长 .text 撞窗口、内部 assert）都必须变成
    // 可读的 rc=2 诊断，而不是 rc=101 的 Rust panic：CI 需要稳定的退出码。
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        compile_aot_exe(&source, std::path::Path::new(out_path), &opts)
    }));
    let result = match result {
        Ok(r) => r,
        Err(payload) => {
            let detail = payload
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| payload.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_else(|| "内部断言失败".to_string());
            // 失败必须让旧产物失效，否则 CI 会误发一个陈旧的可执行文件。
            let _ = fs::remove_file(out_path);
            eprintln!(
                "mynux-aot: 程序过大，无法 AOT 编译（内部限制：{detail}），请拆分或改用 mynux run"
            );
            return ExitCode::from(2);
        }
    };

    match result {
        Ok(artifact) => {
            eprintln!(
                "mynux-aot: 产物 {} ({} bytes, backend {}, sha256 {})",
                artifact.exe_path.display(),
                artifact.byte_len,
                artifact.backend,
                artifact.sha256
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            // 构建期拒绝：不嵌入解释器回退；同时清掉任何残留的旧产物（P2
            // 陈旧制品）。`compile_aot_exe` 自己只在成功后 rename，因此这里
            // 删除的是上一次构建留下的文件。
            if let Err(io_err) = fs::remove_file(out_path) {
                if io_err.kind() != std::io::ErrorKind::NotFound {
                    eprintln!("mynux-aot: 无法清理旧产物 `{out_path}`: {io_err}");
                }
            }
            eprintln!("mynux-aot: 构建失败: {e}");
            ExitCode::from(1)
        }
    }
}

fn print_help() {
    println!("mynux aot —— 把 Mynux 子集源码编译成独立可执行制品（Mynux 0.6）");
    println!();
    println!("用法：mynux aot <src.mynux> -o <out> [--max-steps N] [--explain]");
    println!();
    println!("参数：");
    println!("  <src.mynux>       源文件路径");
    println!("  -o, --output <out>  产物路径（必需）。Windows 输出 PE32+，Linux 输出静态 ELF64；");
    println!("                    不嵌入解释器，运行时不需要 mynux。");
    println!("  --max-steps N     烘焙进制品的步数上限（默认 10000000）；N 必须为正整数");
    println!(
        "  --explain         向 stderr 输出编译摘要（target/chunks/bytes/literals/messages/main）"
    );
    println!("  -h, --help        显示本帮助");
    println!();
    println!("支持的子集（超出即构建期拒绝，退出码 1，不留产物）：");
    println!("  · Int / Bool / Text 值、本地变量、算术与比较、if / while / for、函数与递归");
    println!("  · echo 输出、main 返回 Int 或 Null");
    println!("不支持（构建期报错）：容器与对象、类/方法、try/catch/throw、命令与管道、");
    println!("  重定向（`echo x > f` 会被拒绝，绝不静默丢弃）、枚举、模块 import。");
    println!();
    println!("退出码：0 成功；1 构建期拒绝（子集外/解析/编译失败）；2 用法错误或程序过大。");
}
