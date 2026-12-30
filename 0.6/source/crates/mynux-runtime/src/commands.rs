//! Command execution: PATH resolution, pipelines, redirections, capture/run,
//! background jobs and the 0.2 builtin commands.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::rc::Rc;
use std::thread;

use mynux_ast::*;
use mynux_resolver::{find_system_shell, is_builtin, is_shell_builtin_name, PathIndex};

use crate::diagnostics::ErrorCategory;
use crate::error::{Diagnostic, RuntimeError};
use crate::eval::{arg_as_int, trim_command_output};
use crate::glob::{glob_expand, has_glob_meta};
use crate::stdmod::{is_std_module, std_module_exports};
use crate::value::*;
use crate::Runtime;

#[derive(Clone)]
pub struct CmdArg {
    pub value: Value,
    pub bare_ident: Option<String>,
    pub bare_number: Option<NumberKind>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NumberKind {
    Int,
    Float,
}

impl CmdArg {
    pub fn value(value: Value) -> Self {
        Self {
            value,
            bare_ident: None,
            bare_number: None,
        }
    }
    pub fn text(s: impl Into<String>) -> Self {
        Self {
            value: Value::text(s),
            bare_ident: None,
            bare_number: None,
        }
    }
}

/// Numeric literal tokens stay as text for external commands (preserving
/// spelling such as `007`), but become Int/Float values when passed to
/// Mynux user functions, constructors, methods and native std functions.
pub(crate) fn normalize_call_args(args: Vec<CmdArg>) -> Vec<CmdArg> {
    args.into_iter()
        .map(|mut a| {
            if let (Some(kind), Value::Text(t)) = (a.bare_number, &a.value) {
                match kind {
                    NumberKind::Int => {
                        if let Ok(i) = t.parse::<i64>() {
                            a.value = Value::Int(i);
                        }
                    }
                    NumberKind::Float => {
                        if let Ok(f) = t.parse::<f64>() {
                            a.value = Value::Float(f);
                        }
                    }
                }
            }
            // A bare `true` / `false` / `null` word stays Text at the command
            // layer (so `echo true` prints `true`), but a Mynux call receives
            // the real Bool / Null value: otherwise `collections.map "k" false`
            // produced `{"k":"false"}`.
            if a.bare_ident.is_some() {
                if let Value::Text(t) = &a.value {
                    a.value = match t.as_str() {
                        "true" => Value::Bool(true),
                        "false" => Value::Bool(false),
                        "null" => Value::Null,
                        _ => a.value.clone(),
                    };
                }
            }
            a.bare_number = None;
            a
        })
        .collect()
}

/// Resolve a bare command word against the caller environment when it is used
/// as an argument to a standard-library callable.  External commands, shell
/// builtins and untyped user functions keep their shell spelling, while
/// `std.*` receives the value bound to `let items ...` instead of literal text.
fn resolve_callable_args(args: Vec<CmdArg>, env: &Env) -> Vec<CmdArg> {
    args.into_iter()
        .map(|mut arg| {
            if let (Some(name), Value::Text(_)) = (&arg.bare_ident, &arg.value) {
                if let Some(value) = env_get(env, name) {
                    arg.value = value;
                }
            }
            arg
        })
        .collect()
}

#[derive(Clone, Debug, Default)]
pub struct CommandOutcome {
    pub code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub last_value: Option<Value>,
    /// Command-not-found error already routed through a stage redirect.
    /// Keeping it on the outcome preserves POSIX 127 chain semantics without
    /// emitting a duplicate diagnostic to the parent stderr.
    pub unresolved: Option<RuntimeError>,
}

#[derive(Clone)]
enum InternalCall {
    Value(Value),
    Function(Rc<FunctionValue>),
    Class(Rc<ClassValue>),
    Method {
        receiver: Value,
        method: String,
    },
    ModuleMember {
        module: String,
        member: String,
        value: Value,
    },
    Native(Rc<NativeValue>),
}

#[derive(Clone)]
enum StageKind {
    Builtin(String),
    Internal(InternalCall),
    External(ExternalInfo),
    /// Standalone `NAME=value` shell assignment with no command name.
    EnvAssign,
    /// Unresolved command with an explicit stderr redirect.
    Missing(String),
}

#[derive(Clone)]
enum ExternalInfo {
    Program { program: PathBuf },
    ShellString,
    ShellBuiltin { name: String },
}

enum FdTarget {
    InheritIn,
    InheritOut,
    InheritErr,
    Null,
    Read(os_pipe::PipeReader),
    Write(os_pipe::PipeWriter),
    File(File),
}

impl FdTarget {
    fn into_stdio(self, is_stderr: bool) -> Stdio {
        match self {
            FdTarget::InheritOut => {
                if is_stderr {
                    // `2>&1` or `2> /dev/stdout`: stderr must point at the
                    // parent's stdout, not the parent's stderr.
                    match duplicate_parent_stdout() {
                        Ok(s) => s,
                        Err(_) => Stdio::inherit(),
                    }
                } else {
                    Stdio::inherit()
                }
            }
            FdTarget::InheritErr => {
                if is_stderr {
                    Stdio::inherit()
                } else {
                    // `> /dev/stderr`: stdout must point at the parent's
                    // stderr, preserving fd 2 rather than opening CONOUT$.
                    match duplicate_parent_stderr() {
                        Ok(s) => s,
                        Err(_) => Stdio::inherit(),
                    }
                }
            }
            FdTarget::InheritIn => Stdio::inherit(),
            FdTarget::Null => Stdio::null(),
            FdTarget::Read(r) => Stdio::from(r),
            FdTarget::Write(w) => Stdio::from(w),
            FdTarget::File(f) => Stdio::from(f),
        }
    }

    fn clone_for_dup(&self) -> Result<FdTarget, RuntimeError> {
        match self {
            FdTarget::InheritOut => Ok(FdTarget::InheritOut),
            FdTarget::InheritErr => Ok(FdTarget::InheritErr),
            FdTarget::Null => Ok(FdTarget::Null),
            FdTarget::Write(w) => w
                .try_clone()
                .map(FdTarget::Write)
                .map_err(|e| RuntimeError::with_code(format!("复制管道句柄失败: {}", e), 1)),
            FdTarget::File(f) => f
                .try_clone()
                .map(FdTarget::File)
                .map_err(|e| RuntimeError::with_code(format!("复制文件句柄失败: {}", e), 1)),
            _ => Err(RuntimeError::new("无效的 2>&1 重定向目标")),
        }
    }

    fn take_input_bytes(self) -> Result<Option<Vec<u8>>, RuntimeError> {
        match self {
            FdTarget::Read(mut r) => {
                let mut buf = Vec::new();
                r.read_to_end(&mut buf)
                    .map_err(|e| RuntimeError::new(format!("读取管道失败: {}", e)))?;
                Ok(Some(buf))
            }
            FdTarget::File(mut f) => {
                let mut buf = Vec::new();
                f.read_to_end(&mut buf)
                    .map_err(|e| RuntimeError::new(format!("读取输入文件失败: {}", e)))?;
                Ok(Some(buf))
            }
            _ => Ok(None),
        }
    }
}

#[derive(Clone, Debug)]
enum RedirSpec {
    Out(String),
    Append(String),
    In(String),
    Err(String),
    ErrAppend(String),
    ErrToOut,
}

struct InternalResult {
    out: Vec<u8>,
    err: Vec<u8>,
    code: i32,
    value: Option<Value>,
}

impl Runtime {
    // ------------------------------------------------------------------
    // command-line and pipeline entry points
    // ------------------------------------------------------------------

    pub(crate) fn execute_command_line(
        &mut self,
        line: &CommandLine,
        env: &Env,
    ) -> Result<(), RuntimeError> {
        let mut last_code = self.session.last_status;
        // An unresolved command (POSIX 127) is held while the chain continues so
        // a later `||` branch can rescue it; if the statement ends without a
        // successful rescue, the held error propagates and keeps exit 127.
        let mut pending_err: Option<RuntimeError> = None;
        for item in &line.items {
            let run = match item.op {
                ChainOp::First | ChainOp::Always => true,
                ChainOp::And => last_code == 0,
                ChainOp::Or => last_code != 0,
            };
            if !run {
                continue;
            }
            // Delay a command-not-found diagnostic until we know whether the
            // chain will rescue it with `||`.  This avoids printing the same
            // first line once at resolution time and once again when the
            // uncaught CommandError is rendered, while still preserving the
            // shell diagnostic when a later branch actually runs.
            if let Some(previous) = pending_err.take() {
                self.emit_err(&format!("{}\n", previous.message));
            }
            if item.background {
                let _job = self.spawn_background_pipeline(&item.pipeline, env)?;
                self.session.last_status = 0;
                last_code = 0;
                continue;
            }
            let outcome = match self.execute_pipeline_mode(&item.pipeline, false, env) {
                Ok(o) => {
                    // A successful stage clears any earlier unresolved command.
                    pending_err = o.unresolved.clone();
                    o
                }
                Err(e) => {
                    // Command resolution failure (127) continues through the
                    // chain so `||` can rescue it.  Other runtime/type errors
                    // still propagate and abort the statement.
                    let is_notfound = e
                        .diag
                        .as_ref()
                        .map(|d| d.category == ErrorCategory::CommandError)
                        .unwrap_or(false);
                    if !is_notfound {
                        return Err(e);
                    }
                    let code = e.code as i32;
                    let stderr = e.message.as_bytes().to_vec();
                    pending_err = Some(e);
                    CommandOutcome {
                        code,
                        stdout: Vec::new(),
                        stderr,
                        last_value: None,
                        unresolved: None,
                    }
                }
            };
            self.session.last_status = outcome.code;
            last_code = outcome.code;
            if item.pipeline.mode == CaptureMode::Capture && outcome.code != 0 {
                return Err(self.command_error_from_outcome(&item.pipeline, &outcome));
            }
            if self.pending_exit.is_some() {
                break;
            }
        }
        if let Some(e) = pending_err {
            if last_code != 0 {
                return Err(e);
            }
        }
        Ok(())
    }

