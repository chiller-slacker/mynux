//! 真 runtime 上的 profiler 运行辅助。
//!
//! 阶段 2：profiler 事件来自真 runtime tree-walker——`Runtime` 挂载
//! [`RecorderAdapter`](crate::observe::RecorderAdapter)，语句 / 函数入出栈事件由
//! runtime 回调进 [`EventRecorder`]，跑完取回记录器聚合报告。
//!
//! 旧的 `mini_rt` 步进解释器路径保留一窗口（调试器仍在用），本辅助是 profiler
//! 主路径。

use std::path::PathBuf;
use std::rc::Rc;

use mynux_runtime::Runtime;

use crate::observe::RecorderAdapter;
use crate::profiler::EventRecorder;

/// 一次真 runtime 采样运行的结果。
pub struct RuntimeRun {
    /// 聚合后的 profiler 报告。
    pub report: crate::profiler::Report,
    /// 程序标准输出。
    pub stdout: String,
    /// 退出码。
    pub exit_code: i32,
}

/// 在真 runtime 上执行源码并收集函数 / 语句事件。
///
/// `origin` 作为源码标识（文件路径或 `inline://...`），同时用于 runtime 的主路径。
/// 解析 / 执行失败返回首个错误信息字符串。
pub fn run_source(source: &str, origin: &str) -> Result<RuntimeRun, String> {
    let mut rt = Runtime::new(PathBuf::from(origin));
    let (adapter, shared) = RecorderAdapter::pair();
    rt.set_observer(Box::new(adapter));

    let outcome = match rt.run_source_captured(source, origin) {
        Ok(outcome) => outcome,
        Err(errs) => {
            return Err(errs
                .iter()
                .map(|e| format!("{}:{} {}", e.span.line, e.span.col, e.message))
                .collect::<Vec<_>>()
                .join("; "));
        }
    };

    let _ = rt.take_observer();
    let recorder: EventRecorder = Rc::try_unwrap(shared)
        .map_err(|_| "profiler 记录器仍被共享".to_string())?
        .into_inner();
    let report = recorder.into_report();

    Ok(RuntimeRun {
        report,
        stdout: outcome.stdout,
        exit_code: outcome.exit_code,
    })
}

