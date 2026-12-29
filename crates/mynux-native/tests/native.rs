//! Integration tests for the bytecode-driven Cranelift JIT backend.
//!
//! These exercise the layered pipeline: source -> parser -> `mynux-vm` bytecode
//! -> native lowering. The native path lowers `VmProgram/Chunk/Op` only; the
//! VM is used here solely to mirror the same bytecode the backend consumes and
//! to assert parity, never to execute the native program.

use mynux_native::{compile_once, run_vm_fallback, ErrorKind, NativeError};

const PRIME_2000: &str = r#"
function is_prime n:Int returns:Int {
    if n < 2 {
        return 0
    }
    if n % 2 == 0 {
        if n == 2 {
            return 1
        }
        return 0
    }
    let i 3
    while i * i <= n {
        if n % i == 0 {
            return 0
        }
        set i i + 2
    }
    return 1
}

function count_primes n:Int returns:Int {
    let c 0
    let x 2
    while x <= n {
        if (is_prime x) == 1 {
            set c c + 1
        }
        set x x + 1
    }
    return c
}

function main {
    let result (count_primes 2000)
    echo "primes:" $result
    return 0
}
"#;

#[test]
fn prime_2000_runs_as_real_machine_code() {
    let program = compile_once(PRIME_2000).expect("prime source must lower to the native subset");
    let outcome = program.execute().expect("native main must run");
    assert_eq!(outcome.stdout.trim_end(), "primes: 303");
    assert_eq!(outcome.exit_code, 0);
    assert!(outcome.error.is_none());
    // Real machine code was produced: every chunk has a non-empty code blob.
    assert!(!program.evidence().is_empty());
    for ev in program.evidence() {
        assert!(ev.code_bytes > 0, "chunk `{}` produced no code", ev.name);
        assert!(
            ev.addr > 0,
            "chunk `{}` has no finalized entry address",
            ev.name
        );
    }
}

#[test]
fn prime_is_deterministic_across_repeated_execute() {
    let program = compile_once(PRIME_2000).unwrap();
    let first = program.execute().unwrap();
    for _ in 0..5 {
        let later = program.execute().unwrap();
        assert_eq!(later.stdout, first.stdout);
        assert_eq!(later.error, first.error);
    }
}

#[test]
fn arithmetic_wraps_i64() {
    let src = r#"
function main {
    let a 9223372036854775807
    let b 1
    let c a + b
    echo $c
    return 0
}
"#;
    let program = compile_once(src).expect("wrapping arithmetic is in subset");
    let outcome = program.execute().unwrap();
    // i64::MAX + 1 wraps to i64::MIN.
    assert_eq!(outcome.stdout.trim_end(), "-9223372036854775808");
}

#[test]
fn division_by_zero_is_reported_not_trap() {
    let src = r#"
function main {
    let a 10
    let b 0
    let r a / b
    echo $r
    return 0
}
"#;
    let program = compile_once(src).expect("division lowers");
    let outcome = program.execute().unwrap();
    assert!(outcome.error.as_ref().unwrap().contains("division by zero"));
}

#[test]
fn modulo_by_zero_is_reported_not_trap() {
    let src = r#"
function main {
    let a 10
    let b 0
    let r a % b
    echo $r
    return 0
}
"#;
    let program = compile_once(src).expect("modulo lowers");
    let outcome = program.execute().unwrap();
    assert!(outcome.error.as_ref().unwrap().contains("modulo by zero"));
}

#[test]
fn unsupported_container_is_rejected_before_codegen() {
    // The grammar has no array literal; lists come from the `collections.list`
    // builtin, which lowers to Op::MakeList (outside the native subset).
    let src = r#"
function main {
    let xs (collections.list 1 2 3)
    return 0
}
"#;
    match compile_once(src) {
        Ok(_) => panic!("container must be refused before codegen"),
        Err(err) => {
            assert_eq!(err.kind, ErrorKind::Unsupported);
            assert!(err.is_unsupported());
        }
    }
}

