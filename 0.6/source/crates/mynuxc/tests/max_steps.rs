//! `--max-steps` CLI 旗标集成测试（OBS-01）：run / vm / native 跨后端接线，
//! 小预算快速拒绝死循环，正常程序行为不变，非法值退出码 2。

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
        "mynux-maxsteps-{}-{}-{}",
        label,
        std::process::id(),
        nanos
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

const INFINITE: &str = r#"function main {
    while true {
        let x 1
    }
    return 0
}
"#;

const BOUNDED: &str = r#"function main {
    let i 0
    while true {
        let x 1
        set i i + 1
        if i > 100 {
            break
        }
    }
    echo "done"
    return 0
}
"#;

fn write_case(dir: &PathBuf, name: &str, src: &str) -> PathBuf {
    let p = dir.join(name);
    fs::write(&p, src).unwrap();
    p
}

#[test]
fn run_small_budget_rejects_infinite_quickly() {
    let dir = tmp_dir("run-infinite");
    let file = write_case(&dir, "infinite.mynux", INFINITE);
    let out = Command::new(mynux_exe())
        .arg("run")
        .arg("--max-steps")
        .arg("1000")
        .arg(&file)
        .output()
        .expect("启动 mynux run");
    assert_eq!(
        out.status.code(),
        Some(1),
        "死循环小预算应退出 1，stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("执行步数超过上限"),
        "stderr 应说明步数上限: {}",
        stderr
    );
}

#[test]
fn run_bounded_program_keeps_rc0_with_budget() {
    let dir = tmp_dir("run-bounded");
    let file = write_case(&dir, "bounded.mynux", BOUNDED);
    let out = Command::new(mynux_exe())
        .arg("run")
        .arg("--max-steps")
        .arg("1000")
        .arg(&file)
        .output()
        .expect("启动 mynux run");
    assert!(
        out.status.success(),
        "正常程序带预算应退出 0，stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("done"), "stdout 应包含 done: {}", stdout);
}

#[test]
fn vm_small_budget_rejects_infinite() {
    let dir = tmp_dir("vm-infinite");
    let file = write_case(&dir, "infinite.mynux", INFINITE);
    let out = Command::new(mynux_exe())
        .arg("vm")
        .arg("--max-steps")
        .arg("1000")
        .arg(&file)
        .output()
        .expect("启动 mynux vm");
    assert_ne!(out.status.code(), Some(0), "VM 死循环小预算不应退出 0");
}

#[test]
fn native_small_budget_does_not_hang() {
    let dir = tmp_dir("native-infinite");
    let file = write_case(&dir, "infinite.mynux", INFINITE);
    let out = Command::new(mynux_exe())
        .arg("native")
        .arg("--max-steps")
        .arg("1000")
        .arg(&file)
        .output()
        .expect("启动 mynux native");
    // native 子集外回退 run；无论命中 JIT 还是回退，都不应在 1000 步预算内挂住。
    assert_ne!(out.status.code(), Some(0), "native 死循环小预算不应退出 0");
}

#[test]
fn invalid_max_steps_is_usage_error() {
    let dir = tmp_dir("invalid");
    let file = write_case(&dir, "bounded.mynux", BOUNDED);
    for value in ["abc", "-5", "0"] {
        let out = Command::new(mynux_exe())
            .arg("run")
            .arg("--max-steps")
            .arg(value)
            .arg(&file)
            .output()
            .expect("启动 mynux run");
        assert_eq!(out.status.code(), Some(2), "非法值 '{}' 应退出 2", value);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("--max-steps"),
            "stderr 应指向旗标: {}",
            stderr
        );
    }
}

#[test]
fn max_steps_equals_form_is_accepted() {
    let dir = tmp_dir("equals");
    let file = write_case(&dir, "bounded.mynux", BOUNDED);
    let out = Command::new(mynux_exe())
        .arg("run")
        .arg("--max-steps=1000")
        .arg(&file)
        .output()
        .expect("启动 mynux run");
    assert!(
        out.status.success(),
        "--max-steps=N 形式应接受，stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn run_flag_after_file_is_accepted() {
    let dir = tmp_dir("after-file");
    let file = write_case(&dir, "bounded.mynux", BOUNDED);
    let out = Command::new(mynux_exe())
        .arg("run")
        .arg(&file)
        .arg("--max-steps")
        .arg("1000")
        .output()
        .expect("启动 mynux run");
    assert!(
        out.status.success(),
        "文件后旗标应生效且 rc=0，stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("done"),
        "stdout 应含 done: {}",
        String::from_utf8_lossy(&out.stdout)
    );
}

#[test]
fn run_max_steps_overflow_is_usage_error() {
    let dir = tmp_dir("overflow");
    let file = write_case(&dir, "bounded.mynux", BOUNDED);
    let out = Command::new(mynux_exe())
        .arg("run")
        .arg("--max-steps")
        .arg("99999999999999999999999")
        .arg(&file)
        .output()
        .expect("启动 mynux run");
    assert_eq!(
        out.status.code(),
        Some(2),
        "u64 溢出值应 rc=2，实际 {:?}",
        out.status.code()
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("--max-steps"),
        "stderr 应指向旗标: {}",
        stderr
    );
}
