//! Bytecode-driven native lowering (layered AST -> VM bytecode -> machine code).
//!
//! The native backend does **not** translate the AST straight to machine code.
//! The pipeline retained here is:
//!
//! ```text
//! source --parser--> AST --mynux_vm::compile_program--> VmProgram/Chunk/Op
//!        --validate subset--> lower Op to Cranelift IR --JITModule--> real machine code
//! ```
//!
//! Only the proven, closed Int/Bool/Text bytecode subset is compiled. Every
//! other opcode, container, member, class, exception or global binding is
//! rejected up front with [`NativeError`] / [`ErrorKind::Unsupported`] so the
//! upper layer can fall back to the VM before any external side effect happens.
//! The native path itself never delegates execution to the tree-walk or VM at
//! runtime.
//!
//! Arithmetic keeps i64 two's-complement wrapping; division and modulo are
//! guarded against zero and the `MIN / -1` trap. Type guards in the compiled
//! subset are checked at function entry / `CheckType`; a guard that cannot be
//! satisfied by the native i64 representation is refused before codegen.

use std::collections::HashMap;

use mynux_vm::{compile_program, Chunk, Op, VmProgram};

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{
    types, AbiParam, Block, BlockArg, ExternalName, Function, InstBuilder, MemFlagsData, Signature,
    UserFuncName, Value,
};
use cranelift_codegen::isa::{lookup as isa_lookup, CallConv, OwnedTargetIsa};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_codegen::RelocTarget;
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{default_libcall_names, FuncId, Linkage, Module};
use target_lexicon::Triple;

use crate::aot::AotTarget;
use crate::bridge::{
    self, DEPTH_ENTER, DEPTH_EXIT, ECHO_BOOL, ECHO_INT, ECHO_LINE, ECHO_LIT, PANIC, STEP_TICK,
    TYPE_ERROR,
};
use crate::error::NativeError;

// ---------------------------------------------------------------------------
// Subset validation
// ---------------------------------------------------------------------------

/// Value tag carried alongside an SSA operand. The native representation is
/// i64 throughout; a Text entry carries a bridge literal index instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tag {
    Int,
    Bool,
    Text,
    Null,
}

impl Tag {
    fn label(self) -> &'static str {
        match self {
            Tag::Int => "Int",
            Tag::Bool => "Bool",
            Tag::Text => "Text",
            Tag::Null => "Null",
        }
    }
}

/// Map a declared VM type annotation to the native representation tag.
/// Returns `None` for untyped or non-Int/Bool/Text/Null declarations, which the
/// conservative subset cannot prove and must defer to the VM.
fn tag_from_decl(ty: Option<&str>) -> Option<Tag> {
    match ty {
        Some("Int") => Some(Tag::Int),
        Some("Bool") => Some(Tag::Bool),
        Some("Text") => Some(Tag::Text),
        Some("Null") => Some(Tag::Null),
        _ => None,
    }
}

/// Map a declared VM type annotation to its VM `type_name()` spelling, used in
/// the guard diagnostics. Returns `None` for types the native subset cannot
/// represent.
fn decl_label(ty: Option<&str>) -> Option<&'static str> {
    tag_from_decl(ty).map(|t| t.label())
}

/// Check whether a `CheckType` annotation is representable inside the native
/// i64-only subset. Anything else (Float, List, Map, Object, Enum, custom
/// class, ...) is refused up front and left to the VM.
fn guard_type_supported(ty: &str) -> bool {
    matches!(ty.trim(), "Any" | "any" | "Int" | "Bool")
}

/// Return `Ok(())` when the opcode belongs to the compiled bytecode subset.
fn op_supported(op: &Op) -> bool {
    match op {
        Op::PushBool(_)
        | Op::PushInt(_)
        | Op::PushText(_)
        | Op::LoadLocal(_)
        | Op::DefineLocal(_)
        | Op::SetLocal(_)
        | Op::Neg
        | Op::Pos
        | Op::Not
        | Op::Add
        | Op::Sub
        | Op::Mul
        | Op::Div
        | Op::Mod
        | Op::Eq
        | Op::Ne
        | Op::Lt
        | Op::Gt
        | Op::Le
        | Op::Ge
        | Op::Jump(_)
        | Op::JumpIfFalse(_)
        | Op::JumpIfFalseKeep(_)
        | Op::JumpIfTrueKeep(_)
        | Op::CmpBranch(_, _)
        | Op::CheckBool
        | Op::Call(_, _)
        | Op::Return
        | Op::Pop
        | Op::Print(_) => true,
        Op::CheckType(ty) => guard_type_supported(ty),
        // Everything below is outside the proven subset and must go to the VM.
        Op::PushNull
        | Op::PushFloat(_)
        | Op::LoadGlobal(_)
        | Op::DefineGlobal(_)
        | Op::SetGlobal(_)
        | Op::MakeList(_)
        | Op::MakeMap(_)
        | Op::Range(_)
        | Op::BuiltinCall(_, _)
        | Op::MemberGet(_)
        | Op::MemberCall(_, _)
        | Op::SetMember(_)
        | Op::Construct(_, _)
        | Op::MethodCall(_, _)
        | Op::GuardReadonly(_)
        | Op::RedeclareError(_)
        // `read` / argv 需要 stdin 或脚本上下文，native 子集不提供：
        // 交回 VM/run，不静默算错。
        | Op::ReadInto { .. }
        | Op::LoadArgs
        | Op::LoadPositional(_)
        | Op::LoadStatus
        | Op::PushHandler { .. }
        | Op::PopHandler
        | Op::IterCheck
        | Op::ListLen
        | Op::ListGet
        | Op::IndexGet
        | Op::PushEnumDef { .. }
        | Op::MatchEnumTag { .. }
        | Op::MatchEnumPayload(_)
        | Op::Concat
        | Op::ConcatText
        | Op::WordSplit
        | Op::Throw
        | Op::PushModule(_)
        | Op::ImportRuntimeError(_) => false,
    }
}

/// The VM appends an implicit unreachable fallthrough `[PushNull, Return]` to
/// every chunk (global init chunk consists solely of this pair). It carries no
/// observable behavior. We treat that trailing pair as an inert stub instead
/// of admitting `PushNull` into the general subset (which would let a
/// `Print null` mis-evaluate). Returns the number of trailing inert ops (0 or
/// 2).
fn inert_tail_len(code: &[Op]) -> usize {
    if matches!(code, [.., Op::PushNull, Op::Return]) {
        2
    } else {
        0
    }
}

/// Per-chunk bytecode upper bound for the native codegen. A chunk whose body
/// exceeds this is refused up front and defers to the complete run backend
/// instead of letting a pathological expression reach deep codegen / JIT
/// emission. This is a safety backstop, not a semantic limit: the run/VM
/// backends keep their own, larger budgets.
///
/// Calibrated by `examples/threshold_probe.rs` on this host: the straight-line
/// addition chain lowers and verifies cleanly with no VerifierError through
/// 180k body ops (code ~3.25 bytes/op, stdout correct, no runtime fault); the
/// backstop is set below that observed ceiling with headroom. The upstream
/// parser / VM compilation recursion remains the shared ceiling at larger N.
const MAX_OPS_PER_CHUNK: usize = 120_000;

/// Validate a chunk's bytecode and record its entry/branch target PCs.
fn validate_chunk(prog: &VmProgram, idx: usize) -> Result<(), NativeError> {
    let chunk = &prog.chunks[idx];

    if chunk.self_slot.is_some() {
        return Err(NativeError::unsupported(format!(
            "chunk `{}` is bound to a class instance; native subset has no objects",
            chunk.name
        )));
    }
    for (i, ty) in chunk.param_types.iter().enumerate() {
        if tag_from_decl(ty.as_deref()).is_none() {
            return Err(NativeError::unsupported(format!(
                "chunk `{}` parameter {i} has type `{ty:?}`; native subset supports Int/Bool/Text/Null only",
                chunk.name
            )));
        }
    }
    if tag_from_decl(chunk.return_type.as_deref()).is_none() && chunk.return_type.is_some() {
        return Err(NativeError::unsupported(format!(
            "chunk `{}` returns `{}`; native subset supports Int/Bool/Text/Null only",
            chunk.name,
            chunk.return_type.as_deref().unwrap()
        )));
    }

    let tail = inert_tail_len(&chunk.code);
    let body: &[Op] = &chunk.code[..chunk.code.len() - tail];

    // Safety backstop: an over-sized chunk defers to the run backend rather than
    // pushing codegen / JIT emission into a deep, unboxed workload.
    if body.len() > MAX_OPS_PER_CHUNK {
        return Err(NativeError::unsupported(format!(
            "chunk `{}` body has {} operations (native backstop {MAX_OPS_PER_CHUNK}); defers to the complete run backend",
            chunk.name,
            body.len()
        )));
    }

    // A chunk that declares a typed return but never executes an explicit
    // `Return` falls through to the implicit Null return in the VM. The native
    // lowering emits the matching return-type guard on the fallthrough path
    // (see `lower_chunk`), so such chunks are accepted here instead of being
    // deferred to run.

    for (pc, op) in body.iter().enumerate() {
        if !op_supported(op) {
            return Err(NativeError::unsupported(format!(
                "chunk `{}` pc {pc} uses an unsupported opcode {:?}; native subset refuses it and defers to the VM",
                chunk.name,
                op_label(op)
            )));
        }
        // Branch targets must resolve inside the same program.
        let targets: &[usize] = match op {
            Op::Jump(t) | Op::JumpIfFalse(t) => std::slice::from_ref(t),
            Op::CmpBranch(_, t) => std::slice::from_ref(t),
            _ => &[],
        };
        for t in targets {
            if *t >= chunk.code.len() {
                return Err(NativeError::compile(format!(
                    "chunk `{}` pc {pc} branches out of range to {t}",
                    chunk.name
                )));
            }
        }
        if let Op::SetLocal(slot) = op {
            if let Some(name) = chunk.const_locals.get(slot) {
                return Err(NativeError::unsupported(format!(
                    "chunk `{}` assigns to immutable binding `{name}` (slot {slot}); native subset defers to the complete tree/run backend",
                    chunk.name
                )));
            }
        }
        if let Op::Call(callee, argc) = op {
            let callee_chunk = prog
                .chunks
                .get(*callee)
                .ok_or_else(|| NativeError::compile(format!("call to unknown chunk {callee}")))?;
            if *argc != callee_chunk.param_count {
                return Err(NativeError::unsupported(format!(
                    "chunk `{}` calls `{}` with {argc} args but it declares {}; signature mismatch",
                    chunk.name, callee_chunk.name, callee_chunk.param_count
                )));
            }
        }
    }
    Ok(())
}

