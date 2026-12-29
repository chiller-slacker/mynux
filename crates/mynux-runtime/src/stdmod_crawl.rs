//! `std.crawl` 运行时接线：把 `mynux-std::crawl` 桥接结果映射为 Mynux `Value`。
//!
//! 本模块只做 Value ↔ 纯 Rust 数据的转换与参数校验；引擎逻辑全部在
//! `mynux-crawl` 独立库内。VM/native 后续接线时复用同一套 `mynux-std::crawl`
//! API（纯逻辑部分），句柄类需求见 wave2 交接。

use mynux_std::crawl::{
    self, CrawlOptions, FetchOptions, FetchResult, LangMeta, LangRecord, LangStats,
};

use crate::commands::CmdArg;
use crate::error::RuntimeError;
use crate::eval::{arg_as_text_strict, require_argc};
use crate::value::Value;

/// `std.crawl` 导出函数清单（与 `stdmod.rs` 导出表保持一致）。
pub const CRAWL_EXPORTS: &[&str] = &[
    "fetch",
    "fetch_opts",
    "head",
    "title",
    "links",
    "select",
    "select_attr",
    "meta",
    "robots_allowed",
    "entities",
    "crawl",
    "crawl_stats",
];

pub(crate) fn call(name: &str, args: &[CmdArg]) -> Result<Value, RuntimeError> {
    match name {
        "fetch" => {
            require_argc(name, args, 1)?;
            let url = arg_as_text_strict(&args[0], "crawl.fetch URL")?;
            let opts = FetchOptions::default();
            Ok(result_to_value(&crawl::fetch(&url, &opts)))
        }
        "fetch_opts" => {
            require_argc(name, args, 2)?;
            let url = arg_as_text_strict(&args[0], "crawl.fetch_opts URL")?;
            let opts = fetch_opts_from_value(&args[1].value)?;
            Ok(result_to_value(&crawl::fetch(&url, &opts)))
        }
        "head" => {
            require_argc(name, args, 1)?;
            let url = arg_as_text_strict(&args[0], "crawl.head URL")?;
            let mut opts = FetchOptions::default();
            opts.method = "HEAD".to_string();
            Ok(result_to_value(&crawl::fetch(&url, &opts)))
        }
        "title" => {
            require_argc(name, args, 1)?;
            let html = arg_as_text_strict(&args[0], "crawl.title HTML")?;
            Ok(match crawl::extract_title(&html) {
                Some(t) => Value::text(t),
                None => Value::Null,
            })
        }
        "links" => {
            require_argc(name, args, 2)?;
            let html = arg_as_text_strict(&args[0], "crawl.links HTML")?;
            let base = arg_as_text_strict(&args[1], "crawl.links base URL")?;
            Ok(Value::list(
                crawl::extract_links(&html, &base)
                    .into_iter()
                    .map(Value::text)
                    .collect(),
            ))
        }
        "select" => {
            require_argc(name, args, 2)?;
            let html = arg_as_text_strict(&args[0], "crawl.select HTML")?;
            let selector = arg_as_text_strict(&args[1], "crawl.select 选择器")?;
            let hits = crawl::select_text(&html, &selector)
                .map_err(|e| RuntimeError::new(e.to_string()))?;
            Ok(Value::list(hits.into_iter().map(Value::text).collect()))
        }
        "select_attr" => {
            require_argc(name, args, 3)?;
            let html = arg_as_text_strict(&args[0], "crawl.select_attr HTML")?;
            let selector = arg_as_text_strict(&args[1], "crawl.select_attr 选择器")?;
            let attr = arg_as_text_strict(&args[2], "crawl.select_attr 属性名")?;
            let hits = crawl::select_attr(&html, &selector, &attr)
                .map_err(|e| RuntimeError::new(e.to_string()))?;
            Ok(Value::list(hits.into_iter().map(Value::text).collect()))
        }
        "meta" => {
            require_argc(name, args, 1)?;
            let html = arg_as_text_strict(&args[0], "crawl.meta HTML")?;
            Ok(meta_to_value(&crawl::extract_meta(&html)))
        }
        "robots_allowed" => {
            require_argc(name, args, 3)?;
            let robots = arg_as_text_strict(&args[0], "crawl.robots_allowed robots.txt")?;
            let ua = arg_as_text_strict(&args[1], "crawl.robots_allowed UA")?;
            let path = arg_as_text_strict(&args[2], "crawl.robots_allowed path")?;
            Ok(Value::Bool(crawl::robots_allowed(&robots, &ua, &path)))
        }
        "entities" => {
            require_argc(name, args, 1)?;
            let text = arg_as_text_strict(&args[0], "crawl.entities 文本")?;
            Ok(Value::text(crawl::decode_text(&text)))
        }
        "crawl" => {
            require_argc(name, args, 2)?;
            let seeds = text_list_from_value(&args[0].value, "crawl.crawl 种子列表")?;
            let opts = crawl_opts_from_value(&args[1].value)?;
            let records = crawl::crawl_seeds(&seeds, &opts);
            Ok(Value::list(records.iter().map(record_to_value).collect()))
        }
        "crawl_stats" => {
            require_argc(name, args, 2)?;
            let seeds = text_list_from_value(&args[0].value, "crawl.crawl_stats 种子列表")?;
            let opts = crawl_opts_from_value(&args[1].value)?;
            let (records, stats) = crawl::crawl_seeds_with_stats(&seeds, &opts);
            Ok(Value::map(vec![
                (
                    "records".into(),
                    Value::list(records.iter().map(record_to_value).collect()),
                ),
                ("stats".into(), stats_to_value(&stats)),
            ]))
        }
        other => Err(RuntimeError::new(format!(
            "内建模块函数 crawl.{} 未实现",
            other
        ))),
    }
}

