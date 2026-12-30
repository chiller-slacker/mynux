//! WP-R5 P-02：残缺/边界输入限时回归（进程内，排除 OS 进程冷启动噪声）。
//!
//! 这些测试在进程内直接调用解析 + 诊断/执行路径，测量的是内部阶段耗时，
//! 不经过子进程 spawn。目的是守住：残缺输入不得在内部出现无界回溯、
//! 重复扫描或卡死；解析/诊断/执行必须在宽松但确定的时限内完成。
//!
//! 时限取宽松上界（debug 构建下仍留足余量），用于捕获 O(n²)/无界退化，
//! 不作为性能基准断言。外部墙钟离群（Windows 冷启动 / Defender 扫描）
//! 的归因见 `docs/next/慢诊断调查.md`。

use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use mynux_parser::parse_program;
use mynux_parser::ParseError;

use crate::value::new_env;
use crate::{Runtime, RuntimeError};

/// 解析阶段内部时限（debug 构建上界）。
const PARSE_BOUND: Duration = Duration::from_millis(500);
/// 执行阶段内部时限（debug 构建上界）。
const RUN_BOUND: Duration = Duration::from_millis(1000);

/// 进程内跑一个源。
/// 返回：(解析耗时, 执行耗时, 解析错误列表, 运行时错误(若有), stdout)。
/// 解析失败时不进入执行；解析错误与运行时错误分别记录，便于分别断言。
#[allow(clippy::type_complexity)]
fn run_in_process(
    src: &str,
) -> (
    Duration,
    Duration,
    Vec<ParseError>,
    Option<RuntimeError>,
    String,
) {
    let t0 = Instant::now();
    let program = match parse_program(src) {
        Ok(p) => p,
        Err(errs) => return (t0.elapsed(), Duration::default(), errs, None, String::new()),
    };
    let parse_ms = t0.elapsed();

    let mut rt = Runtime::new(PathBuf::from("slow-diag.mynux"));
    rt.register_source("slow-diag.mynux", src);
    rt.current_file = Some(Rc::from("slow-diag.mynux"));
    rt.io_stack.push(crate::IoCtx {
        out: Vec::new(),
        err: Vec::new(),
    });
    let t1 = Instant::now();
    let res = rt.run_program_in_env(&program, new_env(None));
    let run_ms = t1.elapsed();
    let ctx = rt.io_stack.pop().unwrap_or(crate::IoCtx {
        out: Vec::new(),
        err: Vec::new(),
    });
    let stdout = String::from_utf8_lossy(&ctx.out).to_string();
    let err = match res {
        Ok(_) => None,
        Err(e) => Some(e),
    };
    (parse_ms, run_ms, Vec::new(), err, stdout)
}

/// 残缺/边界输入样本（确定性内容，与 `.work/.../runtime-wave4-r5/corpus/` 对应）。
/// 每项给出：名称、源码、预期是否以失败（解析或运行时）退出（None 表示不强制）。
fn malformed_samples() -> Vec<(String, String, Option<bool>)> {
    let deep_paren = format!("echo {}1\n", "(".repeat(100));
    let long_ident = format!("let x {}\n", "a".repeat(300));
    let long_string = format!("echo \"{}\"\n", "x".repeat(2000));
    vec![
        ("unclosed_dq".into(), "echo \"abc\n".into(), Some(true)),
        ("unclosed_sq".into(), "echo 'abc\n".into(), Some(true)),
        ("trunc_paren".into(), "let x (1 +\n".into(), Some(true)),
        ("trunc_block".into(), "function f {\n".into(), Some(true)),
        ("illegal_char".into(), "let x @\n".into(), Some(true)),
        ("let_no_value".into(), "let x\n".into(), Some(true)),
        ("let_if".into(), "let if\n".into(), Some(true)),
        ("if_open".into(), "if {\n".into(), Some(true)),
        ("class_open".into(), "class C {\n".into(), Some(true)),
        ("enum_open".into(), "enum E {\n".into(), Some(true)),
        ("subst_open".into(), "echo $(printf\n".into(), Some(true)),
        ("set_no_value".into(), "set x\n".into(), Some(true)),
        ("break_top".into(), "break\n".into(), Some(true)),
        ("return_top".into(), "return 1\n".into(), Some(true)),
        ("deep_unclosed_paren".into(), deep_paren, Some(true)),
        ("long_identifier".into(), long_ident, Some(true)),
        // 合法但边界：长字符串、注释、空文件、尾随反斜杠、括号多余闭合。
        ("long_one_line_string".into(), long_string, Some(false)),
        ("comment_only".into(), "# hello\n".into(), Some(false)),
        ("empty_file".into(), "".into(), Some(false)),
        (
            "trailing_backslash".into(),
            "echo abc\\\n".into(),
            Some(false),
        ),
        (
            "mismatched_paren".into(),
            "echo ((1))\n".into(),
            Some(false),
        ),
    ]
}

#[test]
fn malformed_inputs_complete_within_bound() {
    for (name, src, expect_fail) in malformed_samples() {
        let (parse_ms, run_ms, parse_errs, runtime_err, _stdout) = run_in_process(&src);
        assert!(
            parse_ms <= PARSE_BOUND,
            "样本 '{name}' 解析耗时 {parse_ms:?} 超过 {PARSE_BOUND:?}（疑似无界回溯/重复扫描）"
        );
        assert!(
            run_ms <= RUN_BOUND,
            "样本 '{name}' 执行耗时 {run_ms:?} 超过 {RUN_BOUND:?}（疑似卡死/无界循环）"
        );
        if let Some(want_fail) = expect_fail {
            let failed = !parse_errs.is_empty() || runtime_err.is_some();
            assert_eq!(
                failed,
                want_fail,
                "样本 '{name}' 预期 {}，实际 parse_errs={} runtime_err={:?}",
                if want_fail { "失败" } else { "成功" },
                parse_errs.len(),
                runtime_err.as_ref().map(|e| e.message.as_str())
            );
        }
    }
}

#[test]
fn parse_error_diagnostic_records_span_and_message() {
    // g25 同类：let 值无效，解析错误必须带 span 与诊断消息。
    let src = "let x (1 +\n";
    let (_parse, _run, parse_errs, _runtime, _) = run_in_process(src);
    assert!(!parse_errs.is_empty(), "let x (1 + 应在解析阶段失败");
    let e = &parse_errs[0];
    assert_eq!(e.span.line, 1);
    assert!(
        !e.message.is_empty(),
        "解析诊断消息不得为空: span={:?}",
        e.span
    );
}

#[test]
fn runtime_type_error_keeps_call_stack_and_message() {
    // g26 同类：嵌套函数内类型错误，调用栈与消息不得丢失。
    let src = [
        "function inner {",
        "    let v 1 + \"x\"",
        "}",
        "function outer {",
        "    inner",
        "}",
        "outer",
    ]
    .join("\n");
    let (_parse, _run, _parse_errs, runtime_err, _) = run_in_process(&src);
    let err = runtime_err.expect("类型错误必须传播为运行时错误");
    let diag = err.diag.as_ref().expect("诊断元数据存在");
    assert!(
        err.message.contains("TypeError") || err.message.contains("+"),
        "类型错误消息: {}",
        err.message
    );
    assert!(
        diag.stack.iter().any(|f| f.function.as_ref() == "inner"),
        "调用栈应包含 inner 帧: {:?}",
        diag.stack
    );
    assert!(
        diag.stack.iter().any(|f| f.function.as_ref() == "outer"),
        "调用栈应包含 outer 帧: {:?}",
        diag.stack
    );
}
