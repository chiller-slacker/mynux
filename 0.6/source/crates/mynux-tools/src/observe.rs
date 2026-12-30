//! observer 适配层（方案 B：runtime 自定最小回调接口，tools 侧适配）。
//!
//! 权威回调 trait 是 [`mynux_runtime::RuntimeObserver`]：runtime 在语句执行 / 函数
//! 调用与返回处回调，未挂载观察者时热路径只做一次 `Option` 判断，无堆分配 / 字符串
//! 格式化。本模块不反向定义回调 trait，只提供：
//!
//! - DAP 传输用的快照 DTO（[`FrameSnapshot`] / [`LocalVar`] / [`StopReason`]）；
//! - 类型映射（runtime 快照类型 → tools DTO）；
//! - [`RecorderAdapter`]：把 runtime 事件转发到 profiler [`EventRecorder`]。
//!
//! 调试器逐步暂停 / 真帧栈 / 局部变量 / evaluate 由调试器会话在停止回调处读取
//! runtime 快照；本模块不持有 runtime 句柄。

use std::cell::RefCell;
use std::rc::Rc;

use mynux_runtime::{ObsFrame, ObsStopReason, RuntimeObserver as RtObserver};

use crate::profiler::EventRecorder;

/// 调试停止原因（对齐 DAP `stopped.reason`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopReason {
    /// 命中断点。
    Breakpoint,
    /// 单步进入 / 跳过 / 出栈。
    Step,
    /// 程序入口停止。
    Entry,
    /// 程序结束。
    Exited,
    /// 主动暂停。
    Pause,
}

impl From<ObsStopReason> for StopReason {
    fn from(r: ObsStopReason) -> Self {
        match r {
            ObsStopReason::Breakpoint => StopReason::Breakpoint,
            ObsStopReason::Step => StopReason::Step,
            ObsStopReason::Entry => StopReason::Entry,
            ObsStopReason::Exited => StopReason::Exited,
            ObsStopReason::Pause => StopReason::Pause,
        }
    }
}

impl StopReason {
    /// DAP `stopped.reason` 字符串。
    pub fn as_dap(self) -> &'static str {
        match self {
            StopReason::Breakpoint => "breakpoint",
            StopReason::Step => "step",
            StopReason::Entry => "entry",
            StopReason::Exited => "exited",
            StopReason::Pause => "pause",
        }
    }
}

/// 单个局部变量快照（调试器停止命中时由 runtime 当前帧环境生成）。
#[derive(Clone, Debug)]
pub struct LocalVar {
    pub name: String,
    pub value: String,
    pub ty: String,
}

/// 调用栈帧快照（供 `stackTrace` / `scopes` / `variables` 使用）。
#[derive(Clone, Debug)]
pub struct FrameSnapshot {
    pub id: i64,
    pub function: String,
    pub line: u32,
    pub column: u32,
    pub source: Option<String>,
}

impl FrameSnapshot {
    /// 由 runtime 帧快照构造；`id` 由调试器会话按栈序分配。
    pub fn from_runtime(id: i64, f: &ObsFrame) -> Self {
        Self {
            id,
            function: f.function.clone(),
            line: f.line,
            column: f.col,
            source: f.source.clone(),
        }
    }
}

/// 把 runtime 观察事件转发到 profiler [`EventRecorder`] 的适配器。
///
/// 挂载到真 runtime：`Runtime::set_observer(Box::new(adapter))`；记录器通过
/// 共享 `Rc<RefCell>` 在适配器外侧保留句柄，跑完直接聚合，无需从 `Box<dyn ...>`
/// 下转型。profiler 不关心停止事件。
pub struct RecorderAdapter {
    recorder: Rc<RefCell<EventRecorder>>,
}

impl RecorderAdapter {
    pub fn new(recorder: Rc<RefCell<EventRecorder>>) -> Self {
        Self { recorder }
    }

    /// 构造一个新的共享记录器，返回（适配器, 共享句柄）。
    pub fn pair() -> (Self, Rc<RefCell<EventRecorder>>) {
        let shared = Rc::new(RefCell::new(EventRecorder::new()));
        (Self::new(shared.clone()), shared)
    }
}

impl RtObserver for RecorderAdapter {
    fn on_call(&mut self, name: &str, line: u32, _column: u32) {
        self.recorder.borrow_mut().enter(name.to_string(), line);
    }

    fn on_return(&mut self, name: &str) {
        self.recorder.borrow_mut().exit(name.to_string());
    }

    fn on_line(&mut self, _source: &str, line: u32) {
        self.recorder.borrow_mut().stmt(line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mynux_runtime::ObsStopReason;

    #[test]
    fn recorder_adapter_maps_events() {
        let (mut obs, shared) = RecorderAdapter::pair();
        obs.on_call("add", 1, 1);
        obs.on_line("inline://main", 2);
        obs.on_return("add");
        drop(obs);
        let recorder = Rc::try_unwrap(shared).unwrap().into_inner();
        let report = recorder.into_report();
        assert_eq!(report.stmt_count, 1);
        let add = report
            .functions
            .iter()
            .find(|f| f.name == "add")
            .expect("add 函数报告");
        assert_eq!(add.calls, 1);
    }

    #[test]
    fn reason_maps_to_dap() {
        assert_eq!(
            StopReason::from(ObsStopReason::Breakpoint).as_dap(),
            "breakpoint"
        );
        assert_eq!(StopReason::from(ObsStopReason::Step).as_dap(), "step");
        assert_eq!(StopReason::from(ObsStopReason::Entry).as_dap(), "entry");
        assert_eq!(StopReason::from(ObsStopReason::Exited).as_dap(), "exited");
        assert_eq!(StopReason::from(ObsStopReason::Pause).as_dap(), "pause");
    }
}
