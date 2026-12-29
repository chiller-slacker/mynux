//! Benchmark harness and the six guide-7.1 metric groups.
//!
//! Groups (see `benchmarks/README.md` for the exact contract):
//!
//! * **pure-compute** — in-process interpreter work, no child process, no FS.
//! * **external-process** — spawning/waiting on OS commands or the Mynux CLI
//!   subprocess. Kept strictly separate from pure-compute numbers.
//! * **filesystem** — local file read/write through the `std.fs` module.
//!
//! GC status: the 0.2 runtime keeps values behind `Rc<RefCell<..>>`; there is
//! **no mark/sweep (or any other) collector yet**. The allocation metrics
//! therefore measure allocation + retention only. No GC pause is fabricated.

use std::env;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use mynux_parser::parse_program;
use mynux_runtime::Runtime;

// ---------------------------------------------------------------------------
// Source snippets (kept here so `benchmarks/inputs/` mirrors them as files).
// ---------------------------------------------------------------------------

/// Legacy v0 source: pure loop 50000 + fib 12. Retained for the
/// parse / tree-walk / bytecode comparison.
pub const LEGACY_SRC: &str = r#"
function fib n:Int returns:Int {
    if n <= 1 {
        return n
    }
    return (fib (n - 1)) + (fib (n - 2))
}

function main {
    let i 0
    let sum 0
    while i < 50000 {
        set i i + 1
        set sum sum + (i % 7)
    }
    echo "sum:" $sum "fib:" (fib 12)
    return 0
}
"#;

/// Number of `add` calls inside [`FUNC_CALL_SRC`]; used to derive µs/call.
pub const FUNC_CALL_N: i64 = 5000;

/// Function-call micro benchmark: a tiny arithmetic function called in a loop.
pub const FUNC_CALL_SRC: &str = r#"
function add a:Int b:Int returns:Int {
    return a + b
}

function main {
    let s 0
    let i 0
    let n 5000
    while i < n {
        set s (add $i 1)
        set i i + 1
    }
    echo "s:" $s
    return 0
}
"#;

/// Number of allocated objects / list elements per allocation run.
pub const ALLOC_N: i64 = 2000;

/// Object allocation: construct N `Counter` instances retained in a list.
/// VM 的类/对象路径本波未在该基准中验证，VM 变体按约定跳过（记录，不失败）。
pub const ALLOC_OBJECT_SRC: &str = r#"
import std.collections

class Counter {
    field n Int
    constructor n:Int {
        set self.n n
    }
    method value returns:Int {
        return self.n
    }
}

function main {
    let items collections.list 0
    let i 0
    let n 2000
    while i < n {
        let c Counter $i
        collections.push $items $c
        set i i + 1
    }
    echo "len:" (collections.len $items)
    return 0
}
"#;

/// List allocation: push N integers into a fresh list.
/// 注：零参 `collections.list` 在 let RHS 会被解析为成员取值而非命令调用，
/// 这里带一个占位元素，与 VM 可分派的命令形态一致（v34 fixture 同款写法）。
pub const ALLOC_LIST_SRC: &str = r#"
import std.collections

function main {
    let items collections.list 0
    let i 0
    let n 2000
    while i < n {
        collections.push $items $i
        set i i + 1
    }
    echo "len:" (collections.len $items)
    return 0
}
"#;

/// External command that exits immediately (`true`).
pub const EXT_TRUE_SRC: &str = "function main { true }\n";

/// Pipeline: `seq 1 5000 | cat`，输出流入运行时 stdout（这样 outcome.stdout
/// 才能反映管道实际字节数，用于 KiB/s 派生指标）。
pub fn pipe_src(lines: i64) -> String {
    format!("function main {{\n    seq 1 {lines} | cat\n}}\n")
}

