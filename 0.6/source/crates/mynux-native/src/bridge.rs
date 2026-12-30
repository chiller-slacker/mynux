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

use std::cell::{Cell, RefCell};
use std::mem;
use std::sync::Mutex;

/// Per-thread captured stdout and recorded runtime error.
#[derive(Default)]
struct OutState {
    /// Captured stdout, one `echo` statement per line.
    out: String,
    /// Runtime error recorded by a trampoline (e.g. divide by zero).
    error: Option<String>,
    /// True when the recorded error is a `TypeError` (mirrors the VM
    /// `VmErrorKind::TypeError`, which the CLI exits 2 for).
    is_type_error: bool,
    /// Set once any fault has been recorded; subsequent echo output is dropped
    /// so the JIT's post-fault execution cannot add lines the interpreters would
    /// never have produced.
    faulted: bool,
    /// `out.len()` at the instant the fault was recorded. `take_outcome`
    /// truncates to it so only output produced *before* the fault survives
    /// (matching the interpreters, which unwind immediately).
    fault_pos: Option<usize>,
}

thread_local! {
    static OUT: RefCell<OutState> = RefCell::new(OutState::default());
    /// Active native call frames. Mirrors the VM's 512 call-depth limit so a
    /// runaway recursion is refused at the call edge instead of overflowing the
    /// machine stack. Reset at the start of every native run.
    static DEPTH: Cell<usize> = Cell::new(0);
    /// Remaining native step budget. Mirrors the VM's 10-million-opcode ceiling
    /// so an infinite loop is refused instead of running forever. Reset at the
    /// start of every native run.
    static STEPS: Cell<usize> = Cell::new(MAX_NATIVE_STEPS);
    /// 本次运行**配置**的步数预算（不随消费递减）。`nx_panic(4)` 用它渲染
    /// 「执行步数超过上限 N」，因此 `--max-steps 5000` 报 5000 而不是常量。
    static BUDGET: Cell<usize> = Cell::new(MAX_NATIVE_STEPS);
    /// Test-only persistent step-budget override. `None` restores the shared
    /// 10-million ceiling; it survives [`reset_output`] so a regression can
    /// shrink the budget across repeated `execute()` calls.
    static TEST_BUDGET: RefCell<Option<usize>> = RefCell::new(None);
}

/// Shared call-depth ceiling, matching the VM `递归/调用深度超过 512` contract.
pub const MAX_NATIVE_CALL_DEPTH: usize = 512;

/// Shared step ceiling, matching the VM `DEFAULT_MAX_STEPS = 10_000_000`
/// contract. The native backend counts basic-block entries (one per lowered
/// block), which is ≤ the VM's opcode count, so a program the VM finishes
/// under its ceiling cannot be refused here first.
pub const MAX_NATIVE_STEPS: usize = 10_000_000;

/// Reset per-run output, recorded runtime error, the call-depth counter and the
/// step budget for the current thread. Literals are kept.
pub fn reset_output() {
    OUT.with(|o| {
        let mut b = o.borrow_mut();
        b.out.clear();
        b.error = None;
        b.is_type_error = false;
        b.faulted = false;
        b.fault_pos = None;
    });
    DEPTH.with(|d| d.set(0));
    STEPS.with(|s| {
        let override_budget = TEST_BUDGET.with(|t| *t.borrow());
        s.set(override_budget.unwrap_or(MAX_NATIVE_STEPS));
    });
    BUDGET.with(|b| {
        let override_budget = TEST_BUDGET.with(|t| *t.borrow());
        b.set(override_budget.unwrap_or(MAX_NATIVE_STEPS));
    });
}

/// Test-only: override the step budget so a regression can exercise the
/// step-limit fault without running 10 million iterations. Pass `None` to
/// restore the shared ceiling. The override survives [`reset_output`].
///
/// This helper is intended for crate/regression tests only; production code
/// paths always run under the shared 10-million ceiling.
pub fn set_test_step_budget(n: Option<usize>) {
    TEST_BUDGET.with(|t| *t.borrow_mut() = n);
    STEPS.with(|s| s.set(n.unwrap_or(MAX_NATIVE_STEPS)));
    BUDGET.with(|b| b.set(n.unwrap_or(MAX_NATIVE_STEPS)));
}

/// Address of the current thread's remaining-step counter. JIT code reads this
/// once per chunk entry and updates the counter inline in machine code (no
/// per-block FFI call), preserving thread isolation and exact budget semantics.
#[no_mangle]
pub extern "C" fn nx_steps_addr() -> i64 {
    STEPS.with(|s| s as *const Cell<usize> as usize as i64)
}