    pub(crate) fn execute_command_line_capture(
        &mut self,
        line: &CommandLine,
        env: &Env,
    ) -> Result<CommandOutcome, RuntimeError> {
        // Command substitution / $() behaves like a subshell: `exit` must not
        // terminate the enclosing script, and cd/export changes inside it do
        // not leak into the parent Session.  Exit status is still updated.
        let saved_pending = self.pending_exit.take();
        let saved_cwd = self.session.cwd.clone();
        let saved_env = self.session.env.clone();
        let saved_stack = self.diag_snapshot();
        let result = (|| -> Result<CommandOutcome, RuntimeError> {
            let mut last_code = 0;
            let mut all_out: Vec<u8> = Vec::new();
            let mut all_err: Vec<u8> = Vec::new();
            let mut last_value = None;
            let mut unresolved = None;
            let mut ran_any = false;
            for item in &line.items {
                let run = match item.op {
                    ChainOp::First | ChainOp::Always => true,
                    ChainOp::And => last_code == 0,
                    ChainOp::Or => last_code != 0,
                };
                if !run {
                    continue;
                }
                ran_any = true;
                if item.background {
                    let _ = self.spawn_background_pipeline(&item.pipeline, env)?;
                    self.session.last_status = 0;
                    last_code = 0;
                    continue;
                }
                let outcome = self.execute_pipeline_override(
                    &item.pipeline,
                    false,
                    Some(CaptureMode::Capture),
                    env,
                )?;
                self.session.last_status = outcome.code;
                last_code = outcome.code;
                all_out.extend_from_slice(&outcome.stdout);
                all_err.extend_from_slice(&outcome.stderr);
                last_value = outcome.last_value;
                unresolved = outcome.unresolved.clone();
                if self.pending_exit.is_some() {
                    break;
                }
            }
            let code = if ran_any { last_code } else { 0 };
            Ok(CommandOutcome {
                code,
                stdout: all_out,
                stderr: all_err,
                last_value,
                unresolved,
            })
        })();
        self.pending_exit = saved_pending;
        self.session.cwd = saved_cwd;
        self.session.env = saved_env;
        self.diag_restore(saved_stack);
        result
    }

    pub(crate) fn execute_pipeline_mode(
        &mut self,
        pipeline: &Pipeline,
        background: bool,
        env: &Env,
    ) -> Result<CommandOutcome, RuntimeError> {
        self.execute_pipeline_override(pipeline, background, None, env)
    }

    pub(crate) fn capture_text_from_pipeline(
        &mut self,
        pipe: &Pipeline,
        env: &Env,
    ) -> Result<String, RuntimeError> {
        let saved_pending = self.pending_exit.take();
        let saved_cwd = self.session.cwd.clone();
        let saved_env = self.session.env.clone();
        let saved_stack = self.diag_snapshot();
        let outcome_res =
            self.execute_pipeline_override(pipe, false, Some(CaptureMode::Capture), env);
        self.pending_exit = saved_pending;
        self.session.cwd = saved_cwd;
        self.session.env = saved_env;
        self.diag_restore(saved_stack);
        let outcome = outcome_res?;
        self.session.last_status = outcome.code;
        if outcome.code != 0 {
            return Err(self.command_error_from_outcome(pipe, &outcome));
        }
        Ok(trim_command_output(&outcome.stdout))
    }

    pub(crate) fn run_result_from_pipeline(
        &mut self,
        pipe: &Pipeline,
        env: &Env,
    ) -> Result<Value, RuntimeError> {
        let saved_pending = self.pending_exit.take();
        let saved_cwd = self.session.cwd.clone();
        let saved_env = self.session.env.clone();
        let saved_stack = self.diag_snapshot();
        let outcome_res = self.execute_pipeline_override(pipe, false, Some(CaptureMode::Run), env);
        self.pending_exit = saved_pending;
        self.session.cwd = saved_cwd;
        self.session.env = saved_env;
        self.diag_restore(saved_stack);
        // For CaptureMode::Run, always return ProcessResult even for non-zero exit codes
        let outcome = match outcome_res {
            Ok(o) => o,
            Err(e) => {
                // Convert CommandError to ProcessResult
                // Extract code from error if possible, default to 1
                let code = if let Some(diag) = e.diagnostic() {
                    if diag.category == ErrorCategory::CommandError {
                        e.code
                    } else {
                        1
                    }
                } else {
                    1
                };
                CommandOutcome {
                    code: if code > (i64::MAX as i32).into() {
                        i32::MAX
                    } else {
                        code as i32
                    },
                    stdout: Vec::new(),
                    stderr: e.message.as_bytes().to_vec(),
                    last_value: None,
                    unresolved: None,
                }
            }
        };
        self.session.last_status = outcome.code;
        Ok(Value::ProcessResult(Rc::new(ProcessResultValue {
            code: outcome.code as i64,
            stdout: crate::session::decode_child_output(&outcome.stdout),
            stderr: crate::session::decode_child_output(&outcome.stderr),
        })))
    }

    fn has_stderr_redirect(stage: &CommandStage) -> bool {
        stage.redirects.iter().any(|r| {
            matches!(
                r,
                Redirect::Err(_, _) | Redirect::ErrAppend(_, _) | Redirect::ErrToOut(_)
            )
        })
    }

    fn command_error_from_outcome(
        &self,
        pipe: &Pipeline,
        outcome: &CommandOutcome,
    ) -> RuntimeError {
        let cmd = pipe
            .stages
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>()
            .join(" | ");
        let detail = crate::session::decode_child_output(&outcome.stderr);
        let detail = detail.trim();
        let msg = if detail.is_empty() {
            format!("命令 '{}' 退出码 {}", cmd, outcome.code)
        } else {
            format!("命令 '{}' 退出码 {}：{}", cmd, outcome.code, detail)
        };
        RuntimeError::command_error(msg, outcome.code as i64)
    }

    // ------------------------------------------------------------------
    // pipeline executor
    // ------------------------------------------------------------------

