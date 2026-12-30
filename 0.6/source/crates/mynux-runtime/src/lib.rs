//! Tree-walking interpreter and command runtime for Mynux 0.3.

mod ast_clone;
mod async_runtime;
mod commands;
pub mod diagnostics;
pub mod error;
mod eval;
mod gc;
pub mod glob;
pub mod observer;
pub mod session;
#[cfg(test)]
mod slow_diag;
mod stdmod;
#[cfg(test)]
mod tests;
pub mod value;

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::rc::Rc;

pub use async_runtime::{AsyncRuntime, AsyncTask, Poll, TaskState};
pub use diagnostics::{render_error, ErrorCategory, SourceRegistry, StackFrame};
pub use error::{Diagnostic, RuntimeError};
pub use observer::{ObsFrame, ObsStopReason, RuntimeObserver};
pub use session::Session;
pub use stdmod::is_std_module;
pub use value::{
    env_assign, env_define, env_get, env_public_exports, is_erased_type, new_env, Binding,
    BindingKind, ClassValue, EnumDefValue, EnumValue, Env, FunctionValue, ModuleValue,
    ObjectInstance, ProcessResultValue, Value,
};

/// Maximum call depth for user functions. This limits recursive calls and
/// deep nesting of function/method calls to prevent stack overflow.
const MAX_CALL_DEPTH: usize = 512;

use mynux_ast::{Program, Stmt};
use mynux_gc::{ArenaGuard, GcStats, ObjectId};
use mynux_parser::parse_program;
use mynux_resolver::PathIndex;

use crate::commands::CmdArg;
use crate::value::FutureHandle;

/// One queued async body: executes the captured function call against the
/// runtime and returns the produced value (or propagates its error).
type AsyncBody = Box<dyn FnOnce(&mut Runtime, u64) -> Result<Value, RuntimeError> + 'static>;