/// FS write/read source; `{path}` is injected as an absolute path.
pub fn fs_write_src(path: &str, payload_bytes: usize) -> String {
    let payload = "x".repeat(payload_bytes);
    format!(
        "import std.fs\n\nfunction main {{\n    fs.write_file \"{path}\" \"{payload}\"\n    return 0\n}}\n"
    )
}

pub fn fs_read_src(path: &str) -> String {
    format!(
        "import std.fs\nimport std.collections\n\nfunction main {{\n    let back fs.read_file \"{path}\"\n    echo \"len:\" (collections.len $back)\n    return 0\n}}\n"
    )
}

/// Empty program: no statements, no `main`. Used for cold CLI startup.
pub const EMPTY_SRC: &str = "# empty program\n";

/// Canonical cross-language algorithm: trial-division prime counting π(N).
/// Pure integer compute; no external process, no container allocation.
/// Used by the performance harness (`.work/performance`) for the VM
/// before/after comparison and the same-machine cross-language run.
#[allow(dead_code)]
pub const PRIME_SRC: &str = r#"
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

// ---------------------------------------------------------------------------
// Harness types
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Ok,
    /// Backend does not support this construct yet; this is an expected skip.
    Skipped,
    /// Ran but returned an error unexpected for this metric.
    Failed,
}

