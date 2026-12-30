use std::env;
use std::fs;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use mynux_ast::Stmt;
use mynux_parser::parse_program;
use mynux_resolver::{check_user_symbol, is_builtin, is_keyword, PathIndex};
use mynux_runtime::{new_env, Runtime};

/// CLI 侧可选阶段计时探针：受 `MNUX_CLI_PROFILE=1` 控制；默认关闭，
/// 不改变程序输出、退出码与默认路径。与运行时侧 `MNUX_RUNTIME_PROFILE`
/// 互补（进程创建/CLI 初始化/解析/Resovler/编译/错误渲染归本侧），
/// 命名前缀避免与其 runtime 探针冲突。
fn cli_profile_enabled() -> bool {
    env::var("MNUX_CLI_PROFILE")
        .map(|v| v == "1" || v == "true")
        .unwrap_or(false)
}

/// 记录一个阶段耗时；探针关闭时为零开销（仅一次 env 读取）。
fn prof_log(seg: &str, started: Instant) {
    if cli_profile_enabled() {
        eprintln!(
            "mynux-cli-profile: {:<16} {:.3} ms",
            seg,
            started.elapsed().as_secs_f64() * 1000.0
        );
    }
}

fn main() {
    // On a Chinese Windows console the default code page is 936 (GBK), which
    // renders Mynux's UTF-8 output as mojibake.  Switch an attached console to
    // UTF-8 before anything is printed; a no-op elsewhere.
    mynux_runtime::session::init_console_utf8();
    let code = real_main();
    std::process::exit(code);
}

fn real_main() -> i32 {
    let cli_start = Instant::now();
    let args: Vec<String> = env::args().skip(1).collect();
    prof_log("argv", cli_start);
    if args.is_empty() {
        print_usage();
        prof_log("exit", cli_start);
        return 2;
    }
    let code = match args[0].as_str() {
        "--version" | "-V" | "version" => {
            println!(concat!(
                "mynux ",
                env!("CARGO_PKG_VERSION"),
                " (Mynux command-first language; Rust tree-walk interpreter + bytecode VM + Cranelift native + cycle GC)"
            ));
            println!("build: target: {}", std::env::consts::OS);
            0
        }
        "--help" | "-h" | "help" => {
            if args.len() >= 2 {
                cmd_help(Some(&args[1]))
            } else {
                print_usage();
                0
            }
        }
        // `--help` before the file name is a help request, not a file called
        // "--help"; `mynux help run` already prints the same text.
        "run" | "check" | "vm" | "native"
            if args.iter().skip(1).any(|a| a == "--help" || a == "-h") =>
        {
            cmd_help(Some(&args[0]))
        }
        "run" => match parse_invocation(&args[1..], false) {
            Ok(inv) => cmd_run(Path::new(&inv.file), inv.max_steps, &inv.script_args),
            Err(e) => {
                eprintln!("mynux run: {}", e);
                2
            }
        },
        "check" => {
            let (strict, rest) = parse_flag(&args[1..], "--strict-borrow");
            if rest.is_empty() {
                eprintln!("mynux: check 需要一个 .mynux 文件");
                return 2;
            }
            let paths: Vec<PathBuf> = rest.iter().map(PathBuf::from).collect();
            cmd_check_paths(&paths, strict)
        }
        "explain" => cmd_explain(&args[1..]),
        "repl" => cmd_repl(),
        "commands" => cmd_commands(args.get(1).map(|s| Path::new(s))),
        "which" => cmd_which(&args[1..]),
        "test" => cmd_test(&args[1..]),
        "vm" => cmd_vm(&args[1..]),
        "native" => cmd_native(&args[1..]),
        "pkg" => cmd_pkg(&args[1..]),
        "lsp" => cmd_forward("mynux-lsp", &args[1..]),
        "debug" => cmd_forward("mynux-dbg", &args[1..]),
        "prof" => cmd_forward("mynux-prof", &args[1..]),
        "aot" => {
            // 透明转发前统一校验参数形态：`aot` 与 run/vm/native 使用同一套
            // 「文件后是脚本参数」语义，绝不允许 `aot f.mynux -o out extra`
            // 把 extra 当成第二个源文件而失败。
            match parse_invocation(&args[1..], true) {
                Ok(_) => cmd_forward("mynux-aot", &args[1..]),
                Err(e) => {
                    eprintln!("mynux aot: {}", e);
                    2
                }
            }
        }
        "crawl" => cmd_crawl(&args[1..]),
        other => {
            eprintln!("mynux: 未知子命令 '{}'", other);
            eprintln!("可用：run、check、repl、commands、which、help、test、vm、native、aot、pkg、lsp、debug、prof、crawl、--version");
            2
        }
    };
    prof_log("exit", cli_start);
    code
}

fn print_usage() {
    println!("Mynux 0.6 —— 以 Linux 命令为源语法的命令式语言");
    println!();
    println!("用法：");
    println!("  mynux run [--max-steps N] <file.mynux> [args...]  执行源文件（自动调用入口 main）；--max-steps 设置步数上限");
    println!("  mynux check [--strict-borrow] <file.mynux>...  只做词法/语法/名字检查，不执行；可一次给多个文件；--strict-borrow 开启借用/所有权静态诊断");
    println!("  mynux explain [错误码]          解释 check 诊断代码（如 E1201）的含义与修复建议");
    println!("  mynux run/check 的语义约定：命令参数裸 true/false/null 在调用用户函数/标准库时是真 Bool/Null；");
    println!("  mynux repl                      交互式会话（共享变量、cwd、环境变量）");
    println!("  mynux commands [file.mynux]     列出关键字、内建、用户符号与 PATH 外部命令");
    println!("  mynux which [--file f] <name>   显示命令名解析结果");
    println!("  mynux help [name]               内建/关键字/CLI 命令帮助；标准库模块见附录 C");
    println!("  mynux test [tests_dir]          运行 golden、vm、native 与 Linux 回归对照");
    println!("  mynux vm [--max-steps N] <file.mynux> [args...]");
    println!("                                  用字节码 VM 执行纯语言子集；--max-steps 设上限（默认 1000 万，按 opcode 计）");
    println!("  mynux native [--explain] [--max-steps N] <file.mynux> [args...]");
    println!("                                  字节码经 Cranelift JIT 执行可证明纯计算子集；不支持时回退 run；--explain 输出命中/回退说明");
    println!("  mynux aot <src.mynux> -o <out> [--max-steps N] [--explain]");
    println!("                                  编译为独立可执行制品（PE32+/静态 ELF64）；不嵌入解释器，构建期失败退出 1");
    println!("  mynux lsp                       启动 LSP 语言服务（JSON-RPC over stdio），透明代理 mynux-lsp");
    println!("  mynux debug                      DAP 风格调试会话，透明代理 mynux-dbg；程序路径/断点经 DAP launch/setBreakpoints 传入");
    println!("  mynux prof <file.mynux> [--json <out.json>]");
    println!("                                  运行 profiler 并输出文本报告（--json 另写 JSON 报告），透明代理 mynux-prof");
    println!("  · 文件后的多余位置参数由三个后端一致接受，留给脚本 argv（参见 mynux help run）。");
    println!("  mynux pkg <subcommand> [...]     包管理（add/install/verify/list/remove/prune），详见 mynux pkg --help");
    println!("  mynux crawl fetch <url> [...]    单次只读 GET；mynux crawl <url> [--max-pages N ...] 多页编排，详见 mynux crawl --help");
    println!("  mynux --version                 打印版本与构建信息");
}

fn print_parse_errors(path: &Path, src: &str, errs: &[mynux_parser::ParseError]) {
    let mut seen = std::collections::HashSet::new();
    for e in errs {
        let key = (
            e.span.start,
            e.span.end,
            e.span.line,
            e.span.col,
            e.message.as_str(),
        );
        if !seen.insert(key) {
            continue;
        }
        eprintln!(
            "mynux: {}:{}:{}: 语法错误: {}",
            path.display(),
            e.span.line,
            e.span.col,
            e.message
        );
        print_source_excerpt(src, e.span.line, e.span.col);
    }
}

fn print_source_excerpt(src: &str, line: u32, col: u32) {
    if line == 0 {
        return;
    }
    if let Some(text) = src.lines().nth(line.saturating_sub(1) as usize) {
        eprintln!("  {:>4} | {}", line, text);
        let padding = " ".repeat(col.saturating_sub(1) as usize);
        eprintln!("       | {}^", padding);
    }
}

fn cmd_run(path: &Path, max_steps: Option<u64>, script_args: &[String]) -> i32 {
    let path = absolute(path);
    let t_read = Instant::now();
    let src = match fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("mynux: 无法读取 '{}': {}", path.display(), e);
            return 2;
        }
    };
    prof_log("read", t_read);
    // Parse AND execute on the big-stack thread: `parse_program` recurses per
    // nesting level, which overflowed the 1 MB Windows main-thread stack before
    // a controlled diagnostic could be produced.
    let script_args = script_args.to_vec();
    run_on_large_stack(move || {
        let t_parse = Instant::now();
        let program = match parse_program(&src) {
            Ok(p) => p,
            Err(errs) => {
                print_parse_errors(&path, &src, &errs);
                prof_log("parse", t_parse);
                return 2;
            }
        };
        prof_log("parse", t_parse);
        let t_exec = Instant::now();
        let mut rt = Runtime::new(path.clone());
        if let Some(n) = max_steps {
            rt.set_max_steps(n);
        }
        rt.set_script_args(path.to_string_lossy().to_string(), script_args);
        let source_label = rt.main_path.to_string_lossy().to_string();
        rt.register_source(source_label, &src);
        let root_env = new_env(None);
        let result = rt.run_program_in_env(&program, root_env);
        prof_log("exec", t_exec);
        match result {
            Ok(code) => code,
            Err(e) => {
                let t_render = Instant::now();
                eprintln!("mynux: {}", mynux_runtime::render_error(&e, rt.sources()));
                prof_log("error-render", t_render);
                e.cli_code
            }
        }
    })
}

