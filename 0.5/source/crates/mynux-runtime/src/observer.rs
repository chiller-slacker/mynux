//! Runtime observer hook（方案 B：runtime 自定最小回调接口，默认 no-op）。
//!
//! 阶段 2 由 runtime 在语句执行 / 函数调用与返回处回调 [`RuntimeObserver`]；
//! 调试器 / profiler 在 tools 侧适配本接口。runtime **不反向依赖 tools**；
//! 未挂载观察者时热路径只做一次 `Option` 判断，无堆分配 / 字符串格式化。
//!
//! 跨 crate（如 VM）不共享本 trait：需要时按裁决最小复制，不在本窗口抽共享 crate。

/// 停止原因（对齐 DAP `stopped.reason`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ObsStopReason {
    /// 命中断点。
    #[default]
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

/// 调用栈帧快照（owned 数据，供 `stackTrace` / `scopes` / `variables` 使用）。
#[derive(Clone, Debug, Default)]
pub struct ObsFrame {
    /// 函数 / 方法 / 构造器名。
    pub function: String,
    /// 源码行号（1-based）。
    pub line: u32,
    /// 源码列号（1-based）。
    pub col: u32,
    /// 源码文件 / 模块标签，若已知。
    pub source: Option<String>,
}

/// 运行时观察者：调试器 / profiler 共用的回调接口。
///
/// 所有方法提供默认空实现，观察者按需覆盖；runtime 回调时持有 `&mut self`。
/// 未挂载观察者时 runtime 不构造任何回调参数。
pub trait RuntimeObserver {
    /// 进入函数：函数名、源码行 / 列（1-based）。
    fn on_call(&mut self, _name: &str, _line: u32, _col: u32) {}
    /// 退出函数。
    fn on_return(&mut self, _name: &str) {}
    /// 执行一条语句：源码文件标识（uri / 路径）与行号（1-based）。
    fn on_line(&mut self, _source: &str, _line: u32) {}
    /// 命中断点 / 单步 / 暂停停止时回调；`frames` 为当前调用栈快照。
    fn on_stop(&mut self, _reason: ObsStopReason, _frames: &[ObsFrame]) {}
}
