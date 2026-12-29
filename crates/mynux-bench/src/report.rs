//! Machine-readable report writing: JSON + CSV.

use std::fs;
use std::path::PathBuf;

use crate::bench::Metric;
use crate::stats::summarize;

fn fmt_f64(v: f64) -> String {
    if v.is_nan() {
        return String::new();
    }
    // Keep enough precision for µs/s and throughput numbers, trim noise.
    format!("{v:.6}")
}

/// Escape a CSV field (quote if it contains `,`, `"`, newline or space).
fn csv_field(s: &str) -> String {
    if s.contains(',') || s.contains('"') || s.contains('\n') || s.contains(' ') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

pub struct ReportMeta {
    pub samples: usize,
    pub warmup: usize,
    pub repo_root: PathBuf,
    pub exe: Option<PathBuf>,
    pub temp_dir: PathBuf,
}

/// Write `benchmarks/results/bench-<timestamp>.json` and `.csv`.
/// Returns the paths written.
pub fn write_reports(
    metrics: &[Metric],
    meta: &ReportMeta,
    out_dir: &std::path::Path,
) -> std::io::Result<(PathBuf, PathBuf)> {
    fs::create_dir_all(out_dir)?;
    let stamp = chrono_stamp();
    let json_path = out_dir.join(format!("bench-{stamp}.json"));
    let csv_path = out_dir.join(format!("bench-{stamp}.csv"));

    write_json(metrics, meta, &json_path)?;
    write_csv(metrics, &csv_path)?;
    Ok((json_path, csv_path))
}

fn chrono_stamp() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // UTC timestamp; the trailing Z makes the timezone explicit.
    let (y, m, d, hh, mm, ss) = epoch_to_calendar(now);
    format!("{y:04}{m:02}{d:02}-{hh:02}{mm:02}{ss:02}Z")
}

