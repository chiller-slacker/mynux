//! Profiler 子模块：事件记录器、报告引擎、JSON / 文本输出、真 runtime 运行辅助。

mod runtime_run;
mod trace;

pub use runtime_run::{run_source, RuntimeRun};
pub use trace::{analyze, EventRecorder, FuncReport, Hotspot, Report, TraceEvent};