/// 解析单个布尔旗标；返回 (是否出现, 剩余位置参数)。
fn parse_flag(args: &[String], name: &str) -> (bool, Vec<String>) {
    let mut present = false;
    let mut rest: Vec<String> = Vec::new();
    for a in args {
        if a == name {
            present = true;
        } else {
            rest.push(a.clone());
        }
    }
    (present, rest)
}

/// 解析 `--max-steps N`（含 `--max-steps=N` 形式）；返回 (步数上限, 剩余位置参数)。
/// 非法/缺省值返回用法错误描述。
fn parse_max_steps(args: &[String]) -> Result<(Option<u64>, Vec<String>), String> {
    let mut max_steps: Option<u64> = None;
    let mut rest: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--max-steps" {
            match args.get(i + 1) {
                Some(v) => match v.parse::<u64>() {
                    Ok(n) if n > 0 => max_steps = Some(n),
                    _ => return Err(format!("--max-steps 需要正整数，实际 '{}'", v)),
                },
                None => return Err("--max-steps 缺少数值参数".to_string()),
            }
            i += 2;
        } else if let Some(v) = arg.strip_prefix("--max-steps=") {
            match v.parse::<u64>() {
                Ok(n) if n > 0 => max_steps = Some(n),
                _ => return Err(format!("--max-steps 需要正整数，实际 '{}'", v)),
            }
            i += 1;
        } else {
            rest.push(arg.clone());
            i += 1;
        }
    }
    Ok((max_steps, rest))
}

/// 在当前可执行文件同目录、`bin/` 子目录（发布包布局）及测试构建布局定位工具二进制。
fn locate_tool(name: &str) -> Option<PathBuf> {
    let suffix = if cfg!(windows) { ".exe" } else { "" };
    let env_key = format!("CARGO_BIN_EXE_{}", name.replace('-', "_"));
    if let Ok(v) = env::var(&env_key) {
        let p = PathBuf::from(v);
        if p.is_file() {
            return Some(p);
        }
    }
    let file_name = format!("{}{}", name, suffix);
    let candidates: Vec<PathBuf> = if let Ok(exe) = env::current_exe() {
        let mut dirs: Vec<PathBuf> = Vec::new();
        if let Some(dir) = exe.parent() {
            dirs.push(dir.to_path_buf());
            dirs.push(dir.join("bin"));
            if let Some(parent) = dir.parent() {
                dirs.push(parent.to_path_buf());
                dirs.push(parent.join("debug"));
            }
        }
        dirs.into_iter().map(|d| d.join(&file_name)).collect()
    } else {
        Vec::new()
    };
    for p in candidates {
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

/// 透明转发到同目录工具二进制（lsp / debug / prof / aot）：stdin/stdout/stderr 与退出码透传，
/// 本层不向 stdout 打印额外内容；二进制缺失或启动失败退出码 1。
fn cmd_forward(tool: &str, args: &[String]) -> i32 {
    let exe = match locate_tool(tool) {
        Some(p) => p,
        None => {
            eprintln!(
                "mynux: 找不到工具二进制 '{}'（应与 mynux 同目录或位于其 bin/ 下）",
                tool
            );
            return 1;
        }
    };
    match Command::new(&exe)
        .args(args)
        .stdin(std::process::Stdio::inherit())
        .stdout(std::process::Stdio::inherit())
        .stderr(std::process::Stdio::inherit())
        .status()
    {
        Ok(status) => status.code().unwrap_or(1),
        Err(e) => {
            eprintln!("mynux: 无法启动 '{}': {}", tool, e);
            1
        }
    }
}

/// `mynux crawl` 子命令：提供单次只读 `fetch` 与直接 `<url>` 多页编排抓取，
/// 直接调用 `mynux-crawl` 引擎；CLI 层不复制抓取/重试/robots 业务逻辑。
fn cmd_crawl(args: &[String]) -> i32 {
    match args.first().map(|s| s.as_str()) {
        Some("--help") | Some("-h") | Some("help") => {
            print_crawl_help();
            0
        }
        Some("fetch") => cmd_crawl_fetch(&args[1..]),
        Some(_) => cmd_crawl_run(args),
        None => {
            eprintln!("mynux crawl: 缺少子命令或 URL；可用：fetch <url>、<url> [选项]、help");
            eprintln!("用法：mynux crawl fetch <url> [--out file] [--respect-robots] [--max-bytes N] [--no-redirect]");
            eprintln!("      mynux crawl <url> [--max-pages N] [--depth N] [--concurrency N] [--interval MS] [--same-host|--any-host] [--timeout-ms N] [--max-body N] [--selector S]");
            2
        }
    }
}

fn cmd_crawl_run(args: &[String]) -> i32 {
    let mut max_pages = 100usize;
    let mut max_depth = 2usize;
    let mut concurrency = 4usize;
    let mut interval_ms = 100u64;
    let mut same_host_only = true;
    let mut timeout_ms: Option<u64> = None;
    let mut max_body: Option<usize> = None;
    let mut selector: Option<String> = None;
    let mut url: Option<String> = None;

    let usage_err = |msg: String| -> i32 {
        eprintln!("mynux crawl: {}", msg);
        eprintln!("用法：mynux crawl <url> [--max-pages N] [--depth N] [--concurrency N] [--interval MS] [--same-host|--any-host] [--timeout-ms N] [--max-body N] [--selector S]");
        2
    };

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        let take_val = |i: &mut usize| -> Option<&str> {
            *i += 1;
            args.get(*i).map(|s| s.as_str())
        };
        match arg {
            "--help" | "-h" | "help" => {
                print_crawl_help();
                return 0;
            }
            "--max-pages" => {
                let Some(v) = take_val(&mut i) else {
                    return usage_err("--max-pages 需要一个正整数".into());
                };
                match v.parse::<usize>() {
                    Ok(n) if n >= 1 => max_pages = n,
                    _ => return usage_err(format!("--max-pages 需要正整数（>=1），实际 '{}'", v)),
                }
            }
            "--depth" => {
                let Some(v) = take_val(&mut i) else {
                    return usage_err("--depth 需要一个非负整数".into());
                };
                match v.parse::<usize>() {
                    Ok(n) => max_depth = n,
                    Err(_) => return usage_err(format!("--depth 需要非负整数，实际 '{}'", v)),
                }
            }
            "--concurrency" => {
                let Some(v) = take_val(&mut i) else {
                    return usage_err("--concurrency 需要一个正整数".into());
                };
                match v.parse::<usize>() {
                    Ok(n) if n >= 1 => concurrency = n,
                    _ => {
                        return usage_err(format!("--concurrency 需要正整数（>=1），实际 '{}'", v))
                    }
                }
            }
            "--interval" => {
                let Some(v) = take_val(&mut i) else {
                    return usage_err("--interval 需要一个非负整数（毫秒）".into());
                };
                match v.parse::<u64>() {
                    Ok(n) => interval_ms = n,
                    Err(_) => {
                        return usage_err(format!("--interval 需要非负整数（毫秒），实际 '{}'", v))
                    }
                }
            }
            "--same-host" => same_host_only = true,
            "--any-host" => same_host_only = false,
            "--timeout-ms" => {
                let Some(v) = take_val(&mut i) else {
                    return usage_err("--timeout-ms 需要一个正整数（毫秒）".into());
                };
                match v.parse::<u64>() {
                    Ok(n) if n >= 1 => timeout_ms = Some(n),
                    _ => return usage_err(format!("--timeout-ms 需要正整数（>=1），实际 '{}'", v)),
                }
            }
            "--max-body" => {
                let Some(v) = take_val(&mut i) else {
                    return usage_err("--max-body 需要一个非负整数".into());
                };
                match v.parse::<usize>() {
                    Ok(n) => max_body = Some(n),
                    Err(_) => return usage_err(format!("--max-body 需要非负整数，实际 '{}'", v)),
                }
            }
            "--selector" => {
                let Some(v) = take_val(&mut i) else {
                    return usage_err("--selector 需要一个选择器表达式".into());
                };
                if let Err(e) = mynux_crawl::Selector::parse(v) {
                    return usage_err(format!("--selector 选择器非法 '{}': {}", v, e));
                }
                selector = Some(v.to_string());
            }
            other if other.starts_with('-') => {
                return usage_err(format!("未知选项 {}", other));
            }
            other => {
                if url.is_none() {
                    url = Some(other.to_string());
                } else {
                    return usage_err(format!("多余参数 '{}'", other));
                }
            }
        }
        i += 1;
    }

    let Some(seed) = url else {
        return usage_err("缺少 URL".into());
    };
    if let Err(e) = mynux_crawl::Url::parse(&seed) {
        eprintln!("mynux crawl: {}", e);
        return 2;
    }

    let mut client = mynux_crawl::ClientConfig::default();
    if let Some(ms) = timeout_ms {
        client.timeout = Duration::from_millis(ms);
    }
    if let Some(n) = max_body {
        client.max_body = n;
    }
    client.retry.max_attempts = 1;

    let cfg = mynux_crawl::CrawlConfig {
        max_concurrency: concurrency,
        per_host_min_interval: Duration::from_millis(interval_ms),
        max_depth,
        same_host_only,
        max_pages,
        capture_html: selector.is_some(),
        client,
    };
    let client_cfg_for_selector = cfg.client.clone();
    let crawler = mynux_crawl::Crawler::new(cfg);
    let (mut records, summary) = crawler.crawl_with_stats(&[seed]);
    // 稳定输出顺序（完成顺序由 worker 并发决定，按 URL 排序便于脚本处理）。
    records.sort_by(|a, b| a.url.cmp(&b.url));

    let fetch_client = selector
        .as_ref()
        .map(|_| mynux_crawl::Client::new(client_cfg_for_selector));
    for rec in &records {
        let status = rec
            .status
            .map(|s| s.to_string())
            .unwrap_or_else(|| "-".into());
        let detail = rec
            .title
            .clone()
            .or_else(|| rec.error.clone())
            .unwrap_or_default()
            .replace('\n', " ")
            .replace('\t', " ");
        match (&selector, &fetch_client, &rec.status) {
            (Some(sel), Some(fc), Some(s)) if *s < 400 => {
                if let Ok(resp) = fc.get(&rec.url) {
                    let texts = mynux_crawl::lang::select_text(&resp.decoded_text(), sel)
                        .unwrap_or_default();
                    println!("{}\t{}\t{}\t{}", status, rec.url, detail, texts.join(" | "));
                } else {
                    println!("{}\t{}\t{}", status, rec.url, detail);
                }
            }
            _ => println!("{}\t{}\t{}", status, rec.url, detail),
        }
    }
    eprintln!(
        "mynux crawl: pages={} errors={} blocked={}",
        summary.pages, summary.errors, summary.blocked
    );
    if summary.pages == 0 {
        1
    } else {
        0
    }
}

fn cmd_crawl_fetch(args: &[String]) -> i32 {
    let mut out: Option<PathBuf> = None;
    let mut respect_robots = false;
    let mut no_redirect = false;
    let mut max_bytes: Option<usize> = None;
    let mut url: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].clone();
        match arg.as_str() {
            "--help" | "-h" | "help" => {
                print_crawl_help();
                return 0;
            }
            "--out" => {
                i += 1;
                match args.get(i) {
                    Some(v) => out = Some(PathBuf::from(v)),
                    None => {
                        eprintln!("mynux crawl fetch: --out 需要一个文件路径");
                        return 2;
                    }
                }
            }
            "--respect-robots" => respect_robots = true,
            "--no-redirect" => no_redirect = true,
            "--max-bytes" => {
                i += 1;
                match args.get(i).and_then(|v| v.parse::<usize>().ok()) {
                    Some(n) => max_bytes = Some(n),
                    None => {
                        eprintln!(
                            "mynux crawl fetch: --max-bytes 需要非负整数，实际 '{}'",
                            args.get(i).unwrap_or(&String::new())
                        );
                        return 2;
                    }
                }
            }
            other if other.starts_with('-') => {
                eprintln!("mynux crawl fetch: 未知选项 {}", other);
                return 2;
            }
            other => {
                if url.is_none() {
                    url = Some(other.to_string());
                } else {
                    eprintln!("mynux crawl fetch: 多余参数 '{}'", other);
                    return 2;
                }
            }
        }
        i += 1;
    }
    let url = match url {
        Some(u) => u,
        None => {
            eprintln!("用法：mynux crawl fetch <url> [--out file] [--respect-robots] [--max-bytes N] [--no-redirect]");
            return 2;
        }
    };

    let mut config = mynux_crawl::ClientConfig::default();
    // 验证口径：10s 超时、0 重试、不保留 Cookie 会话、固定验证 UA。
    config.timeout = Duration::from_secs(10);
    config.connect_timeout = Duration::from_secs(10);
    config.follow_redirects = !no_redirect;
    config.retry.max_attempts = 1;
    config.respect_robots = respect_robots;
    config.accept_cookies = false;
    config.user_agent = "mynux-0.5-validation/0.1".to_string();
    if let Some(n) = max_bytes {
        config.max_body = n;
    }

    let client = mynux_crawl::Client::new(config);
    match client.get(&url) {
        Ok(resp) => {
            let status = resp.status;
            let body_len = resp.body.len();
            match &out {
                Some(p) => {
                    if let Err(e) = fs::write(p, &resp.body) {
                        eprintln!("mynux crawl: 写 '{}': {}", p.display(), e);
                        return 1;
                    }
                }
                None => {
                    if status < 400 {
                        print!("{}", resp.decoded_text());
                    }
                }
            }
            if status >= 400 {
                eprintln!(
                    "mynux crawl: HTTP {} 抓取失败: {}（body {} 字节）",
                    status, url, body_len
                );
                return 1;
            }
            eprintln!("mynux crawl: {} {} bytes={}", resp.status, url, body_len);
            0
        }
        Err(e) => {
            let code = if e.kind == mynux_crawl::ErrorKind::InvalidUrl {
                2
            } else {
                1
            };
            eprintln!("mynux crawl: {}", e);
            code
        }
    }
}

