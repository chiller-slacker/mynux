//! Host-side bridge between generated Cranelift JIT code and the Rust process.
//!
//! The JIT-compiled program cannot call into the Mynux tree-walk or VM; the
//! only host functions it may invoke are the small trampolines declared here.
//!
//! ## Thread isolation
//!
//! Output (`out`) and runtime errors are captured **per executing thread** in
//! a `thread_local!` cell. The generated `main` runs synchronously inside
//! [`crate::NativeProgram::execute`], so every `nx_echo_*` / `nx_panic`
//! trampoline fires on that same thread and drains into its own cell. Running
//! two compiled programs on different test threads therefore never clears or
//! steals each other's captured output.
//!
//! The literal table is shared and append-only: literals are registered at
//! compile time and looked up by stable index at run time, possibly on a
//! different thread than the one that compiled the program. A `Mutex` guards
//! the shared `Vec`; entries are never mutated after insertion, so a program's
//! indices stay valid regardless of later compilations.

use std::cell::RefCell;
use std::mem;
use std::sync::Mutex;

/// Per-thread captured stdout and recorded runtime error.
#[derive(Default)]
struct OutState {
    /// Captured stdout, one `echo` statement per line.
    out: String,
    /// Runtime error recorded by a trampoline (e.g. divide by zero).
    error: Option<String>,
}

thread_local! {
    static OUT: RefCell<OutState> = RefCell::new(OutState::default());
}

/// Shared, append-only literal table referenced by index from generated code.
static STRINGS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Reset per-run output and error for the current thread; literals are kept.
pub fn reset_output() {
    OUT.with(|o| {
        let mut b = o.borrow_mut();
        b.out.clear();
        b.error = None;
    });
}

/// Drain captured output and any recorded runtime error for the current thread.
pub fn take() -> (String, Option<String>) {
    OUT.with(|o| {
        let mut b = o.borrow_mut();
        (mem::take(&mut b.out), b.error.take())
    })
}

/// Register a string literal in the shared append-only table and return its
/// stable bridge index.
pub fn register_literal(s: &str) -> i64 {
    let mut g = STRINGS.lock().expect("native literal table poisoned");
    g.push(s.to_owned());
    (g.len() - 1) as i64
}

fn push_separated(b: &mut OutState, piece: &str) {
    if !b.out.is_empty() && !b.out.ends_with('\n') {
        b.out.push(' ');
    }
    b.out.push_str(piece);
}

// ---------------------------------------------------------------------------
// Extern trampolines invoked directly from JIT code.
// ---------------------------------------------------------------------------

/// Append the literal string registered at index `idx`.
#[no_mangle]
pub extern "C" fn nx_echo_lit(idx: i64) -> i64 {
    let text = STRINGS
        .lock()
        .expect("native literal table poisoned")
        .get(idx as usize)
        .map(|s| s.as_str())
        .unwrap_or("<missing-literal>")
        .to_owned();
    OUT.with(|o| push_separated(&mut o.borrow_mut(), &text));
    0
}

/// Append the decimal rendering of an integer value.
#[no_mangle]
pub extern "C" fn nx_echo_int(value: i64) -> i64 {
    OUT.with(|o| push_separated(&mut o.borrow_mut(), &value.to_string()));
    0
}

/// Append the textual rendering of a boolean (`true` / `false`), matching the
/// VM's `Value::Bool` display. The native value stays an i64 0/1; only the
/// display bridge differs from the integer path.
#[no_mangle]
pub extern "C" fn nx_echo_bool(value: i64) -> i64 {
    OUT.with(|o| {
        push_separated(
            &mut o.borrow_mut(),
            if value != 0 { "true" } else { "false" },
        );
    });
    0
}

/// Terminate the current echo line.
#[no_mangle]
pub extern "C" fn nx_echo_line() -> i64 {
    OUT.with(|o| o.borrow_mut().out.push('\n'));
    0
}

/// Record a runtime fault. `code` 1 = divide by zero, 2 = modulo by zero.
///
/// Generated code calls this before falling back to a sanitized divisor so the
/// processor never executes a trapping hardware division; the recorded error
/// is surfaced through the native outcome after execution.
#[no_mangle]
pub extern "C" fn nx_panic(code: i64) -> i64 {
    let msg = match code {
        1 => "division by zero".to_owned(),
        2 => "modulo by zero".to_owned(),
        other => format!("native runtime fault {other}"),
    };
    OUT.with(|o| o.borrow_mut().error = Some(msg));
    0
}

/// Names / addresses of trampolines registered with the JIT module.
pub const ECHO_LIT: &str = "nx_echo_lit";
pub const ECHO_INT: &str = "nx_echo_int";
pub const ECHO_BOOL: &str = "nx_echo_bool";
pub const ECHO_LINE: &str = "nx_echo_line";
pub const PANIC: &str = "nx_panic";

/// Collect trampoline symbols for [`cranelift_module::Module`] symbol resolution.
pub fn symbols() -> Vec<(&'static str, *const u8)> {
    vec![
        (ECHO_LIT, nx_echo_lit as *const u8),
        (ECHO_INT, nx_echo_int as *const u8),
        (ECHO_BOOL, nx_echo_bool as *const u8),
        (ECHO_LINE, nx_echo_line as *const u8),
        (PANIC, nx_panic as *const u8),
    ]
}
