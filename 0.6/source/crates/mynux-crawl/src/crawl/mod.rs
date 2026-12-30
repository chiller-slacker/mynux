//! 并发调度与抓取编排。

mod engine;
mod ratelimit;

pub use engine::{classify_error, CrawlConfig, CrawlRecord, CrawlSummary, Crawler};
pub use ratelimit::RateLimiter;
