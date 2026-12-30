//! 三后端一致性契约测试（0.6 backend 卡）。
//!
//! 这些用例锁定「同一个程序在 `run` / `vm` / `native` 下结果必须相同」的
//! 具体症状，防止回退：
//!
//! * 每个 `std_module_exports()` 里的导出名都必须能在三个后端里解析成
//!   **同一个值**（不是一半报「没有公开成员」）。
//! * 零参数容器构造、顶层语句、字符串插值、payload 枚举、and/or 短路。
//! * 错误前的 stdout 一律保留、错误点所在的半行一律丢弃。
//! * 用户模块与嵌套函数在 VM 里是**编译期**明确拒绝（rc=2），不是静默跳过。

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

fn mynux_exe() -> String {
    std::env::var("CARGO_BIN_EXE_mynux").expect("CARGO_BIN_EXE_mynux 未设置")
}

fn tmp_dir(label: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "mynux-parity-{}-{}-{}",
        label,
        std::process::id(),
        nanos
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn run_backend(dir: &PathBuf, backend: &str, src: &str) -> Output {
    run_backend_with_args(dir, backend, src, &[])
}

fn run_backend_with_args(dir: &PathBuf, backend: &str, src: &str, script_args: &[&str]) -> Output {
    let file = dir.join(format!("case_{backend}.mynux"));
    fs::write(&file, src).unwrap();
    let mut command = Command::new(mynux_exe());
    command
        .arg(backend)
        .arg(&file)
        .args(script_args)
        .current_dir(dir);
    command
        .output()
        .unwrap_or_else(|e| panic!("启动 mynux {backend}: {e}"))
}

fn stdout_of(dir: &PathBuf, backend: &str, src: &str) -> (i32, String) {
    let out = run_backend(dir, backend, src);
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"),
    )
}

/// 一个程序在三个后端下必须给出完全相同的 (rc, stdout)。
fn assert_parity(label: &str, src: &str) {
    let dir = tmp_dir(label);
    let (rrc, rout) = stdout_of(&dir, "run", src);
    let (vrc, vout) = stdout_of(&dir, "vm", src);
    let (nrc, nout) = stdout_of(&dir, "native", src);
    assert_eq!(rout, vout, "[{label}] stdout: run 与 vm 不一致");
    assert_eq!(rout, nout, "[{label}] stdout: run 与 native 不一致");
    assert_eq!(rrc, vrc, "[{label}] 退出码: run={rrc} vm={vrc}");
    assert_eq!(
        rrc, nrc,
        "[{label}] 退出码: run={rrc} native={nrc}（native 不应因回退而改变契约）"
    );
    let _ = fs::remove_dir_all(&dir);
}

// --- 1. 零参数 std 容器构造 ------------------------------------------------

#[test]
fn zero_arg_container_constructors_match() {
    assert_parity(
        "zero-arg-containers",
        r#"import std.collections
let xs collections.list
collections.push $xs 10
collections.push $xs 20
echo $xs
let m collections.map
collections.set $m "k" 1
echo $m
let ys (collections.list)
echo $ys
"#,
    );
}

// --- 2. 顶层语句必须执行 ---------------------------------------------------

#[test]
fn top_level_statements_execute() {
    assert_parity(
        "top-level",
        r#"echo "TOP_ONLY"
function main {
  echo "IN_MAIN"
}
"#,
    );
}

// --- 3. 空 chunk 良性回退 --------------------------------------------------

#[test]
fn empty_chunk_is_benign() {
    assert_parity(
        "empty-chunk",
        r#"function h a:Int b:Int returns:Int {
}
function main {
  echo "main ok"
}
"#,
    );
}

// --- 4. 错误前的 stdout 保留、错误点半行丢弃 -------------------------------

#[test]
fn stdout_before_error_is_kept() {
    assert_parity(
        "stdout-before-error",
        r#"function main {
  echo "line-one"
  echo "line-two"
  let z 1 / 0
  echo "never"
}
"#,
    );
}

