//! Mynux 0.5 D2 工具包：LSP 服务、调试器协议会话、profiler 引擎。
//!
//! 分区：
//! - [`mini_rt`]：核心子集步进解释器（当前调试器主路径；profiler 旧事件路径对照）；
//! - [`profiler`]：执行事件记录器、报告聚合引擎与真 runtime 运行辅助；
//! - [`debug`]：DAP 风格调试协议状态机；
//! - [`lsp`]：JSON-RPC over stdio 的 LSP 服务；
//! - [`observe`]：runtime observer 适配层；
//! - [`protocol`]：Content-Length 分帧。
//!
//! 边界：本阶段未改 VM / native / parser / AST；profiler 已经 runtime observer 钩子接真 runtime，
//! 调试器帧栈 / 局部变量 / evaluate 仍走 `mini_rt`。限制与对接提案见 `docs/next/调试器与LSP契约.md`。

pub mod debug;
pub mod lsp;
pub mod mini_rt;
pub mod observe;
pub mod profiler;
pub mod protocol;
