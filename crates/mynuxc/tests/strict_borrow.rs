//! `--strict-borrow` CLI 旗标集成测试：check 层调用 A3 落地的 `borrow_check`，
//! 命中借用诊断退出码 2 并带 span；不带旗标时借用检查关闭，行为不变。

use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn mynux_exe() -> String {
    std::env::var("CARGO_BIN_EXE_mynux").expect("CARGO_BIN_EXE_mynux 未设置")
}

fn tmp_dir(label: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("mynux-borrow-{}-{}-{}", label, std::process::id(), nanos));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_case(dir: &PathBuf, name: &str, src: &str) -> PathBuf {
    let p = dir.join(name);
    fs::write(&p, src).unwrap();
    p
}

fn run_check(file: &PathBuf, strict: bool) -> std::process::Output {
    let mut cmd = Command::new(mynux_exe());
    cmd.arg("check");
    if strict {
        cmd.arg("--strict-borrow");
    }
    cmd.arg(file).output().expect("启动 mynux check")
}

#[test]
fn clean_function_passes_with_flag() {
    let dir = tmp_dir("clean");
    let file = write_case(&dir, "clean.mynux", "function add a:Int b:Int returns:Int {\n    return a + b\n}\n");
    let out = run_check(&file, true);
    assert!(out.status.success(), "干净函数应通过 strict-borrow，stderr={}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn const_reassignment_flagged_with_span() {
    let dir = tmp_dir("const");
    let file = write_case(&dir, "const.mynux", "const a 1\nset a 2\n");
    let out = run_check(&file, true);
    assert_eq!(out.status.code(), Some(2), "常量重赋值应退出 2");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("常量重赋值"), "stderr 应报常量重赋值: {}", stderr);
    assert!(stderr.contains("2:5"), "stderr 应带 span 行号/列: {}", stderr);
}

#[test]
fn local_return_flagged_as_escape() {
    let dir = tmp_dir("escape");
    let file = write_case(&dir, "escape.mynux", "function f {\n    let x 1\n    return x\n}\n");
    let out = run_check(&file, true);
    assert_eq!(out.status.code(), Some(2), "局部变量逃逸应退出 2");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("借用逃逸"), "stderr 应报借用逃逸: {}", stderr);
}

#[test]
fn closure_capture_reassigned_flagged() {
    let dir = tmp_dir("closure");
    let file = write_case(
        &dir,
        "closure.mynux",
        "function outer {\n    let n 1\n    function inner { return n }\n    set n 2\n}\n",
    );
    let out = run_check(&file, true);
    assert_eq!(out.status.code(), Some(2), "闭包捕获后重赋值应退出 2");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("闭包捕获重赋值"), "stderr 应报闭包捕获重赋值: {}", stderr);
}

#[test]
fn borrow_check_off_by_default() {
    let dir = tmp_dir("default");
    let file = write_case(&dir, "const.mynux", "const a 1\nset a 2\n");
    let out = run_check(&file, false);
    assert!(
        out.status.success(),
        "不带 --strict-borrow 时借用诊断不应生效，rc={:?} stderr={}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn strict_borrow_flag_after_file_accepted() {
    let dir = tmp_dir("after-file");
    let file = write_case(&dir, "const.mynux", "const a 1\nset a 2\n");
    let out = Command::new(mynux_exe())
        .arg("check")
        .arg(&file)
        .arg("--strict-borrow")
        .output()
        .expect("启动 mynux check");
    assert_eq!(
        out.status.code(),
        Some(2),
        "文件后旗标应仍命中借用诊断，实际 {:?}",
        out.status.code()
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("常量重赋值"), "stderr 应报常量重赋值: {}", stderr);
}
