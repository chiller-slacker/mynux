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
    let mut src: Option<&str> = None;
    let mut out: Option<&str> = None;
    let mut max_steps: Option<usize> = None;
    let mut explain = false;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "-o" | "--output" => {
                out = args.get(i + 1).map(|s| s.as_str());
                i += 2;
            }
            "--max-steps" => {
                max_steps = args
                    .get(i + 1)
                    .and_then(|s| s.parse::<usize>().ok());
                i += 2;
            }
            "--explain" => {
                explain = true;
                i += 1;
            }
            other if other.starts_with('-') => {
                eprintln!("mynux-aot: 未知选项 `{other}`");
                return ExitCode::from(2);
            }
            other => {
                src = Some(other);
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

    match compile_aot_exe(&source, std::path::Path::new(out_path), &opts) {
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
            // Build-time rejection: no in-artifact interpreter fallback, and the
            // partial output is cleaned up by the compiler.
            eprintln!("mynux-aot: 构建失败: {e}");
            ExitCode::from(1)
        }
    }
}
