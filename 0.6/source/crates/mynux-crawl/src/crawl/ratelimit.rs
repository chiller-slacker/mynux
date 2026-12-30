//! 每主机最小间隔限速器。

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// 按 host 维度限制两次请求之间的最小间隔。
#[derive(Debug)]
pub struct RateLimiter {
    min_interval: Duration,
    last: Mutex<HashMap<String, Instant>>,
}

impl RateLimiter {
    pub fn new(min_interval: Duration) -> Self {
        Self {
            min_interval,
            last: Mutex::new(HashMap::new()),
        }
    }

    /// 获取该 host 的请求许可；若距上次请求不足间隔则休眠补足。
    /// 持锁跨休眠，避免两个 worker 同时通过检查的竞态。
    pub fn acquire(&self, host: &str) {
        let mut map = self.last.lock().unwrap();
        if let Some(&prev) = map.get(host) {
            let elapsed = Instant::now().duration_since(prev);
            if elapsed < self.min_interval {
                std::thread::sleep(self.min_interval - elapsed);
            }
        }
        map.insert(host.to_string(), Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acquire_spaces_calls_by_min_interval() {
        // 确定性验证核心语义：同一 host 连续 N 次 acquire 至少耗时 (N-1)*interval。
        // 集成测试里「服务端到达时间」的间隔会被 TCP 连接抖动污染，这里直接测限速器本身。
        let interval = Duration::from_millis(50);
        let limiter = RateLimiter::new(interval);
        let start = Instant::now();
        for _ in 0..5 {
            limiter.acquire("host-a");
        }
        let elapsed = start.elapsed();
        assert!(
            elapsed >= Duration::from_millis(180),
            "5 次 acquire（间隔 50ms）应至少 200ms，实际 {:?}",
            elapsed
        );
    }

    #[test]
    fn different_hosts_are_independent() {
        let limiter = RateLimiter::new(Duration::from_millis(200));
        let start = Instant::now();
        limiter.acquire("a");
        limiter.acquire("b");
        limiter.acquire("c");
        // 不同 host 之间不应互相等待。
        assert!(
            start.elapsed() < Duration::from_millis(150),
            "不同 host 被错误串行化: {:?}",
            start.elapsed()
        );
    }

    #[test]
    fn zero_interval_never_blocks() {
        let limiter = RateLimiter::new(Duration::from_millis(0));
        let start = Instant::now();
        for _ in 0..50 {
            limiter.acquire("h");
        }
        assert!(start.elapsed() < Duration::from_millis(100));
    }
}