#[test]
fn unsupported_member_access_is_rejected() {
    let src = r#"
function main {
    let x foo.bar
    return 0
}
"#;
    match compile_once(src) {
        Ok(_) => panic!("member access must be refused before codegen"),
        Err(err) => {
            assert_eq!(err.kind, ErrorKind::Unsupported);
        }
    }
}

#[test]
fn vm_fallback_matches_native_for_prime() {
    // Upper-layer fallback: the VM runs the same source independently.
    let (outcome, exit) = run_vm_fallback(PRIME_2000).expect("VM fallback runs");
    assert_eq!(outcome.trim_end(), "primes: 303");
    assert_eq!(exit, 0);
}

#[test]
fn unsupported_error_is_structured() {
    let err = NativeError::unsupported("no lists here");
    assert_eq!(err.kind, ErrorKind::Unsupported);
    assert!(err.to_string().contains("unsupported"));
}

// --- Conservative closed-type guards (regression for the two release FAILs) ---

/// n07: an `Int`-declared function called with a Text argument must be
/// refused before codegen (no Text->Int coercion in the native subset),
/// instead of lowering the handle as a bare i64 and printing `0`.
#[test]
fn n07_int_param_receiving_text_is_rejected() {
    let src = r#"
function identity x:Int returns:Int {
    return x
}
function main {
    let r (identity "bad")
    echo $r
    return 0
}
"#;
    match compile_once(src) {
        Ok(_) => panic!("Int parameter receiving Text must be refused before codegen"),
        Err(err) => {
            assert_eq!(err.kind, ErrorKind::Unsupported, "error: {err}");
        }
    }
}

/// n08: an `if` condition that is an Int (not a Bool) must be refused. The
/// native subset does not coerce an i64 to a boolean at the branch guard.
#[test]
fn n08_non_bool_condition_is_rejected() {
    let src = r#"
function main {
    if 1 {
        echo "yes"
    }
    return 0
}
"#;
    match compile_once(src) {
        Ok(_) => panic!("non-Bool branch condition must be refused before codegen"),
        Err(err) => {
            assert_eq!(err.kind, ErrorKind::Unsupported, "error: {err}");
        }
    }
}

/// Text equality is not a handle comparison: two strings compared with `==`
/// must be refused rather than compared by opaque bridge handles.
#[test]
fn text_equality_is_rejected() {
    let src = r#"
function main {
    let a "x"
    let b "y"
    let c a == b
    echo $c
    return 0
}
"#;
    match compile_once(src) {
        Ok(_) => panic!("Text equality must be refused before codegen"),
        Err(err) => assert_eq!(err.kind, ErrorKind::Unsupported, "error: {err}"),
    }
}

/// A Bool value used where an Int is required (arithmetic) must be refused.
#[test]
fn bool_in_arithmetic_is_rejected() {
    let src = r#"
function main {
    let a 1 < 2
    let b a + 1
    echo $b
    return 0
}
"#;
    match compile_once(src) {
        Ok(_) => panic!("Bool in arithmetic must be refused before codegen"),
        Err(err) => assert_eq!(err.kind, ErrorKind::Unsupported, "error: {err}"),
    }
}

// --- Bool display in mixed echo: true/false, not 1/0 ---

/// Bool literals and comparisons print `true` / `false` even when mixed with
/// text and integers in one echo statement (regression: native_bool_cmp).
#[test]
fn bool_mixed_echo_matches_vm() {
    let src = r#"
function main {
    echo "lit:" (3 < 4) (5 == 5)
    let x 5
    echo "var:" (x > 2) (x == 5)
    echo "false:" (2 > 9)
    return 0
}
"#;
    let program = compile_once(src).expect("bool echo is in subset");
    let native = program.execute().expect("native run");
    let (vm_out, _) = run_vm_fallback(src).expect("VM fallback runs");
    assert_eq!(native.stdout.trim_end(), vm_out.trim_end());
}