    fn execute_pipeline_override(
        &mut self,
        pipeline: &Pipeline,
        background: bool,
        force_mode: Option<CaptureMode>,
        env: &Env,
    ) -> Result<CommandOutcome, RuntimeError> {
        let mode = force_mode.unwrap_or(pipeline.mode);
        let stages = &pipeline.stages;
        if stages.is_empty() {
            return Err(RuntimeError::new("内部错误：空管道"));
        }
        // Classify and evaluate redirects before creating any OS pipe.
        let mut kinds: Vec<StageKind> = Vec::with_capacity(stages.len());
        let mut redir_sets: Vec<Vec<RedirSpec>> = Vec::with_capacity(stages.len());
        for stage in stages {
            let kind = self.classify_stage(stage, env)?;
            let redirs = self.eval_redirects(&stage.redirects, env)?;
            kinds.push(kind);
            redir_sets.push(redirs);
        }
        let n = stages.len();
        let auto_capture = mode != CaptureMode::None || (!self.io_stack.is_empty() && !background);
        // A pipeline that only contains internal/builtin stages never needs an
        // OS capture pipe: its output is already collected in the per-stage
        // io_stack.  Allocating pipes for such pipelines keeps their descriptors
        // open for the whole ancestor chain, which exhausts the FD table under
        // deep recursion (EMFILE, os error 24).  Inter-stage pipes are still
        // needed when more than one stage must feed the next.
        let has_external = kinds.iter().any(|k| matches!(k, StageKind::External(_)));
        let capture_enabled = auto_capture && (has_external || n > 1);

        let mut inter_r: Vec<Option<os_pipe::PipeReader>> = Vec::new();
        let mut inter_w: Vec<Option<os_pipe::PipeWriter>> = Vec::new();
        for _ in 0..n.saturating_sub(1) {
            let (r, w) =
                os_pipe::pipe().map_err(|e| RuntimeError::new(format!("创建管道失败: {}", e)))?;
            inter_r.push(Some(r));
            inter_w.push(Some(w));
        }
        let mut cap_out_r = None;
        let mut cap_out_w = None;
        let mut cap_err_r = None;
        let mut cap_err_w = None;
        if capture_enabled {
            let (r, w) = os_pipe::pipe()
                .map_err(|e| RuntimeError::new(format!("创建捕获管道失败: {}", e)))?;
            cap_out_r = Some(r);
            cap_out_w = Some(w);
            let (r2, w2) = os_pipe::pipe()
                .map_err(|e| RuntimeError::new(format!("创建错误捕获管道失败: {}", e)))?;
            cap_err_r = Some(r2);
            cap_err_w = Some(w2);
        }
        // Directly collected internal/builtin output when no capture pipe exists.
        let mut direct_out: Vec<u8> = Vec::new();
        let mut direct_err: Vec<u8> = Vec::new();
        // Output targets that write through the surrounding io_stack / real
        // stdout are deferred to the outcome step, so their bytes are collected
        // into `direct_out/err` instead of bypassing the capture context.
        let deferrable = |t: &FdTarget| {
            matches!(
                t,
                FdTarget::InheritIn | FdTarget::InheritOut | FdTarget::InheritErr
            )
        };
        let out_reader = cap_out_r.map(|mut r| {
            thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = r.read_to_end(&mut buf);
                buf
            })
        });
        let err_reader = cap_err_r.map(|mut r| {
            thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = r.read_to_end(&mut buf);
                buf
            })
        });

        let mut writer_threads: Vec<thread::JoinHandle<()>> = Vec::new();
        let mut children: Vec<(usize, Child)> = Vec::new();
        let mut codes: Vec<Option<i32>> = vec![None; n];
        let mut last_value: Option<Value> = None;
        let mut missing_error: Option<RuntimeError> = None;

        let mut loop_err: Option<RuntimeError> = None;
        for i in 0..n {
            let stage = &stages[i];
            let kind = kinds[i].clone();
            // targets
            let mut stdin_t = if i > 0 {
                FdTarget::Read(inter_r[i - 1].take().unwrap())
            } else if background {
                FdTarget::Null
            } else {
                FdTarget::InheritIn
            };
            let mut stdout_t = if i < n - 1 {
                FdTarget::Write(inter_w[i].take().unwrap())
            } else if let Some(w) = cap_out_w.take() {
                FdTarget::Write(w)
            } else {
                FdTarget::InheritOut
            };
            let mut stderr_t = if let Some(w) = &cap_err_w {
                match w.try_clone() {
                    Ok(c) => FdTarget::Write(c),
                    Err(e) => {
                        loop_err = Some(RuntimeError::new(format!("复制捕获管道失败: {}", e)));
                        break;
                    }
                }
            } else {
                FdTarget::InheritErr
            };
            // apply redirects in source order
            let mut redir_failed = None;
            for redir in &redir_sets[i] {
                match redir {
                    RedirSpec::Out(path) => {
                        match self.open_output_target(path, false, &stdout_t, &stderr_t) {
                            Ok(t) => stdout_t = t,
                            Err(e) => {
                                redir_failed = Some(e);
                                break;
                            }
                        }
                    }
                    RedirSpec::Append(path) => {
                        match self.open_output_target(path, true, &stdout_t, &stderr_t) {
                            Ok(t) => stdout_t = t,
                            Err(e) => {
                                redir_failed = Some(e);
                                break;
                            }
                        }
                    }
                    RedirSpec::Err(path) => {
                        match self.open_output_target(path, false, &stdout_t, &stderr_t) {
                            Ok(t) => stderr_t = t,
                            Err(e) => {
                                redir_failed = Some(e);
                                break;
                            }
                        }
                    }
                    RedirSpec::ErrAppend(path) => {
                        match self.open_output_target(path, true, &stdout_t, &stderr_t) {
                            Ok(t) => stderr_t = t,
                            Err(e) => {
                                redir_failed = Some(e);
                                break;
                            }
                        }
                    }
                    RedirSpec::In(path) => {
                        let p = self.session.resolve_path(path);
                        match File::open(&p) {
                            Ok(f) => stdin_t = FdTarget::File(f),
                            Err(e) => {
                                redir_failed = Some(RuntimeError::new(format!(
                                    "无法打开输入文件 '{}': {}",
                                    p.display(),
                                    e
                                )));
                                break;
                            }
                        }
                    }
                    RedirSpec::ErrToOut => match stdout_t.clone_for_dup() {
                        Ok(t) => stderr_t = t,
                        Err(e) => {
                            redir_failed = Some(e);
                            break;
                        }
                    },
                }
            }
            if let Some(e) = redir_failed {
                loop_err = Some(e);
                break;
            }

            match kind {
                StageKind::External(info) => {
                    let spec = match self.build_external_spec(stage, &info, env) {
                        Ok(s) => s,
                        Err(e) => {
                            loop_err = Some(e);
                            break;
                        }
                    };
                    let child_res = mynux_command::spawn_external(
                        &spec,
                        stdin_t.into_stdio(false),
                        stdout_t.into_stdio(false),
                        stderr_t.into_stdio(true),
                    );
                    match child_res {
                        Ok(child) => {
                            children.push((i, child));
                        }
                        Err(e) => {
                            loop_err = Some(RuntimeError::with_code(
                                format!("启动命令 '{}' 失败: {}", stage.name, e),
                                126,
                            ));
                            break;
                        }
                    }
                }
                StageKind::Builtin(name) => {
                    let input = match stdin_t.take_input_bytes() {
                        Ok(b) => b,
                        Err(e) => {
                            loop_err = Some(e);
                            break;
                        }
                    };
                    let res = self.run_internal_stage_builtin(&name, stage, input, env);
                    match res {
                        Ok(ir) => {
                            codes[i] = Some(ir.code);
                            if i == n - 1 {
                                last_value = ir.value;
                            }
                            if deferrable(&stdout_t) {
                                if matches!(&stdout_t, FdTarget::InheritErr) {
                                    direct_err.extend_from_slice(&ir.out);
                                } else {
                                    direct_out.extend_from_slice(&ir.out);
                                }
                            } else {
                                match distribute_target(stdout_t, ir.out, false) {
                                    Ok(Some(h)) => writer_threads.push(h),
                                    Ok(None) => {}
                                    Err(e) => {
                                        loop_err = Some(e);
                                        break;
                                    }
                                }
                            }
                            if deferrable(&stderr_t) {
                                direct_err.extend_from_slice(&ir.err);
                            } else {
                                match distribute_target(stderr_t, ir.err, true) {
                                    Ok(Some(h)) => writer_threads.push(h),
                                    Ok(None) => {}
                                    Err(e) => {
                                        loop_err = Some(e);
                                        break;
                                    }
                                }
                            }
                        }
                        Err(e) => {
                            loop_err = Some(e);
                            break;
                        }
                    }
                }
                StageKind::Internal(call) => {
                    let input = match stdin_t.take_input_bytes() {
                        Ok(b) => b,
                        Err(e) => {
                            loop_err = Some(e);
                            break;
                        }
                    };
                    let res = self.run_internal_stage_call(&call, stage, input, env);
                    match res {
                        Ok(ir) => {
                            codes[i] = Some(ir.code);
                            if i == n - 1 {
                                last_value = ir.value;
                            }
                            if deferrable(&stdout_t) {
                                if matches!(&stdout_t, FdTarget::InheritErr) {
                                    direct_err.extend_from_slice(&ir.out);
                                } else {
                                    direct_out.extend_from_slice(&ir.out);
                                }
                            } else {
                                match distribute_target(stdout_t, ir.out, false) {
                                    Ok(Some(h)) => writer_threads.push(h),
                                    Ok(None) => {}
                                    Err(e) => {
                                        loop_err = Some(e);
                                        break;
                                    }
                                }
                            }
                            if deferrable(&stderr_t) {
                                direct_err.extend_from_slice(&ir.err);
                            } else {
                                match distribute_target(stderr_t, ir.err, true) {
                                    Ok(Some(h)) => writer_threads.push(h),
                                    Ok(None) => {}
                                    Err(e) => {
                                        loop_err = Some(e);
                                        break;
                                    }
                                }
                            }
                        }
                        Err(e) => {
                            loop_err = Some(e);
                            break;
                        }
                    }
                }
                StageKind::EnvAssign => {
                    let mut applied = true;
                    for assign in &stage.env_prefix {
                        match self.eval_arg_word_no_glob(&assign.value, env) {
                            Ok(val) => {
                                if env_get(env, &assign.name).is_some() {
                                    if let Err(e) =
                                        env_assign(env, &assign.name, Value::text(val.clone()))
                                    {
                                        loop_err = Some(e);
                                        applied = false;
                                        break;
                                    }
                                } else if let Err(e) = env_define(
                                    env,
                                    &assign.name,
                                    Value::text(val.clone()),
                                    true,
                                    true,
                                    BindingKind::Let,
                                    None,
                                ) {
                                    loop_err = Some(e);
                                    applied = false;
                                    break;
                                }
                                self.session.env_set(&assign.name, val);
                            }
                            Err(e) => {
                                loop_err = Some(e);
                                applied = false;
                                break;
                            }
                        }
                    }
                    if applied {
                        codes[i] = Some(0);
                        if i == n - 1 {
                            last_value = None;
                        }
                    }
                }
                StageKind::Missing(name) => {
                    let err = self.command_not_found(&name);
                    let mut bytes = err.message.as_bytes().to_vec();
                    bytes.push(b'\n');
                    codes[i] = Some(127);
                    if deferrable(&stderr_t) {
                        direct_err.extend_from_slice(&bytes);
                    } else {
                        match distribute_target(stderr_t, bytes, true) {
                            Ok(Some(h)) => writer_threads.push(h),
                            Ok(None) => {}
                            Err(e) => {
                                loop_err = Some(e);
                                break;
                            }
                        }
                    }
                    last_value = None;
                    missing_error = Some(err);
                }
            }
        }

        if let Some(e) = loop_err {
            for (_, mut c) in children {
                let _ = c.kill();
                let _ = c.wait();
            }
            return Err(e);
        }

        // Release the parent's write end of capture pipes so reader threads can
        // observe EOF after all children exit (otherwise wait/join would hang).
        drop(cap_err_w);
        drop(cap_out_w);
        for w in inter_w.iter_mut() {
            let _ = w.take();
        }
        for r in inter_r.iter_mut() {
            let _ = r.take();
        }

        if background {
            let last_pid = children.last().map(|(_, c)| c.id()).unwrap_or(0);
            let bg_children: Vec<Child> = children.into_iter().map(|(_, c)| c).collect();
            let job = if bg_children.is_empty() {
                JobState {
                    id: 0,
                    pid: 0,
                    children: Vec::new(),
                    status: "done".into(),
                    code: Some(0),
                }
            } else {
                JobState {
                    id: 0,
                    pid: last_pid,
                    children: bg_children,
                    status: "running".into(),
                    code: None,
                }
            };
            let rc = self.session.allocate_job(job);
            let _ = rc;
            self.session.last_status = 0;
            return Ok(CommandOutcome {
                code: 0,
                ..Default::default()
            });
        }

        // wait for external children
        for (idx, mut child) in children {
            let st = child
                .wait()
                .map_err(|e| RuntimeError::new(format!("等待子进程失败: {}", e)))?;
            codes[idx] = Some(mynux_command::exit_code(st));
        }
        for h in writer_threads {
            let _ = h.join();
        }
        let out_bytes = if capture_enabled {
            out_reader.and_then(|h| h.join().ok()).unwrap_or_default()
        } else {
            direct_out
        };
        let err_bytes = if capture_enabled {
            err_reader.and_then(|h| h.join().ok()).unwrap_or_default()
        } else {
            direct_err
        };
        let code = codes[n - 1].unwrap_or(1);
        self.session.last_status = code;

        if mode == CaptureMode::Run || mode == CaptureMode::Capture {
            Ok(CommandOutcome {
                code,
                stdout: out_bytes,
                stderr: err_bytes,
                last_value,
                unresolved: missing_error.clone(),
            })
        } else if auto_capture {
            if !out_bytes.is_empty() {
                self.emit_out_bytes(&out_bytes);
            }
            if !err_bytes.is_empty() {
                self.emit_err_bytes(&err_bytes);
            }
            Ok(CommandOutcome {
                code,
                stdout: Vec::new(),
                stderr: Vec::new(),
                last_value,
                unresolved: missing_error.clone(),
            })
        } else {
            if !out_bytes.is_empty() {
                self.emit_out_bytes(&out_bytes);
            }
            if !err_bytes.is_empty() {
                self.emit_err_bytes(&err_bytes);
            }
            Ok(CommandOutcome {
                code,
                stdout: Vec::new(),
                stderr: Vec::new(),
                last_value,
                unresolved: missing_error,
            })
        }
    }

    fn spawn_background_pipeline(
        &mut self,
        pipeline: &Pipeline,
        env: &Env,
    ) -> Result<Value, RuntimeError> {
        let _ = self.execute_pipeline_override(pipeline, true, Some(CaptureMode::None), env)?;
        Ok(match &self.session.last_job {
            Some(j) => Value::Job(j.clone()),
            None => Value::Null,
        })
    }

    fn open_output_target(
        &self,
        path: &str,
        append: bool,
        stdout: &FdTarget,
        stderr: &FdTarget,
    ) -> Result<FdTarget, RuntimeError> {
        #[cfg(windows)]
        match crate::session::windows_device(path) {
            Some(crate::session::WindowsDevice::Null) => return Ok(FdTarget::Null),
            Some(crate::session::WindowsDevice::Stdout) => return stdout.clone_for_dup(),
            Some(crate::session::WindowsDevice::Stderr) => return stderr.clone_for_dup(),
            None => {}
        }
        let p = self.session.resolve_path(path);
        let mut opts = OpenOptions::new();
        opts.create(true).write(true);
        if append {
            opts.append(true);
        } else {
            opts.truncate(true);
        }
        opts.open(&p)
            .map(FdTarget::File)
            .map_err(|e| RuntimeError::new(format!("无法写入 '{}': {}", p.display(), e)))
    }

    // ------------------------------------------------------------------
    // stage classification
    // ------------------------------------------------------------------

    fn classify_stage(&self, stage: &CommandStage, env: &Env) -> Result<StageKind, RuntimeError> {
        let name = stage.name.as_str();
        if stage.force_external {
            if let Some(path) = self.resolve_external_path(name) {
                return Ok(StageKind::External(ExternalInfo::Program { program: path }));
            }
            if is_shell_builtin_name(name) {
                return Ok(StageKind::External(ExternalInfo::ShellBuiltin {
                    name: name.to_string(),
                }));
            }
            return if Self::has_stderr_redirect(stage) {
                Ok(StageKind::Missing(name.to_string()))
            } else {
                Err(self.command_not_found(name))
            };
        }
        if name.is_empty() {
            // Standalone shell assignment (`X=hello` with no following command).
            if !stage.env_prefix.is_empty() {
                return Ok(StageKind::EnvAssign);
            }
            return Err(self.command_not_found(""));
        }
        if name == "shell" {
            return Ok(StageKind::External(ExternalInfo::ShellString));
        }
        if name == "command" {
            return Err(RuntimeError::new("command 后需要外部命令名"));
        }
        // Language-facing async cancel: function-style counterpart of
        // `future.cancel()`.  Both route to the same idempotent primitive.
        if name == "async_cancel" {
            return Ok(StageKind::Builtin(name.to_string()));
        }
        // A command containing a path separator is always a filesystem path,
        // never a module/member dotted name (e.g. ./run.sh, ../a, /bin/echo).
        // Only unqualified names go through dotted member resolution.
        if name.contains('/') || name.contains('\\') {
            if let Some(path) = self.resolve_external_path(name) {
                return Ok(StageKind::External(ExternalInfo::Program { program: path }));
            }
            return if Self::has_stderr_redirect(stage) {
                Ok(StageKind::Missing(name.to_string()))
            } else {
                Err(self.command_not_found(name))
            };
        }
        if name.contains('.') {
            let segs: Vec<&str> = name.split('.').collect();
            if segs.iter().any(|s| s.is_empty()) {
                return Err(RuntimeError::new(format!("无效命令名 '{}'", name)));
            }
            // `super.method` resolves to the parent of the method's declaring
            // class; the receiver carries the original object as `self` at
            // call time.
            if segs[0] == "super" {
                let _ = self
                    .current_self
                    .as_ref()
                    .filter(|v| matches!(v, Value::Object(_)))
                    .ok_or_else(|| RuntimeError::new("super 只能出现在类方法内部"))?;
                let parent = self
                    .current_method_class
                    .as_ref()
                    .ok_or_else(|| RuntimeError::new("super 只能出现在类方法内部"))?
                    .parent
                    .clone()
                    .ok_or_else(|| RuntimeError::new("当前类没有父类，不能使用 super"))?;
                if segs.len() != 2 {
                    return Err(RuntimeError::new(format!(
                        "不支持多级 super 调用 '{}'，请先用 let 取中间对象",
                        name
                    )));
                }
                return Ok(StageKind::Internal(InternalCall::Method {
                    receiver: Value::Class(parent),
                    method: segs[1].to_string(),
                }));
            }
            if let Some(first) = env_get(env, segs[0]) {
                match &first {
                    Value::Module(m) => {
                        if segs.len() != 2 {
                            return Err(RuntimeError::new(format!(
                                "模块命令只支持 module.member 形式，遇到 '{}'",
                                name
                            )));
                        }
                        let export = module_get(m, segs[1]);
                        match export {
                            Some(v) => {
                                return Ok(StageKind::Internal(InternalCall::ModuleMember {
                                    module: m.name.clone(),
                                    member: segs[1].to_string(),
                                    value: v,
                                }));
                            }
                            None => {
                                return Err(RuntimeError::new(format!(
                                    "模块 '{}' 没有公开成员 '{}'",
                                    m.name, segs[1]
                                )));
                            }
                        }
                    }
                    _ => {
                        if segs.len() != 2 {
                            return Err(RuntimeError::new(format!(
                                "不支持多级成员命令 '{}'，请先用 let 取中间对象",
                                name
                            )));
                        }
                        return Ok(StageKind::Internal(InternalCall::Method {
                            receiver: first,
                            method: segs[1].to_string(),
                        }));
                    }
                }
            }
            // std module shortcut without import
            if segs.len() == 3 && segs[0] == "std" && is_std_module(segs[1]) {
                if let Some(map) = std_module_exports(segs[1]) {
                    if let Some(v) = map.get(segs[2]) {
                        if let Value::Native(n) = v {
                            return Ok(StageKind::Internal(InternalCall::Native(n.clone())));
                        }
                    }
                }
            }
            if segs.len() == 2 && is_std_module(segs[0]) {
                if let Some(map) = std_module_exports(segs[0]) {
                    if let Some(v) = map.get(segs[1]) {
                        if let Value::Native(n) = v {
                            return Ok(StageKind::Internal(InternalCall::Native(n.clone())));
                        }
                    }
                }
            }
            if let Some(path) = self.resolve_external_path(name) {
                return Ok(StageKind::External(ExternalInfo::Program { program: path }));
            }
            return if Self::has_stderr_redirect(stage) {
                Ok(StageKind::Missing(name.to_string()))
            } else {
                Err(self.command_not_found(name))
            };
        }
        // single name
        if let Some(val) = env_get(env, name) {
            match val {
                Value::Function(f) => return Ok(StageKind::Internal(InternalCall::Function(f))),
                Value::Class(c) => return Ok(StageKind::Internal(InternalCall::Class(c))),
                Value::Native(n) => return Ok(StageKind::Internal(InternalCall::Native(n))),
                other => {
                    let bare = stage.args.is_empty()
                        && stage.redirects.is_empty()
                        && stage.env_prefix.is_empty();
                    if bare {
                        return Ok(StageKind::Internal(InternalCall::Value(other)));
                    }
                    // A non-callable variable with arguments falls through to
                    // builtin/external command resolution.
                }
            }
        }
        if is_builtin(name) || name == "true" || name == "false" {
            return Ok(StageKind::Builtin(name.to_string()));
        }
        // Shell builtins that are not standalone executables (e.g. `type`,
        // `local`) reach the system shell, mirroring the forced-external path.
        if is_shell_builtin_name(name) {
            return Ok(StageKind::External(ExternalInfo::ShellBuiltin {
                name: name.to_string(),
            }));
        }
        if let Some(path) = self.resolve_external_path(name) {
            return Ok(StageKind::External(ExternalInfo::Program { program: path }));
        }
        if Self::has_stderr_redirect(stage) {
            Ok(StageKind::Missing(name.to_string()))
        } else {
            Err(self.command_not_found(name))
        }
    }

    fn command_not_found(&self, name: &str) -> RuntimeError {
        // POSIX command-not-found exits 127; the catchable `error.code` and
        // the uncaught process exit code must both be 127 (not folded to 1).
        let mut err =
            RuntimeError::with_code(format!("未找到命令 '{}'（PATH 中不存在）", name), 127);
        err.cli_code = 127;
        err.diag = Some(Diagnostic {
            category: ErrorCategory::CommandError,
            ..Diagnostic::default()
        });
        err
    }

    fn resolve_external_path(&self, name: &str) -> Option<PathBuf> {
        let path_var = self.session.env_get("PATH").cloned();
        let idx = PathIndex::from_path_var(path_var.as_deref(), self.session.cwd.clone());
        // Command names may start with a tilde path (`~/bin/tool`).
        if name == "~" || name.starts_with("~/") || name.starts_with("~\\") {
            if let Some(home) = self.session.home_dir() {
                let hs = home.to_string_lossy().to_string();
                let expanded = if name == "~" {
                    hs
                } else {
                    format!("{}{}", hs, &name[1..])
                };
                return idx.find_external(&expanded);
            }
        }
        idx.find_external(name)
    }

    pub(crate) fn resolve_external_for_native(&self, name: &str) -> Result<PathBuf, RuntimeError> {
        self.resolve_external_path(name)
            .ok_or_else(|| self.command_not_found(name))
    }

    fn child_env_base(&self) -> Vec<(String, String)> {
        let env = self.session.env_vec();
        #[cfg(windows)]
        let mut env = env;
        #[cfg(windows)]
        {
            // BusyBox-w32 builds with wildcard expansion can re-expand argv
            // that Mynux already expanded/quoted.  Mynux owns globbing, so ask
            // BusyBox applets not to glob their command-line arguments.
            env_override(&mut env, "BB_GLOBBING", "0".to_string());
        }
        env
    }

    fn build_external_spec(
        &mut self,
        stage: &CommandStage,
        info: &ExternalInfo,
        env: &Env,
    ) -> Result<mynux_command::ExternalSpec, RuntimeError> {
        let cmd_args = self.eval_args(&stage.args, env)?;
        let mut str_args = Vec::with_capacity(cmd_args.len());
        for a in &cmd_args {
            str_args.push(
                a.value
                    .external_arg_string()
                    .map_err(RuntimeError::type_error)?,
            );
        }
        let mut env_vec = self.child_env_base();
        for assign in &stage.env_prefix {
            let val = self.eval_arg_word_no_glob(&assign.value, env)?;
            env_override(&mut env_vec, &assign.name, val);
        }
        match info {
            ExternalInfo::Program { program } => Ok(mynux_command::ExternalSpec::new(
                program.clone(),
                stage.name.clone(),
                str_args,
                self.session.cwd.clone(),
                env_vec,
            )),
            ExternalInfo::ShellString | ExternalInfo::ShellBuiltin { .. } => {
                let idx = PathIndex::from_path_var(
                    self.session.env_get("PATH").map(|s| s.as_str()),
                    self.session.cwd.clone(),
                );
                let (shell, posix) = find_system_shell(&idx)
                    .ok_or_else(|| RuntimeError::new("找不到系统 Shell（sh / cmd.exe）"))?;
                let script = match info {
                    ExternalInfo::ShellString => {
                        if str_args.is_empty() {
                            String::new()
                        } else if str_args.len() == 1 {
                            str_args[0].clone()
                        } else {
                            str_args.join(" ")
                        }
                    }
                    ExternalInfo::ShellBuiltin { name } => {
                        let mut parts = vec![mynux_command::shell_quote(name, posix)];
                        for a in &str_args {
                            parts.push(mynux_command::shell_quote(a, posix));
                        }
                        parts.join(" ")
                    }
                    _ => unreachable!(),
                };
                let args = if posix {
                    vec!["-c".to_string(), script]
                } else {
                    vec!["/C".to_string(), script]
                };
                Ok(mynux_command::ExternalSpec::new(
                    shell,
                    "shell".to_string(),
                    args,
                    self.session.cwd.clone(),
                    env_vec,
                ))
            }
        }
    }

    // ------------------------------------------------------------------
    // internal stage execution
    // ------------------------------------------------------------------

    fn run_internal_stage_builtin(
        &mut self,
        name: &str,
        stage: &CommandStage,
        input: Option<Vec<u8>>,
        env: &Env,
    ) -> Result<InternalResult, RuntimeError> {
        self.io_stack.push(crate::IoCtx {
            out: Vec::new(),
            err: Vec::new(),
        });
        let had_input = matches!(input, Some(_));
        if let Some(bytes) = input {
            self.stdin_stack.push(bytes);
        }
        let result = (|| -> Result<(i32, Option<Value>), RuntimeError> {
            if name == "async_cancel" {
                let args = self.eval_args(&stage.args, env)?;
                if args.len() != 1 {
                    return Err(RuntimeError::type_error(
                        "async_cancel 需要 1 个 Future 参数",
                    ));
                }
                let handle = match &args[0].value {
                    Value::Future(h) => h.task,
                    other => {
                        return Err(RuntimeError::type_error(format!(
                            "async_cancel 只接受 Future，得到 {}",
                            other.type_name()
                        )))
                    }
                };
                let ok = self.async_cancel_bool(handle)?;
                return Ok((0, Some(Value::Bool(ok))));
            }
            let args = self.eval_args(&stage.args, env)?;
            // `read` is the one builtin whose value is observable: the command
            // evaluates to a Bool (true = a line was read, false = EOF) so that
            // `while (read line) { ... }` works and blank lines do not truncate
            // the loop.
            self.read_last_value = None;
            let code = self.exec_builtin(name, &args, env)?;
            Ok((code, self.read_last_value.take()))
        })();
        if had_input {
            self.stdin_stack.pop();
        }
        let ctx = self.io_stack.pop().unwrap_or(crate::IoCtx {
            out: Vec::new(),
            err: Vec::new(),
        });
        match result {
            Ok((code, value)) => Ok(InternalResult {
                out: ctx.out,
                err: ctx.err,
                code,
                value,
            }),
            Err(e) => {
                // Builtin internal errors are runtime errors; surface them.
                Err(e)
            }
        }
    }

    fn run_internal_stage_call(
        &mut self,
        call: &InternalCall,
        stage: &CommandStage,
        input: Option<Vec<u8>>,
        env: &Env,
    ) -> Result<InternalResult, RuntimeError> {
        self.io_stack.push(crate::IoCtx {
            out: Vec::new(),
            err: Vec::new(),
        });
        let had_input = matches!(input, Some(_));
        if let Some(bytes) = input {
            self.stdin_stack.push(bytes);
        }
        let result = (|| -> Result<(i32, Option<Value>), RuntimeError> {
            let value = match call {
                InternalCall::Value(v) => {
                    if !stage.args.is_empty() {
                        return Err(RuntimeError::type_error(format!(
                            "变量不是可调用对象，不能传参数（收到 {} 个参数）",
                            stage.args.len()
                        )));
                    }
                    Some(v.clone())
                }
                InternalCall::Function(f) => {
                    // 显式类型实参必须与声明的类型参数个数一致（P1-16）：
                    // 运行期擦除，但多写/少写 `<…>` 是调用点拼写错误，不能静默。
                    if !stage.type_args.is_empty()
                        && stage.type_args.len() != f.def.type_params.len()
                    {
                        return Err(RuntimeError::type_error(format!(
                            "类型实参个数不符：'{}' 声明 {} 个类型参数，调用处给出 {} 个",
                            stage.name,
                            f.def.type_params.len(),
                            stage.type_args.len()
                        )));
                    }
                    let args = normalize_call_args(self.eval_args(&stage.args, env)?);
                    Some(self.call_function(f, args, None, env)?)
                }
                InternalCall::Class(c) => {
                    let args = normalize_call_args(self.eval_args(&stage.args, env)?);
                    Some(self.construct_class(c, args, env)?)
                }
                InternalCall::Method { receiver, method } => {
                    let args = normalize_call_args(self.eval_args(&stage.args, env)?);
                    Some(self.call_member_value(receiver, method, args, env)?)
                }
                InternalCall::ModuleMember {
                    module,
                    member,
                    value,
                } => {
                    let args = normalize_call_args(resolve_callable_args(
                        self.eval_args(&stage.args, env)?,
                        env,
                    ));
                    if matches!(
                        value,
                        Value::Function(_) | Value::Native(_) | Value::Class(_)
                    ) {
                        Some(self.call_callable_value(
                            value,
                            args,
                            env,
                            &format!("{}.{}", module, member),
                        )?)
                    } else if args.is_empty()
                        && matches!(
                            value,
                            Value::Null
                                | Value::Bool(_)
                                | Value::Int(_)
                                | Value::Float(_)
                                | Value::Text(_)
                                | Value::List(_)
                                | Value::Map(_)
                                | Value::EnumDef(_)
                                | Value::Enum(_)
                        )
                    {
                        Some(value.clone())
                    } else {
                        return Err(RuntimeError::type_error(format!(
                            "模块成员 '{}.{}' 不是可调用对象",
                            module, member
                        )));
                    }
                }
                InternalCall::Native(n) => {
                    let args = normalize_call_args(resolve_callable_args(
                        self.eval_args(&stage.args, env)?,
                        env,
                    ));
                    Some(self.call_native(n, args, env)?)
                }
            };
            Ok((0, value))
        })();
        if had_input {
            self.stdin_stack.pop();
        }
        let ctx = self.io_stack.pop().unwrap_or(crate::IoCtx {
            out: Vec::new(),
            err: Vec::new(),
        });
        match result {
            Ok((code, value)) => Ok(InternalResult {
                out: ctx.out,
                err: ctx.err,
                code,
                value,
            }),
            Err(e) => {
                // Output produced by nested argument calls before an arity/type
                // error belongs to the enclosing output stream, just like a
                // statement-level failure.  Discarding the whole stage IoCtx
                // made `f 1 (f 2)` print nothing in run while vm already
                // printed the nested `2` (P1-06).
                if !ctx.out.is_empty() {
                    self.emit_out_bytes(&ctx.out);
                }
                Err(e)
            }
        }
    }

    // ------------------------------------------------------------------
    // builtin commands
    // ------------------------------------------------------------------

    fn exec_builtin(
        &mut self,
        name: &str,
        args: &[CmdArg],
        env: &Env,
    ) -> Result<i32, RuntimeError> {
        match name {
            "echo" => {
                let parts: Vec<String> = args.iter().map(|a| a.value.display_plain()).collect();
                self.emit_out(&format!("{}\n", parts.join(" ")));
                Ok(0)
            }
            "pwd" => {
                self.emit_out(&format!("{}\n", self.session.cwd.display()));
                Ok(0)
            }
            "cd" => {
                let target = if args.is_empty() {
                    match self.session.home_dir() {
                        Some(h) => h,
                        None => {
                            self.emit_err("cd: 未设置 HOME/USERPROFILE，无法切换到家目录\n");
                            return Ok(1);
                        }
                    }
                } else {
                    let s = args[0].value.display_plain();
                    self.session.resolve_path(&s)
                };
                if target.is_dir() {
                    self.session.set_cwd(target);
                    Ok(0)
                } else {
                    self.emit_err(&format!(
                        "cd: 无法进入 '{}': 不存在或不是目录\n",
                        target.display()
                    ));
                    Ok(1)
                }
            }
            "read" => {
                if args.len() != 1 {
                    self.emit_err("read: 需要 1 个变量名参数\n");
                    return Ok(1);
                }
                let var = match &args[0].value {
                    Value::Text(s) => s.as_ref().clone(),
                    other => other.display_plain(),
                };
                if !is_identifier(&var) {
                    self.emit_err(&format!("read: '{}' 不是合法变量名\n", var));
                    return Ok(1);
                }
                let line_opt = self.read_stdin_line();
                let (line, ok) = match line_opt {
                    Some(l) => (l, true),
                    None => (String::new(), false),
                };
                let exists = env_get(env, &var).is_some();
                if exists {
                    if let Err(e) = env_assign(env, &var, Value::text(line)) {
                        self.emit_err(&format!("read: {}\n", e.message));
                        return Ok(1);
                    }
                } else {
                    env_define(
                        env,
                        &var,
                        Value::text(line),
                        true,
                        false,
                        BindingKind::Let,
                        None,
                    )?;
                }
                // `read` returns Bool: true = one line was consumed (a blank
                // line is "" + true), false = EOF.  The *process status* is
                // always 0: the builtin did what it was asked, and EOF is
                // reported through the value.  That keeps `while (read line)`
                // loops ending with a clean 0 status (POSIX loops do not fail
                // just because their condition ended), so a `set -e`-style
                // script never trips on the terminating EOF read.  Use the
                // Bool if you need EOF: `let more read line`.
                self.read_last_eof = !ok;
                self.read_last_value = Some(Value::Bool(ok));
                Ok(0)
            }
            "export" => {
                let (var, val): (String, String) = if args.len() == 1 {
                    let raw = args[0].value.display_plain();
                    match raw.split_once('=') {
                        Some((v, vv)) => (v.to_string(), vv.to_string()),
                        None => {
                            // Bare `export NAME` marks an existing shell var as exported.
                            if !is_env_name(&raw) {
                                self.emit_err(&format!("export: '{}' 不是合法环境变量名\n", raw));
                                return Ok(1);
                            }
                            (
                                raw.clone(),
                                self.session.env_get(&raw).cloned().unwrap_or_default(),
                            )
                        }
                    }
                } else if args.len() == 2 {
                    (args[0].value.display_plain(), args[1].value.display_plain())
                } else {
                    self.emit_err("export: 用法 export NAME=value 或 export NAME value\n");
                    return Ok(1);
                };
                if !is_env_name(&var) {
                    self.emit_err(&format!("export: '{}' 不是合法环境变量名\n", var));
                    return Ok(1);
                }
                self.session.env_set(&var, val);
                Ok(0)
            }
            "unset" => {
                if args.len() != 1 {
                    self.emit_err("unset: 需要 1 个环境变量名\n");
                    return Ok(1);
                }
                let var = args[0].value.display_plain();
                self.session.env_unset(&var);
                Ok(0)
            }
            "exit" => {
                let code = if args.is_empty() {
                    0
                } else {
                    match arg_as_int(&args[0], "exit 退出码") {
                        Ok(c) => c as i32,
                        Err(_) => {
                            // An invalid exit argument is a hard TypeError, not
                            // a no-op: previously it printed and the program
                            // carried on and exited 0.
                            return Err(RuntimeError::type_error(format!(
                                "exit 退出码必须是 Int，无法解析 '{}'",
                                args[0].value.display_plain()
                            )));
                        }
                    }
                };
                let code = code & 0xff;
                self.pending_exit = Some(code);
                Ok(code)
            }
            "true" => Ok(0),
            "false" => Ok(1),
            _ => Err(RuntimeError::new(format!("未实现的内建命令 '{}'", name))),
        }
    }

    fn read_stdin_line(&mut self) -> Option<String> {
        if let Some(buf) = self.stdin_stack.last_mut() {
            if buf.is_empty() {
                return None;
            }
            let nl = buf.iter().position(|b| *b == b'\n');
            let line_bytes: Vec<u8>;
            if let Some(idx) = nl {
                line_bytes = buf.drain(..=idx).collect();
            } else {
                line_bytes = std::mem::take(buf);
            }
            let mut s = String::from_utf8_lossy(&line_bytes).to_string();
            while s.ends_with('\n') || s.ends_with('\r') {
                s.pop();
            }
            return Some(s);
        }
        let mut line = String::new();
        let stdin = std::io::stdin();
        match std::io::BufRead::read_line(&mut stdin.lock(), &mut line) {
            Ok(0) => None,
            Ok(_) => {
                while line.ends_with('\n') || line.ends_with('\r') {
                    line.pop();
                }
                Some(line)
            }
            Err(_) => None,
        }
    }

    // ------------------------------------------------------------------
    // argument evaluation
    // ------------------------------------------------------------------

    pub(crate) fn eval_args(
        &mut self,
        args: &[Arg],
        env: &Env,
    ) -> Result<Vec<CmdArg>, RuntimeError> {
        let mut out = Vec::new();
        for arg in args {
            match arg {
                Arg::Expr(expr) => {
                    let v = self.eval_expr(expr, env)?;
                    out.push(CmdArg::value(v));
                }
                Arg::Spread(expr) => {
                    let v = self.eval_expr(expr, env)?;
                    match v {
                        Value::List(l) => {
                            for item in l.borrow().iter() {
                                out.push(CmdArg::value(item.clone()));
                            }
                        }
                        other => {
                            return Err(RuntimeError::type_error(format!(
                                "... 展开需要 List，实际为 {}",
                                other.type_name()
                            )));
                        }
                    }
                }
                Arg::Word(word) => {
                    let mut vals = self.eval_word(word, env)?;
                    out.append(&mut vals);
                }
            }
        }
        Ok(out)
    }

    pub(crate) fn eval_arg_word_no_glob(
        &mut self,
        arg: &Arg,
        env: &Env,
    ) -> Result<String, RuntimeError> {
        match arg {
            Arg::Word(w) => self.eval_word_plain_string(w, env),
            Arg::Expr(e) => {
                let v = self.eval_expr(e, env)?;
                v.external_arg_string().map_err(RuntimeError::type_error)
            }
            Arg::Spread(_) => Err(RuntimeError::new("此处不能使用 ... 展开")),
        }
    }

    fn eval_word_plain_string(&mut self, word: &Word, env: &Env) -> Result<String, RuntimeError> {
        self.eval_word_parts_text(&word.parts, env)
    }

    /// Render command-word parts as one Text value.  Expression-string
    /// interpolation uses this same function, so both contexts agree on
    /// variable, index, positional, status and command-substitution semantics.
    pub(crate) fn eval_word_parts_text(
        &mut self,
        parts: &[WordPart],
        env: &Env,
    ) -> Result<String, RuntimeError> {
        let mut s = String::new();
        for part in parts {
            match part {
                WordPart::Lit { text, .. } => s.push_str(text),
                WordPart::Expand(vref) => {
                    let v = self.eval_varref(vref, env)?;
                    s.push_str(&self.value_for_interp(&v));
                }
                WordPart::CmdSubst(line) => {
                    let out = self.execute_command_line_capture(line, env)?;
                    if out.code != 0 {
                        return Err(RuntimeError::command_error(
                            format!(
                                "命令替换退出码 {}：{}",
                                out.code,
                                crate::session::decode_child_output(&out.stderr).trim()
                            ),
                            out.code as i64,
                        ));
                    }
                    s.push_str(&trim_command_output(&out.stdout));
                }
                WordPart::Index { base, index, extra } => {
                    let v = self.eval_word_index(base, index, extra, env)?;
                    s.push_str(&self.value_for_interp(&v));
                }
            }
        }
        Ok(s)
    }

    /// Evaluate `$base[...]` inside a command argument: the base goes through
    /// the ordinary variable path and each index is an expression applied left
    /// to right, so a chained `$m[0][1]` reaches the nested element.
    fn eval_word_index(
        &mut self,
        base: &VarRef,
        index: &Expr,
        extra: &[Expr],
        env: &Env,
    ) -> Result<Value, RuntimeError> {
        let mut target = self.eval_varref(base, env)?;
        let idx = self.eval_expr(index, env)?;
        target = crate::eval::index_value(&target, &idx)?;
        for step in extra {
            let step_idx = self.eval_expr(step, env)?;
            target = crate::eval::index_value(&target, &step_idx)?;
        }
        Ok(target)
    }

    fn value_for_interp(&self, v: &Value) -> String {
        match v {
            Value::Text(s) => s.as_ref().clone(),
            other => other.display_plain(),
        }
    }

    fn eval_word(&mut self, word: &Word, env: &Env) -> Result<Vec<CmdArg>, RuntimeError> {
        // Special case: a single $var / $(cmd) / word part preserves value type.
        if word.parts.len() == 1 {
            match &word.parts[0] {
                WordPart::Expand(vref) => {
                    let v = self.eval_varref(vref, env)?;
                    // Unquoted variable expansion undergoes shell word splitting:
                    // a Text that contains whitespace becomes multiple argv.
                    if !word.quoted_any {
                        if let Value::Text(s) = &v {
                            let pieces: Vec<&str> = split_arg_words(s);
                            if pieces.len() > 1 {
                                return Ok(pieces
                                    .into_iter()
                                    .map(|p| CmdArg::text(p.to_string()))
                                    .collect());
                            }
                        }
                    }
                    return Ok(vec![CmdArg {
                        value: v,
                        bare_ident: None,
                        bare_number: None,
                    }]);
                }
                WordPart::CmdSubst(line) => {
                    let out = self.execute_command_line_capture(line, env)?;
                    if out.code != 0 {
                        return Err(RuntimeError::command_error(
                            format!(
                                "命令替换退出码 {}：{}",
                                out.code,
                                crate::session::decode_child_output(&out.stderr).trim()
                            ),
                            out.code as i64,
                        ));
                    }
                    return Ok(vec![CmdArg::text(trim_command_output(&out.stdout))]);
                }
                WordPart::Index { base, index, extra } => {
                    let v = self.eval_word_index(base, index, extra, env)?;
                    return Ok(vec![CmdArg {
                        value: v,
                        bare_ident: None,
                        bare_number: None,
                    }]);
                }
                WordPart::Lit {
                    text,
                    quoted: false,
                } => {
                    // Tilde expansion for ~ and ~/...
                    let mut s = text.clone();
                    if s == "~" || s.starts_with("~/") || s.starts_with("~\\") {
                        if let Some(home) = self.session.home_dir() {
                            let hs = home.to_string_lossy().to_string();
                            if s == "~" {
                                s = hs;
                            } else {
                                let rest = &s[1..];
                                s = format!("{}{}", hs, rest);
                            }
                        }
                    }
                    if word.quoted_any == false && has_glob_meta(&s) {
                        let matches = glob_expand(&s, &self.session.cwd);
                        return Ok(matches.into_iter().map(CmdArg::text).collect());
                    }
                    // A dotted bare word whose prefix names a declared enum
                    // definition resolves to the enum variant: `Color.Red` is the
                    // enum value, `Color.Missing` raises an unknown-variant error.
                    // A dotted word that does not name a bound enum definition
                    // stays a plain Text (e.g. ordinary `foo.bar`).
                    if let Some(dot) = s.find('.') {
                        let prefix = &s[..dot];
                        let member = &s[dot + 1..];
                        if !prefix.is_empty() && !member.is_empty() {
                            if let Some(base) = env_get(env, prefix) {
                                if matches!(&base, Value::EnumDef(_)) {
                                    let v = self.auto_member(&base, member, env)?;
                                    return Ok(vec![CmdArg {
                                        value: v,
                                        bare_ident: None,
                                        bare_number: None,
                                    }]);
                                }
                            }
                        }
                    }
                    let bare_ident = if word.bare_ident.is_some() {
                        word.bare_ident.clone()
                    } else {
                        None
                    };
                    let bare_number = classify_number_literal(&s);
                    return Ok(vec![CmdArg {
                        value: Value::text(s),
                        bare_ident,
                        bare_number,
                    }]);
                }
                WordPart::Lit { text, quoted: true } => {
                    let bare_number = if !word.quoted_any {
                        classify_number_literal(text)
                    } else {
                        None
                    };
                    let _ = bare_number;
                    return Ok(vec![CmdArg::text(text.clone())]);
                }
            }
        }
        // Multi-part word (including double-quoted interpolation)
        let s = self.eval_word_plain_string(word, env)?;
        let mut s = s;
        if !word.quoted_any && (s == "~" || s.starts_with("~/") || s.starts_with("~\\")) {
            if let Some(home) = self.session.home_dir() {
                let hs = home.to_string_lossy().to_string();
                if s == "~" {
                    s = hs;
                } else {
                    let rest = &s[1..];
                    s = format!("{}{}", hs, rest);
                }
            }
        }
        if !word.quoted_any && has_glob_meta(&s) {
            let matches = glob_expand(&s, &self.session.cwd);
            return Ok(matches.into_iter().map(CmdArg::text).collect());
        }
        // Same dotted bare-word enum resolution as the single-Lit branch: a word
        // whose prefix names a declared enum definition resolves to the variant
        // (`Color.Red`), while an unknown variant (`Color.Missing`) errors.
        // Non-enum dotted words stay Text.
        if !word.quoted_any {
            if let Some(dot) = s.find('.') {
                let prefix = &s[..dot];
                let member = &s[dot + 1..];
                if !prefix.is_empty() && !member.is_empty() {
                    if let Some(base) = env_get(env, prefix) {
                        if matches!(&base, Value::EnumDef(_)) {
                            let v = self.auto_member(&base, member, env)?;
                            return Ok(vec![CmdArg {
                                value: v,
                                bare_ident: None,
                                bare_number: None,
                            }]);
                        }
                    }
                }
            }
        }
        // Unquoted multi-part words also undergo shell word splitting.
        if !word.quoted_any && split_arg_words(&s).len() > 1 {
            return Ok(split_arg_words(&s)
                .into_iter()
                .map(|p| CmdArg::text(p.to_string()))
                .collect());
        }
        let bare_number = if !word.quoted_any && word.literal.is_some() {
            classify_number_literal(&s)
        } else {
            None
        };
        let bare_ident = if word.parts.len() == 1 {
            word.bare_ident.clone()
        } else {
            None
        };
        Ok(vec![CmdArg {
            value: Value::text(s),
            bare_ident,
            bare_number,
        }])
    }

    /// Resolve a shell positional inside a command argument: `$0` (program
    /// name), `$1`..`$9` (script arguments, empty when absent), `$@` (the
    /// whole argument list as a List, so `echo $@` prints all of them) and
    /// `$#` (argument count as Int).  Returns `None` for any other name so the
    /// normal variable / environment lookup runs.
    pub(crate) fn positional_value(&self, name: &str) -> Option<Value> {
        match name {
            "0" => Some(Value::text(self.script_name.clone())),
            "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" => {
                let idx = name.parse::<usize>().ok()?;
                Some(Value::text(
                    self.script_args.get(idx - 1).cloned().unwrap_or_default(),
                ))
            }
            "@" => Some(Value::list(
                self.script_args
                    .iter()
                    .map(|a| Value::text(a.clone()))
                    .collect(),
            )),
            "#" => Some(Value::Int(self.script_args.len() as i64)),
            _ => None,
        }
    }

    pub(super) fn eval_varref(&mut self, vref: &VarRef, env: &Env) -> Result<Value, RuntimeError> {
        let mut base = if vref.is_status {
            Value::Int(self.session.last_status as i64)
        } else if let Some(v) = self.positional_value(&vref.name) {
            v
        } else if let Some(v) = env_get(env, &vref.name) {
            v
        } else if vref.name == "status" {
            Value::Int(self.session.last_status as i64)
        } else if vref.name == "last_job" {
            match &self.session.last_job {
                Some(j) => Value::Job(j.clone()),
                None => Value::Null,
            }
        } else if let Some(ev) = self.session.env_get(&vref.name) {
            Value::text(ev.clone())
        } else if vref.name == "HOME" {
            match self.session.home_dir() {
                Some(h) => Value::text(h.to_string_lossy().to_string()),
                None => Value::text(""),
            }
        } else if vref.fields.is_empty() {
            // Shell semantics: unset variable in a command argument expands to empty.
            Value::text("")
        } else {
            return Err(RuntimeError::new(format!(
                "命令参数 ${} 引用了未定义变量",
                vref.name
            )));
        };
        for f in &vref.fields {
            base = self.auto_member(&base, f, env)?;
        }
        Ok(base)
    }

    fn eval_redirects(
        &mut self,
        redirects: &[Redirect],
        env: &Env,
    ) -> Result<Vec<RedirSpec>, RuntimeError> {
        let mut out = Vec::new();
        for r in redirects {
            match r {
                Redirect::Out(arg, _) => {
                    out.push(RedirSpec::Out(self.eval_arg_word_no_glob(arg, env)?))
                }
                Redirect::Append(arg, _) => {
                    out.push(RedirSpec::Append(self.eval_arg_word_no_glob(arg, env)?))
                }
                Redirect::In(arg, _) => {
                    out.push(RedirSpec::In(self.eval_arg_word_no_glob(arg, env)?))
                }
                Redirect::Err(arg, _) => {
                    out.push(RedirSpec::Err(self.eval_arg_word_no_glob(arg, env)?))
                }
                Redirect::ErrAppend(arg, _) => {
                    out.push(RedirSpec::ErrAppend(self.eval_arg_word_no_glob(arg, env)?))
                }
                Redirect::ErrToOut(_) => out.push(RedirSpec::ErrToOut),
            }
        }
        Ok(out)
    }

    pub(crate) fn run_process_native(
        &mut self,
        mode: CaptureMode,
        cmd: &str,
        args: Vec<String>,
    ) -> Result<Value, RuntimeError> {
        let program = match self.resolve_external_for_native(cmd) {
            Ok(p) => p,
            Err(e) => {
                // For Run mode, return ProcessResult with code 127 instead of throwing
                if mode == CaptureMode::Run {
                    return Ok(Value::ProcessResult(Rc::new(ProcessResultValue {
                        code: 127,
                        stdout: String::new(),
                        stderr: e.message,
                    })));
                }
                return Err(e);
            }
        };
        let env = self.child_env_base();
        let spec = mynux_command::ExternalSpec::new(
            program,
            cmd.to_string(),
            args,
            self.session.cwd.clone(),
            env,
        );
        match mode {
            CaptureMode::None => {
                let child = mynux_command::spawn_inherit(&spec, true)
                    .map_err(|e| RuntimeError::new(format!("启动 '{}' 失败: {}", cmd, e)))?;
                let pid = child.id();
                let job = JobState {
                    id: 0,
                    pid,
                    children: vec![child],
                    status: "running".into(),
                    code: None,
                };
                let rc = self.session.allocate_job(job);
                self.session.last_status = 0;
                Ok(Value::Job(rc))
            }
            CaptureMode::Capture | CaptureMode::Run => {
                let child = mynux_command::spawn_external(
                    &spec,
                    Stdio::inherit(),
                    Stdio::piped(),
                    Stdio::piped(),
                )
                .map_err(|e| RuntimeError::new(format!("启动 '{}' 失败: {}", cmd, e)))?;
                let out = child
                    .wait_with_output()
                    .map_err(|e| RuntimeError::new(format!("等待 '{}' 失败: {}", cmd, e)))?;
                let code = mynux_command::exit_code(out.status);
                self.session.last_status = code;
                let stdout = crate::session::decode_child_output(&out.stdout);
                let stderr = crate::session::decode_child_output(&out.stderr);
                if mode == CaptureMode::Run {
                    return Ok(Value::ProcessResult(Rc::new(ProcessResultValue {
                        code: code as i64,
                        stdout,
                        stderr,
                    })));
                }
                if code != 0 {
                    let detail = stderr.trim();
                    let msg = if detail.is_empty() {
                        format!("命令 '{}' 退出码 {}", cmd, code)
                    } else {
                        format!("命令 '{}' 退出码 {}：{}", cmd, code, detail)
                    };
                    return Err(RuntimeError::command_error(msg, code as i64));
                }
                Ok(Value::text(
                    stdout
                        .trim_end_matches(|c| c == '\n' || c == '\r')
                        .to_string(),
                ))
            }
        }
    }
}