fn op_label(op: &Op) -> &'static str {
    match op {
        Op::PushNull => "PushNull",
        Op::PushBool(_) => "PushBool",
        Op::PushInt(_) => "PushInt",
        Op::PushFloat(_) => "PushFloat",
        Op::PushText(_) => "PushText",
        Op::LoadLocal(_) => "LoadLocal",
        Op::LoadGlobal(_) => "LoadGlobal",
        Op::DefineLocal(_) => "DefineLocal",
        Op::DefineGlobal(_) => "DefineGlobal",
        Op::SetLocal(_) => "SetLocal",
        Op::SetGlobal(_) => "SetGlobal",
        Op::Pop => "Pop",
        Op::Neg => "Neg",
        Op::Pos => "Pos",
        Op::Not => "Not",
        Op::Add => "Add",
        Op::Sub => "Sub",
        Op::Mul => "Mul",
        Op::Div => "Div",
        Op::Mod => "Mod",
        Op::Eq => "Eq",
        Op::Ne => "Ne",
        Op::Lt => "Lt",
        Op::Gt => "Gt",
        Op::Le => "Le",
        Op::Ge => "Ge",
        Op::Jump(_) => "Jump",
        Op::JumpIfFalse(_) => "JumpIfFalse",
        Op::JumpIfFalseKeep(_) => "JumpIfFalseKeep",
        Op::JumpIfTrueKeep(_) => "JumpIfTrueKeep",
        Op::CmpBranch(_, _) => "CmpBranch",
        Op::CheckBool => "CheckBool",
        Op::Call(_, _) => "Call",
        Op::Return => "Return",
        Op::Print(_) => "Print",
        Op::MakeList(_) => "MakeList",
        Op::MakeMap(_) => "MakeMap",
        Op::Range(_) => "Range",
        Op::BuiltinCall(_, _) => "BuiltinCall",
        Op::MemberGet(_) => "MemberGet",
        Op::MemberCall(_, _) => "MemberCall",
        Op::SetMember(_) => "SetMember",
        Op::Construct(_, _) => "Construct",
        Op::MethodCall(_, _) => "MethodCall",
        Op::CheckType(_) => "CheckType",
        Op::GuardReadonly(_) => "GuardReadonly",
        Op::RedeclareError(_) => "RedeclareError",
        Op::PushHandler { .. } => "PushHandler",
        Op::PopHandler => "PopHandler",
        Op::IterCheck => "IterCheck",
        Op::ListLen => "ListLen",
        Op::ListGet => "ListGet",
        Op::IndexGet => "IndexGet",
        Op::PushEnumDef { .. } => "PushEnumDef",
        Op::MatchEnumTag { .. } => "MatchEnumTag",
        Op::MatchEnumPayload(_) => "MatchEnumPayload",
        Op::Concat => "Concat",
        Op::ConcatText => "ConcatText",
        Op::WordSplit => "WordSplit",
        Op::ReadInto { .. } => "ReadInto",
        Op::LoadArgs => "LoadArgs",
        Op::LoadPositional(_) => "LoadPositional",
        Op::LoadStatus => "LoadStatus",
        Op::Throw => "Throw",
        Op::PushModule(_) => "PushModule",
        Op::ImportRuntimeError(_) => "ImportRuntimeError",
    }
}

// ---------------------------------------------------------------------------
// Compiled program / evidence
// ---------------------------------------------------------------------------

/// Resolved relocation target for the standalone AOT image.
#[derive(Clone, Debug)]
pub enum AotRelocTarget {
    /// Bridge trampoline ordinal, matching `bridge::symbols()` order.
    Bridge(u8),
    /// Internal chunk index inside the same image.
    Chunk(u32),
}

/// A relocation record resolved against the standalone AOT image.
#[derive(Clone, Debug)]
pub struct AotReloc {
    pub offset: u32,
    pub kind: String,
    pub addend: i64,
    pub target: AotRelocTarget,
}

/// Per-chunk evidence that real machine code was produced.
#[derive(Clone, Debug)]
pub struct FuncEvidence {
    pub name: String,
    pub chunk_index: usize,
    pub code_bytes: usize,
    pub relocs: usize,
    /// Raw emitted machine code for the chunk (AOT image dump).
    pub bytes: Vec<u8>,
    /// Relocation records as `(offset, kind, target)` debug triples (AOT
    /// manifest); the standalone loader resolves them at link/load time.
    pub reloc_records: Vec<(u32, String, String)>,
    /// Resolved relocation records for the standalone AOT image (target +
    /// addend), consumed by the payload encoder.
    pub relocs_full: Vec<AotReloc>,
    pub addr: usize,
}

/// A compiled native program: owns the JIT module and the entry-point pointer.
pub struct NativeProgram {
    /// Retained to keep generated code and mappings alive for the program's
    /// lifetime; the entry pointer is used for execution.
    #[allow(dead_code)]
    module: JITModule,
    main_ptr: *const u8,
    /// Chunk index of the `main` entry (AOT payload entry point).
    main_index: usize,
    pub evidence: Vec<FuncEvidence>,
    /// CLI-level type error attached after execution (mirrors the tree/VM CLI
    /// check that `main` must return Int or Null). Computed from the statically
    /// known main return type; `None` when the main entry satisfies the CLI
    /// contract.
    cli_type_error: Option<String>,
    /// Literals registered by this program at compile time, captured under the
    /// compile lock so the AOT image bakes only this program's strings (not a
    /// concurrent neighbor's entries from the shared global table).
    literals: Vec<String>,
    /// Type-guard messages registered by this program, same isolation as above.
    messages: Vec<String>,
}

// Safety: the JIT module is only touched from the owning thread; the compiled
// program is immutable after construction, so sharing it behind an `Arc` across
// threads is sound (each `execute` runs synchronously on the calling thread).
unsafe impl Send for NativeProgram {}
unsafe impl Sync for NativeProgram {}

impl NativeProgram {
    /// Invoke the compiled `main` once and drain captured output.
    pub fn execute(&self) -> Result<NativeOutcome, NativeError> {
        bridge::reset_output();
        let entry: extern "C" fn() -> i64 = unsafe { std::mem::transmute(self.main_ptr) };
        let exit_code = entry();
        let (stdout, mut error, mut is_type_error) = bridge::take_outcome();
        // Attach the CLI-level main return-type check after the machine code
        // has run (the tree/VM CLI does the same after the interpreter exits).
        let mut cli_type_error = false;
        if let Some(cli_err) = &self.cli_type_error {
            error = Some(cli_err.clone());
            is_type_error = true;
            cli_type_error = true;
        }
        Ok(NativeOutcome {
            exit_code: exit_code as i32,
            stdout,
            error,
            is_type_error,
            cli_type_error,
        })
    }

    /// Addresses / sizes of the compiled functions (machine-code evidence).
    pub fn evidence(&self) -> &[FuncEvidence] {
        &self.evidence
    }

    /// CLI-level main return-type TypeError attached after execution (AOT
    /// payload packaging). `None` when `main` satisfies the Int/Null contract.
    pub fn cli_type_error(&self) -> Option<&str> {
        self.cli_type_error.as_deref()
    }

    /// Literals registered by this program, captured under the compile lock.
    /// The AOT image bakes these rather than the shared global table, so the
    /// emitted artifact contains only this program's own strings.
    pub fn literals(&self) -> &[String] {
        &self.literals
    }

    /// Type-guard messages registered by this program, same isolation.
    pub fn messages(&self) -> &[String] {
        &self.messages
    }

    /// Chunk index of the `main` entry (AOT payload entry point).
    pub fn main_chunk_index(&self) -> usize {
        self.main_index
    }
}

/// Result of one native execution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeOutcome {
    pub exit_code: i32,
    pub stdout: String,
    pub error: Option<String>,
    /// True when `error` is a `TypeError` (CLI exit 2), mirroring the VM.
    pub is_type_error: bool,
    /// True when the error is the post-execution CLI-level `main` return-type
    /// check. The tree/VM CLI preserves stdout captured before this check; the
    /// native CLI must do the same. Runtime guard TypeErrors keep discarding
    /// partial output.
    pub cli_type_error: bool,
}

/// Compile a Mynux source string once into a JIT-backed native program.
///
/// The source goes through the regular parser and `mynux-vm` bytecode
/// compiler first; this function only lowers the resulting proven bytecode
/// subset. Anything outside it returns [`NativeError`] with
/// [`ErrorKind::Unsupported`] so the upper layer can fall back to the VM.
/// Compile for the host JIT target (in-process execution; ISA/CC follow the host).
pub fn compile_once(src: &str) -> Result<NativeProgram, NativeError> {
    let _compile_lock = bridge::compile_lock();
    compile_once_impl(src, None)
}

/// Compile once for an explicit AOT artifact target (see [`compile_once_impl`]).
/// Used by the AOT packaging path; the module is never executed in-process.
///
/// The append-only literal/message tables are reset *inside* the compile lock so
/// this program's own registrations start at global index 0. The baked bridge
/// immediates therefore match the indices in the snapshot slice, and two
/// concurrent compilations cannot shift those indices (which would make the
/// emitted AOT image non-reproducible).
pub fn compile_aot_program(src: &str, target: AotTarget) -> Result<NativeProgram, NativeError> {
    let _compile_lock = bridge::compile_lock();
    crate::bridge::reset_tables();
    compile_once_impl(src, Some(target))
}