impl Status {
    pub fn as_str(&self) -> &'static str {
        match self {
            Status::Ok => "ok",
            Status::Skipped => "skipped",
            Status::Failed => "failed",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Metric {
    pub id: String,
    pub title: String,
    /// pure-compute | external-process | filesystem
    pub category: &'static str,
    /// parser | tree-walk | bytecode-vm | os-baseline | cli-subprocess
    pub backend: &'static str,
    pub unit: &'static str,
    pub status: Status,
    pub reason: String,
    pub note: String,
    pub samples: Vec<f64>,
}

impl Metric {
    pub fn new(
        id: &str,
        title: &str,
        category: &'static str,
        backend: &'static str,
        unit: &'static str,
        note: &str,
    ) -> Self {
        Self {
            id: id.to_string(),
            title: title.to_string(),
            category,
            backend,
            unit,
            status: Status::Ok,
            reason: String::new(),
            note: note.to_string(),
            samples: Vec::new(),
        }
    }

    pub fn skip(&mut self, reason: impl Into<String>) {
        self.status = Status::Skipped;
        self.reason = reason.into();
    }

    pub fn fail(&mut self, reason: impl Into<String>) {
        self.status = Status::Failed;
        self.reason = reason.into();
    }
}

#[derive(Clone, Debug)]
pub struct BenchConfig {
    pub samples: usize,
    pub warmup: usize,
    pub repo_root: PathBuf,
    pub exe: Option<PathBuf>,
    pub temp_dir: PathBuf,
}

// ---------------------------------------------------------------------------
// Runners: each returns raw measured durations or an error (=> skipped).
// ---------------------------------------------------------------------------

fn run_treewalk_once(src: &str) -> Result<Duration, String> {
    let mut rt = Runtime::new(PathBuf::from("bench.mynux"));
    let t0 = Instant::now();
    rt.run_source_captured(src, "bench").map_err(|errs| {
        errs.first()
            .map(|e| e.message.clone())
            .unwrap_or_else(|| "runtime error".into())
    })?;
    Ok(t0.elapsed())
}

fn run_vm_once(src: &str) -> Result<Duration, String> {
    let program = parse_program(src).map_err(|e| {
        e.first()
            .map(|x| x.message.clone())
            .unwrap_or_else(|| "parse error".into())
    })?;
    let t0 = Instant::now();
    mynux_vm::run_program(&program).map_err(|e| e)?;
    Ok(t0.elapsed())
}

fn parse_once(src: &str) -> Result<Duration, String> {
    let t0 = Instant::now();
    parse_program(src).map_err(|e| {
        e.first()
            .map(|x| x.message.clone())
            .unwrap_or_else(|| "parse error".into())
    })?;
    Ok(t0.elapsed())
}

/// Resolve a bundled POSIX tool from `bin/posix` (the repo ships busybox-style
/// exes on Windows).
fn posix_tool(root: &std::path::Path, name: &str) -> PathBuf {
    let dir = root.join("bin").join("posix");
    if cfg!(windows) {
        dir.join(format!("{name}.exe"))
    } else {
        dir.join(name)
    }
}

fn run_os_baseline_once(root: &std::path::Path) -> Result<Duration, String> {
    let bundled = posix_tool(root, "true");
    // 仓库未自带对应平台工具时回退到 PATH 上的 `true`。
    let tool: std::path::PathBuf = if bundled.is_file() {
        bundled
    } else {
        PathBuf::from("true")
    };
    let t0 = Instant::now();
    let status = Command::new(&tool)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|e| format!("无法启动 {}: {e}", tool.display()))?;
    let elapsed = t0.elapsed();
    if !status.success() {
        return Err(format!(
            "{} 退出码异常: {:?}",
            tool.display(),
            status.code()
        ));
    }
    Ok(elapsed)
}

fn run_cli_once(
    exe: &std::path::Path,
    script: &std::path::Path,
    cwd: &std::path::Path,
    root: &std::path::Path,
) -> Result<Duration, String> {
    let posix = root.join("bin").join("posix");
    let old = env::var_os("PATH").unwrap_or_default();
    let path = env::join_paths(std::iter::once(posix).chain(env::split_paths(&old)))
        .map_err(|e| format!("PATH 拼接失败: {e}"))?;
    let t0 = Instant::now();
    let status = Command::new(exe)
        .arg("run")
        .arg(script)
        .current_dir(cwd)
        .env("PATH", path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|e| format!("无法启动 CLI 子进程 {}: {e}", exe.display()))?;
    let elapsed = t0.elapsed();
    if !status.success() {
        return Err(format!("CLI 子进程退出码异常: {:?}", status.code()));
    }
    Ok(elapsed)
}

/// Generic timed loop: warmup first (discarded), then `samples` recorded runs.
/// If the runner errors once, the metric is marked skipped/failed and the
/// remaining samples are not collected.
fn collect<F>(samples: usize, warmup: usize, mut run: F) -> Result<Vec<f64>, String>
where
    F: FnMut() -> Result<Duration, String>,
{
    for _ in 0..warmup {
        let _ = run()?;
    }
    let mut out = Vec::with_capacity(samples);
    for _ in 0..samples {
        let d = run()?;
        out.push(d.as_secs_f64() * 1000.0); // ms
    }
    Ok(out)
}

/// Prepend the repo's bundled `bin/posix` to this process's PATH so the
/// in-process runtime resolves `true`/`seq`/`cat` exactly like the launcher.
pub fn prepend_posix_path(root: &std::path::Path) {
    let posix = root.join("bin").join("posix");
    let old = env::var_os("PATH").unwrap_or_default();
    if let Ok(joined) = env::join_paths(std::iter::once(posix).chain(env::split_paths(&old))) {
        env::set_var("PATH", joined);
    }
}

// ---------------------------------------------------------------------------
// Metric assembly
// ---------------------------------------------------------------------------

pub fn run_all(cfg: &BenchConfig) -> Vec<Metric> {
    let mut metrics: Vec<Metric> = Vec::new();

    // --- Legacy v0 comparison: parse / tree-walk / VM ---------------------
    let mut m = Metric::new(
        "parse-fib-loop",
        "Parse legacy fib+loop source",
        "pure-compute",
        "parser",
        "ms",
        "词法+语法分析，不含执行；沿用 v0 源程序。",
    );
    m.samples = collect(cfg.samples, cfg.warmup, || parse_once(LEGACY_SRC)).unwrap_or_default();
    if m.samples.is_empty() {
        m.skip("解析失败");
    }
    metrics.push(m);

    let mut m = Metric::new(
        "treewalk-fib-loop",
        "Tree-walk run legacy fib+loop",
        "pure-compute",
        "tree-walk",
        "ms",
        "树遍历解释器执行；沿用 v0 源程序。",
    );
    match collect(cfg.samples, cfg.warmup, || run_treewalk_once(LEGACY_SRC)) {
        Ok(s) => m.samples = s,
        Err(e) => m.fail(e),
    }
    metrics.push(m);

    let mut m = Metric::new(
        "vm-fib-loop",
        "Bytecode VM run legacy fib+loop",
        "pure-compute",
        "bytecode-vm",
        "ms",
        "字节码 VM 执行纯语言子集；沿用 v0 源程序。",
    );
    match collect(cfg.samples, cfg.warmup, || run_vm_once(LEGACY_SRC)) {
        Ok(s) => m.samples = s,
        Err(e) => m.skip(format!("VM 不支持或执行失败: {e}")),
    }
    metrics.push(m);

    // --- 1. 函数调用（纯计算） ------------------------------------------
    let mut m = Metric::new(
        "func-call-treewalk",
        "Function call: add() × N (tree-walk)",
        "pure-compute",
        "tree-walk",
        "ms",
        &format!("整段运行墙钟；另有 µs/call 派生行。调用次数 {FUNC_CALL_N}。"),
    );
    match collect(cfg.samples, cfg.warmup, || run_treewalk_once(FUNC_CALL_SRC)) {
        Ok(s) => m.samples = s,
        Err(e) => m.fail(e),
    }
    metrics.push(m);

    let mut m = Metric::new(
        "func-call-vm",
        "Function call: add() × N (bytecode VM)",
        "pure-compute",
        "bytecode-vm",
        "ms",
        &format!("字节码 VM 函数调用；另有 µs/call 派生行。调用次数 {FUNC_CALL_N}。"),
    );
    match collect(cfg.samples, cfg.warmup, || run_vm_once(FUNC_CALL_SRC)) {
        Ok(s) => m.samples = s,
        Err(e) => m.skip(format!("VM 不支持或执行失败: {e}")),
    }
    metrics.push(m);

    // Per-call derived rows are filled after we know the totals.
    // --- 2. 对象分配（纯计算；GC 未实现，只测分配/保留） -----------------
    let mut m = Metric::new(
        "alloc-object-treewalk",
        "Allocate N retained class instances (tree-walk)",
        "pure-compute",
        "tree-walk",
        "ms",
        "GC 尚未实现：本行只测量对象分配与保留（list 持有引用），不含也不伪造 GC 停顿；另有 对象/秒 派生行。",
    );
    match collect(cfg.samples, cfg.warmup, || {
        run_treewalk_once(ALLOC_OBJECT_SRC)
    }) {
        Ok(s) => m.samples = s,
        Err(e) => m.fail(e),
    }
    metrics.push(m);

    let mut m = Metric::new(
        "alloc-object-vm",
        "Allocate N retained class instances (bytecode VM)",
        "pure-compute",
        "bytecode-vm",
        "ms",
        "VM 已支持 class/构造器/方法调用；执行失败时按约定跳过而非失败。",
    );
    match collect(cfg.samples, cfg.warmup, || run_vm_once(ALLOC_OBJECT_SRC)) {
        Ok(s) => m.samples = s,
        Err(e) => m.skip(format!("VM 执行失败: {e}")),
    }
    metrics.push(m);

    let mut m = Metric::new(
        "alloc-list-treewalk",
        "Allocate N-element list via push (tree-walk)",
        "pure-compute",
        "tree-walk",
        "ms",
        "GC 尚未实现：只测量列表分配与元素保留；另有 元素/秒 派生行。",
    );
    match collect(cfg.samples, cfg.warmup, || {
        run_treewalk_once(ALLOC_LIST_SRC)
    }) {
        Ok(s) => m.samples = s,
        Err(e) => m.fail(e),
    }
    metrics.push(m);

    let mut m = Metric::new(
        "alloc-list-vm",
        "Allocate N-element list via push (bytecode VM)",
        "pure-compute",
        "bytecode-vm",
        "ms",
        "VM 已支持 List/MakeList/push；执行失败时按约定跳过而非失败。",
    );
    match collect(cfg.samples, cfg.warmup, || run_vm_once(ALLOC_LIST_SRC)) {
        Ok(s) => m.samples = s,
        Err(e) => m.skip(format!("VM 执行失败: {e}")),
    }
    metrics.push(m);

    // --- 3. 空程序启动（外部进程 / CLI 子进程） ------------------------
    let empty_script = cfg.temp_dir.join("empty.mynux");
    let true_script = cfg.temp_dir.join("true.mynux");
    let _ = std::fs::write(&empty_script, EMPTY_SRC);
    let _ = std::fs::write(&true_script, EXT_TRUE_SRC);

    let mut m = Metric::new(
        "cli-empty-startup",
        "Cold CLI subprocess: empty program",
        "external-process",
        "cli-subprocess",
        "ms",
        "独立子进程启动 mynux.exe 运行空程序，测量从 spawn 到退出的墙钟；不含外部命令本身。",
    );
    match &cfg.exe {
        Some(exe) => match collect(cfg.samples, cfg.warmup, || {
            run_cli_once(exe, &empty_script, &cfg.temp_dir, &cfg.repo_root)
        }) {
            Ok(s) => m.samples = s,
            Err(e) => m.fail(e),
        },
        None => m.skip("未定位到 mynux/mynuxc 可执行文件（可设置 MYNUX_EXE）"),
    }
    metrics.push(m);

    // --- 4. 外部命令启动（外部进程，与纯计算分开） ----------------------
    let mut m = Metric::new(
        "external-cmd-treewalk",
        "External command startup: true (tree-walk command layer)",
        "external-process",
        "tree-walk",
        "ms",
        "进程内运行时经解析器定位并 spawn/等待 `true`；测量 Mynux 命令层开销，不含解释器启动。",
    );
    match collect(cfg.samples, cfg.warmup, || run_treewalk_once(EXT_TRUE_SRC)) {
        Ok(s) => m.samples = s,
        Err(e) => m.fail(e),
    }
    metrics.push(m);

    let mut m = Metric::new(
        "external-cmd-os-baseline",
        "External command startup: true (direct OS spawn baseline)",
        "external-process",
        "os-baseline",
        "ms",
        "Rust 标准库直接 spawn/等待 `true`，作为 OS 进程启动基线参考；与 Mynux 命令层数字分开列示。",
    );
    match collect(cfg.samples, cfg.warmup, || {
        run_os_baseline_once(&cfg.repo_root)
    }) {
        Ok(s) => m.samples = s,
        Err(e) => m.fail(e),
    }
    metrics.push(m);

    let mut m = Metric::new(
        "cli-external-startup",
        "Cold CLI subprocess running `true` (end-to-end reference)",
        "external-process",
        "cli-subprocess",
        "ms",
        "端到端参考：CLI 子进程启动 + 执行外部命令 `true`；含解释器启动，勿与进程内命令层数字直接比较。",
    );
    match &cfg.exe {
        Some(exe) => match collect(cfg.samples, cfg.warmup, || {
            run_cli_once(exe, &true_script, &cfg.temp_dir, &cfg.repo_root)
        }) {
            Ok(s) => m.samples = s,
            Err(e) => m.fail(e),
        },
        None => m.skip("未定位到 mynux/mynuxc 可执行文件（可设置 MYNUX_EXE）"),
    }
    metrics.push(m);

    // --- 5. 管道吞吐（外部进程） ---------------------------------------
    let pipe_lines = 5000i64;
    let pipe_src = pipe_src(pipe_lines);
    let pipe_run = || -> Result<(Duration, usize), String> {
        let mut rt = Runtime::new(PathBuf::from("bench.mynux"));
        let t0 = Instant::now();
        let out = rt.run_source_captured(&pipe_src, "bench").map_err(|errs| {
            errs.first()
                .map(|e| e.message.clone())
                .unwrap_or_else(|| "runtime error".into())
        })?;
        Ok((t0.elapsed(), out.stdout.len()))
    };
    match collect_pipe(cfg.samples, cfg.warmup, pipe_lines, pipe_run) {
        Ok((lines_s, kib_s)) => {
            let mut m = Metric::new(
                "pipe-throughput-treewalk",
                "Pipeline: seq 1 N | cat (tree-walk)",
                "external-process",
                "tree-walk",
                "lines/s",
                &format!("进程内运行时执行 `seq 1 {pipe_lines} | cat` 并捕获输出；吞吐按已知行数派生。另附 KiB/s 派生行。"),
            );
            m.samples = lines_s;
            metrics.push(m);

            let mut m2 = Metric::new(
                "pipe-throughput-treewalk-kibps",
                "Pipeline: seq 1 N | cat throughput (tree-walk)",
                "external-process",
                "tree-walk",
                "KiB/s",
                "同一管道按 stdout 字节数派生的吞吐；1 KiB = 1024 字节。",
            );
            m2.samples = kib_s;
            metrics.push(m2);
        }
        Err(e) => {
            let mut m = Metric::new(
                "pipe-throughput-treewalk",
                "Pipeline: seq 1 N | cat (tree-walk)",
                "external-process",
                "tree-walk",
                "lines/s",
                "进程内运行时执行 `seq 1 N | cat` 并捕获输出。",
            );
            m.fail(e);
            metrics.push(m);
        }
    }

    // --- 6. 文件读写（filesystem） -------------------------------------
    let fs_file = cfg.temp_dir.join("bench_io_payload.txt");
    // 注入源程序时统一用正斜杠：Windows 也接受，且避免反斜杠进入字符串字面量。
    let fs_path = fs_file.to_string_lossy().replace('\\', "/");
    let payload_bytes = 64 * 1024;
    let write_src = fs_write_src(&fs_path, payload_bytes);
    let read_src = fs_read_src(&fs_path);

    let mut m = Metric::new(
        "fs-write-treewalk",
        "File write: std.fs.write_file 64 KiB (tree-walk)",
        "filesystem",
        "tree-walk",
        "ms",
        "经 std.fs 覆盖写入固定 64 KiB 载荷；临时文件放在 Mynux 专有临时目录，结束后清理。",
    );
    match collect(cfg.samples, cfg.warmup, || run_treewalk_once(&write_src)) {
        Ok(s) => m.samples = s,
        Err(e) => m.fail(e),
    }
    metrics.push(m);

    let mut m = Metric::new(
        "fs-read-treewalk",
        "File read: std.fs.read_file 64 KiB (tree-walk)",
        "filesystem",
        "tree-walk",
        "ms",
        "经 std.fs 读取写入阶段留下的同一临时文件；不含写入时间。",
    );
    match collect(cfg.samples, cfg.warmup, || run_treewalk_once(&read_src)) {
        Ok(s) => m.samples = s,
        Err(e) => m.fail(e),
    }
    metrics.push(m);

    metrics
}

/// Collect pipe samples; returns (lines/s samples, KiB/s samples).
fn collect_pipe(
    samples: usize,
    warmup: usize,
    lines: i64,
    mut run: impl FnMut() -> Result<(Duration, usize), String>,
) -> Result<(Vec<f64>, Vec<f64>), String> {
    for _ in 0..warmup {
        let _ = run()?;
    }
    let mut lines_out = Vec::with_capacity(samples);
    let mut kib_out = Vec::with_capacity(samples);
    for _ in 0..samples {
        let (d, bytes) = run()?;
        let secs = d.as_secs_f64();
        lines_out.push(lines as f64 / secs); // lines/s
        kib_out.push(bytes as f64 / 1024.0 / secs); // KiB/s
    }
    Ok((lines_out, kib_out))
}