#[cfg(unix)]
fn duplicate_parent_stdout() -> Result<Stdio, RuntimeError> {
    use std::os::unix::io::FromRawFd;
    extern "C" {
        fn dup(fd: i32) -> i32;
    }
    let fd = unsafe { dup(1) };
    if fd < 0 {
        Err(RuntimeError::new("dup(1) 失败"))
    } else {
        let f = unsafe { std::fs::File::from_raw_fd(fd) };
        Ok(Stdio::from(f))
    }
}

#[cfg(windows)]
fn duplicate_parent_stdout() -> Result<Stdio, RuntimeError> {
    use std::ffi::c_void;
    use std::os::windows::io::{FromRawHandle, OwnedHandle, RawHandle};
    #[link(name = "kernel32")]
    extern "system" {
        fn GetStdHandle(nstdhandle: u32) -> *mut c_void;
        fn GetCurrentProcess() -> *mut c_void;
        fn DuplicateHandle(
            h_source_process: *mut c_void,
            h_source: *mut c_void,
            h_target_process: *mut c_void,
            lp_target: *mut *mut c_void,
            dw_desired_access: u32,
            b_inherit_handle: i32,
            dw_options: u32,
        ) -> i32;
    }
    const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
    const DUPLICATE_SAME_ACCESS: u32 = 2;
    unsafe {
        let src = GetStdHandle(STD_OUTPUT_HANDLE);
        if src.is_null() || src == (-1isize as *mut c_void) {
            return Err(RuntimeError::new("无法取得父进程 stdout 句柄"));
        }
        let cur = GetCurrentProcess();
        let mut dup: *mut c_void = std::ptr::null_mut();
        let ok = DuplicateHandle(cur, src, cur, &mut dup, 0, 0, DUPLICATE_SAME_ACCESS);
        if ok == 0 || dup.is_null() {
            return Err(RuntimeError::new("DuplicateHandle(stdout) 失败"));
        }
        let owned = OwnedHandle::from_raw_handle(dup as RawHandle);
        Ok(Stdio::from(owned))
    }
}

