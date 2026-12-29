//! DAP 风格调试协议会话状态机。
//!
//! 协议分帧复用 [`crate::protocol::frame`]；消息形态对齐 DAP：
//!
//! - 请求：`{seq, type:"request", command, arguments}`
//! - 响应：`{seq, type:"response", command, request_seq, success, body}`
//! - 事件：`{seq, type:"event", event, body}`
//!
//! 执行引擎是 [`crate::mini_rt::Machine`]（核心子集解释器）。当前不接入
//! runtime / VM 钩子，限制与对接提案见 `docs/next/调试器与LSP契约.md`。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;

use serde_json::{json, Value};

use crate::mini_rt::{Machine, StepPolicy};
use crate::protocol::frame;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SessionState {
    Uninitialized,
    Loaded,
    Stopped,
    Terminated,
}

pub struct DebugSession {
    machine: Option<Machine>,
    breakpoints: HashMap<String, HashSet<u32>>,
    state: SessionState,
    seq: i64,
    /// 暂停标记：pause 命令后在下一条语句停住。
    pause_requested: bool,
}

impl Default for DebugSession {
    fn default() -> Self {
        Self::new()
    }
}

impl DebugSession {
    pub fn new() -> Self {
        Self {
            machine: None,
            breakpoints: HashMap::new(),
            state: SessionState::Uninitialized,
            seq: 0,
            pause_requested: false,
        }
    }

    fn next_seq(&mut self) -> i64 {
        self.seq += 1;
        self.seq
    }

    /// 处理一条协议消息，返回需要写回的响应 / 事件帧序列。
    pub fn handle(&mut self, msg: &Value) -> Vec<Value> {
        let command = msg
            .get("command")
            .and_then(Value::as_str)
            .unwrap_or("");
        let args = msg.get("arguments").cloned().unwrap_or(Value::Null);
        let request_seq = msg.get("seq").and_then(Value::as_i64).unwrap_or(0);

        match command {
            "initialize" => self.respond_capabilities(request_seq),
            "launch" => self.handle_launch(&args, request_seq),
            "setBreakpoints" => self.handle_set_breakpoints(&args, request_seq),
            "configurationDone" => self.respond_ok(request_seq, "configurationDone", json!({})),
            "continue" => self.handle_continue(request_seq),
            "next" => self.handle_step(StepPolicy::StepOver, request_seq),
            "stepIn" => self.handle_step(StepPolicy::StepInto, request_seq),
            "stepOut" => self.handle_step(StepPolicy::StepOut, request_seq),
            "pause" => {
                self.pause_requested = true;
                self.respond_ok(request_seq, "pause", json!({}))
            }
            "stackTrace" => self.handle_stack_trace(request_seq),
            "scopes" => self.handle_scopes(&args, request_seq),
            "variables" => self.handle_variables(&args, request_seq),
            "evaluate" => self.handle_evaluate(&args, request_seq),
            "disconnect" => {
                self.state = SessionState::Terminated;
                let mut out = self.respond_ok(request_seq, "disconnect", json!({}));
                out.push(self.event("terminated", json!({})));
                out
            }
            other => self.respond_error(
                request_seq,
                other,
                format!("未实现的调试命令 '{}'", other),
            ),
        }
    }

    // ------------------------------------------------------------------
    // 命令处理
    // ------------------------------------------------------------------

    fn respond_capabilities(&mut self, request_seq: i64) -> Vec<Value> {
        self.state = SessionState::Loaded;
        self.respond_ok(
            request_seq,
            "initialize",
            json!({
                "supportsSetBreakpoints": true,
                "supportsStepIn": true,
                "supportsStepOut": true,
                "supportsStepOver": true,
                "supportsEvaluateForHovers": false,
                "exceptionBreakpointFilters": []
            }),
        )
    }

    fn handle_launch(&mut self, args: &Value, request_seq: i64) -> Vec<Value> {
        let source = match read_launch_source(args) {
            Ok(src) => src,
            Err(e) => {
                return self.respond_error(request_seq, "launch", e);
            }
        };
        let machine = match Machine::new(&source) {
            Ok(m) => m,
            Err(errs) => {
                let msg = errs
                    .iter()
                    .map(|e| format!("{}:{} {}", e.span.line, e.span.col, e.message))
                    .collect::<Vec<_>>()
                    .join("; ");
                return self.respond_error(request_seq, "launch", msg);
            }
        };
        let mut machine = machine;
        self.apply_breakpoints(&mut machine);
        self.machine = Some(machine);
        self.state = SessionState::Loaded;
        self.respond_ok(request_seq, "launch", json!({}))
    }