/// Compile once for an explicit AOT target. When `target` is `Some`, the
/// Cranelift ISA and calling convention are selected by the artifact target
/// (PE → Win64, ELF → SysV), independent of the compiling host, so the emitted
/// chunk machine code is host-independent and reproducible.
fn compile_once_impl(src: &str, target: Option<AotTarget>) -> Result<NativeProgram, NativeError> {
    // The compile critical section is held by the wrapper: JIT `compile_once`
    // locks; AOT `compile_aot_program` locks and resets the tables first. We
    // record the table lengths on entry and snapshot only the slice our own
    // lowering appends, so the baked AOT image contains only this program's own
    // strings and guard messages.
    let literals_from = bridge::literal_count();
    let messages_from = bridge::message_count();

    let program = mynux_parser::parse_program(src).map_err(|errs| {
        let msg = errs
            .iter()
            .map(|e| e.message.as_str())
            .collect::<Vec<_>>()
            .join("; ");
        NativeError::parse(msg)
    })?;

    // Layer 2: AST -> existing VM bytecode. The native backend consumes this.
    let vm_prog = compile_program(&program).map_err(|m| NativeError::unsupported(m))?;

    // 纯 JIT 路径只执行 `main`，`run`/`vm` 还会执行顶层语句（global init chunk）。
    // 顶层语句一旦有可观察副作用（echo、函数调用、赋值…），静默跳过就是丢用户
    // 代码——这里改为拒绝 JIT 并回退 `run`，让三后端输出一致。
    //
    // global chunk 的固定尾是 `[PushNull, Return]`（VM 自己追加的隐式返回），
    // 扣掉它之后体为空说明没有顶层语句，可以直接 JIT。
    if let Some(global) = vm_prog.chunks.first() {
        let tail = inert_tail_len(&global.code);
        if global.code.len() != tail {
            // 报出第一条具体语句，保持「回退原因可解释」：既让用户知道为什么
            // 没走 JIT，也让上层测试/日志能定位到真正的子集外构造（例如
            // `import std.collections` 或 `echo ...`）。
            let first = &global.code[0];
            return Err(NativeError::unsupported(format!(
                "程序含顶层语句（首条为 `{}`），该构造不在 native 子集内（unsupported subset）：\
                 native 只 JIT `main`，为避免静默丢弃顶层代码已回退完整运行后端",
                op_label(first)
            )));
        }
    }

    let main_index = vm_prog
        .main_index
        .ok_or_else(|| NativeError::unsupported("no `main` entry point for native subset"))?;
    let main_chunk = vm_prog
        .chunks
        .get(main_index)
        .ok_or_else(|| NativeError::compile("main_index does not resolve to a chunk"))?;
    // The native entry point is called through a zero-argument ABI below.  A
    // `main args:List` entry receives script argv in run/vm, but native has no
    // safe managed List handle or argv bridge to pass here.  Refuse every
    // parameterized main before generating machine code so execution can fall
    // back to run rather than reading an uninitialized register/stack slot.
    if main_chunk.param_count != 0 {
        return Err(NativeError::unsupported(format!(
            "native 不支持带参数的 main（声明了 {} 个参数）；main args:List 需要由 run/vm 提供脚本参数，已拒绝 native 执行",
            main_chunk.param_count
        )));
    }

    // Validate every chunk before any machine code is generated.
    for idx in 0..vm_prog.chunks.len() {
        validate_chunk(&vm_prog, idx)?;
    }

    // The CLI entry (`main`) must return Int/Null; a Bool (or other non-Int)
    // main return is a CLI-level TypeError (exit 2) in the full run. The
    // machine code still executes (its echo output is preserved), and the
    // check is attached to the outcome after execution, mirroring the tree/VM
    // CLI. Helper functions may still return any subset type.
    let cli_type_error = match vm_prog.chunks[main_index].return_type.as_deref() {
        None | Some("Int") | Some("Null") => None,
        Some(other) => Some(format!(
            "TypeError: main 必须返回 Int 或 Null，实际返回 {}",
            decl_label(Some(other)).unwrap_or(other)
        )),
    };

    let builder = match target {
        None => JITBuilder::new(default_libcall_names()).map_err(|e| {
            NativeError::compile_detailed(
                "native 后端初始化 JIT 失败；已回退完整运行后端",
                format!("JIT builder: {e}"),
            )
        })?,
        Some(t) => {
            let isa = build_target_isa(t)?;
            JITBuilder::with_isa(isa, default_libcall_names())
        }
    };
    let mut builder = builder;
    builder.symbols(bridge::symbols());
    let mut module = JITModule::new(builder);

    // Calling convention selected by the artifact target. The host JIT path
    // (`None`) inherits the host ISA's default; AOT paths pin the target CC so
    // the emitted chunk arg/return registers match the baked standalone stub.
    let cc = match target {
        Some(AotTarget::WindowsPe) => CallConv::WindowsFastcall,
        Some(AotTarget::LinuxElf) => CallConv::SystemV,
        None => module.isa().default_call_conv(),
    };

    let mut bridge_ids = HashMap::new();
    bridge_ids.insert(ECHO_LIT, declare_bridge(&mut module, ECHO_LIT, true, cc)?);
    bridge_ids.insert(ECHO_INT, declare_bridge(&mut module, ECHO_INT, true, cc)?);
    bridge_ids.insert(ECHO_BOOL, declare_bridge(&mut module, ECHO_BOOL, true, cc)?);
    bridge_ids.insert(
        ECHO_LINE,
        declare_bridge(&mut module, ECHO_LINE, false, cc)?,
    );
    bridge_ids.insert(PANIC, declare_bridge(&mut module, PANIC, true, cc)?);
    bridge_ids.insert(
        TYPE_ERROR,
        declare_bridge(&mut module, TYPE_ERROR, true, cc)?,
    );
    bridge_ids.insert(
        DEPTH_ENTER,
        declare_bridge(&mut module, DEPTH_ENTER, false, cc)?,
    );
    bridge_ids.insert(
        DEPTH_EXIT,
        declare_bridge(&mut module, DEPTH_EXIT, false, cc)?,
    );
    bridge_ids.insert(
        STEP_TICK,
        declare_bridge(&mut module, STEP_TICK, false, cc)?,
    );
    // JIT-only fast path: inline per-block decrement of the thread-local step
    // counter pointer (avoids an FFI call on every loop block). AOT keeps its
    // verified standalone STEP_TICK bridge stub.
    let jit_steps_addr_id: Option<FuncId> = if target.is_none() {
        Some(declare_bridge(&mut module, "nx_steps_addr", false, cc)?)
    } else {
        None
    };
    let jit_depth_addr_id: Option<FuncId> = if target.is_none() {
        Some(declare_bridge(&mut module, "nx_depth_addr", false, cc)?)
    } else {
        None
    };

    // Declare every chunk so calls resolve in either order.
    let mut func_ids: HashMap<usize, FuncId> = HashMap::new();
    for idx in 0..vm_prog.chunks.len() {
        let sig = chunk_signature(&module, &vm_prog.chunks[idx], cc);
        let id = module
            .declare_function(&chunk_symbol(idx), Linkage::Local, &sig)
            .map_err(|e| {
                NativeError::compile_detailed(
                    "native 后端登记函数失败；已回退完整运行后端",
                    format!("declare_function: {e}"),
                )
            })?;
        func_ids.insert(idx, id);
    }

    let mut evidence: Vec<FuncEvidence> = Vec::new();
    for idx in 0..vm_prog.chunks.len() {
        let id = func_ids[&idx];
        lower_chunk(
            &mut module,
            &vm_prog,
            idx,
            id,
            cc,
            &func_ids,
            &bridge_ids,
            jit_steps_addr_id,
            jit_depth_addr_id,
            &mut evidence,
        )?;
    }

    module.finalize_definitions().map_err(|e| {
        NativeError::compile_detailed(
            "native 后端在链接阶段失败；已回退完整运行后端",
            format!("finalize: {e}"),
        )
    })?;

    let main_id = func_ids[&main_index];
    let main_ptr = module.get_finalized_function(main_id);

    for ev in &mut evidence {
        ev.addr = module
            .get_finalized_function(func_ids[&ev.chunk_index])
            .addr();
    }

    // Snapshot only the slice this own lowering registered, while still
    // holding the compile lock. The AOT image then contains this program's own
    // strings and guard messages, independent of any concurrent compilation.
    let literals = bridge::snapshot_literals_from(literals_from);
    let messages = bridge::snapshot_messages_from(messages_from);

    Ok(NativeProgram {
        module,
        main_ptr,
        main_index,
        evidence,
        cli_type_error,
        literals,
        messages,
    })
}

fn chunk_symbol(idx: usize) -> String {
    format!("mynux_chunk_{idx}")
}

/// Bridge trampoline ordinal in the order emitted by `bridge::symbols()`.
/// The standalone stub exposes the same 9 slots in this order.
fn bridge_ordinal(name: &str) -> u8 {
    match name {
        ECHO_LIT => 0,
        ECHO_INT => 1,
        ECHO_BOOL => 2,
        ECHO_LINE => 3,
        PANIC => 4,
        TYPE_ERROR => 5,
        DEPTH_ENTER => 6,
        DEPTH_EXIT => 7,
        STEP_TICK => 8,
        _ => 255,
    }
}

