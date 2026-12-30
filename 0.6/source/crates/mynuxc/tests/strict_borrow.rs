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
    let dir = std::env::temp_dir().join(format!(
        "mynux-borrow-{}-{}-{}",
        label,
        std::process::id(),
        nanos
    ));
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
    let file = write_case(
        &dir,
        "clean.mynux",
        "function add a:Int b:Int returns:Int {\n    return a + b\n}\n",
    );
    let out = run_check(&file, true);
    assert!(
        out.status.success(),
        "干净函数应通过 strict-borrow，stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn const_reassignment_flagged_with_span() {
    let dir = tmp_dir("const");
    let file = write_case(&dir, "const.mynux", "const a 1\nset a 2\n");
    let out = run_check(&file, true);
    assert_eq!(out.status.code(), Some(2), "常量重赋值应退出 2");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("常量重赋值"),
        "stderr 应报常量重赋值: {}",
        stderr
    );
    assert!(
        stderr.contains("2:5"),
        "stderr 应带 span 行号/列: {}",
        stderr
    );
}

#[test]
fn local_container_return_flagged_as_escape() {
    // A scalar local is copied on return and is no longer an escape; a local
    // holding a container reference still is.
    let dir = tmp_dir("escape");
    let file = write_case(
        &dir,
        "escape.mynux",
        "function f {\n    let xs collections.list 1 2\n    return xs\n}\n",
    );
    let out = run_check(&file, true);
    assert_eq!(out.status.code(), Some(2), "局部容器引用逃逸应退出 2");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("借用逃逸"),
        "stderr 应报借用逃逸: {}",
        stderr
    );
}

#[test]
fn scalar_local_return_is_not_an_escape() {
    let dir = tmp_dir("escape-scalar");
    let file = write_case(
        &dir,
        "escape.mynux",
        "function f returns:Int {\n    let x 1\n    return x\n}\n",
    );
    let out = run_check(&file, true);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("借用逃逸"),
        "标量局部变量按值返回不应报借用逃逸: {}",
        stderr
    );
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
    assert!(
        stderr.contains("闭包捕获重赋值"),
        "stderr 应报闭包捕获重赋值: {}",
        stderr
    );
}

#[test]
fn const_reassignment_is_caught_without_the_flag() {
    // 0.6: `const` reassignment is a `run` error, so the default `check` must
    // catch it too (it used to require --strict-borrow).
    let dir = tmp_dir("default");
    let file = write_case(&dir, "const.mynux", "const a 1\nset a 2\n");
    let out = run_check(&file, false);
    assert_eq!(out.status.code(), Some(2), "默认 check 应命中常量重赋值");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("E1208"), "应带稳定错误码: {}", stderr);

    // A clean program still passes without the flag.
    let clean = write_case(
        &dir,
        "clean.mynux",
        "function main {\n    let a 1\n    echo $a\n}\n",
    );
    let out = run_check(&clean, false);
    assert!(out.status.success(), "干净程序默认 check 应通过");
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
    assert!(
        stderr.contains("常量重赋值"),
        "stderr 应报常量重赋值: {}",
        stderr
    );
}

#[test]
fn interpolation_local_return_is_scalar_not_escape() {
    let dir = tmp_dir("interp-scalar");
    let file = write_case(
        &dir,
        "interp.mynux",
        "function f {\n    let x 1\n    let s \"v=$x\"\n    return s\n}\n",
    );
    let out = run_check(&file, true);
    assert!(
        out.status.success(),
        "表达式插值生成新 Text，不应误报借用逃逸；stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn interpolation_closure_capture_reassigned_flagged() {
    let dir = tmp_dir("interp-closure");
    let file = write_case(
        &dir,
        "closure.mynux",
        "function outer {\n    let n 1\n    function inner {\n        let s \"n=$n\"\n        return s\n    }\n    set n 2\n}\n",
    );
    let out = run_check(&file, true);
    assert_eq!(out.status.code(), Some(2), "插值内捕获也应报 E1213");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("闭包捕获重赋值"),
        "stderr 应报闭包捕获重赋值: {}",
        stderr
    );
}
