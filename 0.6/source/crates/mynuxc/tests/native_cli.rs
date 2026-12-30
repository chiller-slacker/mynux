//! `mynux native` CLI 契约集成测试：成功路径 stdout/rc 保留；类型守卫错误 rc=2、
//! 已捕获 stdout 保留、stderr 含类型错误；`--explain` 不回退以证明 JIT 机器码命中。
//!
//! 不靠 fallback PASS 冒充：类型错误用例在 `--explain` 下 stderr 不得出现“已回退 run”。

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
        "mynux-cli-native-{}-{}-{}",
        label,
        std::process::id(),
        nanos
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

const SUCCESS: &str = r#"function main {
    let a 3
    let b a + 4
    echo $b
    return 0
}
"#;

const TYPE_ERROR: &str = r#"function main returns:Bool {
    echo "main-returns-bool"
    return true
}
"#;

fn run_native(file: &PathBuf, explain: bool) -> std::process::Output {
    let mut cmd = Command::new(mynux_exe());
    cmd.arg("native");
    if explain {
        cmd.arg("--explain");
    }
    cmd.arg(file).output().expect("启动 mynux native")
}

#[test]
fn native_success_rc0_stdout_intact_stderr_clean() {
    let dir = tmp_dir("success");
    let file = dir.join("success.mynux");
    fs::write(&file, SUCCESS).unwrap();

    let out = run_native(&file, false);
    assert_eq!(
        out.status.code(),
        Some(0),
        "成功用例应 rc=0，stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("7"), "stdout 应含计算结果 7: {}", stdout);
    assert_eq!(
        stdout.matches("7").count(),
        1,
        "stdout 不应重复输出: {}",
        stdout
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.is_empty(), "成功路径 stderr 应干净: {}", stderr);

    // --explain 下不得出现“已回退 run”：成功路径应命中 JIT，而非靠 fallback 冒充通过。
    let explained = run_native(&file, true);
    assert_eq!(
        explained.status.code(),
        Some(0),
        "explain 成功用例应 rc=0，stderr={}",
        String::from_utf8_lossy(&explained.stderr)
    );
    let explain_err = String::from_utf8_lossy(&explained.stderr);
    assert!(
        !explain_err.contains("已回退"),
        "成功路径不应回退 run: {}",
        explain_err
    );
}

#[test]
fn native_type_error_rc2_keeps_stdout_and_typed_diag() {
    let dir = tmp_dir("typeerr");
    let file = dir.join("typeerr.mynux");
    fs::write(&file, TYPE_ERROR).unwrap();

    let out = run_native(&file, true);
    assert_eq!(
        out.status.code(),
        Some(2),
        "类型守卫错误应 rc=2，实际 {:?}",
        out.status.code()
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("main-returns-bool"),
        "类型错误前已捕获的 stdout 应保留: {}",
        stdout
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("TypeError"),
        "stderr 应含 TypeError: {}",
        stderr
    );
    assert!(
        stderr.contains("返回 Bool"),
        "stderr 应说明实际返回 Bool: {}",
        stderr
    );
    assert!(
        !stderr.contains("已回退"),
        "类型守卫应命中机器码路径，不应回退 run: {}",
        stderr
    );
}

#[test]
fn native_type_error_without_explain_preserves_stdout() {
    let dir = tmp_dir("typeerr-noexplain");
    let file = dir.join("typeerr.mynux");
    fs::write(&file, TYPE_ERROR).unwrap();

    let out = run_native(&file, false);
    assert_eq!(out.status.code(), Some(2), "类型错误应 rc=2");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("main-returns-bool"),
        "stdout 应保留已捕获输出: {}",
        stdout
    );
}
