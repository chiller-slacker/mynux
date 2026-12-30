//! Integration tests for the bytecode-driven Cranelift JIT backend.
//!
//! These exercise the layered pipeline: source -> parser -> `mynux-vm` bytecode
//! -> native lowering. The native path lowers `VmProgram/Chunk/Op` only; the
//! VM is used here solely to mirror the same bytecode the backend consumes and
//! to assert parity, never to execute the native program.

use mynux_native::{compile_once, run_vm_fallback, set_test_step_budget, ErrorKind, NativeError};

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
fn parameterized_main_is_rejected_before_codegen() {
    for param in ["a:Int", "text:Text", "flag:Bool", "args:List"] {
        let src = format!("function main {param} {{\n    return 0\n}}\n");
        let err = match compile_once(&src) {
            Err(err) => err,
            Ok(_) => panic!("{param}: parameterized main must not enter native JIT"),
        };
        assert_eq!(err.kind, ErrorKind::Unsupported, "{param}: {err}");
        assert!(
            err.message.contains("带参数的 main") && err.message.contains("声明了 1 个参数"),
            "{param}: {err}"
        );
    }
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

/// n07: an `Int`-declared function called with a Text argument hits the
/// native machine-code parameter guard (no Text->Int coercion in the subset),
/// producing the same `TypeError` as the VM/run backend instead of lowering
/// the handle as a bare i64 and printing `0`.
#[test]
fn n07_int_param_receiving_text_hits_native_type_guard() {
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
    let program = compile_once(src).expect("param mismatch must lower to a native guard");
    let outcome = program
        .execute()
        .expect("native run records the guard fault");
    let err = outcome
        .error
        .as_ref()
        .expect("param guard must record a TypeError");
    assert!(outcome.is_type_error, "error: {err}");
    assert!(
        err.contains("参数类型不匹配：需要 Int，实际为 Text"),
        "error: {err}"
    );
    assert!(outcome.stdout.is_empty());
    for ev in program.evidence() {
        assert!(ev.code_bytes > 0, "chunk `{}` produced no code", ev.name);
    }
}

/// n08: an `if` condition that is an Int (not a Bool) hits the native
/// machine-code condition guard, producing the same `TypeError` as the VM/run
/// backend. The native subset does not coerce an i64 to a boolean.
#[test]
fn n08_non_bool_condition_hits_native_type_guard() {
    let src = r#"
function main {
    if 1 {
        echo "yes"
    }
    return 0
}
"#;
    let program = compile_once(src).expect("condition mismatch must lower to a native guard");
    let outcome = program
        .execute()
        .expect("native run records the guard fault");
    let err = outcome
        .error
        .as_ref()
        .expect("condition guard must record a TypeError");
    assert!(outcome.is_type_error, "error: {err}");
    assert!(err.contains("条件必须是 Bool，实际为 Int"), "error: {err}");
    assert!(outcome.stdout.is_empty());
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
/// exits 2: "main 必须返回 Int 或 Null，实际返回 Bool"). The machine code still
/// executes, then the native outcome attaches the same CLI-level check, so the
/// native path reports the `TypeError` instead of coercing the bare i64 into a
/// 0/1 exit code. Helper functions may still return Bool (see
/// `typed_bool_return_in_mixed_echo`).
#[test]
fn main_bool_return_reports_cli_type_guard() {
    for src in [
        "function main returns:Bool {\n    return 3 < 4\n}",
        "function main returns:Bool {\n    return 3 > 4\n}",
    ] {
        let program = compile_once(src).expect("Bool main lowers to native machine code");
        let outcome = program
            .execute()
            .expect("native run completes the CLI check");
        let err = outcome
            .error
            .as_ref()
            .expect("CLI main check must record a TypeError");
        assert!(outcome.is_type_error, "error: {err}");
        assert!(
            err.contains("main 必须返回 Int 或 Null，实际返回 Bool"),
            "error: {err}"
        );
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

/// A bare statement-level call discards its return value through `Op::Pop`.
/// The Pop lowering must compile and run natively (no VM fallback), and the
/// discarded value has no observable side effect.
#[test]
fn pop_discards_bare_call_return_natively() {
    let src = r#"
function one returns:Int {
    return 1
}
function main {
    one
    echo "ok"
    return 0
}
"#;
    let program = compile_once(src).expect("Pop lowering accepts the bare-call subset");
    let native = program.execute().expect("native run");
    let (vm_out, _) = run_vm_fallback(src).expect("VM fallback runs");
    assert_eq!(native.stdout.trim_end(), vm_out.trim_end());
    assert_eq!(native.stdout.trim_end(), "ok");
    assert_eq!(native.exit_code, 0);
    assert!(native.error.is_none());
}

/// n11/n11b: a bare-call infinite recursion must hit the native 512-depth
/// guard on the machine-code path (the `Pop` after the call no longer forces a
/// VM fallback), not a VM/tree fallback.
#[test]
fn bare_call_recursion_hits_native_depth_guard() {
    let src = r#"
function loop returns:Int {
    return (loop)
}
function main {
    loop
    return 0
}
"#;
    let program = compile_once(src).expect("recursive bare-call program lowers to native");
    let outcome = program
        .execute()
        .expect("native run returns the guarded fault");
    // The fault is recorded on the outcome; the CLI derives exit code 1 from
    // the presence of `error`, mirroring the divide-by-zero contract.
    assert!(
        outcome
            .error
            .as_ref()
            .unwrap()
            .contains("递归/调用深度超过 512"),
        "error: {:?}",
        outcome.error
    );
    assert!(outcome.stdout.is_empty());
    // Real machine code was produced for every chunk.
    for ev in program.evidence() {
        assert!(ev.code_bytes > 0, "chunk `{}` produced no code", ev.name);
    }
}

/// An infinite `while` must be refused by the native step budget instead of
/// running forever. The test shrinks the budget so the fault is reached
/// immediately; the diagnostic stays a clean runtime fault with no internals.
#[test]
fn infinite_loop_is_stopped_by_step_budget() {
    set_test_step_budget(Some(200));
    let src = r#"
function main {
    while true {
        let x 1
    }
    return 0
}
"#;
    let program = compile_once(src).expect("infinite-while lowers to native");
    let outcome = program
        .execute()
        .expect("native run returns the budget fault");
    set_test_step_budget(None);
    let err = outcome.error.as_ref().unwrap();
    assert!(err.contains("步数超过上限"), "error: {err}");
    assert!(outcome.stdout.is_empty());
}

/// A bounded loop under the (shrunk) budget must still finish: the step guard
/// must not kill a legitimate finite loop.
#[test]
fn bounded_loop_survives_step_budget() {
    set_test_step_budget(Some(10_000));
    let src = r#"
function main {
    let i 0
    while i < 50 {
        set i i + 1
    }
    echo "done" $i
    return 0
}
"#;
    let program = compile_once(src).expect("bounded while lowers to native");
    let native = program.execute().expect("native run");
    set_test_step_budget(None);
    let (vm_out, _) = run_vm_fallback(src).expect("VM fallback runs");
    assert_eq!(native.stdout.trim_end(), vm_out.trim_end());
    assert_eq!(native.stdout.trim_end(), "done 50");
    assert_eq!(native.exit_code, 0);
    assert!(native.error.is_none());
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

// --- AOT pre-link pipeline (wave-3) ---

/// AOT v0.1: a subset-valid program passes the native lowering and dumps a
/// machine-code/reloc manifest at build time. The standalone link stage is not
/// yet available offline, so `aot_compile` rejects the build with an
/// Unsupported (non-fallback) error; it must not silently shell out to an
/// interpreter.
#[test]
fn aot_prelink_dumps_manifest_and_rejects_link_stage() {
    let src = r#"
function main {
    let a 40
    let b 2
    echo "sum" $a + $b
    return 0
}
"#;
    let out = std::env::temp_dir().join("mynux_aot_test.exe");
    let res = mynux_native::aot_compile(src, out.to_str().unwrap());
    let err = match res {
        Ok(_) => panic!("v0.1 must not return Ok before the standalone link stage"),
        Err(e) => e,
    };
    assert_eq!(err.kind, ErrorKind::Unsupported, "error: {err}");
    assert!(
        err.message.contains("独立可执行链接"),
        "error: {err} must name the v0.1 link blocker"
    );
    // The sidecar manifest must have been written from real lowered code.
    let manifest_path = format!("{}.manifest.txt", out.to_str().unwrap());
    let manifest =
        std::fs::read_to_string(&manifest_path).expect("AOT manifest sidecar should be written");
    assert!(manifest.contains("chunk"), "manifest: {manifest}");
    let _ = std::fs::remove_file(&manifest_path);
}

/// AOT rejects an out-of-subset program at build time, before any artifact is
/// considered, with the underlying native Unsupported reason.
#[test]
fn aot_rejects_container_program_at_build_time() {
    let src = r#"
function main {
    let xs (collections.list 1 2 3)
    return 0
}
"#;
    let out = std::env::temp_dir().join("mynux_aot_reject.exe");
    let res = mynux_native::aot_compile(src, out.to_str().unwrap());
    let err = res.expect_err("container program must be rejected at AOT build time");
    assert_eq!(err.kind, ErrorKind::Unsupported, "error: {err}");
}

// --- Type guards lowered into native machine code (wave-3) ---

/// p03a / n12: a chunk that declares an Int return but never executes an
/// explicit `return` falls through to the VM's implicit Null return. The
/// native machine-code fallthrough guard records the matching TypeError
/// (`需要 Int，实际为 Null`) instead of synthesizing a silent zero.
#[test]
fn missing_return_hits_native_null_guard() {
    let src = r#"
function no_return returns:Int {
    let x 1
}
function main {
    echo (no_return)
    return 0
}
"#;
    let program = compile_once(src).expect("missing-return chunk lowers to a native guard");
    let outcome = program
        .execute()
        .expect("native run records the fallthrough guard");
    let err = outcome
        .error
        .as_ref()
        .expect("fallthrough guard must record a TypeError");
    assert!(outcome.is_type_error, "error: {err}");
    assert!(
        err.contains("函数 'no_return' 声明返回 Int：需要 Int，实际为 Null"),
        "error: {err}"
    );
}

/// p03c / n14: a chunk declared `returns:Text` that returns an Int hits the
/// native machine-code return-type guard with the VM-aligned message
/// (`需要 Text，实际为 Int`).
#[test]
fn wrong_return_type_hits_native_type_guard() {
    let src = r#"
function f returns:Text {
    return 1
}
function main {
    echo (f)
    return 0
}
"#;
    let program = compile_once(src).expect("return mismatch lowers to a native guard");
    let outcome = program
        .execute()
        .expect("native run records the return guard");
    let err = outcome
        .error
        .as_ref()
        .expect("return guard must record a TypeError");
    assert!(outcome.is_type_error, "error: {err}");
    assert!(
        err.contains("函数 'f' 声明返回 Text：需要 Text，实际为 Int"),
        "error: {err}"
    );
}

/// An uncalled helper whose body mismatches its declared return type must NOT
/// fault: the return-type guard only fires when the function frame actually
/// returns (VM parity, see `mynux-vm` `Op::Return`). The AOT lowering emits the
/// guard path inside the uncalled chunk but never enters it from `main`.
#[test]
fn uncalled_return_mismatch_does_not_trip_native_guard() {
    let src = r#"
function f returns:Int { return "x" }
function main { return 0 }
"#;
    let program = compile_once(src).expect("uncalled mismatch lowers to a native program");
    let outcome = program.execute().expect("main runs; f is never entered");
    assert_eq!(outcome.exit_code, 0, "exit: {outcome:?}");
    assert!(outcome.stdout.is_empty(), "stdout: {outcome:?}");
    assert!(outcome.error.is_none(), "error: {:?}", outcome.error);
    assert!(!outcome.is_type_error, "must not be a TypeError");
}

/// Guarded failing programs keep the native error aligned with the VM fallback
/// core message: the VM produces the same `需要 X，实际为 Y` substring.
#[test]
fn native_type_guard_messages_match_vm_fallback() {
    let cases = [
        (
            r#"
function identity x:Int returns:Int {
    return x
}
function main {
    let r (identity "bad")
    echo $r
    return 0
}
"#,
            "需要 Int，实际为 Text",
        ),
        (
            r#"
function f returns:Text {
    return 1
}
function main {
    echo (f)
    return 0
}
"#,
            "需要 Text，实际为 Int",
        ),
    ];
    for (src, needle) in cases {
        let program = compile_once(src).expect("case lowers to native");
        let outcome = program.execute().expect("native run");
        let err = outcome.error.as_ref().expect("expected TypeError");
        assert!(outcome.is_type_error, "error: {err}");
        assert!(err.contains(needle), "error: {err} missing {needle}");
    }
}

// --- stdlib differential: native defers to run/VM, results match (wave-3) ---

/// Shared differential assertion: a stdlib program outside the native subset
/// must be refused up front with an explainable `Unsupported`, and the VM
/// fallback must produce the same stdout / exit code the run backend yields.
fn assert_stdlib_fallback_matches(src: &str, expected: &[&str]) {
    let err = match compile_once(src) {
        Ok(_) => panic!("stdlib program must be deferred to the VM, not compiled to machine code"),
        Err(e) => e,
    };
    assert_eq!(
        err.kind,
        ErrorKind::Unsupported,
        "error: {err} must be the build-time defer kind"
    );
    assert!(
        err.message.contains("unsupported opcode") || err.message.contains("subset"),
        "defer reason must be explainable: {err}"
    );

    let (stdout, exit) = run_vm_fallback(src)
        .expect("VM fallback must execute the stdlib program without side-effecting native code");
    assert_eq!(exit, 0, "fallback exit: {exit}; stdout: {stdout}");
    for needle in expected {
        assert!(
            stdout.contains(needle),
            "fallback stdout 缺少 `{needle}`:\n{stdout}"
        );
    }
}

#[test]
fn stdlib_collections_fallback_matches_run() {
    let src = r#"
import std.collections
function main {
    let xs collections.list 1 2 3
    echo "len:" (collections.len $xs)
    echo "first:" (collections.get $xs 0)
    return 0
}
"#;
    assert_stdlib_fallback_matches(src, &["len: 3", "first: 1"]);
}

#[test]
fn stdlib_regex_and_text_fallback_matches_run() {
    let src = r#"
import std.regex
import std.text
function main {
    echo "match:" (regex.is_match "\d+" "abc 123")
    echo "tlen:" (text.len "hello")
    return 0
}
"#;
    assert_stdlib_fallback_matches(src, &["match: true", "tlen: 5"]);
}

#[test]
fn stdlib_csv_fallback_matches_run() {
    let src = r#"
import std.csv
function main {
    let rows csv.parse "a,b,c"
    echo "rows:" $rows
    return 0
}
"#;
    assert_stdlib_fallback_matches(src, &["rows: [[\"a\", \"b\", \"c\"]]"]);
}