fn print_crawl_help() {
    println!("mynux crawl —— 爬虫 CLI（Mynux 0.6.0）");
    println!();
    println!("用法一（单页只读 GET）：mynux crawl fetch <url> [选项]");
    println!("用法二（多页编排抓取）：mynux crawl <url> [选项]");
    println!();
    println!("fetch 选项：");
    println!("  --out <file>          把响应原始字节写入文件（默认解码后文本输出到 stdout）");
    println!("  --respect-robots      请求前遵守目标 /robots.txt 规则（默认关闭）");
    println!("  --max-bytes <N>       响应体字节上限（0 不限制；缺省 10 MiB）");
    println!("  --no-redirect         不跟随 3xx 重定向（默认跟随，最多 5 次）");
    println!();
    println!("多页抓取选项（mynux crawl <url>）：");
    println!("  --max-pages <N>       最多抓取页面数（含种子页，默认 100，>=1）");
    println!("  --depth <N>           最大链接深度（种子为 0，默认 2）");
    println!("  --concurrency <N>     并发 worker 数（默认 4，>=1）");
    println!("  --interval <MS>       同一主机两次请求最小间隔毫秒（默认 100）");
    println!("  --same-host           仅跟随同 host 链接（默认开启）");
    println!("  --any-host            允许跟随跨 host 链接");
    println!("  --timeout-ms <N>      单请求超时毫秒（默认使用引擎 15000ms，>=1）");
    println!("  --max-body <N>        单页响应体字节上限（0 不限制，默认 10 MiB）");
    println!("  --selector <S>        合法 CSS 选择器；对成功页（HTTP<400）额外提取命中元素文本");
    println!();
    println!(
        "多页输出格式：每行一条记录 `<status>\\t<url>\\t<title 或错误摘要>`，按 url 字典序排序；"
    );
    println!("  HTTP 状态缺失时 `<status>` 为 `-`；指定 --selector 时第 4 列为命中元素文本（以 ` | ` 分隔）。");
    println!("  汇总行 `<pages/errors/blocked>` 输出到 stderr；HTTP 4xx/5xx 记录仍计入 pages 且不直接判失败。");
    println!();
    println!(
        "fetch 固定验证口径：10s 超时、0 重试、不保存 Cookie、UA `mynux-0.5-validation/0.1`。"
    );
    println!(
        "退出码：fetch 为 0 成功、2 用法/参数/非法 URL、1 网络/抓取/写入错误（含 HTTP 4xx/5xx）；"
    );
    println!(
        "  多页抓取为 0 至少抓取到一页（含非 2xx）、2 用法/参数/非法 URL/非法选择器、1 零页产出。"
    );
}

fn run_on_large_stack<F>(f: F) -> i32
where
    F: FnOnce() -> i32 + Send + 'static,
{
    match run_on_large_stack_ret(move || Ok::<i32, ()>(f())) {
        Ok(Ok(code)) => code,
        Ok(Err(())) => {
            eprintln!("mynux: RuntimeError: 运行时线程异常终止");
            1
        }
        Err(_) => {
            eprintln!("mynux: RuntimeError: 无法创建运行时线程");
            1
        }
    }
}

/// Spawn the closure on a 64 MB stack thread and return its value. The native
/// compile path (parser -> VM bytecode -> Cranelift codegen) can walk a deep
/// left-deep expression; running it on the process default stack would overflow
/// before any controlled diagnostic is produced.
fn run_on_large_stack_ret<F, T>(f: F) -> Result<T, ()>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    const STACK_SIZE: usize = 64 * 1024 * 1024;
    std::thread::Builder::new()
        .name("mynux-runtime".to_string())
        .stack_size(STACK_SIZE)
        .spawn(f)
        .map_err(|_| ())?
        .join()
        .map_err(|_| ())
}

fn cmd_check(path: &Path, strict_borrow: bool) -> i32 {
    cmd_check_paths(&[path.to_path_buf()], strict_borrow)
}

