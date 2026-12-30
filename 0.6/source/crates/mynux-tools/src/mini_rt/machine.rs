//! Mynux 核心子集的 AST 步进解释器（调试器 / profiler 共用）。
//!
//! 本波不能修改 `mynux-runtime` 加步进钩子，因此 D2 工具包在工具侧实现一个
//! 受限于核心子集的解释器，直接消费共同 AST（`mynux-ast` / `mynux-parser`）。
//!
//! ## 当前支持的语法子集
//!
//! - 顶层 `function name params:Type ... { ... }`，无参 `main` 自动作为入口；
//! - `let name expr` / `let name pipeline-call` / `const name expr` / `set name expr`；
//! - `if cond { then } else { else }`、`while cond { body }`、`for ch in text { body }`；
//! - 表达式：整数字面量、`true/false/null`、变量、一元 `-`/`!`，
//!   算术 `+ - * / %`、比较 `== != < > <= >=`、`and/or`、Text 用 `+` 拼接；
//! - 命令位置用户函数调用；语句位置内建 `echo args...`；
//! - `return`、`break`、`continue`。
//!
//! ## 明确不支持（遇到即报 ExecError，不静默错算）
//!
//! 类/对象/Map/List/Enum/match/try/throw/import/module/类型别名、方法调用、
//! 成员访问、命令替换、capture/run 管道、外部命令、Float、表达式括号内的
//! 嵌套用户函数调用（同步调用不进入步进）。完整限制见
//! `docs/next/调试器与LSP契约.md`。

use std::collections::{HashMap, HashSet};

use mynux_ast::*;
use mynux_parser::parse_program;

use crate::profiler::EventRecorder;

use super::value::{ExecError, Value};

/// 步进策略：调试会话把协议命令翻译成这里的策略。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepPolicy {
    /// 继续执行，只在断点 / 结束处停。
    Continue,
    /// 单步进入：遇到下一条语句即停（包括进入函数帧）。
    StepInto,
    /// 单步跳过：当前帧内逐语句停；不进入被调用函数帧。
    StepOver,
    /// 单步出栈：当前函数返回后停。
    StepOut,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopReason {
    Breakpoint,
    Step,
    Entry,
    Completed,
}

#[derive(Clone, Debug)]
pub struct StepOutcome {
    pub reason: StopReason,
    pub func: String,
    pub line: u32,
}

#[derive(Clone, Debug)]
pub struct FrameInfo {
    pub id: i64,
    pub func: String,
    pub line: u32,
    pub column: u32,
}

#[derive(Clone, Debug)]
pub struct RunOutcome {
    pub exit_code: i32,
    pub output: String,
}

enum Flow {
    Normal,
    Return,
    Break,
    Continue,
}

#[derive(Clone)]
enum BlockResume {
    If,
    While {
        cond: Expr,
    },
    For {
        var: String,
        values: Vec<Value>,
        cursor: usize,
    },
}

#[derive(Clone)]
struct BlockCursor {
    stmts: Vec<Stmt>,
    pc: usize,
    resume: Option<BlockResume>,
}

#[derive(Clone)]
enum ReturnSlot {
    Discard,
    Let(String),
}

#[derive(Clone)]
struct CallSite {
    caller_frame: usize,
    slot: ReturnSlot,
}

struct Frame {
    func: String,
    blocks: Vec<BlockCursor>,
    env: HashMap<String, Value>,
    caller: Option<CallSite>,
    return_value: Option<Value>,
}

pub struct Machine {
    functions: HashMap<String, FunctionDef>,
    root: Vec<Stmt>,
    frames: Vec<Frame>,
    recorder: Option<EventRecorder>,
    output: String,
    breakpoints: HashSet<u32>,
    steps: usize,
    max_steps: usize,
    done: bool,
    last_func: String,
    last_line: u32,
    last_column: u32,
    /// 上一次停下时所在的源码行；同一行不重复触发断点。
    stopped_at_line: Option<u32>,
}

impl Machine {
    pub fn new(src: &str) -> Result<Self, Vec<mynux_parser::ParseError>> {
        let program = parse_program(src)?;
        Ok(Self::from_program(program))
    }

    pub fn from_program(program: Program) -> Self {
        let mut functions = HashMap::new();
        let mut root = Vec::new();
        for item in program.items {
            match &item {
                Stmt::Function(def) => {
                    functions.insert(def.name.clone(), def.clone());
                }
                _ => root.push(item),
            }
        }
        Self {
            functions,
            root,
            frames: Vec::new(),
            recorder: None,
            output: String::new(),
            breakpoints: HashSet::new(),
            steps: 0,
            max_steps: 10_000_000,
            done: false,
            last_func: "<root>".to_string(),
            last_line: 1,
            last_column: 1,
            stopped_at_line: None,
        }
    }

    pub fn set_recorder(&mut self, recorder: EventRecorder) {
        self.recorder = Some(recorder);
    }

    pub fn set_breakpoints(&mut self, lines: HashSet<u32>) {
        self.breakpoints = lines;
    }

    pub fn take_recorder(&mut self) -> Option<EventRecorder> {
        self.recorder.take()
    }

    pub fn output(&self) -> &str {
        &self.output
    }

    pub fn is_done(&self) -> bool {
        self.done
    }

    pub fn current_location(&self) -> (String, u32, u32) {
        (self.last_func.clone(), self.last_line, self.last_column)
    }

    /// 连续执行到结束 / 断点 / 错误。供 profiler 与调试 `continue` 使用。
    pub fn run_all(&mut self) -> Result<RunOutcome, ExecError> {
        loop {
            let outcome = self.step(StepPolicy::Continue)?;
            match outcome.reason {
                StopReason::Completed => break,
                StopReason::Breakpoint => continue,
                StopReason::Step | StopReason::Entry => continue,
            }
        }
        Ok(RunOutcome {
            exit_code: 0,
            output: self.output.clone(),
        })
    }

