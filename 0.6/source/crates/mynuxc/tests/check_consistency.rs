//! `check` 与 `run` 的一致性子句（0.6 wave-1）。
//!
//! 对每个期望成功的 golden，先确认 `run` 真正返回 0，再确认 `check` 也通过。
//! 这条测试把“check 误报合法程序”与“golden 运行环境缺少命令”两类问题固定住。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn mynux_exe() -> String {
    std::env::var("CARGO_BIN_EXE_mynux").expect("CARGO_BIN_EXE_mynux 未设置")
}

/// 定位仓库内的 `tests/golden` 目录（候选路径从当前测试的 CARGO_MANIFEST_DIR 上溯）。
fn golden_dir() -> Option<PathBuf> {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut cur = Some(manifest);
    while let Some(dir) = cur {
        let candidate = dir.join("tests").join("golden");
        if candidate.is_dir() {
            return Some(candidate);
        }
        cur = dir.parent();
    }
    None
}

fn expected_exit(stem_path: &Path) -> i32 {
    let exit_file = stem_path.with_extension("exit");
    fs::read_to_string(exit_file)
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0)
}

fn test_command(exe: &str, verb: &str, file: &Path, tests_root: &Path) -> Command {
    let mut command = Command::new(exe);
    command.arg(verb).arg(file);
    #[cfg(not(windows))]
    let _ = tests_root;
    #[cfg(windows)]
    {
        let workspace = tests_root.parent().expect("tests root parent");
        let mut paths = vec![workspace.join("bin/posix")];
        if let Some(path) = std::env::var_os("PATH") {
            paths.extend(std::env::split_paths(&path));
        }
        command.env(
            "PATH",
            std::env::join_paths(paths).expect("join Windows test PATH"),
        );
    }
    command
}

#[test]
fn check_agrees_with_run_on_all_golden_programs() {
    let Some(golden) = golden_dir() else {
        eprintln!("跳过：找不到 tests/golden（请在仓库根目录运行）");
        return;
    };
    let mut files: Vec<PathBuf> = fs::read_dir(&golden)
        .expect("读取 golden 目录")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().map(|e| e == "mynux").unwrap_or(false))
        .collect();
    files.sort();
    assert!(!files.is_empty(), "golden 目录里没有 .mynux 用例");

    let exe = mynux_exe();
    let mut false_positives: Vec<String> = Vec::new();
    let mut run_mismatches: Vec<String> = Vec::new();
    let mut checked = 0usize;
    for file in &files {
        if expected_exit(file) != 0 {
            continue;
        }
        let tests_root = golden.parent().expect("golden parent");
        let run = test_command(&exe, "run", file, tests_root)
            .current_dir(tests_root.parent().expect("workspace root"))
            .output()
            .expect("启动 mynux run");
        if !run.status.success() {
            run_mismatches.push(format!(
                "{}: golden 期望 rc=0，run rc={:?} stderr={}",
                file.file_name().unwrap_or_default().to_string_lossy(),
                run.status.code(),
                String::from_utf8_lossy(&run.stderr).trim()
            ));
            continue;
        }
        checked += 1;
        let out = test_command(&exe, "check", file, golden.parent().expect("golden parent"))
            .output()
            .expect("启动 mynux check");
        if !out.status.success() {
            false_positives.push(format!(
                "{}: rc={:?} stderr={}",
                file.file_name().unwrap_or_default().to_string_lossy(),
                out.status.code(),
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
    }
    assert!(
        checked >= 40,
        "只检查了 {checked} 个用例，路径或过滤可能出错"
    );
    assert!(
        run_mismatches.is_empty(),
        "run 与成功 golden 的期望不一致（共 {} 处）:\n{}",
        run_mismatches.len(),
        run_mismatches.join("\n")
    );
    assert!(
        false_positives.is_empty(),
        "check 在 {} 个合法 golden 程序上误报:\n{}",
        false_positives.len(),
        false_positives.join("\n")
    );
}

/// Files that deliberately fail `check` while `run` succeeds — each entry must
/// stay explicitly justified so this list cannot hide a changed fixture.
///   * `tests/adversarial/frontend-w4-class-generic-unknown-field.mynux` —
///     `field value U` where `U` is not a declared type parameter.
/// E1204 is now a warning (the runtime expands an undeclared `$name` to the
/// empty string), so `vm/v15_undefined_var_empty.mynux` is no longer a static
/// rejection; the broad sweep below checks that `check` accepts it too.
const INTENDED_STATIC_REJECTIONS: &[&str] =
    &["adversarial/frontend-w4-class-generic-unknown-field.mynux"];

/// P1-16 收敛用例：泛型类型实参个数不符现在由 check 与 run/vm 一致拒绝。
#[test]
fn generic_arity_mismatch_is_rejected_by_check_and_runtime() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let tests_root = manifest
        .ancestors()
        .find_map(|dir| dir.join("tests/golden").is_dir().then(|| dir.join("tests")))
        .expect("locate tests root");
    let file = tests_root.join("adversarial/frontend-generics-arity.mynux");
    assert!(
        file.is_file(),
        "static rejection fixture missing: {}",
        file.display()
    );
    let exe = mynux_exe();
    for mode in ["run", "vm", "check"] {
        let out = Command::new(&exe)
            .arg(mode)
            .arg(&file)
            .output()
            .expect("run generics arity fixture");
        assert!(
            !out.status.success(),
            "{mode} must reject generic arity mismatch, got rc={:?}",
            out.status.code()
        );
    }
}

#[test]
fn n12_missing_return_is_rejected_by_check_and_runtime() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let file = manifest
        .ancestors()
        .find_map(|dir| {
            let candidate = dir.join("tests/native/n12_missing_return.mynux");
            candidate.is_file().then_some(candidate)
        })
        .expect("locate native missing-return fixture");
    let exe = mynux_exe();
    let run = Command::new(&exe)
        .arg("run")
        .arg(&file)
        .output()
        .expect("run n12 missing-return fixture");
    let check = Command::new(&exe)
        .arg("check")
        .arg(&file)
        .output()
        .expect("check n12 missing-return fixture");
    assert_eq!(
        run.status.code(),
        Some(2),
        "run must reject the invalid return type"
    );
    assert_eq!(
        check.status.code(),
        Some(2),
        "check must reject the missing return"
    );
}