/// 错误发生在表达式中间时，那一整行都不能出现（解释器会在求值途中展开，
/// JIT 则是记录故障后跑完 chunk——必须截断到故障点）。
#[test]
fn incomplete_trailing_line_is_dropped() {
    let dir = tmp_dir("partial-line");
    let src = r#"function returns:Int {
}
function main {
  echo "kept" (returns)
}
"#;
    let (rrc, rout) = stdout_of(&dir, "run", src);
    let (_vrc, vout) = stdout_of(&dir, "vm", src);
    let (nrc, nout) = stdout_of(&dir, "native", src);
    assert_eq!(rout, nout, "native 泄漏了故障后半行: {nout:?}");
    assert_eq!(rout, vout, "vm 泄漏了故障后半行: {vout:?}");
    assert_eq!(rrc, nrc, "rc: run={rrc} native={nrc}");
    assert!(rout.is_empty(), "故障行必须整行丢弃，实际 {rout:?}");
    let _ = fs::remove_dir_all(&dir);
}

// --- 5. 字符串插值（多段词） ----------------------------------------------

#[test]
fn word_interpolation_matches() {
    assert_parity(
        "interpolation",
        r#"function main {
  let n 5
  let s "abc"
  echo "n=$n"
  echo "s=$s" "tail"
  echo "pair=$n-$n"
}
"#,
    );
}

// --- 6. payload 枚举与 match 绑定 -----------------------------------------

#[test]
fn enum_payload_match_matches() {
    assert_parity(
        "enum-payload",
        r#"enum E { Ok(v) Err(m) }
function describe e {
  match e {
    case E.Ok(n) { return n * 2 }
    case E.Err(m) { return -1 }
    default { return -9 }
  }
}
function main {
  let ok E.Ok(21)
  echo $ok
  echo (describe $ok)
  let bad E.Err("nope")
  echo $bad
  echo (describe $bad)
}
"#,
    );
}

// --- 7. and / or 短路 -----------------------------------------------------

#[test]
fn and_or_short_circuit_matches() {
    assert_parity(
        "and-or",
        r#"function main {
  let a 1
  let b 2
  if a < b and b > 0 {
    echo "and-yes"
  }
  if a > b or b > 0 {
    echo "or-yes"
  }
  if a > b and b > 0 {
    echo "WRONG"
  } else {
    echo "and-no"
  }
  if true or (a / 0) > 1 {
    echo "shortcircuit-ok"
  }
}
"#,
    );
}

// --- 8. 循环后的 try/catch（catch_pc 重映射） ------------------------------

#[test]
fn try_catch_after_loop_matches() {
    assert_parity(
        "try-after-loop",
        r#"function main {
  let i 0
  while i < 3 {
    set i i + 1
  }
  try {
    throw "boom"
  } catch e {
    echo "caught:" $e.message
  }
  try {
    let x 1 / 0
  } catch e {
    echo "code" $e.code
  }
  echo "done"
}
"#,
    );
}

// --- 9. VM 明确拒绝用户模块与嵌套函数 ------------------------------------

#[test]
fn vm_refuses_user_modules_at_compile_time() {
    let dir = tmp_dir("user-module");
    let src = "import app.utils\nfunction main {\n  echo \"x\"\n}\n";
    let out = run_backend(&dir, "vm", src);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(2),
        "用户模块应是编译期 rc=2，stderr={stderr}"
    );
    assert!(
        stderr.contains("不支持用户模块") && stderr.contains("mynux run"),
        "拒绝消息必须指明原因与替代后端，实际 {stderr}"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn vm_refuses_nested_functions_at_compile_time() {
    let dir = tmp_dir("nested-fn");
    let src = r#"function makeAdder n:Int {
  function inner x:Int returns:Int {
    return x + n
  }
  return inner
}
function main {
  let f (makeAdder 5)
  echo (f 10)
}
"#;
    let out = run_backend(&dir, "vm", src);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(2),
        "嵌套函数应是编译期 rc=2，stderr={stderr}"
    );
    assert!(
        stderr.contains("嵌套函数") && stderr.contains("mynux run"),
        "拒绝消息必须指明原因与替代后端，实际 {stderr}"
    );
    let _ = fs::remove_dir_all(&dir);
}