    /// 单步推进。`policy` 决定在什么位置停下来。
    pub fn step(&mut self, policy: StepPolicy) -> Result<StepOutcome, ExecError> {
        if self.done {
            return Ok(StepOutcome {
                reason: StopReason::Completed,
                func: self.last_func.clone(),
                line: self.last_line,
            });
        }

        // 首步：启动 main（若定义），否则执行根语句。
        if self.frames.is_empty() {
            self.start_root()?;
        }
        let entry_depth = self.frames.len();
        let mut first = true;

        loop {
            self.steps += 1;
            if self.steps > self.max_steps {
                return Err(ExecError::new("超过子集解释器步数上限（1000 万）", None));
            }
            // 取当前块；空块出栈。
            while let Some(frame) = self.frames.last() {
                let empty = frame
                    .blocks
                    .last()
                    .map(|b| b.pc >= b.stmts.len())
                    .unwrap_or(true);
                if empty {
                    self.pop_frame_block()?;
                } else {
                    break;
                }
            }
            if self.frames.is_empty() {
                self.done = true;
                return Ok(StepOutcome {
                    reason: StopReason::Completed,
                    func: self.last_func.clone(),
                    line: self.last_line,
                });
            }

            let line = self.current_stmt_line();
            let func = self
                .frames
                .last()
                .map(|f| f.func.clone())
                .unwrap_or_default();
            self.last_func = func.clone();
            self.last_line = line;

            // 断点在语句执行前命中；同一停止位置不重复触发。
            if self.breakpoints.contains(&line) && self.stopped_at_line != Some(line) {
                self.stopped_at_line = Some(line);
                return Ok(StepOutcome {
                    reason: StopReason::Breakpoint,
                    func,
                    line,
                });
            }

            // 步进策略：本次调用的第一条语句先执行，停在后续到达点。
            let stopped_here = match policy {
                StepPolicy::Continue => false,
                StepPolicy::StepInto => !first,
                StepPolicy::StepOver => !first && self.frames.len() <= entry_depth,
                StepPolicy::StepOut => !first && self.frames.len() < entry_depth,
            };
            if stopped_here {
                self.stopped_at_line = Some(line);
                return Ok(StepOutcome {
                    reason: StopReason::Step,
                    func,
                    line,
                });
            }

            // 记录执行前所属帧/块，执行后只推进该块的 pc，避免调用/控制流
            // 推入新帧或新块后误推进新块的游标。
            let owner_frame = self.frames.len().checked_sub(1);
            let owner_block = self
                .frames
                .last()
                .and_then(|f| f.blocks.len().checked_sub(1));
            let _flow = self.exec_current_stmt()?;
            if let (Some(of), Some(ob)) = (owner_frame, owner_block) {
                self.advance_block_pc(of, ob);
            }
            first = false;
        }
    }

    // ------------------------------------------------------------------
    // 帧 / 环境
    // ------------------------------------------------------------------

    fn start_root(&mut self) -> Result<(), ExecError> {
        if let Some(main) = self.functions.get("main").cloned() {
            self.push_user_frame(&main, Vec::new(), None)?;
        } else {
            let stmts = self.root.clone();
            self.frames.push(Frame {
                func: "<root>".to_string(),
                blocks: vec![BlockCursor {
                    stmts,
                    pc: 0,
                    resume: None,
                }],
                env: HashMap::new(),
                caller: None,
                return_value: None,
            });
        }
        Ok(())
    }

    fn push_user_frame(
        &mut self,
        def: &FunctionDef,
        args: Vec<Value>,
        caller: Option<CallSite>,
    ) -> Result<(), ExecError> {
        if def.params.len() != args.len() {
            return Err(ExecError::new(
                format!(
                    "函数 '{}' 需要 {} 个参数，实际给了 {} 个",
                    def.name,
                    def.params.len(),
                    args.len()
                ),
                Some(def.span),
            ));
        }
        let mut env = HashMap::new();
        for (p, v) in def.params.iter().zip(args.into_iter()) {
            env.insert(p.name.clone(), v);
        }
        if let Some(rec) = self.recorder.as_mut() {
            rec.enter(def.name.clone(), def.span.line);
        }
        self.frames.push(Frame {
            func: def.name.clone(),
            blocks: vec![BlockCursor {
                stmts: def.body.stmts.clone(),
                pc: 0,
                resume: None,
            }],
            env,
            caller,
            return_value: None,
        });
        Ok(())
    }

    fn pop_frame_block(&mut self) -> Result<(), ExecError> {
        let frame_idx = self
            .frames
            .len()
            .checked_sub(1)
            .ok_or_else(|| ExecError::new("帧栈为空，无法出栈块", None))?;
        let Some(block) = self.frames[frame_idx].blocks.pop() else {
            // 帧已无任何块（如 return 清空）：结束整个帧。
            self.finish_top_frame()?;
            return Ok(());
        };
        match block.resume {
            Some(BlockResume::If) => {
                // if 语句结束；父块 pc 由上层推进。
            }
            Some(BlockResume::While { cond }) => {
                let truthy = match self.eval_in_current_frame(&cond)? {
                    Value::Bool(b) => b,
                    other => {
                        return Err(ExecError::new(
                            format!("while 条件必须是 Bool，实际是 {}", other.type_name()),
                            Some(cond.span()),
                        ))
                    }
                };
                if truthy {
                    self.frames[frame_idx].blocks.push(BlockCursor {
                        stmts: block.stmts.clone(),
                        pc: 0,
                        resume: Some(BlockResume::While { cond }),
                    });
                }
            }
            Some(BlockResume::For {
                var,
                values,
                mut cursor,
            }) => {
                cursor += 1;
                if cursor < values.len() {
                    let value = values[cursor].clone();
                    self.frames[frame_idx].env.insert(var.clone(), value);
                    self.frames[frame_idx].blocks.push(BlockCursor {
                        stmts: block.stmts.clone(),
                        pc: 0,
                        resume: Some(BlockResume::For {
                            var,
                            values,
                            cursor,
                        }),
                    });
                }
            }
            None => {
                // 块是函数体：结束整个帧。
                self.finish_top_frame()?;
            }
        }
        Ok(())
    }