pub struct IoCtx {
    pub out: Vec<u8>,
    pub err: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct RunOutcome {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

pub struct Runtime {
    pub session: Session,
    pub resolver: PathIndex,
    pub main_path: PathBuf,
    pub project_root: PathBuf,
    pub modules: HashMap<String, Rc<ModuleValue>>,
    pub loading: Vec<String>,
    pub io_stack: Vec<IoCtx>,
    pub stdin_stack: Vec<Vec<u8>>,
    pub pending_exit: Option<i32>,
    pub call_depth: usize,
    pub current_module: String,
    /// Registered source texts used by the diagnostic renderer.
    pub(crate) diag_sources: SourceRegistry,
    /// Current user-function call stack.  Only user functions / methods /
    /// constructors push frames; natives, builtins, external commands and
    /// capture/run subshells do not.
    pub(crate) diag_stack: Vec<StackFrame>,
    /// Module name -> resolved file path, for diagnostic locations.
    pub(crate) module_paths: HashMap<String, String>,
    /// Label of the source file currently being evaluated.
    pub(crate) current_file: Option<Rc<str>>,
    /// GC arena guard: held for the whole Runtime lifetime so composite
    /// allocations register against this runtime's arena.
    pub(crate) _arena: ArenaGuard,
    /// Active lexical environments on the interpreter call stack.  These are
    /// GC roots alongside the cached module table and temporary managed roots.
    pub(crate) active_envs: Vec<Env>,
    /// Temporary managed roots: for-loop snapshots, match subjects, and other
    /// values that must survive across body safe points.
    pub(crate) managed_roots: Vec<Value>,
    /// Last `time.now_ms()` result, kept so successive calls stay
    /// monotonically non-decreasing even if the system clock steps back.
    pub(crate) last_now_ms: i64,
    /// Deterministic non-cryptographic PRNG backing `std.random`.
    pub(crate) rng: mynux_std::random::Rng,
    /// Registry of live `std.net` handles (listeners and streams).  Owned by
    /// this runtime: dropping the runtime drops the map and closes every OS
    /// socket through the handle's `Drop` impl; no socket is held globally.
    pub(crate) net_handles: std::collections::HashMap<i64, mynux_std::net::NetHandle>,
    /// Next handle id handed out by [`Self::net_register`].
    pub(crate) next_net_handle: i64,
    /// Executed statement/back-edge step counter for the run backend.
    ///
    /// Mirrors the VM instruction-step budget (ISS-P0-04): a runaway loop must
    /// terminate in bounded time instead of hanging the process.
    pub(crate) steps: u64,
    /// Step budget for the run backend; aligned with the VM default
    /// (`mynux-vm` DEFAULT_MAX_STEPS = 10_000_000).
    pub(crate) max_steps: u64,

    /// Set by the `read` builtin: whether the last `read` hit EOF.  `read`
    /// keeps the shell contract of a non-zero exit status at EOF so that
    /// `read line and echo ...` style chains still work.
    pub(crate) read_last_eof: bool,
    /// Value the last internal command stage produced.  Only the `read`
    /// builtin publishes one (a Bool: true = line read, false = EOF); every
    /// other builtin leaves this `None`.
    pub(crate) read_last_value: Option<Value>,

    /// Script arguments: `args` (the positional list) and `$0`.  Positional
    /// `$1..$9`, `$@` and `$#` are derived from the list at expansion time.
    pub(crate) script_args: Vec<String>,
    /// Program name reported as `$0` (`mynux run <file>` reports the file).
    pub(crate) script_name: String,

    /// Cooperative async task table (0.5 wave2 runtime foundation).
    pub(crate) async_tasks: crate::async_runtime::AsyncRuntime,
    /// Runnable async bodies waiting for the cooperative scheduler (FIFO).
    async_ready: std::collections::VecDeque<(u64, AsyncBody)>,
    /// Task currently executing its body, if any.
    current_task: Option<u64>,
    /// The object bound to `self` in the currently executing method, if any.
    /// Used to resolve `super` to the enclosing class's parent.
    pub(crate) current_self: Option<Value>,
    /// The class that declares the currently executing method.  `super`
    /// resolves against this class's ancestor chain (not the dynamic type
    /// of `self`), so an inherited method still reaches its own ancestors.
    pub(crate) current_method_class: Option<Rc<ClassValue>>,
    /// Type-parameter names of the function currently executing (erased).
    /// Pushed/popped around every user-function call so `let x:T` inside a
    /// generic function erases `T` the same way the VM does.
    pub(crate) generic_params_in_scope: Vec<String>,
    /// Attached runtime observer (debugger / profiler); `None` by default.
    /// No-op hot path: only a single `Option` check when detached.
    pub(crate) observer: Option<Box<dyn RuntimeObserver>>,
}

/// Default run-backend step budget.
///
/// Conceptually aligned with the VM instruction-step limit (`mynux-vm`
/// `DEFAULT_MAX_STEPS = 10_000_000`).  The run backend is a tree-walker: one
/// "step" here is one executed statement, which is coarser and far slower than
/// a VM instruction, so the debug default is tuned to a value that lets the
/// tightest runaway loop exit within ~5 s instead of hanging; release builds
/// and the VM use the larger instruction-aligned budget.  The constant is
/// exposed so tests / a future CLI flag can override it via
/// [`Self::set_max_steps`].
pub const DEFAULT_MAX_STEPS: u64 = 2_500_000;
/// Reference VM instruction budget this run-side budget corresponds to.
pub const VM_REFERENCE_MAX_STEPS: u64 = 10_000_000;

impl Runtime {
    pub fn new(main_path: PathBuf) -> Self {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let session = Session::from_current();
        let resolver = PathIndex::from_env();
        Self::with_session(main_path, session, resolver, cwd)
    }

    pub fn with_session(
        main_path: PathBuf,
        session: Session,
        _resolver: PathIndex,
        fallback_root: PathBuf,
    ) -> Self {
        let abs_main = if main_path.is_absolute() {
            session::normalize_path(&main_path)
        } else {
            session::normalize_path(&session.cwd.join(&main_path))
        };
        let resolver = PathIndex::from_path_var(
            Some(&session.env_get("PATH").cloned().unwrap_or_default()),
            session.cwd.clone(),
        );
        let project_root = find_project_root(&abs_main).unwrap_or(fallback_root);
        let _arena = gc::enter_arena();
        Self {
            session,
            resolver,
            main_path: abs_main,
            project_root,
            modules: HashMap::new(),
            loading: Vec::new(),
            io_stack: Vec::new(),
            stdin_stack: Vec::new(),
            pending_exit: None,
            call_depth: 0,
            current_module: String::new(),
            diag_sources: SourceRegistry::new(),
            diag_stack: Vec::new(),
            module_paths: HashMap::new(),
            current_file: None,
            active_envs: Vec::new(),
            managed_roots: Vec::new(),
            last_now_ms: 0,
            rng: mynux_std::random::Rng::new(mynux_std::random::DEFAULT_SEED),
            net_handles: std::collections::HashMap::new(),
            next_net_handle: 1,
            steps: 0,
            max_steps: DEFAULT_MAX_STEPS,
            read_last_eof: false,
            read_last_value: None,
            script_args: Vec::new(),
            script_name: String::new(),
            async_tasks: crate::async_runtime::AsyncRuntime::new(),
            async_ready: std::collections::VecDeque::new(),
            current_task: None,
            current_self: None,
            current_method_class: None,
            generic_params_in_scope: Vec::new(),
            observer: None,
            _arena,
        }
    }

    /// Provide the script arguments passed after the file name on the command
    /// line (`mynux run f.mynux a b c`).  They become the read-only global
    /// list `args`, the shell positionals `$0..$9` / `$@` / `$#`, and the
    /// single parameter of `function main args:List { ... }`.
    pub fn set_script_args(&mut self, name: impl Into<String>, args: Vec<String>) {
        self.script_name = name.into();
        self.script_args = args;
    }

    pub fn emit_out(&mut self, s: &str) {
        if let Some(ctx) = self.io_stack.last_mut() {
            ctx.out.extend_from_slice(s.as_bytes());
        } else {
            let mut so = std::io::stdout();
            let _ = so.write_all(s.as_bytes());
            let _ = so.flush();
        }
    }

    pub fn emit_out_bytes(&mut self, bytes: &[u8]) {
        if let Some(ctx) = self.io_stack.last_mut() {
            ctx.out.extend_from_slice(bytes);
        } else {
            let mut so = std::io::stdout();
            let _ = so.write_all(bytes);
            let _ = so.flush();
        }
    }

    pub fn emit_err(&mut self, s: &str) {
        if let Some(ctx) = self.io_stack.last_mut() {
            ctx.err.extend_from_slice(s.as_bytes());
        } else {
            let mut se = std::io::stderr();
            let _ = se.write_all(s.as_bytes());
            let _ = se.flush();
        }
    }

    pub fn emit_err_bytes(&mut self, bytes: &[u8]) {
        if let Some(ctx) = self.io_stack.last_mut() {
            ctx.err.extend_from_slice(bytes);
        } else {
            let mut se = std::io::stderr();
            let _ = se.write_all(bytes);
            let _ = se.flush();
        }
    }

    /// Register source text under a label (file path or module name) so the
    /// diagnostic renderer can print the offending source line and caret.
    pub fn register_source(&mut self, label: impl Into<String>, source: impl Into<String>) {
        self.diag_sources.add(label, source);
    }

    /// Access the registered source texts for diagnostic rendering.
    pub fn sources(&self) -> &SourceRegistry {
        &self.diag_sources
    }

    /// Push a user-function frame onto the diagnostic call stack.  The frame is
    /// moved in, so the hot call path does not clone its name/file fields.
    pub(crate) fn diag_push(&mut self, frame: StackFrame) {
        self.diag_stack.push(frame);
    }

    /// Pop the most recent user-function frame.
    pub(crate) fn diag_pop(&mut self) {
        self.diag_stack.pop();
    }

    /// Snapshot the current diagnostic call stack, oldest frame first.
    pub(crate) fn diag_snapshot(&self) -> Vec<StackFrame> {
        self.diag_stack.clone()
    }

    /// Snapshot the current diagnostic call stack, innermost frame first.
    ///
    /// Used only on an error-unwind path; successful calls pay no clone.
    pub(crate) fn diag_snapshot_top_first(&self) -> Vec<StackFrame> {
        let mut frames = self.diag_stack.clone();
        frames.reverse();
        frames
    }

    /// Restore a previously snapshotted diagnostic call stack (used around
    /// capture/run subshell boundaries so subcontexts cannot leak frames).
    pub(crate) fn diag_restore(&mut self, snapshot: Vec<StackFrame>) {
        self.diag_stack = snapshot;
    }

    /// Attach the nearest enclosing span and current source file to an error
    /// that does not already record one.
    pub(crate) fn note_location(
        &mut self,
        mut err: RuntimeError,
        span: Option<mynux_ast::Span>,
    ) -> RuntimeError {
        err.note_location(span, self.current_file.as_deref().map(str::to_owned));
        err
    }

    /// Attach the given frame stack to an error escaping a user function.
    /// If the error already carries a stack (an inner frame already escaped
    /// through a nested call), the existing frames are kept untouched so an
    /// outer call boundary cannot overwrite them.
    pub(crate) fn attach_stack(
        &mut self,
        mut err: RuntimeError,
        stack: Vec<StackFrame>,
    ) -> RuntimeError {
        let d = err.diagnostic_mut();
        if d.stack.is_empty() {
            d.stack = stack;
        }
        err
    }

    // ------------------------------------------------------------------
    // GC roots, safe points, and test-facing API
    // ------------------------------------------------------------------

    /// Collect the ObjectIds of all GC roots reachable from the interpreter:
    /// active call-stack environments, cached modules, and temporary managed
    /// roots (for snapshots, match subjects).
    pub(crate) fn gc_roots(&self) -> Vec<ObjectId> {
        let mut roots: Vec<ObjectId> = Vec::new();
        for env in &self.active_envs {
            roots.push(Rc::as_ptr(env) as ObjectId);
        }
        for module in self.modules.values() {
            roots.push(Rc::as_ptr(module) as ObjectId);
        }
        for v in &self.managed_roots {
            if let Some(id) = gc::value_id(v) {
                roots.push(id);
            }
        }
        for v in self.async_tasks.root_values() {
            if let Some(id) = gc::value_id(&v) {
                roots.push(id);
            }
        }
        roots
    }

    /// Run a collection if the allocation threshold has been reached.  Called
    /// only at statement-level safe points, never inside expression
    /// evaluation.
    #[inline]
    pub(crate) fn maybe_collect(&mut self) {
        if gc::should_collect() {
            let roots = self.gc_roots();
            gc::run_collect(&roots);
        }
    }

    /// Push a value onto the temporary managed-root list for the current body.
    pub(crate) fn push_managed(&mut self, v: Value) {
        self.managed_roots.push(v);
    }

    /// Restore the managed-root list to a previous length.
    pub(crate) fn restore_managed(&mut self, len: usize) {
        self.managed_roots.truncate(len);
    }

    /// Override the run-backend step budget (tests / future CLI flag).
    pub fn set_max_steps(&mut self, max: u64) {
        self.max_steps = max;
    }

    /// Attach a runtime observer (debugger / profiler). Replaces any previous one.
    pub fn set_observer(&mut self, observer: Box<dyn RuntimeObserver>) {
        self.observer = Some(observer);
    }

    /// Detach and return the attached observer, if any.
    pub fn take_observer(&mut self) -> Option<Box<dyn RuntimeObserver>> {
        self.observer.take()
    }

    /// Emit a statement-line event to the attached observer (no-op when detached).
    ///
    /// `#[inline]`: this runs once per executed statement; when the observer is
    /// detached the whole call must collapse to a single `is_some` test at the
    /// call site instead of a real function call per statement.
    #[inline]
    pub(crate) fn obs_line(&mut self, line: u32) {
        if let Some(o) = self.observer.as_mut() {
            let src = self.current_file.as_deref().unwrap_or("");
            o.on_line(src, line);
        }
    }

    /// Emit a function-entry event to the attached observer (no-op when detached).
    pub(crate) fn obs_call(&mut self, name: &str, line: u32, col: u32) {
        if let Some(o) = self.observer.as_mut() {
            o.on_call(name, line, col);
        }
    }

    /// Emit a function-exit event to the attached observer (no-op when detached).
    pub(crate) fn obs_return(&mut self, name: &str) {
        if let Some(o) = self.observer.as_mut() {
            o.on_return(name);
        }
    }

    /// Current user-function call stack as read-only frame snapshots, top first.
    ///
    /// Sourced from the diagnostic frame stack; does not mutate interpreter state.
    /// The debugger consumes this at a stop point to build `stackTrace` frames.
    pub fn debug_stack_frames(&self) -> Vec<ObsFrame> {
        let mut frames: Vec<ObsFrame> = self
            .diag_snapshot()
            .into_iter()
            .map(|f| ObsFrame {
                function: f.function.to_string(),
                line: f.span.line,
                col: f.span.col,
                source: f.file.as_deref().map(str::to_owned),
            })
            .collect();
        frames.reverse();
        frames
    }

    /// Emit a stop event to the attached observer (no-op when detached).
    pub(crate) fn obs_stop(&mut self, reason: ObsStopReason) {
        if self.observer.is_some() {
            let frames = self.debug_stack_frames();
            if let Some(o) = self.observer.as_mut() {
                o.on_stop(reason, &frames);
            }
        }
    }

    // ------------------------------------------------------------------
    // Async / future facade (evaluator wiring lands with the A frontend round)
    // ------------------------------------------------------------------

    /// Spawn a new async task; returns its task id.  A `Some` value marks an
    /// already-resolved future.
    pub fn async_spawn(&mut self, value: Option<Value>) -> u64 {
        self.async_tasks.spawn(value)
    }

    /// Await a task from the optional current task; see [`AsyncRuntime::await_task`].
    pub fn async_await(&mut self, target: u64, current: Option<u64>) -> Result<Poll, RuntimeError> {
        self.async_tasks.await_task(target, current)
    }

    /// Resolve a pending task with a result value.
    pub fn async_complete(&mut self, id: u64, value: Value) -> Result<(), RuntimeError> {
        self.async_tasks.complete(id, value)
    }

    /// Resolve a pending task with an error; await propagates it.
    pub fn async_fail(&mut self, id: u64, err: RuntimeError) -> Result<(), RuntimeError> {
        self.async_tasks.fail(id, err)
    }

    /// Cancel a pending task and wake its waiters.
    pub fn async_cancel(&mut self, id: u64) -> Result<(), RuntimeError> {
        self.async_tasks.cancel(id)
    }

    /// Language-facing cancel.
    ///
    /// Returns `true` when this call cancelled a task that was still
    /// `Pending`; `false` when the task was already terminal (`Ready` /
    /// `Failed` / `Cancelled`) and was left untouched.  A still-queued body
    /// is detached from the ready queue first so the cancelled task's body
    /// never executes.  An unknown task id remains a hard runtime error.
    pub(crate) fn async_cancel_bool(&mut self, id: u64) -> Result<bool, RuntimeError> {
        if self.async_tasks.state(id) == Some(TaskState::Pending) {
            self.detach_ready(id);
        }
        self.async_tasks.cancel_bool(id)
    }

    /// Remove a queued async body from the FIFO ready queue without running it.
    fn detach_ready(&mut self, id: u64) {
        self.async_ready.retain(|(tid, _)| *tid != id);
    }

    /// Spawn an `async function` call as a cooperative task and return its
    /// Future handle immediately.  The captured function closure, self value
    /// and argument values are registered as GC roots for the task's lifetime.
    pub(crate) fn async_spawn_call(
        &mut self,
        fv: &Rc<FunctionValue>,
        args: Vec<CmdArg>,
        self_val: Option<Value>,
        caller_env: &Env,
    ) -> Result<Value, RuntimeError> {
        let mut captured: Vec<Value> = vec![Value::Function(fv.clone())];
        if let Some(sv) = &self_val {
            captured.push(sv.clone());
        }
        captured.extend(args.iter().map(|a| a.value.clone()));

        let id = self.async_tasks.spawn_with(None, captured);

        let fv = fv.clone();
        let env = caller_env.clone();
        let args = args.clone();
        let sv = self_val.clone();
        let body: AsyncBody = Box::new(move |rt, _tid| rt.call_sync_body(&fv, args, sv, &env));
        self.async_ready.push_back((id, body));

        Ok(Value::Future(Rc::new(FutureHandle { task: id })))
    }

    /// Run the next queued async body to completion.  Returns `Ok(false)` when
    /// the ready queue is empty.  A produced value resolves the task Ready; a
    /// propagated error marks it Failed.
    pub(crate) fn async_drain_one(&mut self) -> Result<bool, RuntimeError> {
        let Some((id, body)) = self.async_ready.pop_front() else {
            return Ok(false);
        };
        // Defensive: a body that reached a terminal state (e.g. cancelled
        // between queue placement and drain) must not run.
        if matches!(
            self.async_tasks.state(id),
            Some(TaskState::Cancelled) | Some(TaskState::Ready) | Some(TaskState::Failed)
        ) {
            return Ok(true);
        }
        self.current_task = Some(id);
        let result = body(self, id);
        self.current_task = None;
        match result {
            Ok(v) => {
                let _ = self.async_tasks.complete(id, v);
            }
            Err(e) => {
                let _ = self.async_tasks.fail(id, e);
            }
        }
        Ok(true)
    }

    /// Drain every currently queued async body (FIFO) until the ready queue is
    /// empty.  Used after the main body completes so fire-and-forget async
    /// side effects still run.  Task-local errors are recorded on the task and
    /// do not abort the drain.
    pub(crate) fn async_drain_all(&mut self) -> Result<(), RuntimeError> {
        while self.async_drain_one()? {
            self.check_step()?;
        }
        Ok(())
    }

    /// Await a Future handle: poll until Ready/Failed/Cancelled, draining other
    /// ready cooperative tasks while the target is still pending.  If the
    /// target remains pending with no other runnable body, the runtime reports
    /// an ordinary runtime error instead of hanging the caller.
    pub(crate) fn await_future(&mut self, id: u64) -> Result<Value, RuntimeError> {
        loop {
            match self.async_tasks.await_task(id, self.current_task)? {
                Poll::Ready(v) => return Ok(v),
                Poll::Failed(e) => return Err(e),
                Poll::Cancelled(_) => return Err(RuntimeError::new("Future 对应的异步任务已取消")),
                Poll::Pending(_) => {
                    self.check_step()?;
                    if self.async_ready.is_empty() {
                        return Err(RuntimeError::new(
                            "异步任务尚未完成，且无其他可推进任务（可能存在未被等待的阻塞 Future）",
                        ));
                    }
                    self.async_drain_one()?;
                }
            }
        }
    }

    /// Tick one executed statement against the step budget.
    ///
    /// Exceeding the budget raises an ordinary runtime error (category
    /// `Runtime`, `cli_code = 1`, `code = 1`) aligned with the VM step-limit
    /// contract, so a runaway loop exits bounded instead of hanging.
    #[inline]
    pub(crate) fn check_step(&mut self) -> Result<(), crate::error::RuntimeError> {
        self.steps += 1;
        if self.steps > self.max_steps {
            return Err(crate::error::RuntimeError::new(format!(
                "run: 执行步数超过上限 {}（当前上限 {}，可用 mynux run --max-steps N 调整；可能存在死循环）",
                self.steps, self.max_steps
            )));
        }
        Ok(())
    }

    // ------------------------------------------------------------------
    // std.net handle registry
    // ------------------------------------------------------------------

    /// Register a fresh network handle and return its integer id.
    pub(crate) fn net_register(&mut self, handle: mynux_std::net::NetHandle) -> i64 {
        let id = self.next_net_handle;
        self.next_net_handle += 1;
        self.net_handles.insert(id, handle);
        id
    }

    /// Borrow a registered network handle by id.
    pub(crate) fn net_get(&self, id: i64) -> Result<&mynux_std::net::NetHandle, RuntimeError> {
        self.net_handles
            .get(&id)
            .ok_or_else(|| RuntimeError::new(format!("网络句柄 {} 不存在或已关闭", id)))
    }

    /// Mutably borrow a registered network handle by id.
    pub(crate) fn net_get_mut(
        &mut self,
        id: i64,
    ) -> Result<&mut mynux_std::net::NetHandle, RuntimeError> {
        self.net_handles
            .get_mut(&id)
            .ok_or_else(|| RuntimeError::new(format!("网络句柄 {} 不存在或已关闭", id)))
    }

    /// Close and remove a network handle.  The socket itself is closed when
    /// the stored handle is dropped here.
    pub(crate) fn net_close(&mut self, id: i64) -> Result<(), RuntimeError> {
        match self.net_handles.remove(&id) {
            Some(_) => Ok(()),
            None => Err(RuntimeError::new(format!("网络句柄 {} 不存在或已关闭", id))),
        }
    }

    /// Test-facing: force a full GC collection using the current root set.
    pub fn gc_collect(&mut self) -> GcStats {
        let roots = self.gc_roots();
        gc::run_collect(&roots)
    }

    /// Test-facing: snapshot GC statistics.
    pub fn gc_stats(&self) -> Option<GcStats> {
        gc::stats()
    }

    /// Test-facing: override the allocation threshold that triggers collection.
    pub fn set_gc_threshold(&self, threshold: usize) {
        gc::set_threshold(threshold);
    }

    /// Parse and execute source in a fresh root environment.  Returns captured
    /// output (useful for tests and embedding).
    pub fn run_source_captured(
        &mut self,
        src: &str,
        origin: &str,
    ) -> Result<RunOutcome, Vec<mynux_parser::ParseError>> {
        let program = parse_program(src)?;
        self.register_source(origin, src);
        let prev_file = self.current_file.clone();
        self.current_file = Some(Rc::from(origin));
        let env = new_env(None);
        let prev_stack = std::mem::take(&mut self.io_stack);
        self.io_stack.push(IoCtx {
            out: Vec::new(),
            err: Vec::new(),
        });
        let result = self.run_program_in_env(&program, env);
        let ctx = self.io_stack.pop().unwrap_or(IoCtx {
            out: Vec::new(),
            err: Vec::new(),
        });
        self.io_stack = prev_stack;
        self.current_file = prev_file;
        match result {
            Ok(code) => {
                self.obs_stop(ObsStopReason::Exited);
                Ok(RunOutcome {
                    exit_code: code,
                    stdout: String::from_utf8_lossy(&ctx.out).to_string(),
                    stderr: String::from_utf8_lossy(&ctx.err).to_string(),
                })
            }
            Err(e) => {
                let mut err = String::from_utf8_lossy(&ctx.err).to_string();
                if !err.is_empty() && !err.ends_with('\n') {
                    err.push('\n');
                }
                Err(vec![mynux_parser::ParseError {
                    message: e.message,
                    span: Default::default(),
                    fatal: false,
                }])
            }
        }
    }

    /// Execute a parsed REPL chunk without auto-invoking `main`.
    /// Returns `Some(code)` if `exit` was called.
    pub fn repl_exec(&mut self, program: &Program, env: &Env) -> Result<Option<i32>, RuntimeError> {
        if self.current_file.is_none() {
            self.current_file = Some(Rc::from(self.main_path.to_string_lossy().as_ref()));
        }
        let flow = eval::exec_statements(self, &program.items, env)?;
        match flow {
            eval::Flow::Normal => {
                if let Some(code) = self.pending_exit.take() {
                    Ok(Some(code))
                } else {
                    Ok(None)
                }
            }
            eval::Flow::Exit(code) => {
                self.pending_exit = None;
                Ok(Some(code))
            }
            eval::Flow::Return(_) => Err(RuntimeError::new("return 只能出现在函数内部")),
            eval::Flow::Break | eval::Flow::Continue => {
                Err(RuntimeError::new("break/continue 只能出现在循环内部"))
            }
        }
    }

    /// Execute a parsed REPL chunk without auto-invoking `main`.
    pub fn exec_in_env(&mut self, program: &Program, env: &Env) -> Result<i32, RuntimeError> {
        if self.current_file.is_none() {
            self.current_file = Some(Rc::from(self.main_path.to_string_lossy().as_ref()));
        }
        let flow = eval::exec_statements(self, &program.items, env)?;
        match flow {
            eval::Flow::Normal => Ok(self.pending_exit.take().unwrap_or(0)),
            eval::Flow::Exit(code) => Ok(code),
            eval::Flow::Return(_) => Err(RuntimeError::new("return 只能出现在函数内部")),
            eval::Flow::Break | eval::Flow::Continue => {
                Err(RuntimeError::new("break/continue 只能出现在循环内部"))
            }
        }
    }

    pub fn run_program_in_env(&mut self, program: &Program, env: Env) -> Result<i32, RuntimeError> {
        self.active_envs.push(env.clone());
        let result = self.run_program_in_env_inner(program, env);
        self.active_envs.pop();
        result
    }

    fn run_program_in_env_inner(
        &mut self,
        program: &Program,
        env: Env,
    ) -> Result<i32, RuntimeError> {
        self.current_module = String::new();
        if self.current_file.is_none() {
            self.current_file = Some(Rc::from(self.main_path.to_string_lossy().as_ref()));
        }
        // Script arguments are exposed as a read-only global list named `args`
        // before any user statement runs, so `let n collections.len $args`
        // works at module top level and inside every function.  The list is
        // always defined (empty when the script got no arguments), so a script
        // never has to special-case the zero-argument invocation.
        if env_get(&env, "args").is_none() {
            let items: Vec<Value> = self
                .script_args
                .iter()
                .map(|a| Value::text(a.clone()))
                .collect();
            env_define(
                &env,
                "args",
                Value::list(items),
                false,
                false,
                BindingKind::Const,
                None,
            )?;
        }
        // Optional staged profiling (off by default): set `MNUX_RUNTIME_PROFILE=1`
        // to print eval / main / total wall-clock to stderr.  Does not affect
        // program output, exit codes, or the default path.
        let profile = std::env::var("MNUX_RUNTIME_PROFILE").is_ok();
        let t_total = std::time::Instant::now();
        let t_eval = std::time::Instant::now();
        let flow = eval::exec_statements(self, &program.items, &env)?;
        let eval_elapsed = t_eval.elapsed();
        match flow {
            eval::Flow::Normal => {}
            eval::Flow::Exit(code) => return Ok(code),
            eval::Flow::Return(_) => {
                return Err(RuntimeError::new("return 只能出现在函数内部"));
            }
            eval::Flow::Break | eval::Flow::Continue => {
                return Err(RuntimeError::new("break/continue 只能出现在循环内部"));
            }
        }
        if self.pending_exit.is_some() {
            return Ok(self.pending_exit.take().unwrap_or(0));
        }
        // Call main if defined as a user function in the root scope.
        let main_val = {
            let scope = env.borrow();
            scope.vars.get("main").map(|b| (b.value.clone(), b.kind))
        };
        if let Some((Value::Function(f), BindingKind::Function)) = main_val {
            if f.def.params.len() > 1 {
                return Err(RuntimeError::new(format!(
                    "入口函数 main 最多只接受 1 个参数（脚本参数列表 args:List），实际声明了 {} 个",
                    f.def.params.len()
                )));
            }
            let main_args: Vec<CmdArg> = if f.def.params.len() == 1 {
                let items: Vec<Value> = self
                    .script_args
                    .iter()
                    .map(|a| Value::text(a.clone()))
                    .collect();
                vec![CmdArg {
                    value: Value::list(items),
                    bare_ident: None,
                    bare_number: None,
                }]
            } else {
                Vec::new()
            };
            let t_main = std::time::Instant::now();
            let ret = self.call_function(&f, main_args, None, &env)?;
            let main_elapsed = t_main.elapsed();
            if let Some(code) = self.pending_exit.take() {
                if profile {
                    eprintln!(
                        "[mynux-runtime-profile] eval={:?} main={:?} total={:?} steps={}",
                        eval_elapsed,
                        main_elapsed,
                        t_total.elapsed(),
                        self.steps
                    );
                }
                return Ok(code);
            }
            // Drain fire-and-forget async tasks spawned by `main` before exiting.
            self.async_drain_all()?;
            if profile {
                eprintln!(
                    "[mynux-runtime-profile] eval={:?} main={:?} total={:?} steps={}",
                    eval_elapsed,
                    main_elapsed,
                    t_total.elapsed(),
                    self.steps
                );
            }
            return match ret {
                Value::Int(i) => Ok((i & 0xff) as i32),
                Value::Null => Ok(0),
                other => Err(RuntimeError::type_error(format!(
                    "main 必须返回 Int 或 Null，实际返回 {}",
                    other.type_name()
                ))),
            };
        }
        self.async_drain_all()?;
        if profile {
            eprintln!(
                "[mynux-runtime-profile] eval={:?} main=n/a total={:?} steps={}",
                eval_elapsed,
                t_total.elapsed(),
                self.steps
            );
        }
        // No `main`: a file holding only declarations used to exit 0 silently.
        // A top-level executable statement already ran above, so only a
        // declaration-only program needs the entry-point diagnostic.  An empty
        // program (no statements at all) stays a valid no-op: nothing is
        // declared, so nothing can be a misspelled entry point, and empty
        // inputs are used as cold-start benchmarks.
        if !program.items.is_empty() && !has_top_level_executable(&program) {
            match near_miss_entry(&program) {
                Some(name) => {
                    return Err(RuntimeError::entry_error(format!(
                        "找不到入口函数 main；疑似入口拼写错误：{} -> main（请改名或在文件末尾声明 function main）",
                        name
                    )));
                }
                None => {
                    return Err(RuntimeError::entry_error(
                        "找不到入口函数 main：本文件只有函数/类/接口/枚举声明，没有任何可执行语句",
                    ));
                }
            }
        }
        Ok(self.session.last_status)
    }
}

/// True when the program contains a statement that runs at load time (a
/// command, an expression statement, a `let`/`const`/`set`, control flow, ...).
/// Declarations alone do not count.
fn has_top_level_executable(program: &Program) -> bool {
    program.items.iter().any(|stmt| {
        !matches!(
            stmt,
            Stmt::Function(_)
                | Stmt::Class(_)
                | Stmt::Interface(_)
                | Stmt::Enum(_)
                | Stmt::TypeAlias(_)
                | Stmt::Import { .. }
                | Stmt::Module { .. }
        )
    })
}

/// A declared function whose name is within edit distance 1-2 of `main`,
/// reported as a likely entry-point typo (`mian`, `mian`, `mian`).
fn near_miss_entry(program: &Program) -> Option<String> {
    let mut best: Option<(usize, String)> = None;
    for stmt in &program.items {
        let name = match stmt {
            Stmt::Function(f) => &f.name,
            Stmt::Class(c) => &c.name,
            _ => continue,
        };
        if name == "main" {
            continue;
        }
        let d = edit_distance(name, "main");
        if (1..=2).contains(&d) && best.as_ref().map(|(bd, _)| d < *bd).unwrap_or(true) {
            best = Some((d, name.clone()));
        }
    }
    best.map(|(_, n)| n)
}

/// Levenshtein distance over chars (small strings only).
fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut cur = vec![i];
        for j in 1..=b.len() {
            let cost = if a[i - 1] == b[j - 1] { 0 } else { 1 };
            cur.push((prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost));
        }
        prev = cur;
    }
    prev[b.len()]
}

pub fn find_project_root(main_path: &Path) -> Option<PathBuf> {
    let mut dir = main_path.parent()?.to_path_buf();
    loop {
        if dir.join("mynux.toml").is_file() {
            return Some(dir);
        }
        match dir.parent() {
            Some(p) if p != dir => dir = p.to_path_buf(),
            _ => break,
        }
    }
    None
}