/// Check every file given on the command line; the exit code is 0 only when all
/// of them pass (`mynux check a.mynux b.mynux` used to silently ignore the rest).
fn cmd_check_paths(paths: &[PathBuf], strict_borrow: bool) -> i32 {
    let mut code = 0;
    for path in paths {
        if cmd_check_file(path, strict_borrow) != 0 {
            code = 2;
        }
    }
    code
}

/// Module resolution root data shared by `check` and `run`.
fn module_search_roots(path: &Path) -> (PathBuf, Option<PathBuf>) {
    // Project root: nearest ancestor carrying `mynux.toml`, like the runtime.
    let project_root = mynux_runtime::find_project_root(path).unwrap_or_else(|| {
        path.parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| PathBuf::from("."))
    });
    (project_root, path.parent().map(|p| p.to_path_buf()))
}

fn module_file_exists(name: &str, project_root: &Path, main_dir: Option<&Path>) -> bool {
    if let Some(rest) = name.strip_prefix("std.") {
        return !rest.contains('.') && mynux_runtime::is_std_module(rest);
    }
    let segs: Vec<&str> = name.split('.').collect();
    if segs.is_empty() || segs.iter().any(|s| s.is_empty()) {
        return false;
    }
    // 逐段大小写敏感扫描（P1-14）：Windows 的 is_file() 对 `app.Util` 会命中
    // 磁盘上的 `app/util.mynux`，但运行时按模块声明名严格比对并拒绝；check 若
    // 用大小写不敏感判定就会与 run 分叉（check=0 / run=1）。
    let dir_has_child = |dir: &Path, child: &str| -> Option<PathBuf> {
        std::fs::read_dir(dir).ok()?.find_map(|e| {
            let p = e.ok()?.path();
            (p.file_name()?.to_str()? == child).then_some(p)
        })
    };
    let mut roots = vec![project_root.to_path_buf()];
    if let Some(dir) = main_dir {
        roots.push(dir.to_path_buf());
    }
    for root in roots {
        let mut base = root.clone();
        let mut ok = true;
        for s in &segs[..segs.len() - 1] {
            match dir_has_child(&base, s) {
                Some(p) => base = p,
                None => {
                    ok = false;
                    break;
                }
            }
        }
        if !ok {
            continue;
        }
        let last = segs[segs.len() - 1];
        let stem = dir_has_child(&base, &format!("{last}.mynux"));
        if stem.map(|p| p.is_file()).unwrap_or(false) {
            return true;
        }
        if let Some(dir2) = dir_has_child(&base, last) {
            if dir2.join("mod.mynux").is_file() {
                return true;
            }
        }
    }
    // vendor 安装包布局（P1-15）：`vendor/<pkg>/<version>/…` 与 `vendor/<pkg>/…`。
    // 与运行时 resolve_vendor_module 的目录搜索一致：版本层目录（排序稳定）优先，
    // 其次包根；入口文件按 lib/src/根 相同候选顺序。同样逐段大小写敏感。
    let vendor_root = project_root.join("vendor");
    if vendor_root.is_dir() {
        let pkg = segs[0];
        if let Some(pkg_root) = dir_has_child(&vendor_root, pkg) {
            if pkg_root.is_dir() {
                let mut version_dirs: Vec<PathBuf> = Vec::new();
                if let Ok(entries) = std::fs::read_dir(&pkg_root) {
                    let mut dirs: Vec<PathBuf> = entries
                        .filter_map(|e| e.ok())
                        .map(|e| e.path())
                        .filter(|p| p.is_dir())
                        .collect();
                    dirs.sort();
                    version_dirs.extend(dirs);
                }
                version_dirs.push(pkg_root.clone());
                for dir in &version_dirs {
                    let hit: Vec<PathBuf> = match &segs[1..] {
                        [] => vec![
                            dir.join("lib").join(format!("{}.mynux", pkg)),
                            dir.join("lib").join("mod.mynux"),
                            dir.join("src").join(format!("{}.mynux", pkg)),
                            dir.join("src").join("mod.mynux"),
                            dir.join(format!("{}.mynux", pkg)),
                        ],
                        sub => {
                            let mut stem = PathBuf::new();
                            for s in sub {
                                stem.push(s);
                            }
                            vec![
                                dir.join("lib").join(&stem).with_extension("mynux"),
                                dir.join("lib").join(&stem).join("mod.mynux"),
                                dir.join("src").join(&stem).with_extension("mynux"),
                                dir.join("src").join(&stem).join("mod.mynux"),
                                dir.join(&stem).with_extension("mynux"),
                            ]
                        }
                    };
                    if hit.iter().any(|p| p.is_file()) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

fn cmd_check_file(path: &Path, strict_borrow: bool) -> i32 {
    let t_read = Instant::now();
    let src = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("mynux: 无法读取 '{}': {}", path.display(), e);
            return 2;
        }
    };
    prof_log("read", t_read);
    // Everything runs on the 64 MB stack thread: `parse_program` recurses per
    // nesting level and the static/borrow passes walk the AST, so a long
    // left-associative chain (e.g. 200 000 `+` terms) or deep nesting used to
    // overflow the 1 MB main-thread stack on Windows with no diagnostic at all.
    let path_owned = path.to_path_buf();
    run_on_large_stack(move || check_on_this_thread(&path_owned, &src, strict_borrow))
}

fn check_on_this_thread(path: &Path, src: &str, strict_borrow: bool) -> i32 {
    let t_parse = Instant::now();
    let program = match parse_program(src) {
        Ok(p) => p,
        Err(errs) => {
            print_parse_errors(path, src, &errs);
            prof_log("parse", t_parse);
            return 2;
        }
    };
    prof_log("parse", t_parse);
    let t_resolve = Instant::now();
    let index = PathIndex::from_env();
    let mut bad = false;
    let (project_root, main_dir) = module_search_roots(path);
    let module_exists = |name: &str| module_file_exists(name, &project_root, main_dir.as_deref());
    for diag in mynux_parser::static_check_program_with_imports(&program, Some(&module_exists)) {
        let tag = match diag.severity {
            mynux_parser::StaticSeverity::Error => {
                bad = true;
                "错误"
            }
            mynux_parser::StaticSeverity::Warning => "警告",
        };
        eprintln!(
            "mynux: {}:{}:{}: {}[{}] {}: {}",
            path.display(),
            diag.span.line,
            diag.span.col,
            tag,
            diag.code(),
            diag.kind,
            diag.message
        );
        print_source_excerpt(&src, diag.span.line, diag.span.col);
    }
    for stmt in &program.items {
        match stmt {
            Stmt::Function(f) => {
                if let Err(msg) = check_user_symbol("函数", &f.name, &index) {
                    eprintln!(
                        "mynux: {}:{}:{}: 名字冲突: {}",
                        path.display(),
                        f.span.line,
                        f.span.col,
                        msg
                    );
                    bad = true;
                }
            }
            Stmt::Class(c) => {
                if let Err(msg) = check_user_symbol("类", &c.name, &index) {
                    eprintln!(
                        "mynux: {}:{}:{}: 名字冲突: {}",
                        path.display(),
                        c.span.line,
                        c.span.col,
                        msg
                    );
                    bad = true;
                }
            }
            _ => {}
        }
    }
    if strict_borrow {
        // Dedupe by (span, kind): the same pattern reachable through nested
        // blocks used to print the identical diagnostic twice.
        let mut seen: std::collections::HashSet<(usize, usize, u32, u32, &'static str)> =
            std::collections::HashSet::new();
        for diag in mynux_resolver::borrow_check(&program) {
            if !seen.insert((
                diag.span.start,
                diag.span.end,
                diag.span.line,
                diag.span.col,
                diag.kind,
            )) {
                continue;
            }
            eprintln!(
                "mynux: {}:{}:{}: 错误[{}] {}: {}",
                path.display(),
                diag.span.line,
                diag.span.col,
                mynux_parser::static_code_for_kind(diag.kind),
                diag.kind,
                diag.message
            );
            bad = true;
        }
    }
    prof_log("resolver", t_resolve);
    if bad {
        2
    } else {
        0
    }
}

/// `mynux explain [CODE...]`: 打印诊断标题 + 一行修复建议；无参数时列出全部代码。
fn cmd_explain(args: &[String]) -> i32 {
    if args.is_empty() {
        println!("mynux explain <错误码>：查看 check 诊断的含义与修复建议");
        println!("可用错误码：");
        for code in [
            "E1201", "E1202", "E1203", "E1204", "E1205", "E1206", "E1207", "E1208", "E1209",
            "E1210", "E1211", "E1212", "E1213",
        ] {
            if let Some((title, _)) = mynux_parser::static_explain(code) {
                println!("  {}  {}", code, title);
            }
        }
        return 0;
    }
    let mut code_out = 0;
    for raw in args {
        let code = raw.trim().to_ascii_uppercase();
        match mynux_parser::static_explain(&code) {
            Some((title, hint)) => {
                println!("{}", code);
                println!("  含义：{}", title);
                println!("  修复：{}", hint);
            }
            None => {
                eprintln!("mynux explain: 未知错误码 '{}'", raw);
                code_out = 2;
            }
        }
    }
    code_out
}

fn cmd_repl() -> i32 {
    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut rt = Runtime::new(cwd.join("<repl>.mynux"));
    let repl_label = rt.main_path.to_string_lossy().to_string();
    let env_root = new_env(None);
    let stdin = io::stdin();
    let mut buffer = String::new();
    println!("Mynux 0.6 REPL —— 输入 :quit 或 Ctrl-D 退出；exit N 退出程序");
    loop {
        let prompt = if buffer.is_empty() {
            "mynux> "
        } else {
            "  ...> "
        };
        print!("{}", prompt);
        let _ = io::stdout().flush();
        let mut line = String::new();
        match stdin.lock().read_line(&mut line) {
            Ok(0) => {
                println!();
                break;
            }
            Ok(_) => {}
            Err(e) => {
                eprintln!("mynux: 读取输入失败: {}", e);
                break;
            }
        }
        if buffer.is_empty() {
            let t = line.trim();
            if t == ":quit" || t == ":exit" || t == "quit()" {
                break;
            }
            if t.is_empty() {
                continue;
            }
        }
        buffer.push_str(&line);
        if brace_balance(&buffer) > 0 {
            continue;
        }
        let src = std::mem::take(&mut buffer);
        rt.register_source(repl_label.clone(), &src);
        match parse_program(&src) {
            Ok(program) => match rt.repl_exec(&program, &env_root) {
                Ok(Some(code)) => return code,
                Ok(None) => {}
                Err(e) => eprintln!("{}", mynux_runtime::render_error(&e, rt.sources())),
            },
            Err(errs) => {
                for e in errs {
                    eprintln!(
                        "语法错误: {}:{}: {}",
                        if e.span.line == 0 { 1 } else { e.span.line },
                        if e.span.col == 0 { 1 } else { e.span.col },
                        e.message
                    );
                }
            }
        }
    }
    0
}

fn brace_balance(s: &str) -> i32 {
    let mut depth = 0i32;
    let mut chars = s.chars().peekable();
    let mut in_single = false;
    let mut in_double = false;
    while let Some(c) = chars.next() {
        if in_single {
            if c == '\'' {
                in_single = false;
            }
            continue;
        }
        if in_double {
            if c == '\\' {
                let _ = chars.next();
            } else if c == '"' {
                in_double = false;
            }
            continue;
        }
        match c {
            '\\' => {
                let _ = chars.next();
            }
            '\'' => in_single = true,
            '"' => in_double = true,
            '#' => {
                for n in chars.by_ref() {
                    if n == '\n' {
                        break;
                    }
                }
            }
            '{' => depth += 1,
            '}' => depth -= 1,
            _ => {}
        }
    }
    depth
}

fn collect_top_level_symbols(program: &mynux_ast::Program) -> (Vec<String>, Vec<String>) {
    let mut funcs = Vec::new();
    let mut classes = Vec::new();
    for stmt in &program.items {
        match stmt {
            Stmt::Function(f) => funcs.push(f.name.clone()),
            Stmt::Class(c) => classes.push(c.name.clone()),
            _ => {}
        }
    }
    (funcs, classes)
}

fn cmd_commands(file: Option<&Path>) -> i32 {
    let (funcs, classes) = match file {
        Some(p) => {
            let src = match fs::read_to_string(p) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("mynux: 无法读取 '{}': {}", p.display(), e);
                    return 2;
                }
            };
            match parse_program(&src) {
                Ok(prog) => collect_top_level_symbols(&prog),
                Err(errs) => {
                    print_parse_errors(p, &src, &errs);
                    return 2;
                }
            }
        }
        None => (Vec::new(), Vec::new()),
    };
    let index = PathIndex::from_env();
    let mut out = String::new();
    out.push_str("# Mynux keywords\n");
    for k in mynux_resolver::KEYWORDS_02 {
        out.push_str(&format!("[keyword] {}\n", k));
    }
    out.push_str("# Mynux builtins\n");
    for b in mynux_resolver::BUILTINS_02 {
        out.push_str(&format!("[builtin] {}\n", b));
    }
    if file.is_some() {
        out.push_str(&format!(
            "# User symbols from {}\n",
            file.map(|p| p.display().to_string()).unwrap_or_default()
        ));
        for f in &funcs {
            out.push_str(&format!("[user function] {}\n", f));
        }
        for c in &classes {
            out.push_str(&format!("[user type] {}\n", c));
        }
    }
    let ext = index.list_commands();
    out.push_str(&format!("# External commands on PATH ({})\n", ext.len()));
    for (name, path) in ext {
        out.push_str(&format!("[external] {}\t{}\n", name, path.display()));
    }
    // Ignore broken pipe (e.g. `mynux commands | head`) instead of panicking.
    let _ = io::stdout().write_all(out.as_bytes());
    let _ = io::stdout().flush();
    0
}

fn cmd_which(args: &[String]) -> i32 {
    let mut file: Option<PathBuf> = None;
    let mut name: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--file" && i + 1 < args.len() {
            file = Some(PathBuf::from(&args[i + 1]));
            i += 2;
        } else if name.is_none() {
            name = Some(args[i].clone());
            i += 1;
        } else {
            i += 1;
        }
    }
    let name = match name {
        Some(n) => n,
        None => {
            eprintln!("用法：mynux which [--file file.mynux] <name>");
            return 2;
        }
    };
    if is_keyword(&name) {
        println!("{}: keyword (Mynux 语言关键字/保留词)", name);
        return 0;
    }
    if is_builtin(&name) {
        println!(
            "{}: builtin (Mynux 内建命令；绕过请用 command {})",
            name, name
        );
        return 0;
    }
    if let Some(f) = file {
        if let Ok(src) = fs::read_to_string(&f) {
            if let Ok(program) = parse_program(&src) {
                let (funcs, classes) = collect_top_level_symbols(&program);
                if funcs.contains(&name) {
                    println!("{}: user function ({})", name, f.display());
                    return 0;
                }
                if classes.contains(&name) {
                    println!("{}: user type / constructor ({})", name, f.display());
                    return 0;
                }
            }
        }
    }
    let index = PathIndex::from_env();
    match index.find_external(&name) {
        Some(p) => {
            println!("{}: external ({})", name, p.display());
            0
        }
        None => {
            println!("{}: not found", name);
            1
        }
    }
}