/// Resolve one assembled relocation against our own bridge/chunk FuncIds.
///
/// `UserExternalNameRef` is an index into the compiled `Function`'s
/// `params.user_named_funcs()` table; cranelift 0.139.1 exposes no public
/// field on the ref itself. Module-declared functions are stored there as
/// `UserExternalName { namespace: 0, index: func_id }` (see
/// `cranelift-module-0.139.1/src/module.rs` `From<FuncId>`), so the owning
/// function is passed in to look the name back up.
fn resolve_reloc(
    reloc: &cranelift_codegen::MachReloc,
    func: &cranelift_codegen::ir::Function,
    bridge_ids: &HashMap<&'static str, FuncId>,
    func_ids: &HashMap<usize, FuncId>,
    jit_steps_addr_id: Option<FuncId>,
    jit_depth_addr_id: Option<FuncId>,
) -> Result<AotReloc, NativeError> {
    let target = match &reloc.target {
        RelocTarget::ExternalName(ExternalName::User(u)) => {
            let name = &func.params.user_named_funcs()[*u];
            if name.namespace != 0 {
                return Err(NativeError::compile_detailed(
                    "AOT 重定位目标命名空间不是模块 FuncId",
                    format!(
                        "namespace {} index {} reloc {:?}",
                        name.namespace, name.index, reloc.target
                    ),
                ));
            }
            let fid = FuncId::from_u32(name.index);
            let bridge_name = bridge_ids.iter().find(|(_, f)| **f == fid).map(|(n, _)| *n);
            if let Some(name) = bridge_name {
                AotRelocTarget::Bridge(bridge_ordinal(name))
            } else if jit_steps_addr_id == Some(fid) || jit_depth_addr_id == Some(fid) {
                // JIT-only `nx_steps_addr` appears only when building in-process
                // (never emitted in AOT mode); evidence metadata is unused by AOT.
                AotRelocTarget::Bridge(0)
            } else if let Some(&chunk) = func_ids.iter().find(|(_, f)| **f == fid).map(|(c, _)| c) {
                AotRelocTarget::Chunk(chunk as u32)
            } else {
                return Err(NativeError::compile_detailed(
                    "AOT 重定位目标无法解析",
                    format!("funcid {} reloc {:?}", fid.as_u32(), reloc.target),
                ));
            }
        }
        other => {
            return Err(NativeError::compile_detailed(
                "AOT 不支持的重定位目标",
                format!("{other:?}"),
            ));
        }
    };
    Ok(AotReloc {
        offset: reloc.offset,
        kind: format!("{:?}", reloc.kind),
        addend: reloc.addend,
        target,
    })
}

/// Build the Cranelift ISA for an explicit AOT target. The triple OS picks the
/// target calling convention; feature flags are kept at the portable baseline so
/// the same target produces reproducible bytes on every build host.
fn build_target_isa(target: AotTarget) -> Result<OwnedTargetIsa, NativeError> {
    let triple = match target {
        AotTarget::WindowsPe => "x86_64-pc-windows-msvc".parse::<Triple>(),
        AotTarget::LinuxElf => "x86_64-unknown-linux-gnu".parse::<Triple>(),
    }
    .map_err(|e| NativeError::compile_detailed("target triple parse", format!("{e}")))?;
    let mut fb = settings::builder();
    fb.set("use_colocated_libcalls", "false").unwrap();
    fb.set("is_pic", "true").unwrap();
    let isa = isa_lookup(triple)
        .map_err(|e| NativeError::compile_detailed("ISA lookup", format!("{e:?}")))?
        .finish(settings::Flags::new(fb))
        .map_err(|e| NativeError::compile_detailed("ISA finish", format!("{e:?}")))?;
    Ok(isa)
}

fn declare_bridge(
    module: &mut JITModule,
    name: &str,
    has_param: bool,
    cc: CallConv,
) -> Result<FuncId, NativeError> {
    let mut sig = module.make_signature();
    sig.call_conv = cc;
    if has_param {
        sig.params.push(AbiParam::new(types::I64));
    }
    sig.returns.push(AbiParam::new(types::I64));
    module
        .declare_function(name, Linkage::Import, &sig)
        .map_err(|e| {
            NativeError::compile_detailed(
                "native 后端登记桥接函数失败；已回退完整运行后端",
                format!("declare bridge {name}: {e}"),
            )
        })
}

fn chunk_signature(module: &JITModule, chunk: &Chunk, cc: CallConv) -> Signature {
    let mut sig = module.make_signature();
    sig.call_conv = cc;
    for _ in 0..chunk.param_count {
        sig.params.push(AbiParam::new(types::I64));
    }
    sig.returns.push(AbiParam::new(types::I64));
    sig
}

// ---------------------------------------------------------------------------
// Per-chunk bytecode lowering
// ---------------------------------------------------------------------------

struct StackEntry {
    val: Value,
    tag: Tag,
}

struct FxCx<'a> {
    bcx: FunctionBuilder<'a>,
    loc_vars: HashMap<u16, Variable>,
    local_tags: HashMap<u16, Tag>,
    block_map: HashMap<usize, Block>,
    stack: Vec<StackEntry>,
    func_ids: &'a HashMap<usize, FuncId>,
    bridge_ids: &'a HashMap<&'static str, FuncId>,
    module: &'a mut JITModule,
    jit_steps_addr_id: Option<FuncId>,
    steps_ptr_var: Option<Variable>,
    depth_ptr_var: Option<Variable>,
    /// True only when the current basic block got a terminator (branch/return).
    terminated: bool,
    cur_pc: usize,
    /// Which bytecode PCs have already been lowered into a block.
    visited: Vec<bool>,
    /// First PC belonging to the trailing inert `[PushNull, Return]` stub.
    inert_from: usize,
    /// PCs that are branch targets (block boundaries). A fallthrough into one
    /// of them must split the current block and jump into the dedicated block,
    /// otherwise that pre-created block stays orphaned and the verifier rejects
    /// the reference to it.
    boundary: std::collections::HashSet<usize>,
    /// `and`/`or` 短路跳转的入口 PC → 承载「被保留布尔值」的 SSA 变量。
    ///
    /// `JumpIfFalseKeep`/`JumpIfTrueKeep` 在 VM 里**不弹栈**就跳转，所以进入
    /// 目标块（以及落空块）时操作数栈上有 1 个 Bool。本后端每个基本块都从空
    /// 模型栈开始，因此这两条入口各带一个块参数携带该值，进入时压回模型栈——
    /// 栈深度与 VM 一致，且两条路径携带的是各自真实的 Bool，而不是被合流覆盖
    /// 成单一值。
    keep_slots: HashMap<usize, Variable>,
}

fn lower_chunk(
    module: &mut JITModule,
    prog: &VmProgram,
    idx: usize,
    id: FuncId,
    cc: CallConv,
    func_ids: &HashMap<usize, FuncId>,
    bridge_ids: &HashMap<&'static str, FuncId>,
    jit_steps_addr_id: Option<FuncId>,
    jit_depth_addr_id: Option<FuncId>,
    evidence: &mut Vec<FuncEvidence>,
) -> Result<(), NativeError> {
    let chunk = &prog.chunks[idx];
    let sig = chunk_signature(module, chunk, cc);
    let config = module.target_config();
    let mut ctx = module.make_context();
    ctx.func = Function::with_name_signature(UserFuncName::user(0, id.as_u32()), sig);

    let tail = inert_tail_len(&chunk.code);
    let inert_from = chunk.code.len() - tail;

    // Inert global init chunk (body empty): compile a no-op stub returning 0.
    if inert_from == 0 {
        let mut fbc = FunctionBuilderContext::new();
        let mut bcx = FunctionBuilder::new(&mut ctx.func, &mut fbc);
        let entry = bcx.create_block();
        bcx.switch_to_block(entry);
        let zero = bcx.ins().iconst(types::I64, 0);
        bcx.ins().return_(&[zero]);
        bcx.seal_all_blocks();
        bcx.finalize(config);

        module.define_function(id, &mut ctx).map_err(|e| {
            // 空 chunk（无语句，例如 `function h a:Int b:Int returns:Int {}`）
            // 是良性的「无代码」情形，不是致命编译失败：把它归类为
            // `Unsupported`，CLI 会安静地回退 `run` 而不是 rc=2 报错。
            NativeError::unsupported(format!(
                "native 后端无法为无语句 chunk `{idx}` 生成代码（{e}）；已回退完整运行后端"
            ))
        })?;
        let (code_bytes, relocs) = match ctx.compiled_code() {
            Some(code) => (code.buffer.data().len(), code.buffer.relocs().len()),
            None => (0, 0),
        };
        evidence.push(FuncEvidence {
            name: chunk.name.clone(),
            chunk_index: idx,
            code_bytes,
            relocs,
            bytes: Vec::new(),
            reloc_records: Vec::new(),
            relocs_full: Vec::new(),
            addr: 0,
        });
        return Ok(());
    }

    let mut fbc = FunctionBuilderContext::new();
    let mut bcx = FunctionBuilder::new(&mut ctx.func, &mut fbc);

    // The entry block only carries the function parameters; PC 0 owns a
    // dedicated regular block. A loop whose header is the first statement
    // jumps back to PC 0, and a branch may not target the entry block (it
    // already owns the parameters), so the body must live outside it.
    let mut block_map: HashMap<usize, Block> = HashMap::new();
    let entry = bcx.create_block();
    let body0 = bcx.create_block();
    block_map.insert(0usize, body0);
    for op in &chunk.code {
        // `and`/`or` 的 Keep 跳转同样是分支目标：必须预先建块并记为 boundary，
        // 否则直线扫描会越过它继续发射，导致 brif 引用的块没有终结指令。
        let targets: &[usize] = match op {
            Op::Jump(t) | Op::JumpIfFalse(t) | Op::JumpIfFalseKeep(t) | Op::JumpIfTrueKeep(t) => {
                std::slice::from_ref(t)
            }
            Op::CmpBranch(_, t) => std::slice::from_ref(t),
            _ => &[],
        };
        for t in targets {
            block_map.entry(*t).or_insert_with(|| bcx.create_block());
        }
    }

    bcx.switch_to_block(entry);

    // Parameters occupy local slots 0..param_count (see VM build_locals).
    let mut loc_vars: HashMap<u16, Variable> = HashMap::new();
    let mut local_tags: HashMap<u16, Tag> = HashMap::new();
    for p in 0..chunk.param_count {
        let param = bcx.append_block_param(entry, types::I64);
        let var = bcx.declare_var(types::I64);
        bcx.def_var(var, param);
        loc_vars.insert(p, var);
        let ty = chunk.param_types.get(p as usize).and_then(|t| t.as_deref());
        match tag_from_decl(ty) {
            Some(t) => {
                local_tags.insert(p, t);
            }
            None => {
                return Err(NativeError::unsupported(format!(
                    "chunk `{}` parameter {p} has unproven declared type {ty:?}; native subset defers to the VM",
                    chunk.name
                )));
            }
        }
    }

    // For JIT: fetch the thread-local step-counter pointer once in entry and
    // store it in an SSA variable so every loop block updates it inline.
    let steps_ptr_var = jit_steps_addr_id.map(|fid| {
        let fref = module.declare_func_in_func(fid, &mut bcx.func);
        let call = bcx.ins().call(fref, &[]);
        let ptr = bcx.inst_results(call)[0];
        let v = bcx.declare_var(types::I64);
        bcx.def_var(v, ptr);
        v
    });

    let depth_ptr_var = jit_depth_addr_id.map(|fid| {
        let fref = module.declare_func_in_func(fid, &mut bcx.func);
        let call = bcx.ins().call(fref, &[]);
        let ptr = bcx.inst_results(call)[0];
        let v = bcx.declare_var(types::I64);
        bcx.def_var(v, ptr);
        v
    });

    // Entry hand-off to the dedicated body block; entry keeps only parameters.
    bcx.ins().jump(body0, &[]);

    {
        let boundary: std::collections::HashSet<usize> =
            block_map.keys().copied().filter(|&k| k != 0).collect();
        let mut fx = FxCx {
            bcx,
            loc_vars,
            local_tags,
            block_map,
            stack: Vec::new(),
            func_ids,
            bridge_ids,
            module,
            jit_steps_addr_id,
            steps_ptr_var,
            depth_ptr_var,
            terminated: false,
            cur_pc: 0,
            visited: vec![false; chunk.code.len()],
            inert_from,
            boundary,
            keep_slots: HashMap::new(),
        };

        fx.lower_chunk_body(prog, idx)?;

        if !fx.terminated {
            let zero = fx.bcx.ins().iconst(types::I64, 0);
            fx.bcx.ins().return_(&[zero]);
        }

        fx.bcx.seal_all_blocks();
        fx.bcx.finalize(config);

        if let Err(errs) = cranelift_codegen::verify_function(&ctx.func, module.isa()) {
            return Err(NativeError::compile_detailed(
                format!(
                    "native 后端代码校验失败（chunk `{}`）；已回退完整运行后端",
                    chunk.name
                ),
                format!("verifier chunk {idx}: {errs:?}"),
            ));
        }
    }

    module.define_function(id, &mut ctx).map_err(|e| {
        NativeError::compile_detailed(
            format!(
                "native 后端编译 chunk `{}` 失败；已回退完整运行后端",
                chunk.name
            ),
            format!("define chunk {idx}: {e}"),
        )
    })?;

    let (bytes, reloc_records, relocs_full) = match ctx.compiled_code() {
        Some(code) => {
            let rel = code
                .buffer
                .relocs()
                .iter()
                .map(|r| (r.offset, format!("{:?}", r.kind), format!("{:?}", r.target)))
                .collect();
            let full = code
                .buffer
                .relocs()
                .iter()
                .map(|r| {
                    resolve_reloc(
                        r,
                        &ctx.func,
                        bridge_ids,
                        func_ids,
                        jit_steps_addr_id,
                        jit_depth_addr_id,
                    )
                })
                .collect::<Result<Vec<_>, _>>()?;
            (code.buffer.data().to_vec(), rel, full)
        }
        None => (Vec::new(), Vec::new(), Vec::new()),
    };
    evidence.push(FuncEvidence {
        name: chunk.name.clone(),
        chunk_index: idx,
        code_bytes: bytes.len(),
        relocs: reloc_records.len(),
        bytes,
        reloc_records,
        relocs_full,
        addr: 0,
    });

    Ok(())
}

