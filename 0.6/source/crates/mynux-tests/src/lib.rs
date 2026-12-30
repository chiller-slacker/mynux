//! Golden test and Linux regression harness used by `mynux test`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Debug, Default)]
pub struct TestSummary {
    pub passed: usize,
    pub failed: usize,
    pub skipped: usize,
    pub messages: Vec<String>,
}

impl TestSummary {
    pub fn ok(&self) -> bool {
        self.failed == 0
    }

    /// 是否至少执行过一项测试（通过或失败都算执行过）；全部为 0 表示空跑。
    pub fn executed(&self) -> bool {
        self.passed + self.failed > 0
    }
}

pub fn locate_tests_dir(cwd: &Path, exe: &Path) -> Option<PathBuf> {
    let candidates = [
        cwd.join("tests"),
        exe.parent().map(|p| p.join("tests")).unwrap_or_default(),
        exe.parent()
            .and_then(|p| p.parent())
            .map(|p| p.join("tests"))
            .unwrap_or_default(),
        exe.parent()
            .and_then(|p| p.parent())
            .map(|p| p.join("share").join("mynux").join("tests"))
            .unwrap_or_default(),
    ];
    for c in candidates {
        if c.is_dir() {
            return Some(c);
        }
    }
    None
}

pub fn run_all(exe: &Path, tests_root: &Path) -> TestSummary {
    let mut s = TestSummary::default();
    let golden = tests_root.join("golden");
    if golden.is_dir() {
        let project_root = tests_root.parent().unwrap_or(tests_root);
        run_golden_dir(exe, &golden, project_root, &mut s);
    } else {
        s.messages
            .push(format!("跳过：未找到 golden 目录 {}", golden.display()));
        s.skipped += 1;
    }
    let vm = tests_root.join("vm");
    if vm.is_dir() {
        let project_root = tests_root.parent().unwrap_or(tests_root);
        run_vm_dir(exe, &vm, project_root, &mut s);
    }
    let native = tests_root.join("native");
    if native.is_dir() {
        let project_root = tests_root.parent().unwrap_or(tests_root);
        run_native_dir(exe, &native, project_root, &mut s);
    }
    let regression = tests_root.join("regression");
    if regression.is_dir() {
        let sh = find_sh();
        match sh {
            Some(sh_path) => run_regression_dir(exe, &regression, &sh_path, &mut s),
            None => {
                s.messages.push(
                    "跳过 Linux 回归对照：PATH 中找不到 sh（可安装 BusyBox/Git Bash 后重跑）"
                        .to_string(),
                );
                s.skipped += 1;
            }
        }
    }
    s
}

/// Read an optional `<stem>.args` sidecar: one script argument per line.
/// Missing file means "no script arguments" (the common case).  A `.args`
/// file with a single blank line passes one argument that is the empty
/// string; an empty file passes no arguments.
/// Run `mynux <mode> <file> [script_args...]` with optional stdin data.
/// A `None` stdin is `/dev/null` (the default for every pre-0.6 golden).
fn run_with_io(
    exe: &Path,
    mode: &str,
    file: &Path,
    script_args: &[String],
    stdin_data: Option<&[u8]>,
    cwd: &Path,
) -> std::io::Result<std::process::Output> {
    let mut cmd = Command::new(exe);
    cmd.arg(mode)
        .arg(file)
        .args(script_args)
        .current_dir(cwd)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    match stdin_data {
        Some(data) => cmd.stdin(Stdio::piped()),
        None => cmd.stdin(Stdio::null()),
    };
    let mut child = cmd.spawn()?;
    if let Some(data) = stdin_data {
        use std::io::Write;
        if let Some(mut si) = child.stdin.take() {
            // A short write (the program exited early) is not a test failure.
            let _ = si.write_all(data);
        }
    }
    child.wait_with_output()
}

fn script_args_for(file: &Path, dir: &Path) -> Vec<String> {
    let stem = file.file_stem().unwrap_or_default().to_string_lossy();
    let path = file.parent().unwrap_or(dir).join(format!("{}.args", stem));
    match fs::read_to_string(&path) {
        Ok(raw) => {
            let norm = raw.replace("\r\n", "\n");
            if norm.is_empty() {
                return Vec::new();
            }
            let mut lines: Vec<String> = norm.split('\n').map(|s| s.to_string()).collect();
            // A trailing newline terminates the last argument; it does not add
            // an extra empty one.
            if norm.ends_with('\n') {
                lines.pop();
            }
            lines
        }
        Err(_) => Vec::new(),
    }
}