    fn finish_top_frame(&mut self) -> Result<(), ExecError> {
        let frame = self
            .frames
            .pop()
            .ok_or_else(|| ExecError::new("帧栈为空，无法结束函数帧", None))?;
        if let Some(rec) = self.recorder.as_mut() {
            rec.exit(frame.func.clone());
        }
        if let Some(caller) = frame.caller {
            let value = frame.return_value.unwrap_or(Value::Null);
            let caller_frame = caller.caller_frame;
            if let Some(parent) = self.frames.get_mut(caller_frame) {
                match caller.slot {
                    ReturnSlot::Discard => {}
                    ReturnSlot::Let(name) => {
                        parent.env.insert(name, value);
                    }
                }
            }
        }
        Ok(())
    }

    fn env_get(&self, name: &str) -> Option<Value> {
        let mut idx = self.frames.len().checked_sub(1);
        while let Some(i) = idx {
            if let Some(v) = self.frames[i].env.get(name) {
                return Some(v.clone());
            }
            idx = self.frames[i].caller.as_ref().map(|c| c.caller_frame);
        }
        None
    }

    fn env_set(&mut self, name: &str, value: Value) -> Result<(), ExecError> {
        let mut idx = self.frames.len().checked_sub(1);
        while let Some(i) = idx {
            if self.frames[i].env.contains_key(name) {
                self.frames[i].env.insert(name.to_string(), value);
                return Ok(());
            }
            idx = self.frames[i].caller.as_ref().map(|c| c.caller_frame);
        }
        Err(ExecError::new(format!("变量 '{}' 尚未声明", name), None))
    }

    // ------------------------------------------------------------------
    // 语句执行
    // ------------------------------------------------------------------

    fn current_stmt_line(&self) -> u32 {
        self.frames
            .last()
            .and_then(|f| f.blocks.last())
            .and_then(|b| b.stmts.get(b.pc))
            .map(|s| stmt_span(s).line)
            .unwrap_or(1)
    }

    fn advance_block_pc(&mut self, frame_idx: usize, block_idx: usize) {
        if let Some(frame) = self.frames.get_mut(frame_idx) {
            if let Some(block) = frame.blocks.get_mut(block_idx) {
                block.pc += 1;
            }
        }
    }

    fn exec_current_stmt(&mut self) -> Result<Flow, ExecError> {
        let stmt = self
            .frames
            .last()
            .and_then(|f| f.blocks.last())
            .and_then(|b| b.stmts.get(b.pc).cloned())
            .ok_or_else(|| ExecError::new("当前没有可执行语句", None))?;
        self.exec_stmt(&stmt)
    }

    fn exec_stmt(&mut self, stmt: &Stmt) -> Result<Flow, ExecError> {
        if let Some(rec) = self.recorder.as_mut() {
            rec.stmt(stmt_span(stmt).line);
        }
        match stmt {
            Stmt::Let {
                name, value, span, ..
            } => self.exec_let(name, value, *span),
            Stmt::Const { name, value, .. } => {
                let v = self.eval_in_current_frame(value)?;
                self.define_local(name, v)?;
                Ok(Flow::Normal)
            }
            Stmt::Set {
                target,
                value,
                span,
            } => {
                let v = self.eval_in_current_frame(value)?;
                match target {
                    AssignTarget::Var(name, _) => {
                        self.env_set(name, v)?;
                        Ok(Flow::Normal)
                    }
                    AssignTarget::Member(_, field, _) => Err(ExecError::new(
                        format!("子集解释器不支持成员字段赋值（字段 '{}'）", field),
                        Some(*span),
                    )),
                }
            }
            Stmt::Function(_) => Ok(Flow::Normal),
            Stmt::If {
                cond,
                then_block,
                else_block,
                span,
            } => {
                let truthy = match self.eval_in_current_frame(cond)? {
                    Value::Bool(b) => b,
                    other => {
                        return Err(ExecError::new(
                            format!("if 条件必须是 Bool，实际是 {}", other.type_name()),
                            Some(*span),
                        ))
                    }
                };
                let block = if truthy {
                    then_block.clone()
                } else if let Some(alt) = else_block {
                    alt.clone()
                } else {
                    return Ok(Flow::Normal);
                };
                self.push_block(block.stmts, Some(BlockResume::If));
                Ok(Flow::Normal)
            }
            Stmt::While { cond, body, .. } => {
                let truthy = match self.eval_in_current_frame(cond)? {
                    Value::Bool(b) => b,
                    other => {
                        return Err(ExecError::new(
                            format!("while 条件必须是 Bool，实际是 {}", other.type_name()),
                            Some(cond.span()),
                        ))
                    }
                };
                if truthy {
                    self.push_block(
                        body.stmts.clone(),
                        Some(BlockResume::While { cond: cond.clone() }),
                    );
                }
                Ok(Flow::Normal)
            }
            Stmt::For {
                var,
                iter,
                body,
                span,
            } => {
                let values: Vec<Value> = match self.eval_in_current_frame(iter)? {
                    Value::Text(t) => t.chars().map(|c| Value::Text(c.to_string())).collect(),
                    other => {
                        return Err(ExecError::new(
                            format!("for 仅支持遍历 Text 字符，实际是 {}", other.type_name()),
                            Some(*span),
                        ))
                    }
                };
                if values.is_empty() {
                    return Ok(Flow::Normal);
                }
                let frame_idx = self
                    .frames
                    .len()
                    .checked_sub(1)
                    .ok_or_else(|| ExecError::new("for 语句缺少当前帧", None))?;
                self.frames[frame_idx]
                    .env
                    .insert(var.clone(), values[0].clone());
                self.push_block(
                    body.stmts.clone(),
                    Some(BlockResume::For {
                        var: var.clone(),
                        values,
                        cursor: 0,
                    }),
                );
                Ok(Flow::Normal)
            }
            Stmt::Return { value, .. } => {
                let v = match value {
                    Some(e) => self.eval_in_current_frame(e)?,
                    None => Value::Null,
                };
                if let Some(frame) = self.frames.last_mut() {
                    frame.return_value = Some(v.clone());
                }
                // 清空当前帧的块，使帧在下一步出栈。
                if let Some(frame) = self.frames.last_mut() {
                    frame.blocks.clear();
                }
                Ok(Flow::Return)
            }
            Stmt::Break { .. } => {
                self.clear_loop_body()?;
                Ok(Flow::Break)
            }
            Stmt::Continue { .. } => {
                self.clear_loop_body()?;
                Ok(Flow::Continue)
            }
            Stmt::Expr { expr, .. } => {
                let v = self.eval_in_current_frame(expr)?;
                let _ = v;
                Ok(Flow::Normal)
            }
            Stmt::Command { line, .. } => self.exec_command_line(line),
            other => Err(ExecError::new(
                format!("子集解释器暂不支持该语句（{:?}）", stmt_kind(other)),
                Some(stmt_span(other)),
            )),
        }
    }