impl<'a> FxCx<'a> {
    fn bridge_ref(&mut self, name: &'static str) -> cranelift_codegen::ir::FuncRef {
        let id = self.bridge_ids[name];
        self.module.declare_func_in_func(id, &mut self.bcx.func)
    }

    fn call_bridge(&mut self, name: &'static str, args: &[Value]) -> Result<Value, NativeError> {
        let fref = self.bridge_ref(name);
        let call = self.bcx.ins().call(fref, args);
        Ok(self.bcx.inst_results(call)[0])
    }

    /// Consume one unit of the shared step budget at a basic-block entry. On
    /// exhaustion, record the dead-loop fault (panic code 4) and return a
    /// neutral zero directly from the chunk, mirroring the VM's 10-million-step
    /// ceiling. The budget is counted per block entry, which is ≤ the VM's
    /// opcode count, so a program the VM finishes under its ceiling cannot be
    /// refused here first.
    fn tick_budget(&mut self) -> Result<(), NativeError> {
        let ok_blk = self.bcx.create_block();
        let over_blk = self.bcx.create_block();
        let continue_blk = self.bcx.create_block();

        if let (Some(vptr), Some(_)) = (self.steps_ptr_var, self.jit_steps_addr_id) {
            // Inline counter update: remaining <= 1 means budget is exhausted on
            // this tick (mirrors nx_step_tick: decrements to 0 and returns -1).
            let ptr = self.bcx.use_var(vptr);
            let mem = MemFlagsData::trusted();
            let b = self.bcx.ins().load(types::I64, mem, ptr, 0);
            let one = self.bcx.ins().iconst(types::I64, 1);
            let exhausted = self.bcx.ins().icmp(IntCC::UnsignedLessThanOrEqual, b, one);
            self.bcx
                .ins()
                .brif(exhausted, over_blk, &[], continue_blk, &[]);

            self.bcx.switch_to_block(continue_blk);
            let next = self.bcx.ins().isub(b, one);
            self.bcx.ins().store(mem, next, ptr, 0);
            self.bcx.ins().jump(ok_blk, &[]);
        } else {
            let remaining = self.call_bridge(STEP_TICK, &[])?;
            let zero = self.bcx.ins().iconst(types::I64, 0);
            let over = self.bcx.ins().icmp(IntCC::NotEqual, remaining, zero);
            self.bcx.ins().brif(over, over_blk, &[], ok_blk, &[]);
        }

        self.bcx.switch_to_block(over_blk);
        // Store zero budget so repeated ticks keep reporting the fault.
        if let Some(vptr) = self.steps_ptr_var {
            let ptr = self.bcx.use_var(vptr);
            let zero = self.bcx.ins().iconst(types::I64, 0);
            self.bcx.ins().store(MemFlagsData::trusted(), zero, ptr, 0);
        }
        let code4 = self.bcx.ins().iconst(types::I64, 4);
        let _ = self.call_bridge(PANIC, &[code4])?;
        let ret0 = self.bcx.ins().iconst(types::I64, 0);
        self.bcx.ins().return_(&[ret0]);

        self.bcx.switch_to_block(ok_blk);
        Ok(())
    }

    fn local_var(&mut self, slot: u16) -> Variable {
        if let Some(v) = self.loc_vars.get(&slot) {
            return *v;
        }
        let var = self.bcx.declare_var(types::I64);
        self.loc_vars.insert(slot, var);
        var
    }

    fn push(&mut self, val: Value, tag: Tag) {
        self.stack.push(StackEntry { val, tag });
    }

    fn pop(&mut self) -> Result<StackEntry, NativeError> {
        self.stack
            .pop()
            .ok_or_else(|| NativeError::compile("native lowering: operand stack underflow"))
    }

    /// Pop one operand and require it to carry the expected tag. Anything that
    /// cannot be statically proven in the closed Int/Bool/Text subset is
    /// reported as `Unsupported` so the upper layer falls back to the VM.
    fn pop_typed(&mut self, want: Tag, what: &str) -> Result<Value, NativeError> {
        let e = self.pop()?;
        if e.tag == want {
            Ok(e.val)
        } else {
            Err(NativeError::unsupported(format!(
                "{what}: expected {}, found {}",
                want.label(),
                e.tag.label()
            )))
        }
    }

    /// Pop two operands that must both be Int (arithmetic / division / modulo).
    fn pop_int_pair(&mut self, what: &str) -> Result<(Value, Value), NativeError> {
        let b = self.pop_typed(Tag::Int, what)?;
        let a = self.pop_typed(Tag::Int, what)?;
        Ok((a, b))
    }

    /// 报告「Text 参与了算术」这类在 native/AOT 子集里没有实现的运算。
    ///
    /// 制品是自包含的（不嵌入解释器/分配器），Text 只是桥接用的一次性字面量
    /// 句柄，没有堆可用，因此 `+` 拼接 Text 无法实现。这里给出可操作的替代
    /// 方案，而不是让用户对着 `Add: expected Int, found Text` 猜。
    fn text_arith_unsupported(&self, what: &str) -> NativeError {
        NativeError::unsupported(format!(
            "{what}: 不支持 Text 拼接（native/AOT 子集无堆分配）。\
             请改用 echo 分别输出各段，或把该计算改为 Int，或用 mynux run 执行"
        ))
    }

    /// Pop two comparable operands. Ordered comparisons (`<`, `>`, `<=`, `>=`)
    /// are Int-only; equality/inequality accepts Int or Bool but never Text
    /// (Text is an opaque bridge handle and must not be compared by it).
    fn pop_compare_pair(
        &mut self,
        ordered: bool,
        what: &str,
    ) -> Result<(Value, Value, Tag), NativeError> {
        let b = self.pop()?;
        let a = self.pop()?;
        if a.tag != b.tag {
            return Err(NativeError::unsupported(format!(
                "{what}: compares mismatched types {} and {}",
                a.tag.label(),
                b.tag.label()
            )));
        }
        match a.tag {
            Tag::Text => Err(NativeError::unsupported(format!(
                "{what}: Text equality is not supported; opaque handles must not be compared"
            ))),
            Tag::Null => Err(NativeError::unsupported(format!(
                "{what}: Null has no ordered/equality comparison in the native subset"
            ))),
            Tag::Bool => {
                if ordered {
                    Err(NativeError::unsupported(format!(
                        "{what}: ordered comparison is not defined on Bool"
                    )))
                } else {
                    Ok((a.val, b.val, Tag::Bool))
                }
            }
            Tag::Int => Ok((a.val, b.val, Tag::Int)),
        }
    }