/// Shared, append-only literal table referenced by index from generated code.
static STRINGS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Shared, append-only diagnostic message table. Type-guard messages are
/// formatted at compile time and referenced by stable index from generated
/// code, keeping the generated ABI i64-only.
static MESSAGES: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Serializes native backend compilation (and the AOT table snapshot) so two
/// programs cannot interleave their append-only literal/message registrations.
/// The shared `STRINGS`/`MESSAGES` tables are process-global; without this
/// critical section two concurrently compiled programs would push into the
/// same `Vec` and the AOT snapshot could bake a neighbor's literals, making
/// the emitted artifact non-reproducible.
static COMPILE_LOCK: Mutex<()> = Mutex::new(());

/// Acquire the native-compile critical section. The guard must be held for the
/// whole lowering so a program's literal/message indices are built against a
/// consistent table; the AOT path captures its table snapshot while still held.
pub fn compile_lock() -> std::sync::MutexGuard<'static, ()> {
    COMPILE_LOCK.lock().expect("native compile lock poisoned")
}

/// Reset the append-only literal/message tables. Used by the AOT builder so
/// the baked snapshot contains only the program currently being compiled;
/// the JIT path never relies on entries surviving between compilations.
pub fn reset_tables() {
    STRINGS
        .lock()
        .expect("native literal table poisoned")
        .clear();
    MESSAGES
        .lock()
        .expect("native message table poisoned")
        .clear();
}

/// Length of the shared literal table at the current moment. Used to slice the
/// entries this own compilation registered (see [`snapshot_literals_from`]).
pub fn literal_count() -> usize {
    STRINGS.lock().expect("native literal table poisoned").len()
}

/// Length of the shared message table at the current moment.
pub fn message_count() -> usize {
    MESSAGES
        .lock()
        .expect("native message table poisoned")
        .len()
}

/// Snapshot only the literal entries registered from `start` onward. The
/// compile critical section is held, so the slice captures this compilation's
/// own literals and excludes any neighbor that slipped into the global table
/// before this compilation acquired the lock.
pub fn snapshot_literals_from(start: usize) -> Vec<String> {
    let g = STRINGS.lock().expect("native literal table poisoned");
    g.get(start..).unwrap_or(&[]).to_vec()
}

/// Snapshot only the message entries registered from `start` onward.
pub fn snapshot_messages_from(start: usize) -> Vec<String> {
    let g = MESSAGES.lock().expect("native message table poisoned");
    g.get(start..).unwrap_or(&[]).to_vec()
}

/// Register a diagnostic message in the shared append-only table and return
/// its stable bridge index.
pub fn register_message(s: &str) -> i64 {
    let mut g = MESSAGES.lock().expect("native message table poisoned");
    g.push(s.to_owned());
    (g.len() - 1) as i64
}

/// Drain captured output, recorded error and whether it is a `TypeError`.
pub fn take_outcome() -> (String, Option<String>, bool) {
    OUT.with(|o| {
        let mut b = o.borrow_mut();
        let mut out = mem::take(&mut b.out);
        if let Some(pos) = b.fault_pos {
            // 只保留故障**之前**写出的输出。JIT 记录故障后仍会跑完当前 chunk
            // （包括随后那次 `nx_echo_line`），而 `run`/`vm` 会在此处立即展开，
            // 所以故障点之后追加的字节（含半行与换行）都必须丢弃。
            out.truncate(pos.min(out.len()));
        }
        (out, b.error.take(), b.is_type_error)
    })
}

/// Register a string literal in the shared append-only table and return its
/// stable bridge index.
pub fn register_literal(s: &str) -> i64 {
    let mut g = STRINGS.lock().expect("native literal table poisoned");
    g.push(s.to_owned());
    (g.len() - 1) as i64
}

/// 记录一次故障：只在第一次故障时固定 `fault_pos`，后续故障不覆盖。
fn record_fault(b: &mut OutState, msg: String) {
    if b.fault_pos.is_none() {
        b.fault_pos = Some(b.out.len());
    }
    b.error = Some(msg);
    b.faulted = true;
}