#[cfg(not(any(unix, windows)))]
fn duplicate_parent_stdout() -> Result<Stdio, RuntimeError> {
    Ok(Stdio::inherit())
}

#[cfg(unix)]
fn duplicate_parent_stderr() -> Result<Stdio, RuntimeError> {
    use std::os::unix::io::FromRawFd;
    extern "C" {
        fn dup(fd: i32) -> i32;
    }
    let fd = unsafe { dup(2) };
    if fd < 0 {
        Err(RuntimeError::new("dup(2) 失败"))
    } else {
        let f = unsafe { std::fs::File::from_raw_fd(fd) };
        Ok(Stdio::from(f))
    }
}

#[cfg(windows)]
fn duplicate_parent_stderr() -> Result<Stdio, RuntimeError> {
    use std::ffi::c_void;
    use std::os::windows::io::{FromRawHandle, OwnedHandle, RawHandle};
    #[link(name = "kernel32")]
    extern "system" {
        fn GetStdHandle(nstdhandle: u32) -> *mut c_void;
        fn GetCurrentProcess() -> *mut c_void;
        fn DuplicateHandle(
            h_source_process: *mut c_void,
            h_source: *mut c_void,
            h_target_process: *mut c_void,
            lp_target: *mut *mut c_void,
            dw_desired_access: u32,
            b_inherit_handle: i32,
            dw_options: u32,
        ) -> i32;
    }
    const STD_ERROR_HANDLE: u32 = -12i32 as u32;
    const DUPLICATE_SAME_ACCESS: u32 = 2;
    unsafe {
        let src = GetStdHandle(STD_ERROR_HANDLE);
        if src.is_null() || src == (-1isize as *mut c_void) {
            return Err(RuntimeError::new("无法取得父进程 stderr 句柄"));
        }
        let cur = GetCurrentProcess();
        let mut dup: *mut c_void = std::ptr::null_mut();
        let ok = DuplicateHandle(cur, src, cur, &mut dup, 0, 0, DUPLICATE_SAME_ACCESS);
        if ok == 0 || dup.is_null() {
            return Err(RuntimeError::new("DuplicateHandle(stderr) 失败"));
        }
        let owned = OwnedHandle::from_raw_handle(dup as RawHandle);
        Ok(Stdio::from(owned))
    }
}