    fn handle_set_breakpoints(&mut self, args: &Value, request_seq: i64) -> Vec<Value> {
        let uri = args
            .get("source")
            .and_then(|s| s.get("uri"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let lines: HashSet<u32> = args
            .get("breakpoints")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|b| b.get("line").and_then(Value::as_u64))
                    .map(|l| l as u32)
                    .collect()
            })
            .unwrap_or_default();
        self.breakpoints.insert(uri.clone(), lines.clone());

        if let Some(machine) = self.machine.as_mut() {
            machine.set_breakpoints(lines.clone());
        }

        let breakpoints: Vec<Value> = lines
            .iter()
            .map(|line| {
                json!({ "id": *line as i64, "line": line, "verified": true })
            })
            .collect();
        self.respond_ok(
            request_seq,
            "setBreakpoints",
            json!({ "breakpoints": breakpoints }),
        )
    }

    fn handle_continue(&mut self, request_seq: i64) -> Vec<Value> {
        let Some(machine) = self.machine.as_mut() else {
            return self.respond_error(request_seq, "continue", "尚未 launch");
        };
        match machine.step(StepPolicy::Continue) {
            Ok(outcome) => {
                self.state = SessionState::Stopped;
                let mut resp = self.respond_ok(
                    request_seq,
                    "continue",
                    json!({ "allThreadsStopped": true }),
                );
                match outcome.reason {
                    crate::mini_rt::StopReason::Completed => {
                        self.state = SessionState::Terminated;
                        resp.push(self.event("terminated", json!({})));
                    }
                    _ => {
                        resp.push(self.stopped_event(
                            reason_name(&outcome.reason),
                            outcome.func,
                            outcome.line,
                        ));
                    }
                }
                resp
            }
            Err(e) => self.respond_error(request_seq, "continue", e.to_string()),
        }
    }

    fn handle_step(&mut self, policy: StepPolicy, request_seq: i64) -> Vec<Value> {
        let Some(machine) = self.machine.as_mut() else {
            return self.respond_error(request_seq, "step", "尚未 launch");
        };
        match machine.step(policy) {
            Ok(outcome) => {
                self.state = SessionState::Stopped;
                let mut resp = self.respond_ok(
                    request_seq,
                    "step",
                    json!({ "allThreadsStopped": true }),
                );
                match outcome.reason {
                    crate::mini_rt::StopReason::Completed => {
                        self.state = SessionState::Terminated;
                        resp.push(self.event("terminated", json!({})));
                    }
                    _ => {
                        resp.push(self.stopped_event(
                            reason_name(&outcome.reason),
                            outcome.func,
                            outcome.line,
                        ));
                    }
                }
                resp
            }
            Err(e) => self.respond_error(request_seq, "step", e.to_string()),
        }
    }

    fn handle_stack_trace(&mut self, request_seq: i64) -> Vec<Value> {
        let frames: Vec<Value> = self
            .machine
            .as_ref()
            .map(|m| {
                m.stack_trace()
                    .into_iter()
                    .map(|f| {
                        json!({
                            "id": f.id,
                            "name": f.func,
                            "line": f.line,
                            "column": f.column,
                            "source": { "name": f.func },
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        self.respond_ok(request_seq, "stackTrace", json!({ "stackFrames": frames }))
    }

    fn handle_scopes(&mut self, args: &Value, request_seq: i64) -> Vec<Value> {
        let frame_id = args.get("frameId").and_then(Value::as_i64).unwrap_or(1);
        self.respond_ok(
            request_seq,
            "scopes",
            json!({
                "scopes": [{
                    "name": "Locals",
                    "variablesReference": frame_id,
                    "expensive": false,
                }]
            }),
        )
    }

    fn handle_variables(&mut self, args: &Value, request_seq: i64) -> Vec<Value> {
        let frame_id = args
            .get("variablesReference")
            .and_then(Value::as_i64)
            .unwrap_or(1);
        let vars: Vec<Value> = self
            .machine
            .as_ref()
            .map(|m| {
                m.locals(frame_id)
                    .into_iter()
                    .map(|(name, v)| {
                        json!({
                            "name": name,
                            "value": v.display(),
                            "type": v.type_name(),
                            "variablesReference": 0,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        self.respond_ok(request_seq, "variables", json!({ "variables": vars }))
    }

    fn handle_evaluate(&mut self, args: &Value, request_seq: i64) -> Vec<Value> {
        let expr = args
            .get("expression")
            .and_then(Value::as_str)
            .unwrap_or("");
        let frame_id = args.get("frameId").and_then(Value::as_i64).unwrap_or(1);
        let Some(machine) = self.machine.as_ref() else {
            return self.respond_error(request_seq, "evaluate", "尚未 launch");
        };
        match machine.eval_on_frame(frame_id, expr) {
            Ok(v) => self.respond_ok(
                request_seq,
                "evaluate",
                json!({
                    "result": v.display(),
                    "type": v.type_name(),
                    "variablesReference": 0,
                }),
            ),
            Err(e) => self.respond_error(request_seq, "evaluate", e.to_string()),
        }
    }

    fn apply_breakpoints(&mut self, machine: &mut Machine) {
        let lines: HashSet<u32> = self
            .breakpoints
            .values()
            .flat_map(|s| s.iter().copied())
            .collect();
        machine.set_breakpoints(lines);
    }

    // ------------------------------------------------------------------
    // 消息构造
    // ------------------------------------------------------------------

    fn respond_ok(
        &mut self,
        request_seq: i64,
        command: &str,
        body: Value,
    ) -> Vec<Value> {
        vec![json!({
            "seq": self.next_seq(),
            "type": "response",
            "command": command,
            "request_seq": request_seq,
            "success": true,
            "body": body,
        })]
    }

    fn respond_error(
        &mut self,
        request_seq: i64,
        command: &str,
        message: impl Into<String>,
    ) -> Vec<Value> {
        let message: String = message.into();
        vec![json!({
            "seq": self.next_seq(),
            "type": "response",
            "command": command,
            "request_seq": request_seq,
            "success": false,
            "message": message,
        })]
    }

    fn event(&mut self, event: &str, body: Value) -> Value {
        json!({
            "seq": self.next_seq(),
            "type": "event",
            "event": event,
            "body": body,
        })
    }

    fn stopped_event(&mut self, reason: &str, func: String, line: u32) -> Value {
        self.event(
            "stopped",
            json!({
                "reason": reason,
                "threadId": 1,
                "name": func,
                "line": line,
                "column": 1,
            }),
        )
    }

    /// 从 stdin 读一条请求，返回解析后的 JSON；EOF 返回 None。
    pub fn read_request<R: std::io::BufRead>(r: &mut R) -> Option<Value> {
        match frame::read_frame(r) {
            Ok(bytes) => serde_json::from_slice::<Value>(&bytes).ok(),
            Err(_) => None,
        }
    }

    /// 把一组响应 / 事件写入输出。
    pub fn write_responses<W: std::io::Write>(
        &mut self,
        w: &mut W,
        responses: Vec<Value>,
    ) -> std::io::Result<()> {
        for resp in responses {
            let body = serde_json::to_vec(&resp)?;
            frame::write_frame(w, &body)?;
        }
        Ok(())
    }
}

fn reason_name(reason: &crate::mini_rt::StopReason) -> &'static str {
    match reason {
        crate::mini_rt::StopReason::Breakpoint => "breakpoint",
        crate::mini_rt::StopReason::Step => "step",
        crate::mini_rt::StopReason::Entry => "entry",
        crate::mini_rt::StopReason::Completed => "exited",
    }
}

fn read_launch_source(args: &Value) -> Result<String, String> {
    if let Some(src) = args.get("source").and_then(Value::as_str) {
        return Ok(src.to_string());
    }
    let path = args
        .get("program")
        .and_then(Value::as_str)
        .map(uri_to_path)
        .or_else(|| args.get("program").and_then(Value::as_str).map(PathBuf::from));
    match path {
        Some(p) => fs::read_to_string(&p).map_err(|e| format!("无法读取程序文件 '{}': {}", p.display(), e)),
        None => Err("launch 需要 arguments.program（路径）或 arguments.source（内联源码）".to_string()),
    }
}

fn uri_to_path(uri: &str) -> PathBuf {
    let stripped = uri.strip_prefix("file:///").unwrap_or(uri);
    PathBuf::from(stripped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversized_header_read_request_is_none_fast() {
        // 分配前校验失败：read_frame Err → read_request None，不做第二次读取。
        let bytes = b"Content-Length: 999999999\r\n\r\n";
        let mut cur = std::io::Cursor::new(&bytes[..]);
        assert!(DebugSession::read_request(&mut cur).is_none());
    }

    #[test]
    fn eof_read_request_is_none() {
        let mut cur = std::io::Cursor::new(b"");
        assert!(DebugSession::read_request(&mut cur).is_none());
    }
}
