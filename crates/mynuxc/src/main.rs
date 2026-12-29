use std::env;
use std::fs;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use mynux_ast::Stmt;
use mynux_parser::parse_program;
use mynux_resolver::{check_user_symbol, is_builtin, is_keyword, PathIndex};
use mynux_runtime::{new_env, Runtime};

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() {
    let code = real_main();
    std::process::exit(code);
}

fn real_main() -> i32 {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        print_usage();
        return 2;
    }
    match args[0].as_str() {
        "--version" | "-V" | "version" => {
            println!(
                "mynux {} (Mynux 0.3 command-first language; Rust tree-walk interpreter + bytecode VM + cycle GC)",
                VERSION
            );
            println!(
                "build: workspace crates 12; target: {}",
                std::env::consts::OS
            );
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
        "run" => {
            if args.len() < 2 {
                eprintln!("mynux: run 需要一个 .mynux 文件");
                return 2;
            }
            cmd_run(Path::new(&args[1]))
        }
        "check" => {
            if args.len() < 2 {
                eprintln!("mynux: check 需要一个 .mynux 文件");
                return 2;
            }
            cmd_check(Path::new(&args[1]))
        }
        "repl" => cmd_repl(),
        "commands" => cmd_commands(args.get(1).map(|s| Path::new(s))),
        "which" => cmd_which(&args[1..]),
        "test" => cmd_test(args.get(1).map(|s| Path::new(s))),
        "vm" => {
            if args.len() < 2 {
                eprintln!("mynux: vm 需要一个 .mynux 文件");
                return 2;
            }
            cmd_vm(Path::new(&args[1]))
        }
        other => {
            eprintln!("mynux: 未知子命令 '{}'", other);
            eprintln!("可用：run、check、repl、commands、which、help、test、--version");
            2
        }
    }
}

fn print_usage() {
    println!("Mynux 0.3 —— 以 Linux 命令为源语法的命令式语言");
    println!();
    println!("用法：");
    println!("  mynux run <file.mynux>          执行源文件（自动调用入口 main）");
    println!("  mynux check <file.mynux>        只做词法/语法/名字检查，不执行");
    println!("  mynux repl                      交互式会话（共享变量、cwd、环境变量）");
    println!("  mynux commands [file.mynux]     列出关键字、内建、用户符号与 PATH 外部命令");
    println!("  mynux which [--file f] <name>   显示命令名解析结果");
    println!("  mynux help [name]               内建帮助；外部命令调用 --help / man");
    println!("  mynux test [tests_dir]          运行 golden 测试与 Linux 回归对照");
    println!("  mynux vm <file.mynux>           用字节码 VM 执行纯语言子集（阶段 4 部分范围）");
    println!("  mynux --version                 打印版本与构建信息");
}

fn print_parse_errors(path: &Path, src: &str, errs: &[mynux_parser::ParseError]) {
    for e in errs {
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

fn cmd_run(path: &Path) -> i32 {
    let path = absolute(path);
    let src = match fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("mynux: 无法读取 '{}': {}", path.display(), e);
            return 2;
        }
    };
    let program = match parse_program(&src) {
        Ok(p) => p,
        Err(errs) => {
            print_parse_errors(&path, &src, &errs);
            return 2;
        }
    };
    run_on_large_stack(move || {
        let mut rt = Runtime::new(path);
        let source_label = rt.main_path.to_string_lossy().to_string();
        rt.register_source(source_label, &src);
        let root_env = new_env(None);
        match rt.run_program_in_env(&program, root_env) {
            Ok(code) => code,
            Err(e) => {
                eprintln!("mynux: {}", mynux_runtime::render_error(&e, rt.sources()));
                e.cli_code
            }
        }
    })
}

fn run_on_large_stack<F>(f: F) -> i32
where
    F: FnOnce() -> i32 + Send + 'static,
{
    const STACK_SIZE: usize = 64 * 1024 * 1024;
    match std::thread::Builder::new()
        .name("mynux-runtime".to_string())
        .stack_size(STACK_SIZE)
        .spawn(f)
    {
        Ok(handle) => match handle.join() {
            Ok(code) => code,
            Err(_) => {
                eprintln!("mynux: RuntimeError: 运行时线程异常终止");
                1
            }
        },
        Err(e) => {
            eprintln!("mynux: RuntimeError: 无法创建运行时线程: {}", e);
            1
        }
    }
}

fn cmd_check(path: &Path) -> i32 {
    let src = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("mynux: 无法读取 '{}': {}", path.display(), e);
            return 2;
        }
    };
    let program = match parse_program(&src) {
        Ok(p) => p,
        Err(errs) => {
            print_parse_errors(path, &src, &errs);
            return 2;
        }
    };
    let index = PathIndex::from_env();
    let mut bad = false;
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
    if bad {
        2
    } else {
        0
    }
}

fn cmd_repl() -> i32 {
    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut rt = Runtime::new(cwd.join("<repl>.mynux"));
    let repl_label = rt.main_path.to_string_lossy().to_string();
    let env_root = new_env(None);
    let stdin = io::stdin();
    let mut buffer = String::new();
    println!("Mynux 0.3 REPL —— 输入 :quit 或 Ctrl-D 退出；exit N 退出程序");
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

fn cmd_help(name: Option<&str>) -> i32 {
    let name = match name {
        None => {
            print_usage();
            return 0;
        }
        Some(n) => n,
    };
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
        eprintln!("mynux: 未找到命令 '{}'", name);
        1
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

fn cmd_vm(path: &Path) -> i32 {
    let src = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("mynux vm: 无法读取 '{}': {}", path.display(), e);
            return 2;
        }
    };
    let program = match parse_program(&src) {
        Ok(p) => p,
        Err(errs) => {
            print_parse_errors(path, &src, &errs);
            return 2;
        }
    };
    run_on_large_stack(move || match mynux_vm::run_program_detailed(&program) {
        Ok(out) => {
            if !out.output.is_empty() {
                print!("{}", out.output);
            }
            match out.value {
                mynux_vm::Value::Int(i) => (i & 0xff) as i32,
                _ => 0,
            }
        }
        Err(e) => {
            let code = e.cli_code();
            eprintln!("mynux vm: {}", e);
            code
        }
    })
}

fn cmd_test(tests_arg: Option<&Path>) -> i32 {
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
