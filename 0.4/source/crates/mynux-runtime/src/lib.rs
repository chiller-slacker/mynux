//! Tree-walking interpreter and command runtime for Mynux 0.3.

mod commands;
pub mod diagnostics;
pub mod error;
mod eval;
mod gc;
pub mod glob;
pub mod session;
mod stdmod;
#[cfg(test)]
mod tests;
pub mod value;

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::rc::Rc;

pub use diagnostics::{render_error, ErrorCategory, SourceRegistry, StackFrame};
pub use error::{Diagnostic, RuntimeError};
pub use session::Session;
pub use value::{
    env_assign, env_define, env_get, env_public_exports, new_env, Binding, BindingKind, ClassValue,
    EnumDefValue, EnumValue, Env, FunctionValue, ModuleValue, ObjectInstance, ProcessResultValue,
    Value,
};

use mynux_ast::Program;
use mynux_gc::{ArenaGuard, GcStats, ObjectId};
use mynux_parser::parse_program;
use mynux_resolver::PathIndex;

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
    pub(crate) current_file: Option<String>,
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
}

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
            _arena,
        }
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

    /// Push a user-function frame onto the diagnostic call stack.
    pub(crate) fn diag_push(&mut self, frame: StackFrame) {
        self.diag_stack.push(frame);
    }

    /// Pop the most recent user-function frame.
    pub(crate) fn diag_pop(&mut self) {
        self.diag_stack.pop();
    }

    /// Snapshot the current diagnostic call stack.
    pub(crate) fn diag_snapshot(&self) -> Vec<StackFrame> {
        self.diag_stack.clone()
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
        err.note_location(span, self.current_file.clone());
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
        roots
    }

    /// Run a collection if the allocation threshold has been reached.  Called
    /// only at statement-level safe points, never inside expression
    /// evaluation.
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
        self.current_file = Some(origin.to_string());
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
            Ok(code) => Ok(RunOutcome {
                exit_code: code,
                stdout: String::from_utf8_lossy(&ctx.out).to_string(),
                stderr: String::from_utf8_lossy(&ctx.err).to_string(),
            }),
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
            self.current_file = Some(self.main_path.to_string_lossy().to_string());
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
            self.current_file = Some(self.main_path.to_string_lossy().to_string());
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
            self.current_file = Some(self.main_path.to_string_lossy().to_string());
        }
        let flow = eval::exec_statements(self, &program.items, &env)?;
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
            if !f.def.params.is_empty() {
                return Err(RuntimeError::new(format!(
                    "入口函数 main 不能带参数（声明了 {} 个）",
                    f.def.params.len()
                )));
            }
            let ret = self.call_function(&f, Vec::new(), None, &env)?;
            if let Some(code) = self.pending_exit.take() {
                return Ok(code);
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
        Ok(self.session.last_status)
    }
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
