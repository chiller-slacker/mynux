//! Genuine native (Cranelift JIT) backend for the proven Int/Bool/Text subset
//! of Mynux.
//!
//! ## Layered architecture (mandatory)
//!
//! The native backend keeps the existing pipeline intact and never translates
//! the AST straight to machine code:
//!
//! ```text
//! source --mynux-parser--> AST --mynux-vm::compile_program--> VmProgram/Chunk/Op
//!        --validate bytecode subset--> lower Op to Cranelift IR --> JIT machine code
//! ```
//!
//! The Cranelift input is the [`mynux_vm::VmProgram`] produced by
//! `mynux_vm::compile_program`; this crate lowers `Chunk` / `Op` only.
//!
//! ## Subset and safety
//!
//! Only the closed, provably-typed Int/Bool/Text bytecode subset is compiled.
//! Locals, parameters and the return value stay i64; supported opcodes cover
//! `PushBool/PushInt/PushText`, `Load/Define/SetLocal`, arithmetic and
//! comparisons, `Jump/JumpIfFalse/CmpBranch`, `Call/Return`, `Print`,
//! `CheckType`/`CheckBool`.
//!
//! Any dynamic, container, member, class, exception or global opcode is
//! rejected before codegen with [`ErrorKind::Unsupported`], so the upper layer
//! can fall back to the VM before an external side effect occurs. Type guards
//! in the compiled subset are checked at entry / `CheckType`; a guard type the
//! i64-only representation cannot satisfy is refused up front rather than
//! mis-evaluated at runtime.
//!
//! Arithmetic keeps i64 two's-complement wrapping; division and modulo are
//! guarded against zero and the `MIN / -1` trap.

mod aot;
mod bridge;
mod compile;
pub mod error;

pub use aot::{
    aot_compile, compile_aot_exe, AotArtifact, AotChunkManifest, AotManifest, AotOptions, AotTarget,
};
pub use compile::{
    compile_aot_program, compile_once, run_vm_fallback, FuncEvidence, NativeOutcome, NativeProgram,
};
pub use error::{ErrorKind, NativeError};

/// Test-only step-budget override (see `bridge::set_test_step_budget`).
pub use bridge::set_test_step_budget;
/// Shared step ceiling (see `bridge::MAX_NATIVE_STEPS`).
pub use bridge::MAX_NATIVE_STEPS;

/// Cranelift codegen / JIT module version actually linked in.
pub const CRANELIFT_VERSION: &str = cranelift_jit::VERSION;