    /// Record the tag of a local slot on definition / assignment. A slot that
    /// changes type across assignments, or is read before a provable tag, is
    /// refused rather than mis-evaluated as an i64.
    fn bind_local(&mut self, slot: u16, tag: Tag, what: &str) -> Result<(), NativeError> {
        match self.local_tags.get(&slot) {
            Some(prev) if *prev != tag => Err(NativeError::unsupported(format!(
                "{what}: local slot {slot} already holds {} but is reassigned {}",
                prev.label(),
                tag.label()
            ))),
            Some(_) => Ok(()),
            None => {
                self.local_tags.insert(slot, tag);
                Ok(())
            }
        }
    }

    fn local_tag(&self, slot: u16, what: &str) -> Result<Tag, NativeError> {
        self.local_tags.get(&slot).copied().ok_or_else(|| {
            NativeError::unsupported(format!(
                "{what}: local slot {slot} has no provable static type; defers to the VM"
            ))
        })
    }

    fn block_for(&mut self, pc: usize) -> Block {
        *self
            .block_map
            .entry(pc)
            .or_insert_with(|| self.bcx.create_block())
    }

    /// Lower the chunk as a control-flow graph. Each entry PC starts a basic
    /// block; we lower the maximal straight-line run until a terminator
    /// (Jump / JumpIfFalse / CmpBranch / Return), then continue with the next
    /// not-yet-lowered PC. This avoids truncating the function at the first
    /// branch.
    fn lower_chunk_body(&mut self, prog: &VmProgram, idx: usize) -> Result<(), NativeError> {
        let code = &prog.chunks[idx].code;
        let mut start = 0usize;

        while start < code.len() {
            while start < code.len() && self.visited[start] {
                start += 1;
            }
            if start >= code.len() {
                break;
            }

            // Enter a fresh basic block. In the proven subset the incoming
            // operand stack is empty at every branch entry; the worklist only
            // reaches such entry PCs.
            let entry_block = self.block_for(start);
            self.bcx.switch_to_block(entry_block);
            self.stack.clear();
            self.terminated = false;
            // 若该 PC 是 `and`/`or` 短路跳转的目标，VM 进入时栈上有 1 个 Bool；
            // 从函数级变量把它压回模型栈，保持与 VM 相同的操作数栈形状。
            if let Some(&var) = self.keep_slots.get(&start) {
                let v = self.bcx.use_var(var);
                self.push(v, Tag::Bool);
            }
            self.tick_budget()?;

            let mut pc = start;
            while pc < code.len() {
                if self.visited[pc] {
                    break;
                }
                self.visited[pc] = true;
                let op = &code[pc];
                self.cur_pc = pc;
                self.lower_op(prog, idx, pc, op)?;
                if self.terminated {
                    // Current basic block ended; pick the next entry. Leave the
                    // flag set so the post-body tail return knows the last block
                    // already has a terminator.
                    break;
                }
                // A branch-target PC starts a new basic block: split here and
                // jump into the dedicated block instead of absorbing it into the
                // current one (which would orphan the pre-created block).
                let next = pc + 1;
                if next < code.len() && self.boundary.contains(&next) {
                    let nxt = self.block_for(next);
                    // 该入口声明了「被保留布尔值」时，把本块真实的栈顶写进同一个
                    // SSA 变量：同一条 `JumpIfFalse` 既可能由 `and`/`or` 的 Keep
                    // 跳转到达（栈顶＝保留值），也可能直线落空到达（栈顶＝
                    // `CheckBool` 的结果）。两种边各写一次，Cranelift 自动生成
                    // 块参数合流，语义与 VM 完全一致。
                    if let Some(&var) = self.keep_slots.get(&next) {
                        if let Some(top) = self.stack.last() {
                            let v = top.val;
                            self.bcx.def_var(var, v);
                        }
                    }
                    self.bcx.ins().jump(nxt, &[]);
                    self.terminated = true;
                    break;
                }

                pc += 1;
            }
        }
        Ok(())
    }

    /// Fallthrough block for a branch at `pc` (the block reached on pc+1).
    fn fallthrough_block(&mut self, pc: usize) -> Block {
        let next = pc + 1;
        if let Some(blk) = self.block_map.get(&next) {
            return *blk;
        }
        let blk = self.bcx.create_block();
        self.block_map.insert(next, blk);
        blk
    }

