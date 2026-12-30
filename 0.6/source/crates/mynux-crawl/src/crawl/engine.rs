//! 有界并发爬虫引擎：任务队列、worker 池、每主机限速、深度与同站策略。

use std::collections::{HashSet, VecDeque};
use std::sync::atomic::AtomicUsize;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crate::crawl::ratelimit::RateLimiter;
use crate::error::CrawlError;
use crate::html::{links, parse, title};
use crate::http::{Client, ClientConfig};
use crate::url::Url;

/// 爬虫调度配置。
#[derive(Clone, Debug)]
pub struct CrawlConfig {
    /// 并发 worker 数（有界）。
    pub max_concurrency: usize,
    /// 同一 host 两次请求的最小间隔。
    pub per_host_min_interval: Duration,
    /// 最大抓取深度（种子为 0）。
    pub max_depth: usize,
    /// 是否只抓取与当前页同 host 的链接。
    pub same_host_only: bool,
    /// 最多抓取页面数（含种子）。
    pub max_pages: usize,
    /// HTTP 客户端配置。
    pub client: ClientConfig,
    /// 是否在记录里保留已抓取页面的 HTML（`--selector` 复用，避免二次请求）。
    /// 默认 `false`：长爬取时不额外占用内存。
    pub capture_html: bool,
}

impl Default for CrawlConfig {
    fn default() -> Self {
        Self {
            max_concurrency: 4,
            per_host_min_interval: Duration::from_millis(100),
            max_depth: 2,
            same_host_only: true,
            max_pages: 100,
            client: ClientConfig::default(),
            capture_html: false,
        }
    }
}

/// 单页抓取结果。
#[derive(Clone, Debug)]
pub struct CrawlRecord {
    pub url: String,
    pub status: Option<u16>,
    pub title: Option<String>,
    pub links: Vec<String>,
    pub error: Option<String>,
    /// 错误分类名（`classify_error` 输出），无错误时为 `None`。
    pub error_kind: Option<String>,
    /// 已抓取页面的解码后 HTML；仅 `CrawlConfig::capture_html=true` 时填充。
    pub html: Option<String>,
}

/// 抓取汇总统计。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CrawlSummary {
    /// 实际抓取并产出记录的页面数（含错误页）。
    pub pages: usize,
    /// 传输/解析等失败记录数。
    pub errors: usize,
    /// 被 robots 禁止的记录数。
    pub blocked: usize,
    /// 按 HTTP 状态码计数。
    pub by_status: Vec<(u16, usize)>,
}

struct Shared {
    queue: Mutex<VecDeque<(Url, usize)>>,
    visited: Mutex<HashSet<String>>,
    pending: AtomicUsize,
    limiter: Arc<RateLimiter>,
}

/// 同步阻塞爬虫。
pub struct Crawler {
    config: CrawlConfig,
}

/// robots.txt 声明的 `Crawl-delay` 上限（秒）：防止恶意/错误配置把抓取拖到几小时。
pub const MAX_CRAWL_DELAY_SECS: u64 = 10;

impl Crawler {
    pub fn new(config: CrawlConfig) -> Self {
        Self { config }
    }

    /// 从种子 URL 开始抓取，返回全部记录（完成顺序不保证与发现顺序一致）。
    pub fn crawl(&self, seeds: &[String]) -> Vec<CrawlRecord> {
        self.crawl_with_stats(seeds).0
    }

    /// 从种子 URL 开始抓取，返回全部记录与汇总统计。
    pub fn crawl_with_stats(&self, seeds: &[String]) -> (Vec<CrawlRecord>, CrawlSummary) {
        let mut queue: VecDeque<(Url, usize)> = VecDeque::new();
        let mut visited: HashSet<String> = HashSet::new();
        let mut pending = 0usize;

        // `max_pages` 也约束种子数：3 个种子 + max_pages=1 只抓 1 页。
        let seed_limit = if self.config.max_pages == 0 {
            usize::MAX
        } else {
            self.config.max_pages
        };
        for seed in seeds {
            if visited.len() >= seed_limit {
                break;
            }
            if let Ok(url) = Url::parse(seed) {
                if visited.insert(url.as_str()) {
                    queue.push_back((url, 0));
                    pending += 1;
                }
            }
        }

        // robots.txt 的 Crawl-delay 作为**下限**抬高每主机最小间隔：
        // 上限 MAX_CRAWL_DELAY_SECS 秒；调用方显式给出更大的 interval_ms 时取更大值。
        let mut effective_interval = self.config.per_host_min_interval;
        if self.config.client.respect_robots {
            let probe_client = Client::new(self.config.client.clone());
            let mut max_delay = 0u64;
            for seed in seeds {
                if let Some(secs) = probe_client.crawl_delay_secs(seed) {
                    max_delay = max_delay.max(secs.min(MAX_CRAWL_DELAY_SECS));
                }
            }
            if max_delay > 0 {
                let robots_interval = Duration::from_secs(max_delay);
                if robots_interval > effective_interval {
                    effective_interval = robots_interval;
                }
            }
        }
        let shared = Arc::new(Shared {
            queue: Mutex::new(queue),
            visited: Mutex::new(visited),
            pending: AtomicUsize::new(pending),
            limiter: Arc::new(RateLimiter::new(effective_interval)),
        });

        let client_config = self.config.client.clone();
        let (tx, rx) = mpsc::channel::<CrawlRecord>();
        let workers = self.config.max_concurrency.max(1);

        let mut handles = Vec::new();
        for _ in 0..workers {
            let shared = shared.clone();
            let tx = tx.clone();
            let client_config = client_config.clone();
            let config = self.config.clone();
            handles.push(thread::spawn(move || {
                let client = Client::new(client_config);
                worker_loop(&shared, &client, &config, &tx);
            }));
        }
        drop(tx);

        for h in handles {
            h.join().ok();
        }

        let records: Vec<CrawlRecord> = rx.into_iter().collect();
        let summary = summarize(&records);
        (records, summary)
    }
}