/// Read an optional `<stem>.stdin` sidecar: the exact bytes fed to the
/// script's standard input.  Missing file means stdin is `/dev/null`, which is
/// the historical behaviour for every existing golden.
fn stdin_for(file: &Path, dir: &Path) -> Option<Vec<u8>> {
    let stem = file.file_stem().unwrap_or_default().to_string_lossy();
    let path = file.parent().unwrap_or(dir).join(format!("{}.stdin", stem));
    fs::read(&path).ok()
}

fn run_golden_dir(exe: &Path, dir: &Path, cwd: &Path, summary: &mut TestSummary) {
    let mut files: Vec<PathBuf> = Vec::new();
    collect_mynux_files(dir, &mut files);
    files.sort();
    for file in files {
        let name = file
            .strip_prefix(dir)
            .unwrap_or(&file)
            .to_string_lossy()
            .replace('\\', "/");
        let parent = file.parent().unwrap_or(dir);
        let stem = file
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        let exp_stdout = parent.join(format!("{}.stdout", stem));
        let exp_stderr = parent.join(format!("{}.stderr", stem));
        let exp_stderr_contains = parent.join(format!("{}.stderr_contains", stem));
        let exp_exit = parent.join(format!("{}.exit", stem));
        let expected_stdout = fs::read_to_string(&exp_stdout).unwrap_or_default();
        let expected_stderr = fs::read_to_string(&exp_stderr).ok();
        let expected_stderr_contains = fs::read_to_string(&exp_stderr_contains).ok();
        let expected_exit: i32 = fs::read_to_string(&exp_exit)
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0);
        let script_args = script_args_for(&file, dir);
        let stdin_data = stdin_for(&file, dir);

        let out = run_with_io(exe, "run", &file, &script_args, stdin_data.as_deref(), cwd);
        let out = match out {
            Ok(o) => o,
            Err(e) => {
                summary.failed += 1;
                summary
                    .messages
                    .push(format!("FAIL golden/{} 无法启动 mynux: {}", name, e));
                continue;
            }
        };
        let actual_stdout = normalize(&String::from_utf8_lossy(&out.stdout));
        let actual_stderr = normalize(&String::from_utf8_lossy(&out.stderr));
        let actual_exit = out.status.code().unwrap_or(-1);
        let exp_s = normalize(&expected_stdout);
        let mut errs: Vec<String> = Vec::new();
        if actual_exit != expected_exit {
            errs.push(format!(
                "退出码 期望 {} 实际 {}",
                expected_exit, actual_exit
            ));
        }
        if actual_stdout != exp_s {
            errs.push(format!(
                "stdout 不一致\n  期望: {:?}\n  实际: {:?}",
                exp_s, actual_stdout
            ));
        }
        if let Some(exp_err_raw) = expected_stderr {
            let exp_e = normalize(&exp_err_raw);
            if actual_stderr != exp_e {
                errs.push(format!(
                    "stderr 不一致\n  期望: {:?}\n  实际: {:?}",
                    exp_e, actual_stderr
                ));
            }
        } else if let Some(contains_raw) = expected_stderr_contains {
            for needle in contains_raw
                .lines()
                .map(|l| l.trim())
                .filter(|l| !l.is_empty())
            {
                if !actual_stderr.contains(needle) {
                    errs.push(format!(
                        "stderr 缺少片段 {:?}\n  实际: {:?}",
                        needle, actual_stderr
                    ));
                }
            }
        } else if !actual_stderr.is_empty() {
            errs.push(format!("stderr 期望为空，实际: {:?}", actual_stderr));
        }
        if errs.is_empty() {
            summary.passed += 1;
            summary.messages.push(format!("PASS golden/{}", name));
        } else {
            summary.failed += 1;
            summary
                .messages
                .push(format!("FAIL golden/{}: {}", name, errs.join("; ")));
        }
    }
}