/// A typed Bool-returning function, called and echoed inside a mixed line.
#[test]
fn typed_bool_return_in_mixed_echo_matches_vm() {
    let src = r#"
function is_pos n:Int returns:Bool {
    return n > 0
}
function main {
    let neg -2
    echo "r:" (is_pos 7) (is_pos neg)
    return 0
}
"#;
    let program = compile_once(src).expect("typed Bool return is in subset");
    let native = program.execute().expect("native run");
    let (vm_out, _) = run_vm_fallback(src).expect("VM fallback runs");
    assert_eq!(native.stdout.trim_end(), vm_out.trim_end());
}

/// `not` produces a Bool that must render as `true` / `false`.
#[test]
fn not_bool_echo_matches_vm() {
    let src = r#"
function main {
    echo "not:" !(3 == 3) !(1 < 2)
    return 0
}
"#;
    let program = compile_once(src).expect("not is in subset");
    let native = program.execute().expect("native run");
    let (vm_out, _) = run_vm_fallback(src).expect("VM fallback runs");
    assert_eq!(native.stdout.trim_end(), vm_out.trim_end());
}

/// The redteam `jit_arith` fixture: mixed arithmetic, modulo/div, comparisons
/// and negative division/modulo must match the VM output exactly.
#[test]
fn jit_arith_fixture_matches_vm() {
    let src = r#"
function main {
    let x (7 + 5) * 3 - 4
    let neg -12
    echo "x:" $x "neg:" $neg "mod:" (17 % 5) "div:" (17 / 5)
    echo "cmp:" (3 < 4) (4 >= 4) (5 == 5) (6 != 7)
    echo "neg-div:" (-7 / 2) "neg-mod:" (-7 % 2)
    return 0
}
"#;
    let program = compile_once(src).expect("fixture is in subset");
    let native = program.execute().expect("native run");
    let (vm_out, _) = run_vm_fallback(src).expect("VM fallback runs");
    assert_eq!(native.stdout.trim_end(), vm_out.trim_end());
}

/// The redteam `native_bool_cmp` fixture: mixed echo of literal, local and
/// comparison Bools must render `true` / `false` exactly as the VM does.
#[test]
fn native_bool_cmp_fixture_matches_vm() {
    let src = r#"
function main {
    echo "lit:" (3 < 4) (5 == 5)
    let x 5
    echo "var:" (x > 2) (x == 5)
    return 0
}
"#;
    let program = compile_once(src).expect("bool cmp fixture is in subset");
    let native = program.execute().expect("native run");
    let (vm_out, _) = run_vm_fallback(src).expect("VM fallback runs");
    assert_eq!(native.stdout.trim_end(), vm_out.trim_end());
}

/// A `main` declared `returns:Bool` is a CLI-level TypeError (the full run
/// exits 2: "main 必须返回 Int 或 Null，实际返回 Bool"). The native subset
/// must not coerce that bare i64 into a 0/1 exit code, so it refuses such a
/// program up front (`Unsupported`) and defers to the complete tree/run
/// backend. Helper functions may still return Bool (see
/// `typed_bool_return_in_mixed_echo`).
#[test]
fn main_bool_return_is_rejected_for_fallback() {
    for src in [
        "function main returns:Bool {\n    return 3 < 4\n}",
        "function main returns:Bool {\n    return 3 > 4\n}",
    ] {
        match compile_once(src) {
            Ok(_) => {
                panic!("Bool main must be refused before codegen; the full CLI run reports exit 2")
            }
            Err(err) => assert_eq!(err.kind, ErrorKind::Unsupported, "error: {err}"),
        }
    }
}