fn epoch_to_calendar(epoch: u64) -> (i32, u32, u32, u32, u32, u32) {
    // Proleptic Gregorian, enough for a local timestamp label.
    let days = (epoch / 86400) as i64;
    let secs = (epoch % 86400) as u32;
    let mut year: i32 = 1970;
    let mut y = days;
    loop {
        let dim = if is_leap(year) { 366 } else { 365 };
        if y < dim {
            break;
        }
        y -= dim;
        year += 1;
    }
    let mut month: u32 = 1;
    let dims = [
        31,
        if is_leap(year) { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    let mut m = y;
    while m >= dims[month as usize - 1] {
        m -= dims[month as usize - 1];
        month += 1;
    }
    (
        year,
        month,
        m as u32 + 1,
        secs / 3600,
        (secs % 3600) / 60,
        secs % 60,
    )
}

fn is_leap(y: i32) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

// ---------------------------------------------------------------------------
// JSON assembly. Keys/values go through helpers so the static skeleton never
// embeds escaped quotes inside `format!` strings.
// ---------------------------------------------------------------------------

fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn kv_str(out: &mut String, key: &str, val: &str) {
    out.push_str("    ");
    out.push_str(&json_str(key));
    out.push_str(": ");
    out.push_str(&json_str(val));
    out.push_str(",\n");
}

fn kv_uint(out: &mut String, key: &str, val: usize) {
    out.push_str("    ");
    out.push_str(&json_str(key));
    out.push_str(": ");
    out.push_str(&val.to_string());
    out.push_str(",\n");
}

fn kv_num(out: &mut String, key: &str, val: &str) {
    out.push_str("    ");
    out.push_str(&json_str(key));
    out.push_str(": ");
    if val.is_empty() {
        out.push_str("null");
    } else {
        out.push_str(val);
    }
    out.push_str(",\n");
}

fn write_json(
    metrics: &[Metric],
    meta: &ReportMeta,
    path: &std::path::Path,
) -> std::io::Result<()> {
    let mut out = String::new();
    out.push_str("{\n");
    out.push_str("  \"meta\": {\n");
    kv_str(&mut out, "tool", "mynux-bench");
    kv_str(&mut out, "version", env!("CARGO_PKG_VERSION"));
    kv_str(&mut out, "os", std::env::consts::OS);
    kv_str(&mut out, "arch", std::env::consts::ARCH);
    kv_str(
        &mut out,
        "build_profile",
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        },
    );
    kv_str(&mut out, "timestamp_timezone", "UTC");
    kv_uint(&mut out, "samples", meta.samples);
    kv_uint(&mut out, "warmup", meta.warmup);
    kv_str(
        &mut out,
        "percentile_method",
        "nearest-rank: rank=ceil(p/100*n), index=rank-1; median averages the two middles when n is even",
    );
    kv_str(&mut out, "repo_root", &meta.repo_root.to_string_lossy());
    match &meta.exe {
        Some(e) => kv_str(&mut out, "mynux_exe", &e.to_string_lossy()),
        None => {
            out.push_str("    \"mynux_exe\": null,\n");
        }
    }
    kv_str(&mut out, "temp_dir", &meta.temp_dir.to_string_lossy());
    kv_str(
        &mut out,
        "gc_note",
        "0.2 运行时使用 Rc<RefCell<..>> 持有值，尚无标记清除或其他收集器；分配类指标只测分配/保留，不含也不伪造 GC 停顿。",
    );
    if out.ends_with(",\n") {
        out.pop();
        out.pop();
        out.push('\n');
    }
    out.push_str("  },\n");

    out.push_str("  \"metrics\": [\n");
    for (i, m) in metrics.iter().enumerate() {
        let st = summarize(&m.samples);
        out.push_str("    {\n");
        kv_str(&mut out, "id", &m.id);
        kv_str(&mut out, "title", &m.title);
        kv_str(&mut out, "category", m.category);
        kv_str(&mut out, "backend", m.backend);
        kv_str(&mut out, "unit", m.unit);
        kv_str(&mut out, "status", m.status.as_str());
        kv_str(&mut out, "reason", &m.reason);
        kv_str(&mut out, "note", &m.note);
        kv_uint(&mut out, "n", st.n);
        kv_num(&mut out, "median", &fmt_f64(st.median));
        kv_num(&mut out, "p95", &fmt_f64(st.p95));
        kv_num(&mut out, "p99", &fmt_f64(st.p99));
        kv_num(&mut out, "min", &fmt_f64(st.min));
        kv_num(&mut out, "max", &fmt_f64(st.max));
        let samples: Vec<String> = m.samples.iter().map(|s| fmt_f64(*s)).collect();
        out.push_str("    \"samples\": [");
        out.push_str(&samples.join(", "));
        out.push_str("]\n");
        out.push_str("    }");
        if i + 1 < metrics.len() {
            out.push(',');
        }
        out.push('\n');
    }
    out.push_str("  ]\n}\n");
    fs::write(path, out)
}

fn write_csv(metrics: &[Metric], path: &std::path::Path) -> std::io::Result<()> {
    let mut out = String::new();
    out.push_str("id,title,category,backend,unit,status,reason,n,median,p95,p99,min,max,note\n");
    for m in metrics {
        let st = summarize(&m.samples);
        let row = [
            csv_field(&m.id),
            csv_field(&m.title),
            csv_field(m.category),
            csv_field(m.backend),
            csv_field(m.unit),
            csv_field(m.status.as_str()),
            csv_field(&m.reason),
            st.n.to_string(),
            fmt_f64(st.median),
            fmt_f64(st.p95),
            fmt_f64(st.p99),
            fmt_f64(st.min),
            fmt_f64(st.max),
            csv_field(&m.note),
        ];
        out.push_str(&row.join(","));
        out.push('\n');
    }
    fs::write(path, out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench::Metric;

    #[test]
    fn skipped_metrics_emit_json_null_and_valid_meta_boundary() {
        let dir = std::env::temp_dir().join(format!("mynux-report-test-{}", std::process::id()));
        let mut metric = Metric::new(
            "skipped",
            "Skipped metric",
            "pure-compute",
            "bytecode-vm",
            "ms",
            "test",
        );
        metric.skip("not implemented");
        let meta = ReportMeta {
            samples: 1,
            warmup: 0,
            repo_root: dir.clone(),
            exe: None,
            temp_dir: dir.clone(),
        };
        let (json, csv) = write_reports(&[metric], &meta, &dir).unwrap();
        let text = fs::read_to_string(&json).unwrap();
        assert!(text.contains("\"median\": null"));
        assert!(text.contains("\"p95\": null"));
        assert!(!text.contains(": ,"));
        assert!(!text.contains(",\n  },"));
        let _ = fs::remove_file(json);
        let _ = fs::remove_file(csv);
        let _ = fs::remove_dir(dir);
    }
}