fn run_vm_dir(exe: &Path, dir: &Path, cwd: &Path, summary: &mut TestSummary) {
    let mut files: Vec<PathBuf> = Vec::new();
    collect_mynux_files(dir, &mut files);
    files.sort();
    for file in files {
        let name = file
            .strip_prefix(dir)
            .unwrap_or(&file)
            .to_string_lossy()
            .replace('\\', "/");
        let script_args = script_args_for(&file, dir);
        let stdin_data = stdin_for(&file, dir);
        let execute =
            |mode: &str| run_with_io(exe, mode, &file, &script_args, stdin_data.as_deref(), cwd);
        let tree = execute("run");
        let vm = execute("vm");
        let (tree, vm) = match (tree, vm) {
            (Ok(t), Ok(v)) => (t, v),
            (Err(e), _) | (_, Err(e)) => {
                summary.failed += 1;
                summary
                    .messages
                    .push(format!("FAIL vm/{} 无法启动进程: {}", name, e));
                continue;
            }
        };
        let tree_stdout = normalize(&String::from_utf8_lossy(&tree.stdout));
        let vm_stdout = normalize(&String::from_utf8_lossy(&vm.stdout));
        let vm_stderr = normalize(&String::from_utf8_lossy(&vm.stderr));
        let tree_code = tree.status.code().unwrap_or(-1);
        let vm_code = vm.status.code().unwrap_or(-1);
        let mut errs = Vec::new();
        if tree_stdout != vm_stdout {
            errs.push(format!(
                "stdout 与树遍历不一致\n  tree: {:?}\n  vm  : {:?}",
                tree_stdout, vm_stdout
            ));
        }
        if tree_code != vm_code {
            errs.push(format!(
                "退出码与树遍历不一致 tree={} vm={}",
                tree_code, vm_code
            ));
        }
        let stem = file.file_stem().unwrap_or_default().to_string_lossy();
        let contains_path = file
            .parent()
            .unwrap_or(dir)
            .join(format!("{}.stderr_contains", stem));
        if let Ok(contains) = fs::read_to_string(contains_path) {
            for needle in contains.lines().map(str::trim).filter(|s| !s.is_empty()) {
                if !vm_stderr.contains(needle) {
                    errs.push(format!(
                        "stderr 缺少片段 {:?}，实际 {:?}",
                        needle, vm_stderr
                    ));
                }
            }
        } else if tree_code == 0 && !vm_stderr.is_empty() {
            errs.push(format!("成功用例 stderr 应为空，实际 {:?}", vm_stderr));
        }
        if errs.is_empty() {
            summary.passed += 1;
            summary.messages.push(format!("PASS vm/{}", name));
        } else {
            summary.failed += 1;
            summary
                .messages
                .push(format!("FAIL vm/{}: {}", name, errs.join("; ")));
        }
    }
}

fn run_native_dir(exe: &Path, dir: &Path, cwd: &Path, summary: &mut TestSummary) {
    let mut files: Vec<PathBuf> = Vec::new();
    collect_mynux_files(dir, &mut files);
    files.sort();
    for file in files {
        let name = file
            .strip_prefix(dir)
            .unwrap_or(&file)
            .to_string_lossy()
            .replace('\\', "/");
        let script_args = script_args_for(&file, dir);
        let stdin_data = stdin_for(&file, dir);
        let execute =
            |mode: &str| run_with_io(exe, mode, &file, &script_args, stdin_data.as_deref(), cwd);
        let (tree, native) = match (execute("run"), execute("native")) {
            (Ok(t), Ok(n)) => (t, n),
            (Err(e), _) | (_, Err(e)) => {
                summary.failed += 1;
                summary
                    .messages
                    .push(format!("FAIL native/{} 无法启动进程: {}", name, e));
                continue;
            }
        };
        let tree_stdout = normalize(&String::from_utf8_lossy(&tree.stdout));
        let native_stdout = normalize(&String::from_utf8_lossy(&native.stdout));
        let native_stderr = normalize(&String::from_utf8_lossy(&native.stderr));
        let tree_code = tree.status.code().unwrap_or(-1);
        let native_code = native.status.code().unwrap_or(-1);
        let mut errs = Vec::new();
        if tree_stdout != native_stdout {
            errs.push(format!(
                "stdout 与树遍历不一致\n  tree  : {:?}\n  native: {:?}",
                tree_stdout, native_stdout
            ));
        }
        if tree_code != native_code {
            errs.push(format!(
                "退出码与树遍历不一致 tree={} native={}",
                tree_code, native_code
            ));
        }
        let stem = file.file_stem().unwrap_or_default().to_string_lossy();
        let contains_path = file
            .parent()
            .unwrap_or(dir)
            .join(format!("{}.stderr_contains", stem));
        if let Ok(contains) = fs::read_to_string(contains_path) {
            for needle in contains.lines().map(str::trim).filter(|s| !s.is_empty()) {
                if !native_stderr.contains(needle) {
                    errs.push(format!(
                        "stderr 缺少片段 {:?}，实际 {:?}",
                        needle, native_stderr
                    ));
                }
            }
        } else if tree_code == 0 && !native_stderr.is_empty() {
            errs.push(format!("成功用例 stderr 应为空，实际 {:?}", native_stderr));
        }
        if errs.is_empty() {
            summary.passed += 1;
            summary.messages.push(format!("PASS native/{}", name));
        } else {
            summary.failed += 1;
            summary
                .messages
                .push(format!("FAIL native/{}: {}", name, errs.join("; ")));
        }
    }
}

