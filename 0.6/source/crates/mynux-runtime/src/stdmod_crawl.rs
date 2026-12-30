//! `std.crawl` 运行时接线：把 `mynux-std::crawl` 桥接结果映射为 Mynux `Value`。
//!
//! 本模块只做 Value ↔ 纯 Rust 数据的转换与参数校验；引擎逻辑全部在
//! `mynux-crawl` 独立库内。VM/native 后续接线时复用同一套 `mynux-std::crawl`
//! API（纯逻辑部分），句柄类需求见 wave2 交接。

use mynux_std::crawl::{
    self, CrawlOptions, FetchOptions, FetchResult, LangMeta, LangRecord, LangStats, OptValue,
};

use crate::commands::CmdArg;
use crate::error::RuntimeError;
use crate::eval::{arg_as_text_strict, require_argc};
use crate::value::Value;

/// `std.crawl` 导出函数清单：直接引用 `mynux-std` 的共享常量，
/// 与 vm 后端同源，杜绝「run 有、vm 没有」的分叉。
pub const CRAWL_EXPORTS: &[&str] = mynux_std::crawl::CRAWL_EXPORTS;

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

/// 把运行时 `Value` 折成后端无关的选项值；未知类型只带类型名（用于报错文案）。
fn opt_value(v: &Value) -> OptValue {
    match v {
        Value::Text(t) => OptValue::Text(t.as_ref().clone()),
        Value::Int(i) => OptValue::Int(*i),
        Value::Float(f) => OptValue::Float(*f),
        Value::Bool(b) => OptValue::Bool(*b),
        Value::Null => OptValue::Null,
        Value::List(l) => OptValue::List(l.borrow().iter().map(opt_value).collect()),
        Value::Map(m) => OptValue::Map(
            m.borrow()
                .iter()
                .map(|(k, v)| (k.clone(), opt_value(v)))
                .collect(),
        ),
        other => OptValue::Other(other.type_name().to_string()),
    }
}

fn option_entries(v: &Value, what: &str) -> Result<Vec<(String, OptValue)>, RuntimeError> {
    match v {
        Value::Map(m) => Ok(m
            .borrow()
            .iter()
            .map(|(k, v)| (k.clone(), opt_value(v)))
            .collect()),
        other => Err(RuntimeError::type_error(format!(
            "{} 需要 Map，实际为 {}",
            what,
            other.type_name()
        ))),
    }
}

/// 选项校验失败统一映射为语言侧 TypeError。
fn option_error(e: crawl::OptionError) -> RuntimeError {
    RuntimeError::type_error(e.0)
}

fn fetch_opts_from_value(v: &Value) -> Result<FetchOptions, RuntimeError> {
    let entries = option_entries(v, "crawl 选项")?;
    FetchOptions::from_opts(&entries).map_err(option_error)
}

fn crawl_opts_from_value(v: &Value) -> Result<CrawlOptions, RuntimeError> {
    let entries = option_entries(v, "crawl 编排选项")?;
    CrawlOptions::from_opts(&entries).map_err(option_error)
}

fn optional_text(v: Option<&str>) -> Value {
    match v {
        Some(t) => Value::text(t),
        None => Value::Null,
    }
}

fn result_to_value(r: &FetchResult) -> Value {
    let headers = headers_to_value(&r.headers);
    let cookies = Value::list(
        r.cookies
            .iter()
            .map(|(n, v)| Value::list(vec![Value::text(n.clone()), Value::text(v.clone())]))
            .collect(),
    );
    // 键与 `mynux_crawl::lang::FETCH_RESULT_KEYS` 一一对应；顺序一致便于跨后端对比。
    let mut out: Vec<(String, Value)> = Vec::with_capacity(crawl::FETCH_RESULT_KEYS.len());
    for key in crawl::FETCH_RESULT_KEYS {
        let value = match *key {
            "url" => Value::text(r.url.clone()),
            "status" => match r.status {
                Some(code) => Value::Int(code as i64),
                None => Value::Null,
            },
            "ok" => Value::Bool(r.ok),
            "title" => optional_text(r.title.as_deref()),
            "description" => optional_text(r.description.as_deref()),
            "text" => Value::text(r.text.clone()),
            "bytes" => Value::Bytes(std::rc::Rc::new(r.bytes.clone())),
            "links" => Value::list(r.links.iter().map(|l| Value::text(l.clone())).collect()),
            "headers" => headers.clone(),
            "cookies" => cookies.clone(),
            "charset" => Value::text(r.charset.clone()),
            "unsupported_encoding" => optional_text(r.unsupported_encoding.as_deref()),
            "error" => optional_text(r.error.as_deref()),
            "error_kind" => optional_text(r.error_kind.as_deref()),
            // 共享清单里的每个键都在上面覆盖；其余一律 Null（未来加键时的安全默认）。
            _ => Value::Null,
        };
        out.push(((*key).to_string(), value));
    }
    Value::map(out)
}

/// Preserve repeated response headers without emitting duplicate Map keys.
/// Unique headers retain the historical Text value.  Repeated names become a
/// List in arrival order, which keeps `Set-Cookie` and similar fields lossless
/// while keeping ordinary `headers["Content-Type"]` callers unchanged.
fn headers_to_value(entries: &[(String, String)]) -> Value {
    let mut grouped: Vec<(String, Vec<Value>)> = Vec::new();
    for (name, value) in entries {
        if let Some((_, values)) = grouped
            .iter_mut()
            .find(|(existing, _)| existing.eq_ignore_ascii_case(name))
        {
            values.push(Value::text(value.clone()));
        } else {
            grouped.push((name.clone(), vec![Value::text(value.clone())]));
        }
    }
    Value::map(
        grouped
            .into_iter()
            .map(|(name, values)| {
                let value = if values.len() == 1 {
                    values.into_iter().next().unwrap()
                } else {
                    Value::list(values)
                };
                (name, value)
            })
            .collect(),
    )
}

fn meta_to_value(m: &LangMeta) -> Value {
    Value::map(vec![
        ("title".into(), optional_text(m.title.as_deref())),
        (
            "description".into(),
            optional_text(m.description.as_deref()),
        ),
        ("canonical".into(), optional_text(m.canonical.as_deref())),
    ])
}

fn stats_to_value(s: &LangStats) -> Value {
    let by_status = Value::list(
        s.by_status
            .iter()
            .map(|(code, n)| Value::list(vec![Value::Int(*code as i64), Value::Int(*n as i64)]))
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

#[cfg(test)]
mod tests {
    use super::headers_to_value;
    use crate::value::Value;

    #[test]
    fn repeated_headers_are_grouped_without_data_loss() {
        let value = headers_to_value(&[
            ("Set-Cookie".into(), "sid=1".into()),
            ("set-cookie".into(), "theme=dark".into()),
            ("Content-Type".into(), "text/plain".into()),
        ]);
        let Value::Map(entries) = value else {
            panic!("headers must be a map");
        };
        let entries = entries.borrow();
        assert_eq!(entries.len(), 2);
        let (_, cookies) = entries
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("set-cookie"))
            .unwrap();
        let Value::List(cookies) = cookies else {
            panic!("duplicate headers must be a list");
        };
        assert_eq!(cookies.borrow().len(), 2);
    }
}