#[cfg(not(any(unix, windows)))]
fn duplicate_parent_stderr() -> Result<Stdio, RuntimeError> {
    Ok(Stdio::inherit())
}

fn distribute_target(
    target: FdTarget,
    bytes: Vec<u8>,
    is_err: bool,
) -> Result<Option<thread::JoinHandle<()>>, RuntimeError> {
    match target {
        FdTarget::Null => Ok(None),
        FdTarget::InheritOut => {
            if is_err {
                // 2>&1 on an internal stage when stdout is inherited.
                let mut so = std::io::stdout();
                let _ = so.write_all(&bytes);
                let _ = so.flush();
            } else {
                let mut so = std::io::stdout();
                let _ = so.write_all(&bytes);
                let _ = so.flush();
            }
            Ok(None)
        }
        FdTarget::InheritErr => {
            let mut se = std::io::stderr();
            let _ = se.write_all(&bytes);
            let _ = se.flush();
            Ok(None)
        }
        FdTarget::InheritIn => {
            let _ = is_err;
            Ok(None)
        }
        FdTarget::File(mut f) => {
            f.write_all(&bytes)
                .map_err(|e| RuntimeError::new(format!("写入重定向文件失败: {}", e)))?;
            Ok(None)
        }
        FdTarget::Write(w) => {
            let h = thread::spawn(move || {
                let mut w = w;
                let _ = w.write_all(&bytes);
            });
            Ok(Some(h))
        }
        FdTarget::Read(_) => Err(RuntimeError::new("内部错误：不能写入只读管道")),
    }
}