fn push_separated(b: &mut OutState, piece: &str) {
    // 一次运行时故障之后，`run`/`vm` 会立刻展开到 CLI 并停止执行，其后的
    // `echo` 永远不会发生。JIT 代码只是记录故障后继续跑到 chunk 末尾，因此
    // 这里也必须丢弃「故障之后」的输出——否则会看到故障点之后的行（例如
    // 返回类型守卫返回中性 0 后被 echo 成 "0"）。
    if b.error.is_some() || b.faulted {
        return;
    }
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

/// Record a runtime fault. `code` 1 = divide by zero, 2 = modulo by zero,
/// 3 = call-depth overflow (mirrors the VM 512-depth contract), 4 = step
/// budget exceeded (mirrors the VM dead-loop contract).
///
/// Generated code calls this before falling back to a sanitized divisor so the
/// processor never executes a trapping hardware division; the recorded error
/// is surfaced through the native outcome after execution.
#[no_mangle]
pub extern "C" fn nx_panic(code: i64) -> i64 {
    let msg = match code {
        1 => "division by zero".to_owned(),
        2 => "modulo by zero".to_owned(),
        3 => "递归/调用深度超过 512".to_owned(),
        // 报用户实际预算，而不是编译期常量：`--max-steps 5000` 必须显示 5000。
        // 预算在耗尽时被置零（见 `nx_step_tick` / JIT 内联递减），所以这里用
        // 线程局部的「本���已配置预算」`BUDGET` 而不是剩余值 `STEPS`。
        4 => format!(
            "执行步数超过上限 {}（可能存在死循环）",
            BUDGET.with(|b| b.get())
        ),
        other => format!("native runtime fault {other}"),
    };
    OUT.with(|o| record_fault(&mut o.borrow_mut(), msg));
    0
}

/// Record a `TypeError` guard fault. The message is looked up in the shared
/// message table by index; the CLI mirrors the VM `TypeError` contract (exit 2).
/// The recorded message already carries the `TypeError: ` prefix.
#[no_mangle]
pub extern "C" fn nx_type_error(msg_idx: i64) -> i64 {
    let msg = MESSAGES
        .lock()
        .expect("native message table poisoned")
        .get(msg_idx as usize)
        .map(|s| s.as_str())
        .unwrap_or("<missing-type-error>")
        .to_owned();
    OUT.with(|o| {
        let mut b = o.borrow_mut();
        record_fault(&mut b, msg);
        b.is_type_error = true;
    });
    0
}

/// Consume one unit of the remaining step budget. Returns 0 while under the
/// shared ceiling, or -1 when the budget is exhausted; on exhaustion the
/// counter is left at zero so repeated ticks keep reporting the fault.
#[no_mangle]
pub extern "C" fn nx_step_tick() -> i64 {
    STEPS.with(|s| {
        let b = s.get();
        if b == 0 {
            return -1;
        }
        s.set(b - 1);
        if b - 1 == 0 {
            -1
        } else {
            0
        }
    })
}

/// Enter a native call frame. Returns 0 when under the shared 512 limit, or -1
/// when the limit is exceeded; on overflow the counter is rolled back so the
/// frame pairing stays balanced (no matching [`nx_depth_exit`] is needed).
#[no_mangle]
pub extern "C" fn nx_depth_enter() -> i64 {
    DEPTH.with(|d| {
        let b = d.get() + 1;
        d.set(b);
        if b > MAX_NATIVE_CALL_DEPTH {
            d.set(b - 1);
            -1
        } else {
            0
        }
    })
}

#[no_mangle]
pub extern "C" fn nx_depth_addr() -> i64 {
    DEPTH.with(|d| d as *const Cell<usize> as usize as i64)
}

/// Leave a native call frame. Balances a successful [`nx_depth_enter`].
#[no_mangle]
pub extern "C" fn nx_depth_exit() {
    DEPTH.with(|d| {
        d.set(d.get().saturating_sub(1));
    });
}

/// Names / addresses of trampolines registered with the JIT module.
pub const ECHO_LIT: &str = "nx_echo_lit";
pub const ECHO_INT: &str = "nx_echo_int";
pub const ECHO_BOOL: &str = "nx_echo_bool";
pub const ECHO_LINE: &str = "nx_echo_line";
pub const PANIC: &str = "nx_panic";
pub const TYPE_ERROR: &str = "nx_type_error";
pub const DEPTH_ENTER: &str = "nx_depth_enter";
pub const DEPTH_EXIT: &str = "nx_depth_exit";
pub const STEP_TICK: &str = "nx_step_tick";

/// Collect trampoline symbols for [`cranelift_module::Module`] symbol resolution.
pub fn symbols() -> Vec<(&'static str, *const u8)> {
    vec![
        (ECHO_LIT, nx_echo_lit as *const u8),
        (ECHO_INT, nx_echo_int as *const u8),
        (ECHO_BOOL, nx_echo_bool as *const u8),
        (ECHO_LINE, nx_echo_line as *const u8),
        (PANIC, nx_panic as *const u8),
        (TYPE_ERROR, nx_type_error as *const u8),
        (DEPTH_ENTER, nx_depth_enter as *const u8),
        (DEPTH_EXIT, nx_depth_exit as *const u8),
        (STEP_TICK, nx_step_tick as *const u8),
        // JIT-only symbol (never referenced by AOT chunks; ordinals 0..8 above
        // must remain the exact bridge stub slots).
        ("nx_steps_addr", nx_steps_addr as *const u8),
        ("nx_depth_addr", nx_depth_addr as *const u8),
    ]
}