fn map_entries(v: &Value, what: &str) -> Result<Vec<(String, Value)>, RuntimeError> {
    match v {
        Value::Map(m) => Ok(m.borrow().clone()),
        other => Err(RuntimeError::type_error(format!(
            "{} 需要 Map，实际为 {}",
            what,
            other.type_name()
        ))),
    }
}

fn text_list_from_value(v: &Value, what: &str) -> Result<Vec<String>, RuntimeError> {
    match v {
        Value::List(l) => {
            let mut out = Vec::new();
            for item in l.borrow().iter() {
                match item {
                    Value::Text(t) => out.push(t.as_ref().clone()),
                    other => {
                        return Err(RuntimeError::type_error(format!(
                            "{} 元素需要 Text，实际为 {}",
                            what,
                            other.type_name()
                        )))
                    }
                }
            }
            Ok(out)
        }
        other => Err(RuntimeError::type_error(format!(
            "{} 需要 List，实际为 {}",
            what,
            other.type_name()
        ))),
    }
}

fn opt_text(map: &[(String, Value)], key: &str) -> Option<String> {
    map.iter()
        .find(|(k, _)| k == key)
        .and_then(|(_, v)| match v {
            Value::Text(t) => Some(t.as_ref().clone()),
            _ => None,
        })
}

fn opt_int(map: &[(String, Value)], key: &str) -> Option<i64> {
    map.iter()
        .find(|(k, _)| k == key)
        .and_then(|(_, v)| match v {
            Value::Int(i) => Some(*i),
            _ => None,
        })
}

fn opt_bool(map: &[(String, Value)], key: &str) -> Option<bool> {
    map.iter()
        .find(|(k, _)| k == key)
        .and_then(|(_, v)| match v {
            Value::Bool(b) => Some(*b),
            _ => None,
        })
}

fn fetch_opts_from_value(v: &Value) -> Result<FetchOptions, RuntimeError> {
    let entries = map_entries(v, "crawl 选项")?;
    let mut opts = FetchOptions::default();
    if let Some(method) = opt_text(&entries, "method") {
        opts.method = method;
    }
    if let Some(ms) = opt_int(&entries, "timeout_ms") {
        opts.timeout_ms = ms;
    }
    if let Some(ms) = opt_int(&entries, "connect_timeout_ms") {
        opts.connect_timeout_ms = ms;
    }
    if let Some(n) = opt_int(&entries, "max_body") {
        opts.max_body = n;
    }
    if let Some(ua) = opt_text(&entries, "user_agent") {
        opts.user_agent = Some(ua);
    }
    if let Some(b) = opt_bool(&entries, "follow_redirects") {
        opts.follow_redirects = b;
    }
    if let Some(n) = opt_int(&entries, "max_redirects") {
        opts.max_redirects = n;
    }
    if let Some(b) = opt_bool(&entries, "danger_accept_invalid_certs") {
        opts.danger_accept_invalid_certs = b;
    }
    if let Some(b) = opt_bool(&entries, "respect_robots") {
        opts.respect_robots = b;
    }
    if let Some(b) = opt_bool(&entries, "accept_cookies") {
        opts.accept_cookies = b;
    }
    if let Some(c) = opt_text(&entries, "cookie") {
        opts.cookie = Some(c);
    }
    if let Some(n) = opt_int(&entries, "max_attempts") {
        opts.max_attempts = n;
    }
    if let Some(headers_v) = entries.iter().find(|(k, _)| k == "headers").map(|(_, v)| v) {
        let hdrs = map_entries(headers_v, "crawl headers 选项")?;
        opts.headers = hdrs
            .into_iter()
            .map(|(k, v)| match v {
                Value::Text(t) => Ok((k, t.as_ref().clone())),
                other => Err(RuntimeError::type_error(format!(
                    "crawl headers 值需要 Text，实际为 {}",
                    other.type_name()
                ))),
            })
            .collect::<Result<Vec<_>, _>>()?;
    }
    Ok(opts)
}