/// 标准库模块名；`help <模块>` 给出附录 C 指引。
/// 单一来源：`mynux_std::STD_MODULE_NAMES`（与 run/vm 的导出表同源）。
const STD_MODULES: &[&str] = mynux_std::STD_MODULE_NAMES;

fn cmd_help(name: Option<&str>) -> i32 {
    let name = match name {
        None => {
            print_usage();
            return 0;
        }
        Some(n) => n,
    };
    if let Some(text) = cli_command_help(name) {
        println!("{} —— Mynux CLI 命令", name);
        println!("{}", text);
        return 0;
    }
    if let Some(text) = builtin_help(name) {
        println!("{} —— Mynux 内建命令", name);
        println!("{}", text);
        return 0;
    }
    if let Some(text) = keyword_help(name) {
        println!("{} —— Mynux 关键字", name);
        println!("{}", text);
        return 0;
    }
    let mod_short = name.strip_prefix("std.").unwrap_or(name);
    if STD_MODULES.contains(&mod_short) {
        eprintln!(
            "mynux: '{}' 是标准库模块（可用模块：std.{} 等，短名 {}）；标准库 API 请查《用户与AI使用指南》第 13 章与第 17 章",
            name,
            mod_short,
            mod_short
        );
        return 1;
    }
    let index = PathIndex::from_env();
    if let Some(path) = index.find_external(name) {
        let status = Command::new(&path).arg("--help").status();
        if let Ok(st) = status {
            if st.success() {
                return 0;
            }
        }
        // Fallback: man <name>
        if let Some(man) = index.find_external("man") {
            let st = Command::new(man).arg(name).status();
            if let Ok(s) = st {
                if s.success() {
                    return 0;
                }
            }
        }
        eprintln!(
            "mynux: '{}' 的 --help/man 都不可用（路径 {}）",
            name,
            path.display()
        );
        1
    } else {
        eprintln!(
            "mynux: 未找到命令、内建或关键字 '{}'；若是标准库模块请查附录 C，外部命令可用 mynux which {} 检查",
            name, name
        );
        1
    }
}