    fn lower_op(
        &mut self,
        prog: &VmProgram,
        idx: usize,
        pc: usize,
        op: &Op,
    ) -> Result<(), NativeError> {
        match op {
            Op::PushBool(b) => {
                let v = self.bcx.ins().iconst(types::I64, i64::from(*b));
                self.push(v, Tag::Bool);
            }
            Op::PushInt(n) => {
                let v = self.bcx.ins().iconst(types::I64, *n);
                self.push(v, Tag::Int);
            }
            Op::PushText(s) => {
                let handle = bridge::register_literal(s);
                let v = self.bcx.ins().iconst(types::I64, handle);
                self.push(v, Tag::Text);
            }
            Op::LoadLocal(slot) => {
                let tag = self.local_tag(*slot, "LoadLocal")?;
                let var = self.local_var(*slot);
                let v = self.bcx.use_var(var);
                self.push(v, tag);
            }
            Op::DefineLocal(slot) => {
                let e = self.pop()?;
                self.bind_local(*slot, e.tag, "DefineLocal")?;
                let var = self.local_var(*slot);
                self.bcx.def_var(var, e.val);
            }
            Op::SetLocal(slot) => {
                let e = self.pop()?;
                self.bind_local(*slot, e.tag, "SetLocal")?;
                let var = self.local_var(*slot);
                self.bcx.def_var(var, e.val);
            }
            Op::Pop => {
                // Discard the top-of-stack value. The subset has no heap
                // allocation / GC root to release, and dropping the SSA value
                // has no observable side effect; the producing call already
                // ran, so order is preserved.
                let _ = self.pop()?;
            }
            Op::Neg => {
                let a = self.pop_typed(Tag::Int, "Neg")?;
                let v = self.bcx.ins().ineg(a);
                self.push(v, Tag::Int);
            }
            Op::Pos => {
                let a = self.pop_typed(Tag::Int, "Pos")?;
                self.push(a, Tag::Int);
            }
            Op::Not => {
                let a = self.pop_typed(Tag::Bool, "Not")?;
                let zero = self.bcx.ins().iconst(types::I64, 0);
                let cmp = self.bcx.ins().icmp(IntCC::Equal, a, zero);
                let v = self.bcx.ins().uextend(types::I64, cmp);
                self.push(v, Tag::Bool);
            }
            Op::Add => {
                // Text + Text 需要堆上拼接；先探测再走纯 Int 路径，给出可操作
                // 的拒绝原因而不是笼统的「expected Int」。
                if let Some(top) = self.stack.last() {
                    if top.tag == Tag::Text {
                        return Err(self.text_arith_unsupported("Add"));
                    }
                }
                let (a, b) = self.pop_int_pair("Add")?;
                let v = self.bcx.ins().iadd(a, b);
                self.push(v, Tag::Int);
            }
            Op::Sub => {
                let (a, b) = self.pop_int_pair("Sub")?;
                let v = self.bcx.ins().isub(a, b);
                self.push(v, Tag::Int);
            }
            Op::Mul => {
                let (a, b) = self.pop_int_pair("Mul")?;
                let v = self.bcx.ins().imul(a, b);
                self.push(v, Tag::Int);
            }
            Op::Div => self.div_mod(false)?,
            Op::Mod => self.div_mod(true)?,
            Op::Eq => self.cmp(IntCC::Equal, false, "Eq")?,
            Op::Ne => self.cmp(IntCC::NotEqual, false, "Ne")?,
            Op::Lt => self.cmp(IntCC::SignedLessThan, true, "Lt")?,
            Op::Gt => self.cmp(IntCC::SignedGreaterThan, true, "Gt")?,
            Op::Le => self.cmp(IntCC::SignedLessThanOrEqual, true, "Le")?,
            Op::Ge => self.cmp(IntCC::SignedGreaterThanOrEqual, true, "Ge")?,
            Op::Jump(target) => {
                let blk = self.block_for(*target);
                self.bcx.ins().jump(blk, &[]);
                self.terminated = true;
            }
            // `and`/`or` 的短路跳转：**保留**栈顶的布尔值再跳。
            //
            // VM 语义：`JumpIfFalseKeep(t)` 读栈顶（不弹栈），若为假则跳到 `t`，
            // 栈顶保留 false 作为整个 `&&` 表达式的结果；否则紧接着的 `Pop`
            // 丢弃它并继续求值右侧。`JumpIfTrueKeep` 对称。
            //
            // 机器码侧：栈顶值仍在 SSA 的 `self.stack` 里（未 pop），分支到
            // 目标块；fallthrough 也**不弹**——由紧随其后的 `Op::Pop` 负责，
            // 这样两条路径上的操作数栈深度都与 VM 完全一致。
            // `and` / `or` 的短路跳转：**保留**栈顶布尔值再跳。
            //
            // VM 语义：`JumpIfFalseKeep(t)` 读栈顶（不弹栈），为假则跳到 `t`，
            // 栈顶保留 false 作为整个 `&&` 的结果；为真则继续求值右侧，由紧随
            // 的 `Pop` 丢弃它。`JumpIfTrueKeep` 对称。
            //
            // 本后端每个基本块从空模型栈开始，所以两条后继入口各带一个块参数
            // 携带该 Bool；进入时压回模型栈，栈形状与 VM 完全一致。
            Op::JumpIfFalseKeep(target) => {
                let cond = self.pop()?;
                if cond.tag != Tag::Bool {
                    return self.emit_bool_operand_guard("and 左操作数", cond.tag);
                }
                self.lower_keep_branch(pc, cond.val, *target, false);
            }
            Op::JumpIfTrueKeep(target) => {
                let cond = self.pop()?;
                if cond.tag != Tag::Bool {
                    return self.emit_bool_operand_guard("or 左操作数", cond.tag);
                }
                self.lower_keep_branch(pc, cond.val, *target, true);
            }
            Op::JumpIfFalse(target) => {
                let cond = self.pop()?;
                if cond.tag != Tag::Bool {
                    let body = format!("条件必须是 Bool，实际为 {}", cond.tag.label());
                    let err_blk = self.bcx.create_block();
                    self.bcx.ins().jump(err_blk, &[]);
                    self.bcx.switch_to_block(err_blk);
                    let msg_idx = bridge::register_message(&format!("TypeError: {body}"));
                    let idx_v = self.bcx.ins().iconst(types::I64, msg_idx);
                    let _ = self.call_bridge(TYPE_ERROR, &[idx_v])?;
                    let zero = self.bcx.ins().iconst(types::I64, 0);
                    self.bcx.ins().return_(&[zero]);
                    self.terminated = true;
                    return Ok(());
                }
                let then = self.fallthrough_block(pc);
                let else_b = self.block_for(*target);
                self.bcx.ins().brif(cond.val, then, &[], else_b, &[]);
                self.terminated = true;
            }
            Op::CmpBranch(cmp, target) => {
                let cc = cmp_cc(cmp)?;
                let ordered = matches!(cmp.as_ref(), Op::Lt | Op::Gt | Op::Le | Op::Ge);
                let (a, b, _) = self.pop_compare_pair(ordered, "CmpBranch")?;
                let c = self.bcx.ins().icmp(cc, a, b);
                let then = self.fallthrough_block(pc);
                let else_b = self.block_for(*target);
                self.bcx.ins().brif(c, then, &[], else_b, &[]);
                self.terminated = true;
            }
            Op::CheckBool => {
                let e = self.pop()?;
                if e.tag != Tag::Bool {
                    let body = format!("逻辑操作数必须是 Bool，实际为 {}", e.tag.label());
                    let err_blk = self.bcx.create_block();
                    self.bcx.ins().jump(err_blk, &[]);
                    self.bcx.switch_to_block(err_blk);
                    let msg_idx = bridge::register_message(&format!("TypeError: {body}"));
                    let idx_v = self.bcx.ins().iconst(types::I64, msg_idx);
                    let _ = self.call_bridge(TYPE_ERROR, &[idx_v])?;
                    let zero = self.bcx.ins().iconst(types::I64, 0);
                    self.bcx.ins().return_(&[zero]);
                    self.terminated = true;
                    return Ok(());
                }
                self.push(e.val, Tag::Bool);
            }
            Op::Call(callee, argc) => {
                let callee_chunk = prog.chunks.get(*callee).ok_or_else(|| {
                    NativeError::compile(format!("call to unknown chunk {callee}"))
                })?;
                let mut arg_entries: Vec<(Value, Tag, Tag)> = Vec::with_capacity(*argc as usize);
                for i in (0..*argc as usize).rev() {
                    let e = self.pop()?;
                    let want = callee_chunk.param_types.get(i).and_then(|t| t.as_deref());
                    let want_tag = tag_from_decl(want).ok_or_else(|| {
                        NativeError::unsupported(format!(
                            "call `{}`: argument {i} has unproven declared type {want:?}; defers to the VM",
                            callee_chunk.name
                        ))
                    })?;
                    arg_entries.push((e.val, e.tag, want_tag));
                }
                arg_entries.reverse();
                // Static first mismatch: emit the parameter type guard as a real
                // machine-code path instead of deferring to the VM. The native
                // subset performs no Text->Int/Bool coercion.
                if let Some((_, actual, want)) =
                    arg_entries.iter().find(|(_, actual, want)| actual != want)
                {
                    let body = format!(
                        "参数类型不匹配：需要 {}，实际为 {}",
                        want.label(),
                        actual.label()
                    );
                    let err_blk = self.bcx.create_block();
                    self.bcx.ins().jump(err_blk, &[]);
                    self.bcx.switch_to_block(err_blk);
                    let msg_idx = bridge::register_message(&format!("TypeError: {body}"));
                    let idx_v = self.bcx.ins().iconst(types::I64, msg_idx);
                    let _ = self.call_bridge(TYPE_ERROR, &[idx_v])?;
                    let zero = self.bcx.ins().iconst(types::I64, 0);
                    self.bcx.ins().return_(&[zero]);
                    self.terminated = true;
                    // The remainder of this chunk is unreachable at runtime; mark
                    // it visited so the block worklist does not re-enter the dead
                    // statements and underflow the model stack.
                    for v in self.visited.iter_mut().skip(pc + 1) {
                        *v = true;
                    }
                    return Ok(());
                }
                let args: Vec<Value> = arg_entries.iter().map(|(v, _, _)| *v).collect();
                let ret_tag = match tag_from_decl(callee_chunk.return_type.as_deref()) {
                    Some(t) => t,
                    None => {
                        return Err(NativeError::unsupported(format!(
                            "call `{}`: return type is unproven ({:?}); defers to the VM",
                            callee_chunk.name, callee_chunk.return_type
                        )))
                    }
                };
                let fref = {
                    let id = self.func_ids[callee];
                    self.module.declare_func_in_func(id, &mut self.bcx.func)
                };
                // Shared 512 call-depth guard at the call edge (mirrors the VM
                // contract). On overflow we record the depth error and push a
                // neutral zero instead of entering the callee, so a runaway
                // recursion never reaches the machine stack.
                let zero = self.bcx.ins().iconst(types::I64, 0);
                let over = if let Some(dv) = self.depth_ptr_var {
                    let ptr = self.bcx.use_var(dv);
                    let mem = MemFlagsData::trusted();
                    let cur = self.bcx.ins().load(types::I64, mem, ptr, 0);
                    let one = self.bcx.ins().iconst(types::I64, 1);
                    let next = self.bcx.ins().iadd(cur, one);
                    self.bcx.ins().store(mem, next, ptr, 0);
                    let lim = self.bcx.ins().iconst(types::I64, 512);
                    self.bcx.ins().icmp(IntCC::UnsignedGreaterThan, next, lim)
                } else {
                    let enter = self.call_bridge(DEPTH_ENTER, &[])?;
                    self.bcx.ins().icmp(IntCC::NotEqual, enter, zero)
                };

                let ok_blk = self.bcx.create_block();
                let over_blk = self.bcx.create_block();
                let merge_blk = self.bcx.create_block();
                // The argument values are defined in the parent block and reused
                // in the guard's ok block, matching the division guard's
                // descendant-block value reuse convention.
                self.bcx.ins().brif(over, over_blk, &[], ok_blk, &[]);

                self.bcx.switch_to_block(ok_blk);
                let call = self.bcx.ins().call(fref, &args);
                let v = self.bcx.inst_results(call)[0];
                if let Some(dv) = self.depth_ptr_var {
                    let ptr = self.bcx.use_var(dv);
                    let mem = MemFlagsData::trusted();
                    let cur = self.bcx.ins().load(types::I64, mem, ptr, 0);
                    let one = self.bcx.ins().iconst(types::I64, 1);
                    let dec = self.bcx.ins().isub(cur, one);
                    self.bcx.ins().store(mem, dec, ptr, 0);
                } else {
                    let _ = self.call_bridge(DEPTH_EXIT, &[])?;
                }
                self.bcx.ins().jump(merge_blk, &[BlockArg::Value(v)]);

                self.bcx.switch_to_block(over_blk);
                if let Some(dv) = self.depth_ptr_var {
                    let ptr = self.bcx.use_var(dv);
                    let mem = MemFlagsData::trusted();
                    let cur = self.bcx.ins().load(types::I64, mem, ptr, 0);
                    let one = self.bcx.ins().iconst(types::I64, 1);
                    let back = self.bcx.ins().isub(cur, one);
                    self.bcx.ins().store(mem, back, ptr, 0);
                }
                let code3 = self.bcx.ins().iconst(types::I64, 3);
                let _ = self.call_bridge(PANIC, &[code3])?;
                self.bcx.ins().jump(merge_blk, &[BlockArg::Value(zero)]);

                self.bcx.switch_to_block(merge_blk);
                let merged = self.bcx.append_block_param(merge_blk, types::I64);
                self.push(merged, ret_tag);
            }
            Op::Return => {
                let e = self.pop()?;
                let decl = tag_from_decl(prog.chunks[idx].return_type.as_deref());
                let in_stub = pc >= self.inert_from;
                if !in_stub {
                    let mismatch = match decl {
                        Some(want) => e.tag != want,
                        // No declared annotation: conservative subset only accepts an
                        // i64 result; anything else would be an unproven tag.
                        None => e.tag != Tag::Int,
                    };
                    if mismatch {
                        if decl.is_none() {
                            return Err(NativeError::unsupported(format!(
                                "chunk `{}` returns an unproven {} value; defers to the VM",
                                prog.chunks[idx].name,
                                e.tag.label()
                            )));
                        }
                        let want_label = decl.map(|t| t.label()).unwrap_or("Int");
                        let body = format!(
                            "函数 '{}' 声明返回 {}：需要 {}，实际为 {}",
                            prog.chunks[idx].name,
                            want_label,
                            want_label,
                            e.tag.label()
                        );
                        // Emit the return-type guard as a real machine-code path:
                        // record the TypeError and return a neutral zero.
                        let err_blk = self.bcx.create_block();
                        self.bcx.ins().jump(err_blk, &[]);
                        self.bcx.switch_to_block(err_blk);
                        let msg_idx = bridge::register_message(&format!("TypeError: {body}"));
                        let idx_v = self.bcx.ins().iconst(types::I64, msg_idx);
                        let _ = self.call_bridge(TYPE_ERROR, &[idx_v])?;
                        let zero = self.bcx.ins().iconst(types::I64, 0);
                        self.bcx.ins().return_(&[zero]);
                        self.terminated = true;
                        return Ok(());
                    }
                } else if let Some(want) = decl {
                    // The trailing inert `[PushNull, Return]` stub is the VM's
                    // implicit Null return. A chunk that declared a typed return
                    // but has no explicit `return` reaches this stub: the
                    // Null-vs-declared-type guard fires here on the machine-code
                    // path.
                    let body = format!(
                        "函数 '{}' 声明返回 {}：需要 {}，实际为 Null",
                        prog.chunks[idx].name,
                        want.label(),
                        want.label()
                    );
                    let msg_idx = bridge::register_message(&format!("TypeError: {body}"));
                    let idx_v = self.bcx.ins().iconst(types::I64, msg_idx);
                    let _ = self.call_bridge(TYPE_ERROR, &[idx_v])?;
                    let zero = self.bcx.ins().iconst(types::I64, 0);
                    self.bcx.ins().return_(&[zero]);
                    self.terminated = true;
                    return Ok(());
                }
                self.bcx.ins().return_(&[e.val]);
                self.terminated = true;
            }
            Op::Print(argc) => {
                let n = *argc as usize;
                let mut vals: Vec<StackEntry> = Vec::with_capacity(n);
                for _ in 0..n {
                    vals.push(self.pop()?);
                }
                vals.reverse();
                for e in vals {
                    match e.tag {
                        Tag::Text => {
                            let _ = self.call_bridge(ECHO_LIT, &[e.val])?;
                        }
                        Tag::Bool => {
                            let _ = self.call_bridge(ECHO_BOOL, &[e.val])?;
                        }
                        Tag::Int => {
                            let _ = self.call_bridge(ECHO_INT, &[e.val])?;
                        }
                        Tag::Null => {
                            return Err(NativeError::unsupported(
                                "echoing a Null value is not in the native subset",
                            ));
                        }
                    }
                }
                let _ = self.call_bridge(ECHO_LINE, &[])?;
            }
            Op::PushNull => {
                // Allowed only inside the trailing inert stub; the null becomes
                // a zero i64 in the unreachable fallthrough block.
                if pc < self.inert_from {
                    return Err(NativeError::unsupported(format!(
                        "chunk `{}`: PushNull outside the inert trailing stub is not in the native subset",
                        prog.chunks[idx].name
                    )));
                }
                let v = self.bcx.ins().iconst(types::I64, 0);
                self.push(v, Tag::Int);
            }
            Op::CheckType(ty) => {
                let e = self.pop()?;
                if !matches!(ty.as_str(), "Any" | "any") {
                    let want = tag_from_decl(Some(ty.as_str())).ok_or_else(|| {
                        NativeError::unsupported(format!(
                            "CheckType(`{ty}`) is outside the native Int/Bool/Text subset"
                        ))
                    })?;
                    if e.tag != want {
                        return Err(NativeError::unsupported(format!(
                            "CheckType(`{ty}`) found {}; defers to the VM",
                            e.tag.label()
                        )));
                    }
                }
                self.push(e.val, e.tag);
            }
            other => {
                return Err(NativeError::unsupported(format!(
                    "unsupported opcode {:?} reached lowering",
                    op_label(other)
                )));
            }
        }
        Ok(())
    }

