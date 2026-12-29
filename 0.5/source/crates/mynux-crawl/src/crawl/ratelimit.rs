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