#[test]
fn no_unintended_false_positives_outside_golden() {
    // Broader than the golden sweep: any `.mynux` under tests/ where `run`
    // exits 0 must not be rejected by `check`, except for the documented
    // intended-rejection list above.
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut root = None;
    let mut cur = Some(manifest);
    while let Some(dir) = cur {
        if dir.join("tests").join("golden").is_dir() {
            root = Some(dir.join("tests").to_path_buf());
            break;
        }
        cur = dir.parent();
    }
    let Some(tests_root) = root else {
        eprintln!("跳过：找不到 tests 目录");
        return;
    };
    let exe = mynux_exe();
    let mut files: Vec<PathBuf> = Vec::new();
    collect(&tests_root, &mut files);
    files.sort();

    let mut violations: Vec<String> = Vec::new();
    for file in &files {
        let relative = file
            .strip_prefix(&tests_root)
            .unwrap_or(file)
            .to_string_lossy()
            .replace('\\', "/");
        if INTENDED_STATIC_REJECTIONS
            .iter()
            .any(|path| *path == relative)
        {
            continue;
        }
        // `golden/` is covered by the dedicated sweep above.
        if file.components().any(|c| c.as_os_str() == "golden") {
            continue;
        }
        let run = test_command(&exe, "run", file, &tests_root)
            .output()
            .unwrap_or_else(|error| panic!("failed to start mynux run for {relative}: {error}"));
        let check = test_command(&exe, "check", file, &tests_root)
            .output()
            .unwrap_or_else(|error| panic!("failed to start mynux check for {relative}: {error}"));
        if run.status.success() && !check.status.success() {
            violations.push(format!(
                "{}: check rc={:?} 但 run rc=0；check stderr={}",
                file.strip_prefix(&tests_root).unwrap_or(file).display(),
                check.status.code(),
                String::from_utf8_lossy(&check.stderr).trim()
            ));
        }
    }
    assert!(
        files.len() >= 150,
        "only scanned {} test fixtures",
        files.len()
    );
    assert!(
        violations.is_empty(),
        "check 比 run 更严格（共 {} 处）：\n{}",
        violations.len(),
        violations.join("\n")
    );
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            collect(&p, out);
        } else if p.extension().map(|x| x == "mynux").unwrap_or(false) {
            out.push(p);
        }
    }
}

#[test]
fn check_reports_all_files_on_the_command_line() {
    // 两个文件：一个合法、一个含静态错误；只要有一个出错就退出 2，
    // 且两位文件都应被检查（旧实现只看第一个）。
    let dir = std::env::temp_dir().join(format!("mynux-check-multi-{}", std::process::id()));
    let _ = fs::create_dir_all(&dir);
    let good = dir.join("good.mynux");
    let bad = dir.join("bad.mynux");
    fs::write(&good, "function main {\n    echo \"hi\"\n}\n").unwrap();
    fs::write(&bad, "function main a:Int {\n    echo $a\n}\n").unwrap();

    let out = Command::new(mynux_exe())
        .arg("check")
        .arg(&good)
        .arg(&bad)
        .output()
        .expect("启动 mynux check");
    assert_eq!(out.status.code(), Some(2), "第二个文件有错误时应退出 2");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("bad.mynux"),
        "应报告第二个文件的诊断，实际: {stderr}"
    );
}

#[test]
fn check_diagnostics_carry_stable_codes_and_explain_documents_them() {
    let dir = std::env::temp_dir().join(format!("mynux-check-code-{}", std::process::id()));
    let _ = fs::create_dir_all(&dir);
    let file = dir.join("entry.mynux");
    fs::write(&file, "function main a:Int {\n    echo $a\n}\n").unwrap();

    let out = Command::new(mynux_exe())
        .arg("check")
        .arg(&file)
        .output()
        .expect("启动 mynux check");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("E1206"),
        "入口带参诊断应带 E1206，实际: {stderr}"
    );

    let explained = Command::new(mynux_exe())
        .arg("explain")
        .arg("E1206")
        .output()
        .expect("启动 mynux explain");
    assert_eq!(explained.status.code(), Some(0));
    let text = String::from_utf8_lossy(&explained.stdout);
    assert!(text.contains("E1206"), "explain 应回显错误码: {text}");
    assert!(!text.trim().is_empty(), "explain 应打印说明");

    // 未知错误码：明确报错而不是静默成功。
    let unknown = Command::new(mynux_exe())
        .arg("explain")
        .arg("E9999")
        .output()
        .expect("启动 mynux explain");
    assert_ne!(unknown.status.code(), Some(0), "未知错误码应返回非 0");
}