fn run_regression_dir(exe: &Path, dir: &Path, sh: &Path, summary: &mut TestSummary) {
    let mut files: Vec<PathBuf> = Vec::new();
    collect_mynux_files(dir, &mut files);
    files.sort();
    let pid = std::process::id();
    for (idx, file) in files.iter().enumerate() {
        let name = file
            .strip_prefix(dir)
            .unwrap_or(file)
            .to_string_lossy()
            .replace('\\', "/");
        let tmp_m = std::env::temp_dir().join(format!("mynux-reg-m-{}-{}", pid, idx));
        let tmp_s = std::env::temp_dir().join(format!("mynux-reg-s-{}-{}", pid, idx));
        let _ = fs::remove_dir_all(&tmp_m);
        let _ = fs::remove_dir_all(&tmp_s);
        let _ = fs::create_dir_all(&tmp_m);
        let _ = fs::create_dir_all(&tmp_s);
        let out_m = Command::new(exe)
            .arg("run")
            .arg(file)
            .current_dir(&tmp_m)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output();
        let out_s = Command::new(sh)
            .arg(file)
            .current_dir(&tmp_s)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output();
        let (om, os) = match (out_m, out_s) {
            (Ok(a), Ok(b)) => (a, b),
            _ => {
                summary.failed += 1;
                summary
                    .messages
                    .push(format!("FAIL regression/{} 无法启动进程", name));
                let _ = fs::remove_dir_all(&tmp_m);
                let _ = fs::remove_dir_all(&tmp_s);
                continue;
            }
        };
        let m_out = normalize(&String::from_utf8_lossy(&om.stdout));
        let s_out = normalize(&String::from_utf8_lossy(&os.stdout));
        let m_err = normalize(&String::from_utf8_lossy(&om.stderr));
        let s_err = normalize(&String::from_utf8_lossy(&os.stderr));
        let m_code = om.status.code().unwrap_or(-1);
        let s_code = os.status.code().unwrap_or(-1);
        let mut errs = Vec::new();
        if m_out != s_out {
            errs.push(format!(
                "stdout 与 sh 不一致\n  sh    : {:?}\n  mynux : {:?}",
                s_out, m_out
            ));
        }
        if m_code != s_code {
            errs.push(format!("退出码与 sh 不一致 sh={} mynux={}", s_code, m_code));
        }
        if m_err != s_err {
            errs.push(format!(
                "stderr 与 sh 不一致\n  sh    : {:?}\n  mynux : {:?}",
                s_err, m_err
            ));
        }
        if errs.is_empty() {
            summary.passed += 1;
            summary.messages.push(format!("PASS regression/{}", name));
        } else {
            summary.failed += 1;
            summary
                .messages
                .push(format!("FAIL regression/{}: {}", name, errs.join("; ")));
        }
        let _ = fs::remove_dir_all(&tmp_m);
        let _ = fs::remove_dir_all(&tmp_s);
    }
}

fn collect_mynux_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let rd = match fs::read_dir(dir) {
        Ok(r) => r,
        Err(_) => return,
    };
    for ent in rd.flatten() {
        let p = ent.path();
        if p.is_dir() {
            collect_mynux_files(&p, out);
        } else if p.extension().map(|e| e == "mynux").unwrap_or(false) {
            out.push(p);
        }
    }
}

fn normalize(s: &str) -> String {
    s.replace("\r\n", "\n")
}

fn find_sh() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let exts: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".EXE;.CMD;.BAT".into())
            .split(';')
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_lowercase())
            .collect()
    } else {
        vec![String::new()]
    };
    for dir in std::env::split_paths(&path) {
        for ext in &exts {
            let cand = if ext.is_empty() {
                dir.join("sh")
            } else {
                dir.join(format!("sh{}", ext))
            };
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}
