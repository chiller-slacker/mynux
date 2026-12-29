//! 并发调度与抓取编排。

mod ratelimit;
mod engine;

pub use ratelimit::RateLimiter;
pub use engine::{classify_error, Crawler, CrawlConfig, CrawlRecord, CrawlSummary};