    fn clear_loop_body(&mut self) -> Result<(), ExecError> {
        let frame = self
            .frames
            .last_mut()
            .ok_or_else(|| ExecError::new("break/continue 缺少当前帧", None))?;
        // 弹出最近的循环体块；保留其 resume 以外的上层块。
        if let Some(last) = frame.blocks.last() {
            match last.resume {
                Some(BlockResume::While { .. }) | Some(BlockResume::For { .. }) => {
                    frame.blocks.pop();
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn push_block(&mut self, stmts: Vec<Stmt>, resume: Option<BlockResume>) {
        if let Some(frame) = self.frames.last_mut() {
            frame.blocks.push(BlockCursor {
                stmts,
                pc: 0,
                resume,
            });
        }
    }

    fn exec_let(&mut self, name: &str, value: &ValueSource, span: Span) -> Result<Flow, ExecError> {
        match value {
            ValueSource::Expr(e) => {
                let v = self.eval_in_current_frame(e)?;
                self.define_local(name, v)?;
                Ok(Flow::Normal)
            }
            ValueSource::Command(pipe) => {
                let stage = first_call_stage(pipe)?;
                let args = self.eval_args(&stage.args)?;
                let caller_frame = self.frames.len().checked_sub(1).unwrap_or(0);
                let site = CallSite {
                    caller_frame,
                    slot: ReturnSlot::Let(name.to_string()),
                };
                self.start_call(&stage.name, args, Some(site), Some(span))?;
                Ok(Flow::Normal)
            }
        }
    }

    fn define_local(&mut self, name: &str, v: Value) -> Result<(), ExecError> {
        if let Some(frame) = self.frames.last_mut() {
            frame.env.insert(name.to_string(), v);
            Ok(())
        } else {
            Err(ExecError::new("let 缺少当前帧", None))
        }
    }

    fn exec_command_line(&mut self, line: &CommandLine) -> Result<Flow, ExecError> {
        let Some(item) = line.items.first() else {
            return Ok(Flow::Normal);
        };
        let pipe = &item.pipeline;
        let Some(stage) = pipe.stages.first() else {
            return Ok(Flow::Normal);
        };
        match stage.name.as_str() {
            "echo" => {
                let args = self.eval_args(&stage.args)?;
                let text = args
                    .iter()
                    .map(Value::display)
                    .collect::<Vec<_>>()
                    .join(" ");
                self.output.push_str(&text);
                self.output.push('\n');
                Ok(Flow::Normal)
            }
            name => {
                let args = self.eval_args(&stage.args)?;
                let caller_frame = self.frames.len().checked_sub(1).unwrap_or(0);
                let site = CallSite {
                    caller_frame,
                    slot: ReturnSlot::Discard,
                };
                self.start_call(name, args, Some(site), Some(stage.span))?;
                Ok(Flow::Normal)
            }
        }
    }

    fn start_call(
        &mut self,
        name: &str,
        args: Vec<Value>,
        caller: Option<CallSite>,
        span: Option<Span>,
    ) -> Result<(), ExecError> {
        let def = self.functions.get(name).cloned().ok_or_else(|| {
            ExecError::new(
                format!(
                    "未定义的函数 '{}'（子集解释器不支持外部命令 / 内建调用）",
                    name
                ),
                span,
            )
        })?;
        self.push_user_frame(&def, args, caller)
    }

    // ------------------------------------------------------------------
    // 表达式求值
    // ------------------------------------------------------------------

    fn eval_in_current_frame(&mut self, expr: &Expr) -> Result<Value, ExecError> {
        match expr {
            Expr::Literal(lit, _) => Ok(match lit {
                Literal::Null => Value::Null,
                Literal::Bool(b) => Value::Bool(*b),
                Literal::Int(i) => Value::Int(*i),
                Literal::Float(_) => {
                    return Err(ExecError::new("子集解释器不支持 Float", Some(expr.span())))
                }
                Literal::Text(t) => Value::Text(t.clone()),
            }),
            Expr::Var(name, span) => self
                .env_get(name)
                .ok_or_else(|| ExecError::new(format!("变量 '{}' 未定义", name), Some(*span))),
            Expr::Member(_, field, span) => Err(ExecError::new(
                format!("子集解释器不支持成员访问（字段 '{}'）", field),
                Some(*span),
            )),
            Expr::Unary(op, inner, span) => {
                let v = self.eval_in_current_frame(inner)?;
                match op {
                    UnaryOp::Neg => match v {
                        Value::Int(i) => Ok(Value::Int(-i)),
                        other => Err(ExecError::new(
                            format!("负号需要 Int，实际是 {}", other.type_name()),
                            Some(*span),
                        )),
                    },
                    UnaryOp::Pos => Ok(v),
                    UnaryOp::Not => match v {
                        Value::Bool(b) => Ok(Value::Bool(!b)),
                        other => Err(ExecError::new(
                            format!("! 需要 Bool，实际是 {}", other.type_name()),
                            Some(*span),
                        )),
                    },
                }
            }
            Expr::Binary(left, op, right, span) => {
                let l = self.eval_in_current_frame(left)?;
                // and/or 短路。
                if *op == BinOp::And {
                    let lb = l.truthy().map_err(|m| ExecError::new(m, Some(*span)))?;
                    if !lb {
                        return Ok(Value::Bool(false));
                    }
                    let r = self.eval_in_current_frame(right)?;
                    let rb = r.truthy().map_err(|m| ExecError::new(m, Some(*span)))?;
                    return Ok(Value::Bool(rb));
                }
                if *op == BinOp::Or {
                    let lb = l.truthy().map_err(|m| ExecError::new(m, Some(*span)))?;
                    if lb {
                        return Ok(Value::Bool(true));
                    }
                    let r = self.eval_in_current_frame(right)?;
                    let rb = r.truthy().map_err(|m| ExecError::new(m, Some(*span)))?;
                    return Ok(Value::Bool(rb));
                }
                let r = self.eval_in_current_frame(right)?;
                self.eval_binary(&l, op, &r, *span)
            }
            Expr::CommandSubst(_, span) => {
                Err(ExecError::new("子集解释器不支持命令替换", Some(*span)))
            }
            Expr::Await(_, span) => Err(ExecError::new(
                "子集解释器不支持 await（异步运行时接线中）",
                Some(*span),
            )),
            Expr::Index(_, _, span) => Err(ExecError::new("子集解释器不支持下标访问", Some(*span))),
            // Interpolated expression string: render literal and variable
            // parts the same way the full runtime does.  Indexing, command
            // substitution and positional/status reads stay outside the
            // debugger's documented mini_rt subset and fail explicitly.
            Expr::Interp(parts, _) => {
                let mut out = String::new();
                for part in parts {
                    match part {
                        WordPart::Lit { text, .. } => out.push_str(text),
                        WordPart::Expand(vref) => {
                            if vref.is_status || !vref.fields.is_empty() {
                                return Err(ExecError::new(
                                    "子集解释器不支持插值中的状态、位置参数或成员访问",
                                    Some(vref.span),
                                ));
                            }
                            let v = self.env_get(&vref.name).ok_or_else(|| {
                                ExecError::new(
                                    format!("变量 '{}' 未定义", vref.name),
                                    Some(vref.span),
                                )
                            })?;
                            match v {
                                Value::Text(t) => out.push_str(&t),
                                other => out.push_str(&other.display()),
                            }
                        }
                        WordPart::Index { .. } | WordPart::CmdSubst(_) => {
                            return Err(ExecError::new(
                                "子集解释器不支持插值中的索引或命令替换",
                                Some(expr.span()),
                            ));
                        }
                    }
                }
                Ok(Value::Text(out))
            }
            Expr::CommandExpr(pipe, span) | Expr::InlineCommand(pipe, span) => {
                let stage = first_call_stage(pipe)?;
                let args = self.eval_args(&stage.args)?;
                self.sync_call(&stage.name, args, *span)
            }
        }
    }

    fn eval_binary(
        &self,
        l: &Value,
        op: &BinOp,
        r: &Value,
        span: Span,
    ) -> Result<Value, ExecError> {
        let num = |v: &Value| -> Result<i64, ExecError> {
            match v {
                Value::Int(i) => Ok(*i),
                other => Err(ExecError::new(
                    format!("算术需要 Int，实际是 {}", other.type_name()),
                    Some(span),
                )),
            }
        };
        Ok(match op {
            BinOp::Add => match (l, r) {
                (Value::Text(a), Value::Text(b)) => Value::Text(format!("{}{}", a, b)),
                _ => Value::Int(num(l)? + num(r)?),
            },
            BinOp::Sub => Value::Int(num(l)? - num(r)?),
            BinOp::Mul => Value::Int(num(l)? * num(r)?),
            BinOp::Div => {
                let a = num(l)?;
                let b = num(r)?;
                if b == 0 {
                    return Err(ExecError::new("整数除以零", Some(span)));
                }
                Value::Int(a / b)
            }
            BinOp::Mod => {
                let a = num(l)?;
                let b = num(r)?;
                if b == 0 {
                    return Err(ExecError::new("整数对零取模", Some(span)));
                }
                Value::Int(a % b)
            }
            BinOp::Eq => Value::Bool(l == r),
            BinOp::Ne => Value::Bool(l != r),
            BinOp::Lt => Value::Bool(num(l)? < num(r)?),
            BinOp::Gt => Value::Bool(num(l)? > num(r)?),
            BinOp::Le => Value::Bool(num(l)? <= num(r)?),
            BinOp::Ge => Value::Bool(num(l)? >= num(r)?),
            BinOp::And | BinOp::Or => unreachable!("短路已在前面处理"),
        })
    }

    fn eval_args(&mut self, args: &[Arg]) -> Result<Vec<Value>, ExecError> {
        let mut out = Vec::new();
        for arg in args {
            match arg {
                Arg::Word(w) => out.push(self.eval_word(w)?),
                Arg::Expr(e) => out.push(self.eval_in_current_frame(e)?),
                Arg::Spread(_) => {
                    return Err(ExecError::new(
                        "子集解释器不支持展开参数",
                        Some(arg_span(arg)),
                    ));
                }
            }
        }
        Ok(out)
    }

    fn eval_word(&self, w: &Word) -> Result<Value, ExecError> {
        // 裸标识符优先：解析器在 bare_ident 存在时也可能填充 literal，
        // 必须先按变量名解析，避免把标识符当成 Text 字面量。
        if let Some(name) = &w.bare_ident {
            return self
                .env_get(name)
                .ok_or_else(|| ExecError::new(format!("变量 '{}' 未定义", name), Some(w.span)));
        }
        if let Some(lit) = &w.literal {
            if let Ok(i) = lit.parse::<i64>() {
                return Ok(Value::Int(i));
            }
            return Ok(Value::Text(lit.clone()));
        }
        let mut text = String::new();
        for part in &w.parts {
            match part {
                WordPart::Lit { text: t, .. } => text.push_str(t),
                WordPart::Expand(var) => {
                    let v = self.env_get(&var.name).ok_or_else(|| {
                        ExecError::new(format!("变量 '{}' 未定义", var.name), Some(w.span))
                    })?;
                    text.push_str(&v.display());
                }
                WordPart::CmdSubst(_) => {
                    return Err(ExecError::new(
                        "子集解释器不支持参数内命令替换",
                        Some(w.span),
                    ));
                }
                WordPart::Index { .. } => {
                    return Err(ExecError::new("子集解释器不支持下标访问", Some(w.span)));
                }
            }
        }
        Ok(Value::Text(text))
    }

    /// 表达式内嵌调用：同步推入帧并跑到该帧结束（不进入单步）。
    fn sync_call(&mut self, name: &str, args: Vec<Value>, span: Span) -> Result<Value, ExecError> {
        let def = self.functions.get(name).cloned().ok_or_else(|| {
            ExecError::new(
                format!("未定义的函数 '{}'（子集解释器不支持外部命令）", name),
                Some(span),
            )
        })?;
        let caller_frame = self.frames.len().checked_sub(1).unwrap_or(0);
        self.push_user_frame(
            &def,
            args,
            Some(CallSite {
                caller_frame,
                slot: ReturnSlot::Discard,
            }),
        )?;
        // 跑到刚推入的帧结束。
        loop {
            if self.frames.len() <= caller_frame {
                break;
            }
            self.step(StepPolicy::Continue)?;
        }
        let value = self
            .frames
            .get(caller_frame)
            .and_then(|f| f.return_value.clone())
            .unwrap_or(Value::Null);
        Ok(value)
    }

    // ------------------------------------------------------------------
    // 调试会话查询接口
    // ------------------------------------------------------------------

    pub fn stack_trace(&self) -> Vec<FrameInfo> {
        // DAP 约定：stackFrames[0] 为最顶层（最近）帧；id 仍按底层帧索引映射。
        let mut frames: Vec<FrameInfo> = self
            .frames
            .iter()
            .enumerate()
            .map(|(i, f)| FrameInfo {
                id: i as i64 + 1,
                func: f.func.clone(),
                line: self.last_line,
                column: self.last_column,
            })
            .collect();
        frames.reverse();
        frames
    }

    pub fn locals(&self, frame_id: i64) -> Vec<(String, Value)> {
        let idx = (frame_id as usize).checked_sub(1);
        let Some(i) = idx else { return Vec::new() };
        self.frames
            .get(i)
            .map(|f| f.env.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default()
    }

    pub fn eval_on_frame(&self, _frame_id: i64, expr_src: &str) -> Result<Value, ExecError> {
        let src = expr_src.trim();
        if src.is_empty() {
            return Err(ExecError::new("空表达式", None));
        }
        // 先按整串做变量名查找。
        if let Some(v) = self.env_get(src) {
            return Ok(v);
        }
        // 顶层语句在 Mynux 语法下多被解析为命令行，无法直接拿到 AST 表达式；
        // 这里用一个最小的递归下降求值器处理变量 / 字面量 / 算术与比较表达式。
        let resolver = |s: &str| self.resolve_value(s);
        let mut ev = ExprEval::new(src, &resolver);
        let v = ev.parse_expr()?;
        ev.expect_eof()?;
        Ok(v)
    }

    fn resolve_value(&self, name: &str) -> Option<Value> {
        self.env_get(name)
    }
}

fn first_call_stage(pipe: &Pipeline) -> Result<&CommandStage, ExecError> {
    let Some(stage) = pipe.stages.first() else {
        return Err(ExecError::new("空管道", Some(pipe.span)));
    };
    Ok(stage)
}

fn arg_span(arg: &Arg) -> Span {
    match arg {
        Arg::Word(w) => w.span,
        Arg::Expr(e) => e.span(),
        Arg::Spread(e) => e.span(),
    }
}

fn stmt_span(stmt: &Stmt) -> Span {
    match stmt {
        Stmt::Let { span, .. }
        | Stmt::Const { span, .. }
        | Stmt::Set { span, .. }
        | Stmt::If { span, .. }
        | Stmt::While { span, .. }
        | Stmt::For { span, .. }
        | Stmt::Match { span, .. }
        | Stmt::Try { span, .. }
        | Stmt::Throw { span, .. }
        | Stmt::Return { span, .. }
        | Stmt::Break { span, .. }
        | Stmt::Continue { span, .. }
        | Stmt::Expr { span, .. }
        | Stmt::Command { span, .. } => *span,
        Stmt::Function(f) => f.span,
        Stmt::Class(c) => c.span,
        Stmt::Interface(i) => i.span,
        Stmt::Enum(e) => e.span,
        Stmt::TypeAlias(t) => t.span,
        Stmt::Module { span, .. } | Stmt::Import { span, .. } => *span,
    }
}

// ------------------------------------------------------------------
// evaluate 用最小表达式求值器（变量 / 字面量 / 算术 / 比较）
// ------------------------------------------------------------------

#[derive(Clone, Debug)]
enum ETok {
    Num(i64),
    Ident(String),
    Op(BinOp),
    LParen,
    RParen,
    Not,
    True,
    False,
    Null,
}

struct ExprEval<'a> {
    tokens: Vec<ETok>,
    pos: usize,
    resolve: &'a dyn Fn(&str) -> Option<Value>,
}

impl<'a> ExprEval<'a> {
    fn new(src: &str, resolve: &'a dyn Fn(&str) -> Option<Value>) -> Self {
        let tokens = tokenize_expr(src);
        Self {
            tokens,
            pos: 0,
            resolve,
        }
    }

    fn peek(&self) -> Option<&ETok> {
        self.tokens.get(self.pos)
    }

    fn bump(&mut self) -> Option<ETok> {
        let t = self.tokens.get(self.pos).cloned();
        if t.is_some() {
            self.pos += 1;
        }
        t
    }

    fn parse_expr(&mut self) -> Result<Value, ExecError> {
        self.parse_or()
    }

    fn expect_eof(&self) -> Result<(), ExecError> {
        if self.pos == self.tokens.len() {
            Ok(())
        } else {
            Err(ExecError::new("表达式后有多余内容", None))
        }
    }

    fn parse_or(&mut self) -> Result<Value, ExecError> {
        let mut left = self.parse_and()?;
        while matches!(self.peek(), Some(ETok::Ident(n)) if n == "or") {
            self.bump();
            let right = self.parse_and()?;
            let l = match left {
                Value::Bool(b) => b,
                other => {
                    return Err(ExecError::new(
                        format!("or 需要 Bool，实际是 {}", other.type_name()),
                        None,
                    ))
                }
            };
            left = Value::Bool(l || matches!(right, Value::Bool(true)));
        }
        Ok(left)
    }

    fn parse_and(&mut self) -> Result<Value, ExecError> {
        let mut left = self.parse_cmp()?;
        while matches!(self.peek(), Some(ETok::Ident(n)) if n == "and") {
            self.bump();
            let right = self.parse_cmp()?;
            let l = match left {
                Value::Bool(b) => b,
                other => {
                    return Err(ExecError::new(
                        format!("and 需要 Bool，实际是 {}", other.type_name()),
                        None,
                    ))
                }
            };
            left = Value::Bool(l && matches!(right, Value::Bool(true)));
        }
        Ok(left)
    }

    fn parse_cmp(&mut self) -> Result<Value, ExecError> {
        let mut left = self.parse_add()?;
        while let Some(ETok::Op(op)) = self.peek().cloned() {
            let is_cmp = matches!(
                op,
                BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge
            );
            if !is_cmp {
                break;
            }
            self.bump();
            let right = self.parse_add()?;
            left = bin_values(&left, &op, &right)?;
        }
        Ok(left)
    }

    fn parse_add(&mut self) -> Result<Value, ExecError> {
        let mut left = self.parse_mul()?;
        while let Some(ETok::Op(op)) = self.peek().cloned() {
            if !matches!(op, BinOp::Add | BinOp::Sub) {
                break;
            }
            self.bump();
            let right = self.parse_mul()?;
            left = bin_values(&left, &op, &right)?;
        }
        Ok(left)
    }

    fn parse_mul(&mut self) -> Result<Value, ExecError> {
        let mut left = self.parse_unary()?;
        while let Some(ETok::Op(op)) = self.peek().cloned() {
            if !matches!(op, BinOp::Mul | BinOp::Div | BinOp::Mod) {
                break;
            }
            self.bump();
            let right = self.parse_unary()?;
            left = bin_values(&left, &op, &right)?;
        }
        Ok(left)
    }

    fn parse_unary(&mut self) -> Result<Value, ExecError> {
        match self.peek() {
            Some(ETok::Not) => {
                self.bump();
                let v = self.parse_unary()?;
                match v {
                    Value::Bool(b) => Ok(Value::Bool(!b)),
                    other => Err(ExecError::new(
                        format!("! 需要 Bool，实际是 {}", other.type_name()),
                        None,
                    )),
                }
            }
            Some(ETok::Op(BinOp::Sub)) => {
                self.bump();
                let v = self.parse_unary()?;
                match v {
                    Value::Int(i) => Ok(Value::Int(-i)),
                    other => Err(ExecError::new(
                        format!("负号需要 Int，实际是 {}", other.type_name()),
                        None,
                    )),
                }
            }
            _ => self.parse_primary(),
        }
    }

    fn parse_primary(&mut self) -> Result<Value, ExecError> {
        match self.bump() {
            Some(ETok::Num(i)) => Ok(Value::Int(i)),
            Some(ETok::True) => Ok(Value::Bool(true)),
            Some(ETok::False) => Ok(Value::Bool(false)),
            Some(ETok::Null) => Ok(Value::Null),
            Some(ETok::Ident(n)) => (self.resolve)(&n)
                .ok_or_else(|| ExecError::new(format!("变量 '{}' 未定义", n), None)),
            Some(ETok::LParen) => {
                let v = self.parse_expr()?;
                match self.bump() {
                    Some(ETok::RParen) => Ok(v),
                    _ => Err(ExecError::new("缺少右括号", None)),
                }
            }
            other => Err(ExecError::new(
                format!("无法识别的表达式片段 {:?}", other),
                None,
            )),
        }
    }
}

fn bin_values(l: &Value, op: &BinOp, r: &Value) -> Result<Value, ExecError> {
    let span = Span {
        start: 0,
        end: 0,
        line: 1,
        col: 1,
    };
    let num = |v: &Value| -> Result<i64, ExecError> {
        match v {
            Value::Int(i) => Ok(*i),
            other => Err(ExecError::new(
                format!("算术需要 Int，实际是 {}", other.type_name()),
                Some(span),
            )),
        }
    };
    Ok(match op {
        BinOp::Add => match (l, r) {
            (Value::Text(a), Value::Text(b)) => Value::Text(format!("{}{}", a, b)),
            _ => Value::Int(num(l)? + num(r)?),
        },
        BinOp::Sub => Value::Int(num(l)? - num(r)?),
        BinOp::Mul => Value::Int(num(l)? * num(r)?),
        BinOp::Div => {
            let a = num(l)?;
            let b = num(r)?;
            if b == 0 {
                return Err(ExecError::new("整数除以零", Some(span)));
            }
            Value::Int(a / b)
        }
        BinOp::Mod => {
            let a = num(l)?;
            let b = num(r)?;
            if b == 0 {
                return Err(ExecError::new("整数对零取模", Some(span)));
            }
            Value::Int(a % b)
        }
        BinOp::Eq => Value::Bool(l == r),
        BinOp::Ne => Value::Bool(l != r),
        BinOp::Lt => Value::Bool(num(l)? < num(r)?),
        BinOp::Gt => Value::Bool(num(l)? > num(r)?),
        BinOp::Le => Value::Bool(num(l)? <= num(r)?),
        BinOp::Ge => Value::Bool(num(l)? >= num(r)?),
        BinOp::And | BinOp::Or => unreachable!("and/or 在优先级层短路处理"),
    })
}

fn tokenize_expr(src: &str) -> Vec<ETok> {
    let chars: Vec<char> = src.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        match c {
            '(' => {
                out.push(ETok::LParen);
                i += 1;
            }
            ')' => {
                out.push(ETok::RParen);
                i += 1;
            }
            '!' => {
                if i + 1 < chars.len() && chars[i + 1] == '=' {
                    out.push(ETok::Op(BinOp::Ne));
                    i += 2;
                } else {
                    out.push(ETok::Not);
                    i += 1;
                }
            }
            '+' => {
                out.push(ETok::Op(BinOp::Add));
                i += 1;
            }
            '-' => {
                out.push(ETok::Op(BinOp::Sub));
                i += 1;
            }
            '*' => {
                out.push(ETok::Op(BinOp::Mul));
                i += 1;
            }
            '/' => {
                out.push(ETok::Op(BinOp::Div));
                i += 1;
            }
            '%' => {
                out.push(ETok::Op(BinOp::Mod));
                i += 1;
            }
            '=' => {
                if i + 1 < chars.len() && chars[i + 1] == '=' {
                    out.push(ETok::Op(BinOp::Eq));
                    i += 2;
                } else {
                    out.push(ETok::Op(BinOp::Eq));
                    i += 1;
                }
            }
            '<' => {
                if i + 1 < chars.len() && chars[i + 1] == '=' {
                    out.push(ETok::Op(BinOp::Le));
                    i += 2;
                } else {
                    out.push(ETok::Op(BinOp::Lt));
                    i += 1;
                }
            }
            '>' => {
                if i + 1 < chars.len() && chars[i + 1] == '=' {
                    out.push(ETok::Op(BinOp::Ge));
                    i += 2;
                } else {
                    out.push(ETok::Op(BinOp::Gt));
                    i += 1;
                }
            }
            _ if c.is_ascii_digit() => {
                let start = i;
                while i < chars.len() && chars[i].is_ascii_digit() {
                    i += 1;
                }
                let text: String = chars[start..i].iter().collect();
                let n: i64 = text.parse().unwrap_or(0);
                out.push(ETok::Num(n));
            }
            _ if c.is_alphabetic() || c == '_' => {
                let start = i;
                while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                    i += 1;
                }
                let text: String = chars[start..i].iter().collect();
                match text.as_str() {
                    "true" => out.push(ETok::True),
                    "false" => out.push(ETok::False),
                    "null" => out.push(ETok::Null),
                    _ => out.push(ETok::Ident(text)),
                }
            }
            _ => i += 1,
        }
    }
    out
}

fn stmt_kind(stmt: &Stmt) -> &'static str {
    match stmt {
        Stmt::Let { .. } => "let",
        Stmt::Const { .. } => "const",
        Stmt::Set { .. } => "set",
        Stmt::Function(_) => "function",
        Stmt::Class(_) => "class",
        Stmt::Interface(_) => "interface",
        Stmt::Enum(_) => "enum",
        Stmt::TypeAlias(_) => "type alias",
        Stmt::If { .. } => "if",
        Stmt::For { .. } => "for",
        Stmt::While { .. } => "while",
        Stmt::Match { .. } => "match",
        Stmt::Try { .. } => "try",
        Stmt::Throw { .. } => "throw",
        Stmt::Return { .. } => "return",
        Stmt::Break { .. } => "break",
        Stmt::Continue { .. } => "continue",
        Stmt::Module { .. } => "module",
        Stmt::Import { .. } => "import",
        Stmt::Expr { .. } => "expr",
        Stmt::Command { .. } => "command",
    }
}
