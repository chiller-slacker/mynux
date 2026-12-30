//! 真 runtime profiler 端到端：事件来自 runtime observer 钩子（非 `mini_rt`）。
//!
//! 校验：真实程序在真 tree-walker 上跑完，函数入出栈 / 语句事件进入记录器，
//! 聚合出调用次数与热点行；程序 stdout 正常产出。

use mynux_tools::profiler::run_source;

fn fixture() -> &'static str {
    r#"function add a:Int b:Int {
    return a + b
}

function main {
    let x 3
    let y add x 4
    let z add y 1
    echo "z:" $z
}
"#
}

#[test]
fn runtime_run_yields_real_report() {
    let run = run_source(fixture(), "inline://fixture").expect("runtime 执行 fixture");

    assert!(run.report.stmt_count > 0, "应有语句事件");
    let add = run
        .report
        .functions
        .iter()
        .find(|f| f.name == "add")
        .expect("add 函数报告");
    assert_eq!(add.calls, 2, "add 应被调用两次");
    let main = run
        .report
        .functions
        .iter()
        .find(|f| f.name == "main")
        .expect("main 函数报告");
    assert_eq!(main.calls, 1);
    assert!(!run.report.hotspots.is_empty());

    assert!(
        run.stdout.contains("z:"),
        "程序应输出 z:，实际：{}",
        run.stdout
    );
}