// --- 10. 多余的脚本位置参数三端一致 --------------------------------------

#[test]
fn extra_positional_args_are_consistent() {
    let dir = tmp_dir("extra-args");
    let file = dir.join("p.mynux");
    fs::write(&file, "echo \"hi\"\n").unwrap();
    for backend in ["run", "vm", "native"] {
        let out = Command::new(mynux_exe())
            .arg(backend)
            .arg(&file)
            .arg("extra")
            .arg("--flag")
            .current_dir(&dir)
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(0),
            "mynux {backend} f.mynux extra 应一致地 rc=0，stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"),
            "hi\n",
            "mynux {backend} 应正常执行"
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn argv_list_native_falls_back_to_run_with_same_result() {
    let dir = tmp_dir("argv-native-fallback");
    let src = r#"import std.collections
function main args:List {
  echo (collections.len $args)
  echo $1
}
"#;
    let args = ["alpha", "beta"];
    let mut results = Vec::new();
    for backend in ["run", "vm", "native"] {
        let out = run_backend_with_args(&dir, backend, src, &args);
        results.push((
            backend,
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"),
            String::from_utf8_lossy(&out.stderr).replace("\r\n", "\n"),
        ));
    }
    for (backend, rc, stdout, stderr) in &results {
        assert_eq!(*rc, 0, "{backend} argv main 应成功，stderr={stderr}");
        assert_eq!(stdout, "2\nalpha\n", "{backend} argv stdout");
    }
    assert_eq!(results[0].1, results[1].1);
    assert_eq!(results[0].1, results[2].1);
    assert_eq!(results[0].2, results[1].2);
    assert_eq!(results[0].2, results[2].2);
    assert!(
        results[2].3.is_empty(),
        "plain native fallback should keep stderr quiet: {}",
        results[2].3
    );
    let explain = Command::new(mynux_exe())
        .arg("native")
        .arg("--explain")
        .arg(dir.join("case_native.mynux"))
        .args(args)
        .current_dir(&dir)
        .output()
        .unwrap();
    assert_eq!(explain.status.code(), Some(0));
    assert!(
        String::from_utf8_lossy(&explain.stderr).contains("回退 run"),
        "native --explain must disclose fallback: {}",
        String::from_utf8_lossy(&explain.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&explain.stdout).replace("\r\n", "\n"),
        "2\nalpha\n"
    );
    let _ = fs::remove_dir_all(&dir);
}

// --- 11. 每个 std 导出名在三后端同解 -------------------------------------

/// VM 明确不接入的模块（需要 OS 资源或有副作用）。这些模块在 VM 里必须给出
/// **编译期**拒绝（rc=2 + 明确说明），而 run 仍能正常导出——两者都锁进测试，
/// 避免「VM 静默给出 Native 句柄」或「VM 运行到一半才报错」。
const VM_UNSUPPORTED_MODULES: &[&str] = &["process", "random"];

/// 三后端对 `std_module_exports()` 里**每一个**导出名都必须解析到同一个值。
///
/// 这是「VM 缺少 crawl.meta」这类漂移的永久锁：名单是单一来源
/// (`mynux_std::std_module_exports`)，任何后端用到手抄名单都会在这里失败。
#[test]
fn every_std_export_resolves_identically() {
    let dir = tmp_dir("std-exports");
    for module in mynux_std::STD_MODULE_NAMES {
        let exports = mynux_std::std_module_exports(module)
            .unwrap_or_else(|| panic!("模块 {module} 没有导出表"));
        let vm_supports = !VM_UNSUPPORTED_MODULES.contains(module);
        for name in exports {
            // 零参数取值：容器构造器会产出容器，其余产出内建函数句柄。
            // 两者在三后端都必须同形，且都不能是「没有公开成员」错误。
            let src = format!("import std.{module}\nlet x {module}.{name}\necho $x\n");
            let (rrc, rout) = stdout_of(&dir, "run", &src);
            assert_eq!(rrc, 0, "run: {module}.{name} 应可取值，stdout={rout:?}");

            if *module == "time" && *name == "now_ms" {
                let (vrc, vout) = stdout_of(&dir, "vm", &src);
                let (nrc, nout) = stdout_of(&dir, "native", &src);
                for (backend, rc, output) in [
                    ("run", rrc, rout.as_str()),
                    ("vm", vrc, vout.as_str()),
                    ("native", nrc, nout.as_str()),
                ] {
                    assert_eq!(rc, 0, "{backend}: time.now_ms rc={rc}");
                    let value = output.trim().parse::<i64>().unwrap_or_else(|_| {
                        panic!("{backend}: time.now_ms must return Int, got {output:?}")
                    });
                    assert!(value >= 0, "{backend}: time.now_ms must be non-negative");
                }
                continue;
            }
            if vm_supports {
                let (vrc, vout) = stdout_of(&dir, "vm", &src);
                assert_eq!(
                    vrc, 0,
                    "vm: {module}.{name} 应可取值（否则就是导出表漂移），stdout={vout:?}"
                );
                assert_eq!(
                    rout, vout,
                    "{module}.{name}: run 与 vm 取值不一致（run={rout:?} vm={vout:?}）"
                );
                let (_nrc, nout) = stdout_of(&dir, "native", &src);
                assert_eq!(
                    rout, nout,
                    "{module}.{name}: run 与 native 不一致（run={rout:?} native={nout:?}）"
                );
            } else {
                // 不接线的模块：VM 必须在导入期就拒绝，并且说明替代方案。
                let out = run_backend(&dir, "vm", &src);
                let stderr = String::from_utf8_lossy(&out.stderr);
                assert_eq!(
                    out.status.code(),
                    Some(2),
                    "vm: std.{module} 应编译期拒绝 rc=2，实际 stderr={stderr}"
                );
                assert!(
                    stderr.contains("暂不支持内建模块") && stderr.contains("mynux run"),
                    "vm: std.{module} 拒绝消息必须可操作，实际 {stderr}"
                );
            }
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

// --- 12. VM 运行时错误必须带源码行号 -------------------------------------

/// `1 / 0` 在 vm 里以前只有 `除零错误` 一行，没有位置。现在必须回指源码行，
/// 与 run 的诊断形态可用性对齐（VM 无列信息，只到行为止）。
#[test]
fn vm_runtime_error_carries_source_line() {
    let dir = tmp_dir("vm-position");
    let file = dir.join("p.mynux");
    fs::write(
        &file,
        "function main {\n  let a 1\n  let b 0\n  let c a / b\n}\n",
    )
    .unwrap();
    let out = Command::new(mynux_exe())
        .arg("vm")
        .arg(&file)
        .current_dir(&dir)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("除零") || stderr.contains("divide"),
        "应保留错误类别，实际 {stderr}"
    );
    assert!(
        stderr.contains(":4"),
        "VM 运行时错误必须回指第 4 行（`let c a / b`），实际 {stderr}"
    );
    assert!(
        stderr.contains("at function main"),
        "应说明出错函数，实际 {stderr}"
    );
    let _ = fs::remove_dir_all(&dir);
}

// --- 13. 重复的 `vm: vm:` 前缀必须去重 --------------------------------

#[test]
fn vm_error_prefix_is_not_doubled() {
    let dir = tmp_dir("vm-prefix");
    let file = dir.join("p.mynux");
    fs::write(&file, "function main {\n  let z 1 / 0\n}\n").unwrap();
    let out = Command::new(mynux_exe())
        .arg("vm")
        .arg(&file)
        .current_dir(&dir)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("vm: vm:"),
        "重复的 vm: 前缀必须去重，实际 {stderr}"
    );
    let _ = fs::remove_dir_all(&dir);
}

// --- 14. 连续下标 `$a[0][1]` 三后端必须取到嵌套元素 ----------------
//
// `$m[0][1]` 曾经只消费第一个 `[0]`，其余按字面文本拼回去（`[1, 2][1]`），
// 属于静默错值：check=0、退出码=0，只有输出错。此用例把它钉死。

#[test]
fn chained_command_index_reads_nested_element() {
    assert_parity(
        "chained-index",
        r##"import std.collections
function main {
    let m (collections.list (collections.list 10 20) (collections.list 30 40))
    echo "chain:" $m[0][1]
    echo "other:" $m[1][0]
    echo "single:" $m[0]
    echo "quoted:" "$m[0][1]"
}
"##,
    );

    let dir = tmp_dir("chained-index-value");
    let src = r##"import std.collections
function main {
    let m (collections.list (collections.list 10 20) (collections.list 30 40))
    echo "chain:" $m[0][1]
}
"##;
    let (rc, out) = stdout_of(&dir, "run", src);
    assert_eq!(rc, 0, "run 应成功，实际 rc={rc}");
    assert!(
        out.contains("chain: 20"),
        "`$m[0][1]` 必须取到嵌套元素 20，实际 {out}"
    );
    assert!(
        !out.contains("[10, 20][1]"),
        "`$m[0][1]` 不得退化成文本拼接，实际 {out}"
    );
    let _ = fs::remove_dir_all(&dir);
}

// --- 15. 表达式内双引号字符串必须插值（与命令参数一致）-----------------

#[test]
fn expression_string_interpolation_matches_command_argument() {
    assert_parity(
        "expr-interp",
        r##"function main {
    let x 42
    let name "abc"
    let s "v=${x} n=$name"
    echo "expr:" $s
    echo "cmd:" "v=${x} n=$name"
    echo "suffix:" "f=$name.txt"
}
"##,
    );

    let dir = tmp_dir("expr-interp-value");
    let src = r##"function main {
    let x 42
    let s "v=${x}"
    echo "expr:" $s
    echo "cmd:" "v=${x}"
}
"##;
    let (rc, out) = stdout_of(&dir, "run", src);
    assert_eq!(rc, 0, "run 应成功，实际 rc={rc}");
    assert!(
        !out.contains("v=${x}"),
        "表达式里的双引号字符串不得保持字面量，实际 {out}"
    );
    let expr_line = out
        .lines()
        .find(|l| l.starts_with("expr:"))
        .unwrap_or_default();
    let cmd_line = out
        .lines()
        .find(|l| l.starts_with("cmd:"))
        .unwrap_or_default();
    assert_eq!(
        expr_line.trim_start_matches("expr:"),
        cmd_line.trim_start_matches("cmd:"),
        "表达式插值必须与命令参数插值同义，实际 expr={expr_line:?} cmd={cmd_line:?}"
    );
    let _ = fs::remove_dir_all(&dir);
}