/// 内置 CLI 子命令帮助；与 `print_usage` 中的命令表保持一致。
fn cli_command_help(name: &str) -> Option<&'static str> {
    match name {
        "run" => Some("mynux run [--max-steps N] <file.mynux> [args...]\n  执行源文件（自动调用入口 main）；程序 exit N 透传为退出码。\n  --max-steps N：设置单次执行步数上限，默认 2500000；N 必须为正整数，缺失或非法时退出码 2。\n\n  步数单位：run 与 native 都按「语句 + 循环迭代」计数（while/for 每轮 1 步）；\n  同一条循环迭代在 vm 里约折合 8 条 opcode。三后端默认值与单位不同，\n  因此同一个 N 在三者下的迭代轮数不同（大致比例 run : native : vm = 1 : 1 : 1/8）。\n  只想验证「不挂住」时给 vm 更小的 N 即可；求可移植结果请固定 --max-steps 并\n  只比较 rc 是否为步数超限。"),
        "check" => Some("mynux check [--strict-borrow] <file.mynux>...\n  只做词法/语法/名字检查，不执行；可一次给多个文件，全部通过才退出码 0。\n  诊断格式：错误[E1201] 缺少返回值: ...，源码片段与 ^ 定位；错误退出 2，警告不影响退出码。\n  已覆盖：缺少返回路径、await 上下文、未声明命令参数变量、缺失 import 模块、\n  main 带参、重复声明、const 重赋值、泛型实参个数/未知类型参数。\n  --strict-borrow：额外调用借用/所有权静态检查（常量重赋值、借用逃逸、闭包捕获后重赋值）。\n  每个错误码的含义与修复建议见 `mynux explain <错误码>`。"),
        "explain" => Some("mynux explain [错误码]\n  打印 check 诊断代码（E1201..E1213）的含义与一行修复建议；不带参数列出全部代码。\n  未知错误码退出码 2。"),
        "repl" => Some("mynux repl\n  交互式会话：共享变量、cwd 与环境变量；:quit 或 Ctrl-D 退出。"),
        "commands" => Some("mynux commands [file.mynux]\n  列出关键字、内建、用户符号以及 PATH 上的外部命令。"),
        "which" => Some("mynux which [--file f] <name>\n  显示名字解析结果：关键字 / 内建 / 用户函数 / 外部命令。"),
        "help" => Some("mynux help [name]\n  查看内建命令、关键字或本 CLI 子命令帮助；标准库模块请查附录 C。"),
        "test" => Some("mynux test [tests_dir]\n  运行 golden、vm、native 与 Linux 回归对照固定集成测试。\n  全部通过退出码 0；存在失败，或一项测试都未执行时退出码非零。"),
        "vm" => Some("mynux vm [--max-steps N] <file.mynux> [args...]\n  用字节码 VM 执行纯语言子集。\n  --max-steps N：设置单次执行步数上限，默认 10000000；N 必须为正整数，缺失或非法时退出码 2。\n\n  步数单位：vm 按「执行 1 条字节码指令」计 1 步（含循环体里的每次取变量、\n  比较、跳转），因此一条 while 迭代约 8 步，比 run/native 的语句计数粗 8 倍左右。\n  同一条死循环在 --max-steps 5000 下 run 约 2498 轮、vm 约 624 轮——这是单位差异，\n  不是步数上限失效。"),
        "native" => Some("mynux native [--explain] [--max-steps N] <file.mynux> [args...]\n  字节码经 Cranelift JIT 执行可证明纯计算子集；子集外程序回退 run。\n  --explain：在 stderr 说明命中 JIT 或回退原因；默认不输出额外解释，stdout/退出码与 run 对照不变。\n  --max-steps N：步数上限，默认 10000000（纯 JIT 路径会报你给的实际预算）。\n\n  步数单位：native 与 run 一致，按「语句 + 循环迭代」计数（每轮约 1 步）；\n  单位比 vm 的 opcode 计数粗约 8 倍。回退到 run 时按 run 的单位与预算执行。"),
        "aot" => Some("mynux aot <src.mynux> -o <out> [--max-steps N] [--explain]\n  调用真实 AOT 制品管线编译为独立可执行制品（Windows PE32+ / Linux 静态 ELF64），不嵌入解释器。\n  -o <out>：产物路径（必需）；--max-steps N：烘焙进制品的步数上限（N 为正整数，非法退出码 2）；--explain：stderr 输出编译摘要。\n  构建期拒绝（子集外功能 / 解析 / 编译失败）退出 1；产物运行时的类型守卫与故障退出码契约同 mynux native。"),
        "lsp" => Some("mynux lsp\n  启动 LSP 语言服务（JSON-RPC over stdio，Content-Length 分帧），透明代理同目录 mynux-lsp。\n  stdin/stdout/stderr 与子进程退出码原样透传；本命令不向 stdout 打印额外内容。"),
        "debug" => Some("mynux debug\n  DAP 风格调试会话，透明代理同目录 mynux-dbg；stdin/stdout/stderr 与子进程退出码原样透传。\n  程序路径、断点等经 DAP launch/setBreakpoints 请求传入；工具后端能力与子集限制见\n  docs/next/调试器与LSP契约.md。"),
        "prof" => Some("mynux prof <file.mynux> [--json <out.json>]\n  运行 profiler：事件聚合后向 stdout 输出文本报告；--json 另写 JSON 报告。\n  透明代理同目录 mynux-prof；后端能力与事件口径见调试器与 LSP 契约文档。"),
        "crawl" => Some("mynux crawl fetch <url> [--out file] [--respect-robots] [--max-bytes N] [--no-redirect]\nmynux crawl <url> [--max-pages N] [--depth N] [--concurrency N] [--interval MS] [--same-host|--any-host] [--timeout-ms N] [--max-body N] [--selector S]\n  fetch 为单次只读 GET（固定 10s 超时、0 重试）；直接 <url> 执行多页编排抓取，每行输出 `<status>\\t<url>\\t<title>`（详见 mynux crawl --help）。"),
        _ => None,
    }
}

fn builtin_help(name: &str) -> Option<&'static str> {
    match name {
        "cd" => Some("cd path\n  切换会话工作目录；不带参数时进入 HOME/USERPROFILE。"),
        "pwd" => Some("pwd\n  输出当前会话工作目录。"),
        "echo" => Some("echo arg...\n  按参数顺序输出并以空格分隔，然后换行；不解释选项。"),
        "read" => Some("read name\n  从标准输入读取一行写入变量 name；未声明时在当前作用域新建局部变量。"),
        "export" => Some("export NAME value\n  设置并导出环境变量，只对之后启动的外部子进程生效。"),
        "unset" => Some("unset NAME\n  删除会话环境变量。"),
        "exit" => Some("exit [code]\n  以退出码 code（缺省 0）结束程序/REPL。"),
        "command" => Some("command cmd arg...\n  跳过关键字、内建和用户函数，直接调用外部命令。\n  特例：command set -e 等 shell 内建会交给系统 sh 执行。"),
        "shell" => Some("shell \"script\"\n  兼容逃生口：将字符串原样交给系统 Shell（sh -c 或 cmd /C）。"),
        _ => None,
    }
}

fn keyword_help(name: &str) -> Option<&'static str> {
    match name {
        "let" => Some("let name[:Type] value\n  声明可变变量；值可以是表达式，也可以是 capture/run 命令管道。"),
        "const" => Some("const name[:Type] expression\n  声明不可变常量。"),
        "set" => Some("set name expression\nset obj.field expression\n  修改最近可见的可变绑定或对象字段。"),
        "function" => Some("function name param:Type ... returns:Type { ... }\n  定义函数；参数空格分隔，省略类型表示动态类型；函数是命令表一等条目。"),
        "class" => Some("class Name { field name Type; constructor ... { ... }; method name ... { ... } }\n  定义单类、字段、方法和构造函数。类名同时是构造命令。"),
        "if" => Some("if cond { ... } else { ... }\n  条件必须是 Bool，不做隐式真值转换。"),
        "for" => Some("for item in list { ... }\n  遍历 List。"),
        "while" => Some("while cond { ... }\n  条件为 Bool 的循环。"),
        "match" => Some("match expr { case value { ... } default { ... } }\n  第一个相等分支执行一次。"),
        "try" => Some("try { ... } catch error { ... }\n  捕获运行时错误；error 具有 message、code 字段。"),
        "throw" => Some("throw expression\n  抛出错误；文本错误生成 code=1 的 Error。"),
        "import" => Some("import app.utils / import std.fs\n  按项目根目录加载模块；std.* 为内建模块。"),
        "module" => Some("module app.main\n  声明当前文件模块名。"),
        "pub" => Some("pub function/class/...\n  导出模块成员；未加 pub 的成员只在本模块可见。"),
        "capture" => Some("capture pipeline\n  返回 stdout 文本（去掉末尾换行）；非零退出码抛 CommandError。"),
        "run" => Some("run pipeline\n  返回 ProcessResult（code/stdout/stderr），不因非零退出码抛错。"),
        _ => None,
    }
}

/// 执行类子命令（`run` / `vm` / `native`）共用的调用参数。
///
/// 三者的 CLI 解析必须完全一致（0.6 三后端一致性要求）：同一个文件 + 同一个
/// 多余参数列表，绝不允许 `run f.mynux extra` 静默成功而 `vm f.mynux extra`
/// 报 rc=2。
struct Invocation {
    max_steps: Option<u64>,
    explain: bool,
    file: String,
    /// 文件之后的位置参数。脚本 argv 支持接入后由这里直接取用；当前保留
    /// 但不消费（三者行为一致：接受并忽略，不报错）。
    script_args: Vec<String>,
}

/// 解析 `[--max-steps N] [--explain] <file> [script_args...]`。
fn parse_invocation(args: &[String], allow_explain: bool) -> Result<Invocation, String> {
    let mut max_steps: Option<u64> = None;
    let mut explain = false;
    let mut file: Option<String> = None;
    let mut script_args: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--max-steps" {
            let Some(v) = args.get(i + 1) else {
                return Err("--max-steps 缺少数值参数".to_string());
            };
            match v.parse::<u64>() {
                Ok(n) if n > 0 => max_steps = Some(n),
                _ => return Err(format!("--max-steps 需要正整数，实际 '{}'", v)),
            }
            i += 2;
        } else if let Some(v) = arg.strip_prefix("--max-steps=") {
            match v.parse::<u64>() {
                Ok(n) if n > 0 => max_steps = Some(n),
                _ => return Err(format!("--max-steps 需要正整数，实际 '{}'", v)),
            }
            i += 1;
        } else if arg == "--explain" && allow_explain {
            explain = true;
            i += 1;
        } else if file.is_none() {
            file = Some(arg.clone());
            i += 1;
        } else {
            // 文件之后的一切都是脚本参数，三者语义一致。
            script_args.push(arg.clone());
            i += 1;
        }
    }
    let Some(file) = file else {
        return Err("需要一个 .mynux 文件".to_string());
    };
    Ok(Invocation {
        max_steps,
        explain,
        file,
        script_args,
    })
}

