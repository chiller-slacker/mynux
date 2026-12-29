//! Profiler 事件记录与报告引擎。
//!
//! 设计目标：事件 API 可以被后续 runtime / VM 埋点直接调用（进入 / 退出函数、
//! 语句 / 热点行计数），本波先由子集解释器 `mini_rt` 产生真实事件流，引擎对
//! 事件流做确定性聚合。时间用单调时钟；调用次数与行命中数与时钟无关，是
//! 断言报告的主要依据。

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use serde::Serialize;

#[derive(Clone, Debug)]
pub enum TraceEvent {
    /// 进入函数：函数名、源码行、单调时间点。
    Enter { name: String, line: u32, at: Instant },
    /// 退出函数：函数名、单调时间点。
    Exit { name: String, at: Instant },
    /// 执行一条语句：源码行、单调时间点。
    Stmt { line: u32, at: Instant },
}

/// 可被解释器 / 运行时持有的事件记录器。clone 后各自写各自的事件流；
/// 当前 `mini_rt` 持有一个 `&mut EventRecorder`。
#[derive(Clone, Debug)]
pub struct EventRecorder {
    events: Vec<TraceEvent>,
}

impl Default for EventRecorder {
    fn default() -> Self {
        Self::new()
    }
}

impl EventRecorder {
    pub fn new() -> Self {
        Self {
            events: Vec::new(),
        }
    }

    pub fn enter(&mut self, name: String, line: u32) {
        self.events.push(TraceEvent::Enter {
            name,
            line,
            at: Instant::now(),
        });
    }

    pub fn exit(&mut self, name: String) {
        self.events.push(TraceEvent::Exit {
            name,
            at: Instant::now(),
        });
    }

    pub fn stmt(&mut self, line: u32) {
        self.events.push(TraceEvent::Stmt {
            line,
            at: Instant::now(),
        });
    }

    pub fn events(&self) -> &[TraceEvent] {
        &self.events
    }

    pub fn into_report(self) -> Report {
        analyze(&self.events)
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct FuncReport {
    pub name: String,
    pub calls: u32,
    /// 函数内总耗时（含子调用），纳秒。
    pub total_ns: u128,
    /// 自身耗时（不含子调用），纳秒。
    pub self_ns: u128,
    pub lines: BTreeMap<u32, u32>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Hotspot {
    pub function: String,
    pub line: u32,
    pub hits: u32,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub stmt_count: u64,
    pub elapsed_ns: u128,
    pub functions: Vec<FuncReport>,
    pub hotspots: Vec<Hotspot>,
}

struct FuncAcc {
    name: String,
    calls: u32,
    total_ns: u128,
    self_ns: u128,
    lines: BTreeMap<u32, u32>,
    /// 进入时刻；栈帧使用。
    enter_at: Instant,
    /// 子调用累计耗时（用于分摊 self_ns）。
    child_ns: u128,
}

/// 从事件流聚合报告。公开给测试自造事件流，也供二进制复用。
pub fn analyze(events: &[TraceEvent]) -> Report {
    let mut stack: Vec<FuncAcc> = Vec::new();
    let mut accs: Vec<FuncAcc> = Vec::new();
    let mut stmt_count: u64 = 0;
    let start = events
        .first()
        .map(time_of)
        .unwrap_or_else(Instant::now);

    for ev in events {
        match ev {
            TraceEvent::Enter { name, line, at } => {
                stack.push(FuncAcc {
                    name: name.clone(),
                    calls: 1,
                    total_ns: 0,
                    self_ns: 0,
                    lines: BTreeMap::from([(*line, 1)]),
                    enter_at: *at,
                    child_ns: 0,
                });
            }
            TraceEvent::Exit { name: _, at } => {
                if let Some(mut top) = stack.pop() {
                    top.total_ns = at.saturating_duration_since(top.enter_at).as_nanos();
                    top.self_ns = top.total_ns.saturating_sub(top.child_ns);
                    // 子调用耗时记到父帧上。
                    if let Some(parent) = stack.last_mut() {
                        parent.child_ns = parent.child_ns.saturating_add(top.total_ns);
                    }
                    accs.push(top);
                }
            }
            TraceEvent::Stmt { line, .. } => {
                stmt_count += 1;
                if let Some(top) = stack.last_mut() {
                    *top.lines.entry(*line).or_insert(0) += 1;
                }
            }
        }
    }

    // 同名函数合并：调用次数累加，耗时求和，行命中数合并。
    let mut merged: BTreeMap<String, FuncReport> = BTreeMap::new();
    for a in accs {
        let name = a.name.clone();
        let entry = merged.entry(name).or_insert(FuncReport {
            name: a.name,
            calls: 0,
            total_ns: 0,
            self_ns: 0,
            lines: BTreeMap::new(),
        });
        entry.calls += a.calls;
        entry.total_ns += a.total_ns;
        entry.self_ns += a.self_ns;
        for (line, hits) in a.lines {
            *entry.lines.entry(line).or_insert(0) += hits;
        }
    }

    let mut functions: Vec<FuncReport> = merged.into_values().collect();
    functions.sort_by(|a, b| b.total_ns.cmp(&a.total_ns));

    let mut hotspots: Vec<Hotspot> = Vec::new();
    for f in &functions {
        for (line, hits) in &f.lines {
            hotspots.push(Hotspot {
                function: f.name.clone(),
                line: *line,
                hits: *hits,
            });
        }
    }
    hotspots.sort_by(|a, b| b.hits.cmp(&a.hits));

    let elapsed = events
        .last()
        .map(time_of)
        .unwrap_or(start)
        .saturating_duration_since(start)
        .as_nanos();

    Report {
        stmt_count,
        elapsed_ns: elapsed,
        functions,
        hotspots,
    }
}

fn time_of(ev: &TraceEvent) -> Instant {
    match ev {
        TraceEvent::Enter { at, .. } | TraceEvent::Exit { at, .. } | TraceEvent::Stmt { at, .. } => *at,
    }
}

impl Report {
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".to_string())
    }

    pub fn to_text(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "Mynux profiler report — statements: {}, elapsed: {:.3} ms\n",
            self.stmt_count,
            Duration::from_nanos(self.elapsed_ns as u64).as_secs_f64() * 1000.0
        ));
        out.push_str("\n# Functions (by total time)\n");
        if self.functions.is_empty() {
            out.push_str("(no function events)\n");
        }
        for f in &self.functions {
            out.push_str(&format!(
                "- {} calls={} total={:.3}ms self={:.3}ms\n",
                f.name,
                f.calls,
                Duration::from_nanos(f.total_ns as u64).as_secs_f64() * 1000.0,
                Duration::from_nanos(f.self_ns as u64).as_secs_f64() * 1000.0,
            ));
        }
        out.push_str("\n# Hotspots (by line hits)\n");
        if self.hotspots.is_empty() {
            out.push_str("(no line events)\n");
        }
        for h in &self.hotspots {
            out.push_str(&format!("- {}:{} hits={}\n", h.function, h.line, h.hits));
        }
        out
    }
}