fn env_override(env: &mut Vec<(String, String)>, name: &str, value: String) {
    env.retain(|(k, _)| k != name);
    #[cfg(windows)]
    env.retain(|(k, _)| !k.eq_ignore_ascii_case(name));
    env.push((name.to_string(), value));
}

fn classify_number_literal(s: &str) -> Option<NumberKind> {
    if s.is_empty() {
        return None;
    }
    if s.parse::<i64>().is_ok() {
        return Some(NumberKind::Int);
    }
    if s.contains('.') && s.parse::<f64>().is_ok() {
        return Some(NumberKind::Float);
    }
    None
}

fn is_identifier(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c == '_' || c.is_alphabetic() => {}
        _ => return false,
    }
    chars.all(|c| c == '_' || c.is_alphanumeric())
}

fn is_env_name(s: &str) -> bool {
    is_identifier(s)
}

/// Split an unquoted expanded word into argv words.
///
/// A single-line value follows shell-style word splitting: runs of spaces
/// separate words and leading/trailing spaces are dropped. A value that
/// contains a newline is kept as **one** argument: newlines, tabs and the
/// leading whitespace of continuation lines are multiline content rather than
/// argv separators, so the original indentation is preserved verbatim (aligns
/// with the VM backend). Tabs already never split (only spaces split).
fn split_arg_words(s: &str) -> Vec<&str> {
    if s.contains('\n') {
        return vec![s];
    }
    s.split(' ').filter(|p| !p.is_empty()).collect()
}