/// VM 错误文案里既有 `CompileError:` / `TypeError:` 前缀，也有内部自带的
/// `vm: ` 前缀；CLI 已经统一加上 `mynux vm: `，重复的 `vm: ` 会渲染成
/// `mynux vm: vm: 除零错误`。这里只剥掉**紧跟已知前缀之后**的那一个 `vm: `，
/// 不触碰消息正文里出现的其他同名片段。
fn strip_vm_prefix(msg: &str) -> String {
    const PREFIXES: [&str; 2] = ["CompileError: ", "TypeError: "];
    for p in PREFIXES {
        if let Some(rest) = msg.strip_prefix(p) {
            if let Some(body) = rest.strip_prefix("vm: ") {
                return format!("{}{}", p, body);
            }
            return msg.to_string();
        }
    }
    msg.strip_prefix("vm: ")
        .map(str::to_string)
        .unwrap_or_else(|| msg.to_string())
}

fn cmd_vm(args: &[String]) -> i32 {
    let inv = match parse_invocation(args, false) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("mynux vm: {}", e);
            return 2;
        }
    };
    let max_steps = inv.max_steps.map(|n| n as usize);
    // 闭包在 `run_on_large_stack` 里执行、且要打印位置，必须拥有自己的 PathBuf。
    let path = absolute(Path::new(&inv.file));
    let t_read = Instant::now();
    let src = match fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("mynux vm: 无法读取 '{}': {}", path.display(), e);
            return 2;
        }
    };
    prof_log("read", t_read);
    let t_parse = Instant::now();
    let program = match parse_program(&src) {
        Ok(p) => p,
        Err(errs) => {
            print_parse_errors(&path, &src, &errs);
            prof_log("parse", t_parse);
            return 2;
        }
    };
    prof_log("parse", t_parse);
    let limit = max_steps.unwrap_or(mynux_vm::DEFAULT_MAX_STEPS);
    let script_name = path.to_string_lossy().to_string();
    let script_args = inv.script_args.clone();
    run_on_large_stack(move || {
        let t_compile = Instant::now();
        let out = match mynux_vm::run_program_with_script_args(
            &program,
            limit,
            &script_name,
            &script_args,
        ) {
            Ok(out) => out,
            Err(e) => {
                let code = e.cli_code();
                // 三后端统一策略：错误前的 stdout 必须刷新。VM 缓冲输出随错误
                // 带回（`partial_output`），这里先落盘再报错。
                if !e.partial_output.is_empty() {
                    print!("{}", e.partial_output);
                }
                eprintln!("mynux vm: {}", strip_vm_prefix(&e.to_string()));
                // VM 没有列信息，但行号足够定位；形态对齐树遍历诊断
                // （`文件:行` + 可选 `at function 名`）。
                if e.line > 0 {
                    eprintln!("{}:{}", path.display(), e.line);
                    if !e.chunk_name.is_empty() && e.chunk_name != "<global>" {
                        eprintln!("  at function {}", e.chunk_name);
                    }
                }
                prof_log("vm-compile", t_compile);
                return code;
            }
        };
        prof_log("vm-compile", t_compile);
        if !out.output.is_empty() {
            print!("{}", out.output);
        }
        match out.value {
            mynux_vm::Value::Int(i) => (i & 0xff) as i32,
            mynux_vm::Value::Null => 0,
            other => {
                let err = mynux_vm::VmError::type_error(format!(
                    "main 必须返回 Int 或 Null，实际返回 {}",
                    other.type_name()
                ));
                eprintln!("mynux: {}", err);
                err.cli_code()
            }
        }
    })
}

fn cmd_native(args: &[String]) -> i32 {
    let inv = match parse_invocation(args, true) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("mynux native: {}", e);
            return 2;
        }
    };
    let max_steps = inv.max_steps;
    let explain = inv.explain;
    let script_args = inv.script_args.clone();
    let path = absolute(Path::new(&inv.file));
    let t_read = Instant::now();
    let src = match fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("mynux native: 无法读取 '{}': {}", path.display(), e);
            return 2;
        }
    };
    prof_log("read", t_read);
    let t_parse = Instant::now();
    // 正式链路仍是 source → AST → VmProgram/Op → Cranelift。只有编译前
    // 明确不属于原生子集（Unsupported）的程序才回退完整 tree 后端，原
    // token/argv 不变；Parse/Compile/Runtime 错误不吞，直接按原错误退出。
    // 编译与执行都在大栈线程内完成，避免深链/深递归在进程默认栈上溢出。
    enum NativeRun {
        Ran(Result<mynux_native::NativeOutcome, mynux_native::NativeError>),
        Fallback(String),
        Fatal(mynux_native::NativeError),
    }
    prof_log("parse", t_parse);
    let outcome = run_on_large_stack_ret(move || {
        // native 线程局部步数预算覆盖；当前公开 setter 标注 test-only，
        // 生产化预算接口需求见 wave3 交接（F3/B3）。
        mynux_native::set_test_step_budget(max_steps.map(|n| n as usize));
        let t_lower = Instant::now();
        let compiled = mynux_native::compile_once(&src);
        prof_log("native-lowering", t_lower);
        match compiled {
            Ok(p) => {
                let t_exec = Instant::now();
                let ran = NativeRun::Ran(p.execute());
                prof_log("exec", t_exec);
                ran
            }
            Err(e) if e.is_unsupported() => NativeRun::Fallback(e.message),
            Err(e) => NativeRun::Fatal(e),
        }
    });

    match outcome {
        Ok(NativeRun::Fallback(reason)) => {
            if explain {
                eprintln!("mynux native: 已回退 run（原因：{reason}）");
            }
            cmd_run(&path, max_steps, &script_args)
        }
        Ok(NativeRun::Fatal(e)) => {
            eprintln!("mynux native: {e}");
            2
        }
        Ok(NativeRun::Ran(Ok(out))) => {
            if let Some(error) = out.error {
                // 三后端统一策略：错误前已产生的 stdout 一律先刷新再报错
                // （CLI 级 main 返回类型检查与运行时守卫故障同一口径）。
                if !out.stdout.is_empty() {
                    print!("{}", out.stdout);
                }
                eprintln!("mynux native: {error}");
                if out.cli_type_error || out.is_type_error {
                    2
                } else {
                    1
                }
            } else {
                if !out.stdout.is_empty() {
                    print!("{}", out.stdout);
                }
                (out.exit_code as i64 & 0xff) as i32
            }
        }
        Ok(NativeRun::Ran(Err(e))) => {
            eprintln!("mynux native: {e}");
            1
        }
        Err(_) => {
            eprintln!("mynux native: RuntimeError: 运行时线程异常终止");
            1
        }
    }
}

fn cmd_test(args: &[String]) -> i32 {
    if let Some(first) = args.first() {
        if first == "--help" || first == "-h" {
            println!("mynux test [tests_dir]");
            println!("  运行 golden、vm、native 与 Linux 回归对照固定集成测试。");
            println!("  全部通过退出码 0；存在失败，或一项测试都未执行时退出码非零。");
            return 0;
        }
    }
    let tests_arg = args.first().map(|s| Path::new(s));
    let exe = match env::current_exe() {
        Ok(e) => e,
        Err(e) => {
            eprintln!("mynux: 无法确定 mynux 可执行文件路径: {}", e);
            return 1;
        }
    };
    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let tests_dir = match tests_arg {
        Some(p) => absolute(p),
        None => match mynux_tests::locate_tests_dir(&cwd, &exe) {
            Some(p) => p,
            None => {
                eprintln!("mynux: 找不到 tests 目录；请在 Mynux 项目根目录运行，或执行 mynux test <tests_dir>");
                return 1;
            }
        },
    };
    if !tests_dir.is_dir() {
        eprintln!("mynux: tests 目录不存在: {}", tests_dir.display());
        return 1;
    }
    let summary = mynux_tests::run_all(&exe, &tests_dir);
    for m in &summary.messages {
        println!("{}", m);
    }
    println!();
    println!(
        "测试汇总：通过 {}，失败 {}，跳过 {}",
        summary.passed, summary.failed, summary.skipped
    );
    if !summary.executed() {
        eprintln!("未执行任何测试");
        return 1;
    }
    if summary.ok() {
        0
    } else {
        1
    }
}

fn absolute(p: &Path) -> PathBuf {
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(p)
    }
}

// ============================ pkg 包管理子命令 ============================

/// pkg 子命令共享选项。
struct PkgOpts {
    registry: Option<String>,
    project: Option<PathBuf>,
    locked: bool,
    offline: bool,
}

