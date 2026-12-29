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
    types, AbiParam, Block, BlockArg, Function, InstBuilder, Signature, UserFuncName, Value,
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{default_libcall_names, FuncId, Linkage, Module};

use crate::bridge::{self, ECHO_BOOL, ECHO_INT, ECHO_LINE, ECHO_LIT, PANIC};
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
}

impl Tag {
    fn label(self) -> &'static str {
        match self {
            Tag::Int => "Int",
            Tag::Bool => "Bool",
            Tag::Text => "Text",
        }
    }
}

/// Map a declared VM type annotation to the native representation tag.
/// Returns `None` for untyped or non-Int/Bool/Text declarations, which the
/// conservative subset cannot prove and must defer to the VM.
fn tag_from_decl(ty: Option<&str>) -> Option<Tag> {
    match ty {
        Some("Int") => Some(Tag::Int),
        Some("Bool") => Some(Tag::Bool),
        Some("Text") => Some(Tag::Text),
        _ => None,
    }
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
        | Op::CmpBranch(_, _)
        | Op::CheckBool
        | Op::Call(_, _)
        | Op::Return
        | Op::Print(_) => true,
        Op::CheckType(ty) => guard_type_supported(ty),
        // Everything below is outside the proven subset and must go to the VM.
        Op::PushNull
        | Op::PushFloat(_)
        | Op::LoadGlobal(_)
        | Op::DefineGlobal(_)
        | Op::SetGlobal(_)
        | Op::Pop
        | Op::JumpIfFalseKeep(_)
        | Op::JumpIfTrueKeep(_)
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
        | Op::PushHandler { .. }
        | Op::PopHandler
        | Op::IterCheck
        | Op::ListLen
        | Op::ListGet
        | Op::PushEnumDef { .. }
        | Op::Throw => false,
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
        match ty.as_deref() {
            Some("Int") | Some("Bool") => {}
            None => {
                return Err(NativeError::unsupported(format!(
                    "chunk `{}` parameter {i} has no declared type; native subset cannot prove its type and defers to the VM",
                    chunk.name
                )));
            }
            Some(other) => {
                return Err(NativeError::unsupported(format!(
                    "chunk `{}` parameter {i} has type `{other}`; native subset supports Int/Bool only",
                    chunk.name
                )));
            }
        }
    }
    match chunk.return_type.as_deref() {
        None | Some("Int") | Some("Bool") => {}
        Some(other) => {
            return Err(NativeError::unsupported(format!(
                "chunk `{}` returns `{other}`; native subset supports Int/Bool only",
                chunk.name
            )));
        }
    }

    let tail = inert_tail_len(&chunk.code);
    let body: &[Op] = &chunk.code[..chunk.code.len() - tail];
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
        Op::PushEnumDef { .. } => "PushEnumDef",
        Op::Throw => "Throw",
    }
}

// ---------------------------------------------------------------------------
// Compiled program / evidence
// ---------------------------------------------------------------------------

/// Per-chunk evidence that real machine code was produced.
#[derive(Clone, Debug)]
pub struct FuncEvidence {
    pub name: String,
    pub chunk_index: usize,
    pub code_bytes: usize,
    pub relocs: usize,
    pub addr: usize,
}

/// A compiled native program: owns the JIT module and the entry-point pointer.
pub struct NativeProgram {
    /// Retained to keep generated code and mappings alive for the program's
    /// lifetime; the entry pointer is used for execution.
    #[allow(dead_code)]
    module: JITModule,
    main_ptr: *const u8,
    pub evidence: Vec<FuncEvidence>,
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
        let (stdout, error) = bridge::take();
        Ok(NativeOutcome {
            exit_code: exit_code as i32,
            stdout,
            error,
        })
    }

    /// Addresses / sizes of the compiled functions (machine-code evidence).
    pub fn evidence(&self) -> &[FuncEvidence] {
        &self.evidence
    }
}

/// Result of one native execution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeOutcome {
    pub exit_code: i32,
    pub stdout: String,
    pub error: Option<String>,
}