/// Bridge output/error are isolated per executing thread. Two compiled
/// programs with distinct stdout, plus one that records a divide-by-zero
/// fault, are run concurrently on separate threads over many rounds; each
/// outcome must keep its own stdout and error with no cross-thread leakage.
#[test]
fn concurrent_executions_do_not_cross_thread_output() {
    use std::sync::Arc;

    let src_a = r#"
function main {
    let v 42
    echo "alpha" $v
}
"#;
    let src_b = r#"
function main {
    let v 7
    echo "beta" $v
}
"#;
    let src_c = r#"
function main {
    let a 10
    let b 0
    let r a / b
    echo $r
    return 0
}
"#;

    let pa = Arc::new(compile_once(src_a).expect("program A is in subset"));
    let pb = Arc::new(compile_once(src_b).expect("program B is in subset"));
    let pc = Arc::new(compile_once(src_c).expect("program C divides by zero"));

    for _round in 0..20 {
        let pa_t = Arc::clone(&pa);
        let pb_t = Arc::clone(&pb);
        let pc_t = Arc::clone(&pc);

        let ja = std::thread::spawn(move || {
            let mut out = Vec::new();
            for _ in 0..5 {
                out.push(pa_t.execute().expect("A runs"));
            }
            out
        });
        let jb = std::thread::spawn(move || {
            let mut out = Vec::new();
            for _ in 0..5 {
                out.push(pb_t.execute().expect("B runs"));
            }
            out
        });
        let jc = std::thread::spawn(move || {
            let mut out = Vec::new();
            for _ in 0..5 {
                out.push(pc_t.execute().expect("C runs"));
            }
            out
        });

        let va = ja.join().expect("A thread joins");
        let vb = jb.join().expect("B thread joins");
        let vc = jc.join().expect("C thread joins");

        for o in &va {
            assert_eq!(o.stdout.trim_end(), "alpha 42", "A stdout crossed");
            assert!(o.error.is_none(), "A picked up another thread's error");
        }
        for o in &vb {
            assert_eq!(o.stdout.trim_end(), "beta 7", "B stdout crossed");
            assert!(o.error.is_none(), "B picked up another thread's error");
        }
        for o in &vc {
            assert!(
                o.error.as_ref().unwrap().contains("division by zero"),
                "C lost its fault"
            );
        }
    }
}

/// Assigning to a `const` binding in `main` mutates an immutable slot; the VM
/// raises a runtime error (`不能修改不可变绑定`). The native subset refuses it
/// before codegen so the unified CLI falls back to the complete run.
#[test]
fn const_assignment_in_main_is_rejected() {
    let src = r#"
function main {
    const fixed 1
    set fixed 2
    return 0
}
"#;
    match compile_once(src) {
        Ok(_) => panic!("assigning to a const local must be refused before codegen"),
        Err(err) => assert_eq!(err.kind, ErrorKind::Unsupported, "error: {err}"),
    }
}

/// The same guard applies to a `const` bound inside a helper function.
#[test]
fn const_assignment_in_helper_is_rejected() {
    let src = r#"
function helper returns:Int {
    const c 1
    set c 2
    return c
}
function main {
    echo (helper)
    return 0
}
"#;
    match compile_once(src) {
        Ok(_) => panic!("assigning to a const local in a helper must be refused"),
        Err(err) => assert_eq!(err.kind, ErrorKind::Unsupported, "error: {err}"),
    }
}

/// A read-only `const` that is only read (never reassigned) still compiles and
/// runs natively; the guard rejects writes only, not const definitions.
#[test]
fn readonly_const_is_still_executed() {
    let src = r#"
function main {
    const fixed 1
    echo "fixed:" $fixed
    return 0
}
"#;
    let program = compile_once(src).expect("read-only const is in subset");
    let native = program.execute().expect("native run");
    let (vm_out, _) = run_vm_fallback(src).expect("VM fallback runs");
    assert_eq!(native.stdout.trim_end(), vm_out.trim_end());
    assert_eq!(native.stdout.trim_end(), "fixed: 1");
}