// --- 16. 未声明命令参数变量：check 与 run 不得分叉 ---------------------
//
// runtime 有意把未声明变量展开为空串（shell 语义），check 若把同一件事报成
// 错误就会 rc=2 而 run rc=0。现在 check 只给警告，退出码必须一致。

#[test]
fn undeclared_command_arg_does_not_split_check_and_run() {
    let dir = tmp_dir("undeclared-split");
    let src = "function main {\n  echo \"before\"\n  echo $never_declared\n  echo \"after\"\n}\n";
    let file = dir.join("u.mynux");
    fs::write(&file, src).unwrap();

    let run = Command::new(mynux_exe())
        .arg("run")
        .arg(&file)
        .current_dir(&dir)
        .output()
        .unwrap();
    let check = Command::new(mynux_exe())
        .arg("check")
        .arg(&file)
        .current_dir(&dir)
        .output()
        .unwrap();

    assert_eq!(
        run.status.code(),
        Some(0),
        "run 应成功（空串展开），stderr={}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        check.status.code(),
        Some(0),
        "check 不得报错（否则与 run 分叉），stderr={}",
        String::from_utf8_lossy(&check.stderr)
    );
    let check_err = String::from_utf8_lossy(&check.stderr);
    assert!(
        check_err.contains("E1204"),
        "check 仍应提示未声明变量（警告级），实际 {check_err}"
    );
    let _ = fs::remove_dir_all(&dir);
}