    /// 为 `and`/`or` 的两条后继入口登记「被保留布尔值」块参数并发射分支。
    ///
    /// `is_or = false`（`and`）：假值走 `target`，真值走落空块 `pc+1`。
    /// `is_or = true`（`or`）：真值走 `target`，假值走落空块。
    fn lower_keep_branch(&mut self, pc: usize, cond: Value, target: usize, is_or: bool) {
        // VM 语义：`Keep` 跳转**不弹栈**，所以两条后继入口的操作数栈上都有这
        // 1 个 Bool —— 跳转目标块把它当作整个 `&&`/`||` 的结果，落空块 `pc+1`
        // 由紧随的 `Op::Pop` 丢弃它。
        //
        // 这里用一个函数作用域 SSA 变量搬运该值（Cranelift 会在块入口自动
        // 生成 phi），两条入口都用 `use_var` 压回模型栈。
        let var = self.bcx.declare_var(types::I64);
        self.bcx.def_var(var, cond);
        self.keep_slots.insert(target, var);
        self.keep_slots.insert(pc + 1, var);

        let keep_blk = self.block_for(target);
        let fall_blk = self.fallthrough_block(pc);
        if is_or {
            // `or`：真值 -> target（保留 true），假值 -> 落空块。
            self.bcx.ins().brif(cond, keep_blk, &[], fall_blk, &[]);
        } else {
            // `and`：假值 -> target（保留 false），真值 -> 落空块。
            self.bcx.ins().brif(cond, fall_blk, &[], keep_blk, &[]);
        }
        self.terminated = true;
    }

    /// 逻辑操作数类型不符时发射一条真实的类型守卫失败路径（TypeError, rc=2）。
    fn emit_bool_operand_guard(&mut self, what: &str, found: Tag) -> Result<(), NativeError> {
        let body = format!("{}必须是 Bool，实际为 {}", what, found.label());
        let err_blk = self.bcx.create_block();
        self.bcx.ins().jump(err_blk, &[]);
        self.bcx.switch_to_block(err_blk);
        let msg_idx = bridge::register_message(&format!("TypeError: {body}"));
        let idx_v = self.bcx.ins().iconst(types::I64, msg_idx);
        let _ = self.call_bridge(TYPE_ERROR, &[idx_v])?;
        let zero = self.bcx.ins().iconst(types::I64, 0);
        self.bcx.ins().return_(&[zero]);
        self.terminated = true;
        Ok(())
    }

    fn cmp(&mut self, cc: IntCC, ordered: bool, what: &str) -> Result<(), NativeError> {
        let (a, b, _) = self.pop_compare_pair(ordered, what)?;
        let c = self.bcx.ins().icmp(cc, a, b);
        let v = self.bcx.ins().uextend(types::I64, c);
        self.push(v, Tag::Bool);
        Ok(())
    }

    /// Signed division / modulo.
    ///
    /// Arithmetic keeps i64 two's-complement wrapping. Division/modulo only
    /// trap on a zero divisor or `MIN / -1`; every other divisor is safe.
    /// A fast branch takes divisors `b > 1` straight to `sdiv`/`srem` (prime
    /// divisors are `2` and odd numbers ≥ 3, so they always take it); the
    /// remaining divisors go through the explicit zero / `-1` / general path.
    /// Dynamic semantics are unchanged: the slow path still guards zero and the
    /// `MIN / -1` trap exactly as before.
    fn div_mod(&mut self, is_mod: bool) -> Result<(), NativeError> {
        let (a, b) = self.pop_int_pair(if is_mod { "Mod" } else { "Div" })?;
        let code = if is_mod { 2 } else { 1 };
        let zero = self.bcx.ins().iconst(types::I64, 0);

        let merge = self.bcx.create_block();

        // Fast path: divisor >= 2, neither zero nor -1, no trap possible.
        let one = self.bcx.ins().iconst(types::I64, 1);
        let is_fast = self.bcx.ins().icmp(IntCC::SignedGreaterThan, b, one);
        let fast_b = self.bcx.create_block();
        let slow_b = self.bcx.create_block();
        self.bcx.ins().brif(is_fast, fast_b, &[], slow_b, &[]);

        self.bcx.switch_to_block(fast_b);
        let fast = if is_mod {
            self.bcx.ins().srem(a, b)
        } else {
            self.bcx.ins().sdiv(a, b)
        };
        self.bcx.ins().jump(merge, &[BlockArg::Value(fast)]);

        // Slow path: keep the explicit zero / -1 / general guards.
        self.bcx.switch_to_block(slow_b);
        let is_zero = self.bcx.ins().icmp(IntCC::Equal, b, zero);
        let panic_b = self.bcx.create_block();
        let cont_b = self.bcx.create_block();
        self.bcx.ins().brif(is_zero, panic_b, &[], cont_b, &[]);

        self.bcx.switch_to_block(panic_b);
        let code_v = self.bcx.ins().iconst(types::I64, code);
        let _ = self.call_bridge(PANIC, &[code_v])?;
        let ret0 = self.bcx.ins().iconst(types::I64, 0);
        self.bcx.ins().return_(&[ret0]);

        self.bcx.switch_to_block(cont_b);
        let neg_one = self.bcx.ins().iconst(types::I64, -1);
        let is_neg1 = self.bcx.ins().icmp(IntCC::Equal, b, neg_one);
        let neg1_b = self.bcx.create_block();
        let real_b = self.bcx.create_block();
        self.bcx.ins().brif(is_neg1, neg1_b, &[], real_b, &[]);

        self.bcx.switch_to_block(neg1_b);
        let special = if is_mod { zero } else { self.bcx.ins().ineg(a) };
        self.bcx.ins().jump(merge, &[BlockArg::Value(special)]);

        self.bcx.switch_to_block(real_b);
        let real = if is_mod {
            self.bcx.ins().srem(a, b)
        } else {
            self.bcx.ins().sdiv(a, b)
        };
        self.bcx.ins().jump(merge, &[BlockArg::Value(real)]);

        self.bcx.switch_to_block(merge);
        let v = self.bcx.append_block_param(merge, types::I64);
        self.push(v, Tag::Int);
        Ok(())
    }
}

fn cmp_cc(op: &Op) -> Result<IntCC, NativeError> {
    match op {
        Op::Eq => Ok(IntCC::Equal),
        Op::Ne => Ok(IntCC::NotEqual),
        Op::Lt => Ok(IntCC::SignedLessThan),
        Op::Gt => Ok(IntCC::SignedGreaterThan),
        Op::Le => Ok(IntCC::SignedLessThanOrEqual),
        Op::Ge => Ok(IntCC::SignedGreaterThanOrEqual),
        other => Err(NativeError::unsupported(format!(
            "CmpBranch comparison {:?} is not in the native subset",
            op_label(other)
        ))),
    }
}

// ---------------------------------------------------------------------------
// Upper-layer VM fallback (not part of the native execution path)
// ---------------------------------------------------------------------------

/// Run the source through the regular VM interpreter. This is exposed only so
/// the upper layer can fall back after the native backend reports
/// [`ErrorKind::Unsupported`]; it is never invoked by the compiled native
/// program itself.
pub fn run_vm_fallback(src: &str) -> Result<(String, i64), String> {
    let program = mynux_parser::parse_program(src).map_err(|errs| {
        errs.iter()
            .map(|e| e.message.as_str())
            .collect::<Vec<_>>()
            .join("; ")
    })?;
    let outcome = mynux_vm::run_program(&program)?;
    let exit = match outcome.value {
        mynux_vm::Value::Int(i) => i,
        mynux_vm::Value::Bool(b) => i64::from(b),
        _ => 0,
    };
    Ok((outcome.output, exit))
}