// Keep a use of HashMap import for future job table helpers.
#[allow(dead_code)]
type _JobMap = HashMap<u64, Rc<std::cell::RefCell<JobState>>>;

#[cfg(test)]
mod word_split_tests {
    use super::split_arg_words;

    #[test]
    fn single_line_spaced_value_shell_splits() {
        assert_eq!(split_arg_words("a b c"), vec!["a", "b", "c"]);
        // leading/trailing spaces and repeated spaces collapse to shell words.
        assert_eq!(split_arg_words("  a  b  "), vec!["a", "b"]);
        assert_eq!(split_arg_words(""), Vec::<&str>::new());
    }

    #[test]
    fn multiline_value_kept_as_one_argument_preserving_indent() {
        let v = "line1\n    indented";
        let words = split_arg_words(v);
        assert_eq!(words, vec![v]);
        // continuation leading spaces survive verbatim.
        assert_eq!(words[0], "line1\n    indented");
    }

    #[test]
    fn multiline_value_with_two_lines_kept_whole() {
        let v = "first\nsecond line";
        assert_eq!(split_arg_words(v), vec![v]);
    }

    #[test]
    fn tab_in_single_line_stays_in_word() {
        // tabs are never argv separators (only spaces split).
        assert_eq!(split_arg_words("a\tb"), vec!["a\tb"]);
    }

    #[test]
    fn w4_r1_multiline_utf8_and_empty_line_kept_whole() {
        let v = "中文第一行\n  中文第二行";
        assert_eq!(split_arg_words(v), vec![v]);
        let e = "first\n\nlast";
        assert_eq!(split_arg_words(e), vec![e]);
    }

    #[test]
    fn w4_r1_multiline_with_embedded_quotes_kept_whole() {
        let v = "he said \"hi\" ok\n    second line";
        assert_eq!(split_arg_words(v), vec![v]);
    }

    #[test]
    fn w4_r1_crlf_multiline_value_kept_whole() {
        let v = "line1\r\n    indented";
        assert_eq!(split_arg_words(v), vec![v]);
    }
}