fn crawl_opts_from_value(v: &Value) -> Result<CrawlOptions, RuntimeError> {
    let entries = map_entries(v, "crawl 编排选项")?;
    let client = fetch_opts_from_value(v)?;
    let mut opts = CrawlOptions {
        client,
        ..Default::default()
    };
    if let Some(n) = opt_int(&entries, "max_concurrency") {
        opts.max_concurrency = n;
    }
    if let Some(ms) = opt_int(&entries, "interval_ms") {
        opts.interval_ms = ms;
    }
    if let Some(n) = opt_int(&entries, "max_depth") {
        opts.max_depth = n;
    }
    if let Some(b) = opt_bool(&entries, "same_host_only") {
        opts.same_host_only = b;
    }
    if let Some(n) = opt_int(&entries, "max_pages") {
        opts.max_pages = n;
    }
    Ok(opts)
}

fn optional_text(v: Option<&str>) -> Value {
    match v {
        Some(t) => Value::text(t),
        None => Value::Null,
    }
}

fn result_to_value(r: &FetchResult) -> Value {
    let headers = Value::map(
        r.headers
            .iter()
            .map(|(k, v)| (k.clone(), Value::text(v.clone())))
            .collect(),
    );
    let cookies = Value::list(
        r.cookies
            .iter()
            .map(|(n, v)| Value::list(vec![Value::text(n.clone()), Value::text(v.clone())]))
            .collect(),
    );
    Value::map(vec![
        ("url".into(), Value::text(r.url.clone())),
        (
            "status".into(),
            match r.status {
                Some(s) => Value::Int(s as i64),
                None => Value::Null,
            },
        ),
        ("ok".into(), Value::Bool(r.ok)),
        ("title".into(), optional_text(r.title.as_deref())),
        ("description".into(), optional_text(r.description.as_deref())),
        ("text".into(), Value::text(r.text.clone())),
        (
            "links".into(),
            Value::list(r.links.iter().map(|l| Value::text(l.clone())).collect()),
        ),
        ("headers".into(), headers),
        ("cookies".into(), cookies),
        ("charset".into(), Value::text(r.charset.clone())),
        (
            "unsupported_encoding".into(),
            optional_text(r.unsupported_encoding.as_deref()),
        ),
        ("error".into(), optional_text(r.error.as_deref())),
        ("error_kind".into(), optional_text(r.error_kind.as_deref())),
    ])
}

fn meta_to_value(m: &LangMeta) -> Value {
    Value::map(vec![
        ("title".into(), optional_text(m.title.as_deref())),
        ("description".into(), optional_text(m.description.as_deref())),
        ("canonical".into(), optional_text(m.canonical.as_deref())),
    ])
}

fn stats_to_value(s: &LangStats) -> Value {
    let by_status = Value::list(
        s.by_status
            .iter()
            .map(|(code, n)| {
                Value::list(vec![Value::Int(*code as i64), Value::Int(*n as i64)])
            })
            .collect(),
    );
    Value::map(vec![
        ("pages".into(), Value::Int(s.pages as i64)),
        ("errors".into(), Value::Int(s.errors as i64)),
        ("blocked".into(), Value::Int(s.blocked as i64)),
        ("by_status".into(), by_status),
    ])
}

fn record_to_value(r: &LangRecord) -> Value {
    Value::map(vec![
        ("url".into(), Value::text(r.url.clone())),
        (
            "status".into(),
            match r.status {
                Some(s) => Value::Int(s as i64),
                None => Value::Null,
            },
        ),
        ("title".into(), optional_text(r.title.as_deref())),
        (
            "links".into(),
            Value::list(r.links.iter().map(|l| Value::text(l.clone())).collect()),
        ),
        ("error".into(), optional_text(r.error.as_deref())),
        ("error_kind".into(), optional_text(r.error_kind.as_deref())),
    ])
}
