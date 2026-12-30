//! 请求级总截止时刻（deadline）。
//!
//! 各传输后端的单次 socket recv 超时（或 WinHTTP 会话接收超时）只能约束“单次读取”，
//! 慢滴漏服务器每隔一小段时间吐 1 字节即可绕过。这里在请求层记录起始时刻与总预算，
//! 读循环内复核总时长，超预算即返回受控 `Timeout`，保证双平台一致的总截止语义。

use std::time::{Duration, Instant};

/// 请求级 deadline：从创建时刻起算，总预算为 `timeout`。
#[derive(Debug, Clone, Copy)]
pub(crate) struct Deadline {
    start: Instant,
    timeout: Duration,
}

impl Deadline {
    pub fn new(timeout: Duration) -> Self {
        Self {
            start: Instant::now(),
            timeout,
        }
    }

    /// 已消耗时长。
    pub fn elapsed(&self) -> Duration {
        self.start.elapsed()
    }

    /// 总预算是否已耗尽。
    pub fn exceeded(&self) -> bool {
        self.start.elapsed() >= self.timeout
    }
}