// --- 17. `x=1` 小写 env 前缀不得被 check 误报 ---------------------------

#[test]
fn lowercase_env_prefix_is_not_reported_undeclared() {
    let dir = tmp_dir("env-prefix-lower");
    let src = "function main {\n  x=1\n  echo \"val:\" $x\n}\n";
    let file = dir.join("l.mynux");
    fs::write(&file, src).unwrap();

    let run = Command::new(mynux_exe())
        .arg("run")
        .arg(&file)
        .current_dir(&dir)
        .output()
        .unwrap();
    let check = Command::new(mynux_exe())
        .arg("check")
        .arg(&file)
        .current_dir(&dir)
        .output()
        .unwrap();

    assert_eq!(
        run.status.code(),
        Some(0),
        "run 应成功，stderr={}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        check.status.code(),
        Some(0),
        "小写 env 前缀被后续 $x 引用是合法写法，check 不得报错，stderr={}",
        String::from_utf8_lossy(&check.stderr)
    );
    assert!(
        String::from_utf8_lossy(&run.stdout).contains("val: 1"),
        "run 应输出 val: 1，实际 {}",
        String::from_utf8_lossy(&run.stdout)
    );
    let _ = fs::remove_dir_all(&dir);
}
// --- 18. 表达式字符串插值与命令参数共享完整下标/字段/后缀语义 ------------