/// Compile a Mynux source string once into a JIT-backed native program.
///
/// The source goes through the regular parser and `mynux-vm` bytecode
/// compiler first; this function only lowers the resulting proven bytecode
/// subset. Anything outside it returns [`NativeError`] with
/// [`ErrorKind::Unsupported`] so the upper layer can fall back to the VM.
pub fn compile_once(src: &str) -> Result<NativeProgram, NativeError> {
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

    let main_index = vm_prog
        .main_index
        .ok_or_else(|| NativeError::unsupported("no `main` entry point for native subset"))?;
    if vm_prog.chunks.get(main_index).is_none() {
        return Err(NativeError::compile(
            "main_index does not resolve to a chunk",
        ));
    }

    // Validate every chunk before any machine code is generated.
    for idx in 0..vm_prog.chunks.len() {
        validate_chunk(&vm_prog, idx)?;
    }

    // The CLI entry (`main`) must return Int/Null; a Bool (or other non-Int)
    // main return is a CLI-level TypeError (exit 2) in the full run. The
    // native subset must not turn that bare i64 into a 0/1 exit code, so it
    // refuses such a program up front and defers to the complete tree/run
    // backend. (Helper functions may still return Bool; only the entry main
    // is restricted.)
    match vm_prog.chunks[main_index].return_type.as_deref() {
        None | Some("Int") | Some("Null") => {}
        Some(other) => {
            return Err(NativeError::unsupported(format!(
                "main declares return `{other}`; native subset only allows main to return Int/Null, defers to the complete tree/run backend"
            )));
        }
    }

    let mut builder = JITBuilder::new(default_libcall_names())
        .map_err(|e| NativeError::compile(format!("JIT builder: {e}")))?;
    builder.symbols(bridge::symbols());
    let mut module = JITModule::new(builder);

    let mut bridge_ids = HashMap::new();
    bridge_ids.insert(ECHO_LIT, declare_bridge(&mut module, ECHO_LIT, true)?);
    bridge_ids.insert(ECHO_INT, declare_bridge(&mut module, ECHO_INT, true)?);
    bridge_ids.insert(ECHO_BOOL, declare_bridge(&mut module, ECHO_BOOL, true)?);
    bridge_ids.insert(ECHO_LINE, declare_bridge(&mut module, ECHO_LINE, false)?);
    bridge_ids.insert(PANIC, declare_bridge(&mut module, PANIC, true)?);

    // Declare every chunk so calls resolve in either order.
    let mut func_ids: HashMap<usize, FuncId> = HashMap::new();
    for idx in 0..vm_prog.chunks.len() {
        let sig = chunk_signature(&module, &vm_prog.chunks[idx]);
        let id = module
            .declare_function(&chunk_symbol(idx), Linkage::Local, &sig)
            .map_err(|e| NativeError::compile(e.to_string()))?;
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
            &func_ids,
            &bridge_ids,
            &mut evidence,
        )?;
    }

    module
        .finalize_definitions()
        .map_err(|e| NativeError::compile(format!("finalize: {e}")))?;

    let main_id = func_ids[&main_index];
    let main_ptr = module.get_finalized_function(main_id);

    for ev in &mut evidence {
        ev.addr = module
            .get_finalized_function(func_ids[&ev.chunk_index])
            .addr();
    }

    Ok(NativeProgram {
        module,
        main_ptr,
        evidence,
    })
}

fn chunk_symbol(idx: usize) -> String {
    format!("mynux_chunk_{idx}")
}

fn declare_bridge(
    module: &mut JITModule,
    name: &str,
    has_param: bool,
) -> Result<FuncId, NativeError> {
    let mut sig = module.make_signature();
    if has_param {
        sig.params.push(AbiParam::new(types::I64));
    }
    sig.returns.push(AbiParam::new(types::I64));
    module
        .declare_function(name, Linkage::Import, &sig)
        .map_err(|e| NativeError::compile(e.to_string()))
}

fn chunk_signature(module: &JITModule, chunk: &Chunk) -> Signature {
    let mut sig = module.make_signature();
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
    /// True only when the current basic block got a terminator (branch/return).
    terminated: bool,
    /// Which bytecode PCs have already been lowered into a block.
    visited: Vec<bool>,
    /// First PC belonging to the trailing inert `[PushNull, Return]` stub.
    inert_from: usize,
    /// PCs that are branch targets (block boundaries). A fallthrough into one
    /// of them must split the current block and jump into the dedicated block,
    /// otherwise that pre-created block stays orphaned and the verifier rejects
    /// the reference to it.
    boundary: std::collections::HashSet<usize>,
}