/// 由记录列表汇总统计。
fn summarize(records: &[CrawlRecord]) -> CrawlSummary {
    let mut by_status: std::collections::HashMap<u16, usize> = std::collections::HashMap::new();
    let mut errors = 0usize;
    let mut blocked = 0usize;
    for r in records {
        if let Some(status) = r.status {
            *by_status.entry(status).or_default() += 1;
        }
        if r.error.is_some() {
            errors += 1;
        }
        if r.error_kind.as_deref() == Some("forbidden") {
            blocked += 1;
        }
    }
    let mut by_status: Vec<(u16, usize)> = by_status.into_iter().collect();
    by_status.sort();
    CrawlSummary {
        pages: records.len(),
        errors,
        blocked,
        by_status,
    }
}

fn worker_loop(
    shared: &Shared,
    client: &Client,
    config: &CrawlConfig,
    tx: &mpsc::Sender<CrawlRecord>,
) {
    loop {
        let job = {
            let mut queue = shared.queue.lock().unwrap();
            queue.pop_front()
        };

        let Some((url, depth)) = job else {
            if shared.pending.load(std::sync::atomic::Ordering::SeqCst) == 0 {
                break;
            }
            thread::sleep(Duration::from_millis(2));
            continue;
        };

        shared.limiter.acquire(url.host_key());
        let record = fetch_one(client, &url, config.capture_html);

        // 入队子链接。
        if depth < config.max_depth {
            let mut queue = shared.queue.lock().unwrap();
            let mut visited = shared.visited.lock().unwrap();
            for link in &record.links {
                if visited.len() >= config.max_pages {
                    break;
                }
                let Ok(child) = Url::parse(link) else {
                    continue;
                };
                if config.same_host_only && child.host() != url.host() {
                    continue;
                }
                if visited.insert(child.as_str()) {
                    queue.push_back((child, depth + 1));
                    shared
                        .pending
                        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
            }
        }

        shared
            .pending
            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        tx.send(record).ok();
    }
}

fn fetch_one(client: &Client, url: &Url, capture_html: bool) -> CrawlRecord {
    match client.get(&url.as_str()) {
        Ok(resp) => {
            let decoded = resp.decoded();
            let text = decoded.text;
            let doc = parse(&text);
            let title = title(&doc);
            let links = links(&doc, url).into_iter().map(|l| l.resolved).collect();
            // 字符集不支持时不能静默返回乱码：标成记录级错误，调用方据此丢弃该页。
            let (error, error_kind) = match &decoded.unsupported {
                Some(label) if resp.is_textual() => (
                    Some(format!("不支持的字符集 '{}'：正文无法可靠解码", label)),
                    Some("unsupported_encoding".to_string()),
                ),
                _ => (None, None),
            };
            CrawlRecord {
                url: url.as_str(),
                status: Some(resp.status),
                title,
                links,
                error,
                error_kind,
                html: if capture_html { Some(text) } else { None },
            }
        }
        Err(e) => {
            let kind = classify_error(&e).to_string();
            CrawlRecord {
                url: url.as_str(),
                status: None,
                title: None,
                links: Vec::new(),
                error: Some(e.to_string()),
                error_kind: Some(kind),
                html: None,
            }
        }
    }
}

/// 供测试/上层判定错误分类的便捷导出。
pub fn classify_error(e: &CrawlError) -> &'static str {
    match e.kind {
        crate::error::ErrorKind::InvalidUrl => "invalid_url",
        crate::error::ErrorKind::UnsupportedScheme => "unsupported_scheme",
        crate::error::ErrorKind::Network => "network",
        crate::error::ErrorKind::Tls => "tls",
        crate::error::ErrorKind::Timeout => "timeout",
        crate::error::ErrorKind::RedirectLimit => "redirect_limit",
        crate::error::ErrorKind::PayloadTooLarge => "payload_too_large",
        crate::error::ErrorKind::BadResponse => "bad_response",
        crate::error::ErrorKind::Parse => "parse",
        crate::error::ErrorKind::RobotsBlocked => "forbidden",
        crate::error::ErrorKind::Internal => "internal",
    }
}