#[test]
fn expression_string_interp_supports_suffix_index_and_chain() {
    assert_parity(
        "expr-interp-full",
        r##"import std.collections
function main {
    let name "abc"
    let xs (collections.list 7 8)
    let m (collections.list (collections.list 10 20) (collections.list 30 40))
    let s "f=$name.txt g=${name}.txt b=$xs[1] c=${xs[0]} n=${m[0][1]}"
    echo "s:" $s
    echo "pos:" "$1"
}
"##,
    );
}

#[test]
fn expression_interp_undefined_variable_is_check_warning_only() {
    let dir = tmp_dir("expr-interp-warning");
    let src = "function main {\n  let s \"v=$never_declared\"\n  echo $s\n}\n";
    let file = dir.join("w.mynux");
    fs::write(&file, src).unwrap();
    let run = Command::new(mynux_exe())
        .arg("run")
        .arg(&file)
        .current_dir(&dir)
        .output()
        .unwrap();
    let check = Command::new(mynux_exe())
        .arg("check")
        .arg(&file)
        .current_dir(&dir)
        .output()
        .unwrap();
    assert_eq!(
        run.status.code(),
        Some(0),
        "表达式插值中的未声明变量按空串展开，run 应成功: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        check.status.code(),
        Some(0),
        "check 应只给警告而不是与 run 分叉: {}",
        String::from_utf8_lossy(&check.stderr)
    );
    assert!(
        String::from_utf8_lossy(&check.stderr).contains("E1204"),
        "check 仍须提示 E1204，实际 {}",
        String::from_utf8_lossy(&check.stderr)
    );
    let _ = fs::remove_dir_all(&dir);
}

// --- 19. 非引号花括号链式下标 ---------------------------------------------