fn lower_chunk(
    module: &mut JITModule,
    prog: &VmProgram,
    idx: usize,
    id: FuncId,
    func_ids: &HashMap<usize, FuncId>,
    bridge_ids: &HashMap<&'static str, FuncId>,
    evidence: &mut Vec<FuncEvidence>,
) -> Result<(), NativeError> {
    let chunk = &prog.chunks[idx];
    let sig = chunk_signature(module, chunk);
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

        module
            .define_function(id, &mut ctx)
            .map_err(|e| NativeError::compile(format!("define inert chunk {idx}: {e}")))?;
        let (code_bytes, relocs) = match ctx.compiled_code() {
            Some(code) => (code.buffer.data().len(), code.buffer.relocs().len()),
            None => (0, 0),
        };
        evidence.push(FuncEvidence {
            name: chunk.name.clone(),
            chunk_index: idx,
            code_bytes,
            relocs,
            addr: 0,
        });
        return Ok(());
    }

    let mut fbc = FunctionBuilderContext::new();
    let mut bcx = FunctionBuilder::new(&mut ctx.func, &mut fbc);

    // Pre-create a block for the entry and every branch target.
    let mut block_map: HashMap<usize, Block> = HashMap::new();
    let entry = bcx.create_block();
    block_map.insert(0usize, entry);
    for op in &chunk.code {
        let targets: &[usize] = match op {
            Op::Jump(t) | Op::JumpIfFalse(t) => std::slice::from_ref(t),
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
            terminated: false,
            visited: vec![false; chunk.code.len()],
            inert_from,
            boundary,
        };

        fx.lower_chunk_body(prog, idx)?;

        if !fx.terminated {
            let zero = fx.bcx.ins().iconst(types::I64, 0);
            fx.bcx.ins().return_(&[zero]);
        }

        fx.bcx.seal_all_blocks();
        fx.bcx.finalize(config);

        if let Err(errs) = cranelift_codegen::verify_function(&ctx.func, module.isa()) {
            return Err(NativeError::compile(format!(
                "verifier chunk {idx} (`{}`): {errs:?}",
                chunk.name
            )));
        }
    }

    module
        .define_function(id, &mut ctx)
        .map_err(|e| NativeError::compile(format!("define chunk {idx} (`{}`): {e}", chunk.name)))?;

    let (code_bytes, relocs) = match ctx.compiled_code() {
        Some(code) => (code.buffer.data().len(), code.buffer.relocs().len()),
        None => (0, 0),
    };
    evidence.push(FuncEvidence {
        name: chunk.name.clone(),
        chunk_index: idx,
        code_bytes,
        relocs,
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

            let mut pc = start;
            while pc < code.len() {
                if self.visited[pc] {
                    break;
                }
                self.visited[pc] = true;
                let op = &code[pc];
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
            Op::JumpIfFalse(target) => {
                let cond = self.pop_typed(Tag::Bool, "JumpIfFalse condition")?;
                let then = self.fallthrough_block(pc);
                let else_b = self.block_for(*target);
                self.bcx.ins().brif(cond, then, &[], else_b, &[]);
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
                let e = self.pop_typed(Tag::Bool, "CheckBool")?;
                self.push(e, Tag::Bool);
            }
            Op::Call(callee, argc) => {
                let callee_chunk = prog.chunks.get(*callee).ok_or_else(|| {
                    NativeError::compile(format!("call to unknown chunk {callee}"))
                })?;
                let mut args: Vec<Value> = Vec::with_capacity(*argc as usize);
                for i in (0..*argc as usize).rev() {
                    let e = self.pop()?;
                    let want = callee_chunk.param_types.get(i).and_then(|t| t.as_deref());
                    let want_tag = tag_from_decl(want).ok_or_else(|| {
                        NativeError::unsupported(format!(
                            "call `{}`: argument {i} has unproven declared type {want:?}; defers to the VM",
                            callee_chunk.name
                        ))
                    })?;
                    if e.tag != want_tag {
                        return Err(NativeError::unsupported(format!(
                            "call `{}`: argument {i} is {} but declared {}; no coercion in native subset",
                            callee_chunk.name,
                            e.tag.label(),
                            want_tag.label()
                        )));
                    }
                    args.push(e.val);
                }
                args.reverse();
                let ret_tag = match tag_from_decl(callee_chunk.return_type.as_deref()) {
                    Some(Tag::Int) | Some(Tag::Bool) => {
                        tag_from_decl(callee_chunk.return_type.as_deref()).unwrap()
                    }
                    Some(Tag::Text) => {
                        return Err(NativeError::unsupported(format!(
                            "call `{}` returns Text; native subset has no tagged Text ABI",
                            callee_chunk.name
                        )))
                    }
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
                let call = self.bcx.ins().call(fref, &args);
                let v = self.bcx.inst_results(call)[0];
                self.push(v, ret_tag);
            }
            Op::Return => {
                let e = self.pop()?;
                // The trailing inert `[PushNull, Return]` stub carries no
                // observable behavior; its null-derived zero must not be
                // checked against the chunk's declared return type.
                if pc < self.inert_from {
                    let decl = tag_from_decl(prog.chunks[idx].return_type.as_deref());
                    match decl {
                        Some(want) => {
                            if e.tag != want {
                                return Err(NativeError::unsupported(format!(
                                    "chunk `{}` returns {} but declared {}; defers to the VM",
                                    prog.chunks[idx].name,
                                    e.tag.label(),
                                    want.label()
                                )));
                            }
                        }
                        // No declared annotation: conservative subset only accepts an
                        // i64 result; anything else would be an unproven tag.
                        None if e.tag != Tag::Int => {
                            return Err(NativeError::unsupported(format!(
                                "chunk `{}` returns an unproven {} value; defers to the VM",
                                prog.chunks[idx].name,
                                e.tag.label()
                            )));
                        }
                        None => {}
                    }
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
