//! `Retry-After` 响应头解析：秒值与 HTTP-date（RFC 1123 / 850 / asctime）。
//!
//! 返回相对当前时刻的等待时长；过去时间按 0 处理。无法解析时返回 `None`，
//! 上层退回到指数退避。

use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// 解析 `Retry-After` 头值，得到下次重试前的等待时长（未封顶，封顶由策略完成）。
pub fn parse(value: Option<&str>) -> Option<Duration> {
    let raw = value?.trim();
    if raw.is_empty() {
        return None;
    }
    // 纯秒值。
    if let Ok(secs) = raw.parse::<u64>() {
        return Some(Duration::from_secs(secs));
    }
    let unix = parse_http_date(raw)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    Some(Duration::from_secs(unix.saturating_sub(now)))
}

const MONTHS: [(&str, u32); 12] = [
    ("Jan", 1),
    ("Feb", 2),
    ("Mar", 3),
    ("Apr", 4),
    ("May", 5),
    ("Jun", 6),
    ("Jul", 7),
    ("Aug", 8),
    ("Sep", 9),
    ("Oct", 10),
    ("Nov", 11),
    ("Dec", 12),
];

fn month_index(abbrev: &str) -> Option<u32> {
    MONTHS
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(abbrev))
        .map(|(_, m)| *m)
}

/// 解析常见 HTTP-date 格式，返回 Unix 秒数。
/// 支持：`Wed, 21 Oct 2015 07:28:00 GMT`（RFC 1123）、
/// `Wednesday, 21-Oct-15 07:28:00 GMT`（RFC 850）、
/// `Wed Oct 21 07:28:00 2015`（asctime）。
fn parse_http_date(raw: &str) -> Option<u64> {
    let tokens: Vec<&str> = raw.split_whitespace().collect();
    let (day, month, year, hms): (u32, u32, i32, Option<(u32, u32, u32)>) = match tokens.len() {
        // RFC 1123: ["Wed,", "21", "Oct", "2015", "07:28:00", "GMT"]
        6 => {
            let day = tokens[1].trim_end_matches(',').parse().ok()?;
            let month = month_index(tokens[2].trim_end_matches(','))?;
            let year = tokens[3].parse().ok()?;
            (day, month, year, parse_hms(tokens[4]))
        }
        // RFC 850: ["Wednesday,", "21-Oct-15", "07:28:00", "GMT"]
        4 => {
            let mid = tokens[1];
            let mut parts = mid.split('-');
            let day = parts.next()?.parse().ok()?;
            let month = month_index(parts.next()?)?;
            let yy: i32 = parts.next()?.parse().ok()?;
            let year = if yy < 100 { 2000 + yy } else { yy };
            (day, month, year, parse_hms(tokens[2]))
        }
        // asctime: ["Wed", "Oct", "21", "07:28:00", "2015"]
        5 => {
            let month = month_index(tokens[1])?;
            let day = tokens[2].parse().ok()?;
            let year = tokens[4].parse().ok()?;
            (day, month, year, parse_hms(tokens[3]))
        }
        _ => return None,
    };

    let (hh, mm, ss) = hms?;
    if year < 1970 || year > 9999 {
        return None;
    }
    let days = days_from_civil(year, month, day);
    Some((days as u64) * 86_400 + (hh as u64) * 3_600 + (mm as u64) * 60 + ss as u64)
}

fn parse_hms(s: &str) -> Option<(u32, u32, u32)> {
    let parts: Vec<&str> = s.split(':').collect();
    if parts.len() != 3 {
        return None;
    }
    Some((
        parts[0].parse().ok()?,
        parts[1].parse().ok()?,
        parts[2].parse().ok()?,
    ))
}

/// 公历日期 → 自 1970-01-01 起的天数（Howard Hinnant 算法）。
fn days_from_civil(year: i32, month: u32, day: u32) -> i64 {
    let y = year as i64 - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (month as i64 - if month > 2 { 3 } else { 9 }) + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}