fn cmd_pkg(args: &[String]) -> i32 {
    if args.is_empty() {
        eprintln!("mynux pkg: 缺少子命令；可用：add、install、verify、list、remove、prune、help");
        eprintln!(
            "用法：mynux pkg <subcommand> [--registry SPEC] [--project DIR] [--locked] [--offline]"
        );
        return 2;
    }
    match args[0].as_str() {
        "--help" | "-h" | "help" => {
            print_pkg_help();
            0
        }
        "add" => pkg_add(&args[1..]),
        "install" => pkg_install(&args[1..]),
        "verify" => pkg_verify(&args[1..]),
        "list" => pkg_list(&args[1..]),
        "remove" | "rm" => pkg_remove(&args[1..]),
        "prune" => pkg_prune(&args[1..]),
        other => {
            eprintln!("mynux pkg: 未知子命令 '{}'", other);
            eprintln!("可用：add、install、verify、list、remove、prune、help");
            2
        }
    }
}

/// 解析 pkg 共享选项；返回 (选项, 位置参数)。用法错误以 `Err` 描述。
fn parse_pkg_opts(args: &[String]) -> Result<(PkgOpts, Vec<String>), String> {
    let mut opts = PkgOpts {
        registry: None,
        project: None,
        locked: false,
        offline: false,
    };
    let mut positional: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].clone();
        match a.as_str() {
            "--registry" | "-r" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| format!("选项 {} 需要一个注册表地址", a))?;
                opts.registry = Some(v.clone());
            }
            "--project" | "-C" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| format!("选项 {} 需要一个项目目录", a))?;
                opts.project = Some(PathBuf::from(v));
            }
            "--locked" => opts.locked = true,
            "--offline" => opts.offline = true,
            other if other.starts_with('-') => {
                return Err(format!("未知选项 {}", other));
            }
            other => positional.push(other.to_string()),
        }
        i += 1;
    }
    Ok((opts, positional))
}

/// 按共享选项构造引擎；注册表缺省取 `MYNUX_REGISTRY` 环境变量，再缺省项目内 `.mynux/registry`。
fn pkg_engine(opts: &PkgOpts) -> Result<mynux_package::Engine, mynux_package::PackageError> {
    let project = match &opts.project {
        Some(p) => p.clone(),
        None => env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
    };
    let registry = opts
        .registry
        .clone()
        .or_else(|| env::var("MYNUX_REGISTRY").ok())
        .unwrap_or_else(|| {
            project
                .join(".mynux")
                .join("registry")
                .to_string_lossy()
                .into_owned()
        });
    let mut engine = mynux_package::Engine::from_spec(&registry, &project)?;
    engine.set_offline(opts.offline);
    Ok(engine)
}

/// 包管理错误归一化：非 0 退出码（与既有 CLI 口径：运行/外部错误退出 1）。
fn pkg_report(err: mynux_package::PackageError) -> i32 {
    eprintln!("mynux pkg: {}", err);
    1
}

fn pkg_add(args: &[String]) -> i32 {
    let (opts, positional) = match parse_pkg_opts(args) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("mynux pkg add: {}", e);
            return 2;
        }
    };
    let name = match positional.first() {
        Some(n) => n.clone(),
        None => {
            eprintln!("mynux pkg add: 缺少包名；用法：mynux pkg add <name> [requirement]");
            return 2;
        }
    };
    let requirement = positional
        .get(1)
        .cloned()
        .unwrap_or_else(|| "*".to_string());

    let engine = match pkg_engine(&opts) {
        Ok(e) => e,
        Err(e) => return pkg_report(e),
    };
    match engine.add(&name, &requirement) {
        Ok(report) => {
            for (n, v) in &report.packages {
                println!("  {} {}", n, v);
            }
            println!(
                "已安装 {} 个包（vendor: {}）",
                report.packages.len(),
                report.vendor_dir.display()
            );
            0
        }
        Err(e) => pkg_report(e),
    }
}

fn pkg_install(args: &[String]) -> i32 {
    let (opts, positional) = match parse_pkg_opts(args) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("mynux pkg install: {}", e);
            return 2;
        }
    };
    if !positional.is_empty() {
        eprintln!("mynux pkg install: 不接受位置参数；依赖清单见 manifest");
        return 2;
    }
    let engine = match pkg_engine(&opts) {
        Ok(e) => e,
        Err(e) => return pkg_report(e),
    };
    let result = if opts.locked {
        engine.install_locked()
    } else {
        engine.install()
    };
    match result {
        Ok(report) => {
            for (n, v) in &report.packages {
                println!("  {} {}", n, v);
            }
            println!(
                "已安装 {} 个包（vendor: {}）",
                report.packages.len(),
                report.vendor_dir.display()
            );
            0
        }
        Err(e) => pkg_report(e),
    }
}

fn pkg_verify(args: &[String]) -> i32 {
    let (opts, positional) = match parse_pkg_opts(args) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("mynux pkg verify: {}", e);
            return 2;
        }
    };
    if !positional.is_empty() {
        eprintln!("mynux pkg verify: 不接受位置参数");
        return 2;
    }
    let engine = match pkg_engine(&opts) {
        Ok(e) => e,
        Err(e) => return pkg_report(e),
    };
    match engine.verify() {
        Ok(report) => {
            println!(
                "校验通过：{} 个包，{} 个文件",
                report.packages, report.files
            );
            0
        }
        Err(e) => pkg_report(e),
    }
}

fn pkg_list(args: &[String]) -> i32 {
    let (opts, positional) = match parse_pkg_opts(args) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("mynux pkg list: {}", e);
            return 2;
        }
    };
    if !positional.is_empty() {
        eprintln!("mynux pkg list: 不接受位置参数");
        return 2;
    }
    let engine = match pkg_engine(&opts) {
        Ok(e) => e,
        Err(e) => return pkg_report(e),
    };
    match engine.list_packages() {
        Ok(packages) => {
            if packages.is_empty() {
                println!("（锁文件中暂无已锁定包）");
            }
            for p in &packages {
                let source = if p.source.is_empty() {
                    "-".to_string()
                } else {
                    p.source.clone()
                };
                println!(
                    "  {} {}  [{}]  archive={}",
                    p.name, p.version, source, p.archive
                );
            }
            0
        }
        Err(e) => pkg_report(e),
    }
}

fn pkg_remove(args: &[String]) -> i32 {
    let (opts, positional) = match parse_pkg_opts(args) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("mynux pkg remove: {}", e);
            return 2;
        }
    };
    let name = match positional.first() {
        Some(n) => n.clone(),
        None => {
            eprintln!("mynux pkg remove: 缺少包名；用法：mynux pkg remove <name>");
            return 2;
        }
    };
    let engine = match pkg_engine(&opts) {
        Ok(e) => e,
        Err(e) => return pkg_report(e),
    };
    match engine.remove(&name) {
        Ok(()) => {
            println!("已移除依赖 `{}`（vendor 残留与锁条目已清理）", name);
            0
        }
        Err(e) => pkg_report(e),
    }
}

fn pkg_prune(args: &[String]) -> i32 {
    let (opts, positional) = match parse_pkg_opts(args) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("mynux pkg prune: {}", e);
            return 2;
        }
    };
    if !positional.is_empty() {
        eprintln!("mynux pkg prune: 不接受位置参数");
        return 2;
    }
    let engine = match pkg_engine(&opts) {
        Ok(e) => e,
        Err(e) => return pkg_report(e),
    };
    match engine.prune() {
        Ok(report) => {
            println!(
                "修剪完成：移除 {} 个 manifest 外包目录，清理 {} 个孤儿 vendor 目录",
                report.removed.len(),
                report.orphan_dirs.len()
            );
            0
        }
        Err(e) => pkg_report(e),
    }
}

fn print_pkg_help() {
    println!("mynux pkg —— 包管理子命令（Mynux 0.6.0）");
    println!();
    println!("用法：mynux pkg <subcommand> [选项]");
    println!();
    println!("子命令：");
    println!("  mynux pkg add <name> [requirement] [--registry SPEC] [--project DIR]");
    println!("      向 manifest 追加依赖并解析安装；requirement 如 ^1.2.0，缺省 *");
    println!("  mynux pkg install [--locked] [--offline] [--registry SPEC] [--project DIR]");
    println!("      按 manifest 解析安装；--locked 严格按锁文件安装、不重新解析；");
    println!("      --offline 仅用缓存/本地来源，远端缓存未命中即报错");
    println!("  mynux pkg verify [--registry SPEC] [--project DIR]");
    println!("      依据锁文件复核归档/文件哈希，检出篡改与孤儿文件/目录");
    println!("  mynux pkg list [--project DIR]");
    println!("      列出锁文件中已锁定的包及来源");
    println!("  mynux pkg remove <name> [--project DIR]");
    println!("      移除依赖、清理 vendor 残留与锁条目");
    println!("  mynux pkg prune [--project DIR]");
    println!("      清理 manifest 已不再依赖的 vendor 目录与孤儿目录");
    println!();
    println!("通用选项：");
    println!("  --registry SPEC   注册表：本地目录 / file:// 或 http:// 只读索引");
    println!("  --project DIR     项目目录（默认当前目录）");
    println!("  --locked          安装严格锁定版本，不更新锁");
    println!("  --offline         离线模式，不从远端注册表下载");
    println!();
    println!("退出码：0 成功；2 用法/参数错误；1 包管理/校验/网络错误。");
}