#[test]
fn unquoted_braced_chained_index_matches() {
    assert_parity(
        "brace-chain",
        r##"import std.collections
function main {
    let m (collections.list (collections.list 10 20) (collections.list 30 40))
    echo "a:" ${m[0][1]}
    echo "b:" ${m[0]}[1]
    echo "c:" $m[0][1]
    echo "d:" "A$m[0][1]B"
    echo "e:" "$m[0][1]X"
}
"##,
    );
    // Unquoted glued suffixes are a run-only command-layer feature; VM has a
    // documented restriction on multi-part unquoted words.  The tree backend
    // must still keep them in one argument.
    let dir = tmp_dir("brace-chain-glue");
    let src = "import std.collections\nfunction main {\n    let m (collections.list (collections.list 10 20) (collections.list 30 40))\n    echo A$m[0][1]B\n}\n";
    let (rc, out) = stdout_of(&dir, "run", src);
    assert_eq!(rc, 0, "run glue case failed");
    assert_eq!(out, "A20B\n", "chained suffix must stay in one word");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn interp_index_runtime_error_points_to_outer_string_line() {
    let dir = tmp_dir("interp-index-line");
    let src = "import std.collections\nfunction main {\n    let xs (collections.list 1 2)\n    let s \"v=$xs[(1 / 0)]\"\n    echo $s\n}\n";
    let file = dir.join("line.mynux");
    fs::write(&file, src).unwrap();
    let out = Command::new(mynux_exe())
        .arg("run")
        .arg(&file)
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(!out.status.success(), "除零必须失败");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("line.mynux:4:"),
        "插值内下标错误应指向外层字符串第 4 行，实际 stderr={stderr}"
    );
    assert!(
        !stderr.contains("line.mynux:1:"),
        "不得回落到文件第 1 行，实际 stderr={stderr}"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn imported_constructor_error_uses_definition_file() {
    let dir = tmp_dir("ctor-file");
    fs::write(dir.join("mynux.toml"), "name = \"ctorfile\"\n").unwrap();
    fs::write(
        dir.join("lib.mynux"),
        "module lib\npub class Boom {\n    field x Int\n    constructor x:Int {\n        echo \"before\"\n        let y 1 + \"bad\"\n        set self.x x\n    }\n}\n",
    )
    .unwrap();
    let src = "import lib\nfunction main {\n    let b lib.Boom 1\n}\n";
    let out = run_backend(&dir, "run", src);
    assert!(!out.status.success(), "constructor type error must fail");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("lib.mynux:"),
        "构造器错误应归因到 lib.mynux，实际 stderr={stderr}"
    );
    for line in stderr.lines().filter(|line| line.contains("new Boom")) {
        assert!(
            line.contains("lib.mynux"),
            "构造器帧不得指向调用方文件，实际行={line}"
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn nested_call_stdout_before_arity_error_matches() {
    let src = "function f a:Int {\n    echo $a\n}\nfunction main {\n    f 1 (f 2)\n}\n";
    assert_parity("nested-call-stdout", src);
    let dir = tmp_dir("nested-call-stdout-value");
    let (rc, out) = stdout_of(&dir, "run", src);
    assert_eq!(rc, 1, "外层参数个数错误应以 rc=1 结束");
    assert_eq!(out, "2\n", "嵌套调用已产生的输出必须保留");
    let _ = fs::remove_dir_all(&dir);
}

// --- 20. 命令前缀 env 不污染 check 的脚本作用域 ---------------------------

#[test]
fn command_scoped_env_prefix_is_not_declared_by_check() {
    let dir = tmp_dir("env-prefix-scoped");
    let src = "function main {\n  x=1 echo hi\n  echo $x\n}\n";
    let file = dir.join("e.mynux");
    fs::write(&file, src).unwrap();
    let run = Command::new(mynux_exe())
        .arg("run")
        .arg(&file)
        .current_dir(&dir)
        .output()
        .unwrap();
    let check = Command::new(mynux_exe())
        .arg("check")
        .arg(&file)
        .current_dir(&dir)
        .output()
        .unwrap();
    assert_eq!(run.status.code(), Some(0));
    let runtime_out = String::from_utf8_lossy(&run.stdout);
    assert_eq!(
        runtime_out, "hi\n\n",
        "命令前缀只作用于该命令: {runtime_out:?}"
    );
    assert_eq!(
        check.status.code(),
        Some(0),
        "警告不应让 check 失败: {}",
        String::from_utf8_lossy(&check.stderr)
    );
    assert!(
        String::from_utf8_lossy(&check.stderr).contains("E1204"),
        "命令前缀后的全局 $x 仍应提示未定义: {}",
        String::from_utf8_lossy(&check.stderr)
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn expression_string_interp_index_escaped_quotes_match() {
    assert_parity(
        "interp-index-escaped-quotes",
        r##"import std.text
import std.collections
function main {
    let xs (collections.list 10 20 30)
    let a "v=$xs[(text.len \"ab\")]"
    let b "v=${xs[(text.len \"ab\")]}"
    let c "v=$xs[(text.len \"}\" )]"
    let d "v=${xs[(text.len \"]\")]}"
    echo $a
    echo $b
    echo $c
    echo $d
}
"##,
    );
}
