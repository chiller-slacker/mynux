//! Wave-3 borrow checker unit tests.

use crate::{borrow_check, BorrowDiagnostic};

// --- WP-RESIDUAL-CLOSE ISS-OBS-08: find_external cache correctness ---

#[cfg(unix)]
fn make_exe(path: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(windows)]
fn make_exe(path: &std::path::Path) {
    std::fs::write(path, "@echo off\r\n").unwrap();
}

fn exe_name(stem: &str) -> String {
    #[cfg(windows)]
    {
        format!("{}.cmd", stem)
    }
    #[cfg(not(windows))]
    {
        stem.to_string()
    }
}

#[test]
fn path_index_cache_repeated_hit_new_instance_and_miss_safety() {
    let base = std::env::temp_dir().join(format!(
        "mynux-res-cache-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let dir_a = base.join("a");
    let dir_b = base.join("b");
    std::fs::create_dir_all(&dir_a).unwrap();
    std::fs::create_dir_all(&dir_b).unwrap();
    let stem = "mynux_test_cache_cmd_unique";
    let pa = dir_a.join(exe_name(stem));
    let pb = dir_b.join(exe_name(stem));
    make_exe(&pa);
    make_exe(&pb);

    let path_a = dir_a.to_string_lossy().to_string();
    let idx1 = crate::PathIndex::from_path_var(Some(&path_a), dir_a.clone());
    let first = idx1.find_external(stem).expect("first hit");
    for _ in 0..5 {
        assert_eq!(idx1.find_external(stem), Some(first.clone()));
    }

    // Fresh PathIndex instance with different PATH must NOT reuse another PATH's hit.
    let path_b = dir_b.to_string_lossy().to_string();
    let idx2 = crate::PathIndex::from_path_var(Some(&path_b), dir_b.clone());
    assert_eq!(idx2.find_external(stem), Some(pb.clone()));

    // Missing command is NOT negatively cached: creating it later is visible immediately.
    let late_stem = "mynux_test_cache_late_cmd_unique";
    let late = dir_a.join(exe_name(late_stem));
    let idx_late = crate::PathIndex::from_path_var(Some(&path_a), dir_a.clone());
    assert_eq!(idx_late.find_external(late_stem), None);
    make_exe(&late);
    assert_eq!(
        idx_late.find_external(late_stem),
        Some(late.clone()),
        "newly created executable must be found despite prior miss"
    );

    // Deleted cached positive entry is re-validated and falls back cleanly.
    std::fs::remove_file(&pa).unwrap();
    assert_eq!(idx1.find_external(stem), None);

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn explicit_backslash_separator_path_is_accepted() {
    let base = std::env::temp_dir().join(format!(
        "mynux-res-path-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let dir = base.join("nested");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("tool");
    make_exe(&file);
    let path = "nested\\tool";
    let idx = crate::PathIndex::from_path_var(None, base.clone());
    assert_eq!(idx.find_external(path), Some(file));
    let _ = std::fs::remove_dir_all(&base);
}

fn check(src: &str) -> Vec<BorrowDiagnostic> {
    let prog = mynux_parser::parse_program(src).expect("parses");
    borrow_check(&prog)
}

#[test]
fn const_reassignment_is_flagged() {
    let diags = check("const a 1\nset a 2\n");
    assert!(diags.iter().any(|d| d.kind == "常量重赋值"), "{:?}", diags);
}

#[test]
fn local_container_returned_is_flagged_as_escape() {
    // A local holding a shared reference (container built by a call) can still
    // escape; a scalar local cannot (see below).
    let src = "function f {\n    let xs collections.list 1 2\n    return xs\n}\n";
    let diags = check(src);
    assert!(diags.iter().any(|d| d.kind == "借用逃逸"), "{:?}", diags);
}

#[test]
fn clean_function_with_params_has_no_diagnostic() {
    let src = "function add a:Int b:Int returns:Int {\n    return a + b\n}\n";
    let diags = check(src);
    assert!(diags.is_empty(), "{:?}", diags);
}

#[test]
fn closure_captured_local_reassigned_after_definition_is_flagged() {
    let src = "function outer {\n    let n 1\n    function inner { return n }\n    set n 2\n}\n";
    let diags = check(src);
    assert!(
        diags.iter().any(|d| d.kind == "闭包捕获重赋值"),
        "{:?}",
        diags
    );
}

#[test]
fn closure_capture_reassigned_before_definition_is_clean() {
    let src = "function outer {\n    let n 1\n    set n 2\n    function inner { return n }\n}\n";
    let diags = check(src);
    assert!(
        !diags.iter().any(|d| d.kind == "闭包捕获重赋值"),
        "{:?}",
        diags
    );
}

// --- WP-FE M3: borrow checker false-positive audit ---
#[test]
fn plain_alias_and_param_return_are_clean() {
    // Plain reference alias: no move/borrow syntax, must not be flagged.
    let diags = check("function main {\n    let a 1\n    let b a\n}\n");
    assert!(diags.is_empty(), "{:?}", diags);
    // Returning a parameter is allowed, not an escape.
    let diags = check("function f x:Int returns:Int {\n    return x\n}\n");
    assert!(diags.is_empty(), "{:?}", diags);
}

#[test]
fn loop_binding_returned_is_not_an_escape() {
    // Contract: a loop binding is neither a parameter nor an escaping local.
    let src = "function f xs {\n    for i in xs {\n        return i\n    }\n}\n";
    let diags = check(src);
    assert!(!diags.iter().any(|d| d.kind == "借用逃逸"), "{:?}", diags);
}

#[test]
fn value_returning_expression_is_not_an_escape() {
    // 0.6: only a bare local read (or member chain on one) can escape; an
    // arithmetic/comparison result is a new value and was a false positive.
    let diags = check("function f returns:Int {\n    let y 2\n    return y\n}\n");
    assert!(
        !diags.iter().any(|d| d.kind == "借用逃逸"),
        "返回标量局部变量不应判为借用逃逸: {:?}",
        diags
    );
    let diags = check("function f {\n    let x 1\n    return x + 1\n}\n");
    assert!(diags.is_empty(), "{:?}", diags);
}

#[test]
fn escape_diagnostic_is_reported_once_per_variable() {
    let src = "function f {\n    let x collections.list 1 2\n    if true {\n        return x\n    }\n    return x\n}\n";
    let diags = check(src);
    let count = diags.iter().filter(|d| d.kind == "借用逃逸").count();
    assert_eq!(count, 1, "同一局部变量应只报一次: {:?}", diags);
}

#[test]
fn dotted_extends_class_produces_no_borrow_diagnostic() {
    let src = "class D extends utils.Base {\n  field a Int\n}\nclass E extends app.utils.Base {\n  field b Int\n}\n";
    let diags = check(src);
    assert!(diags.is_empty(), "{:?}", diags);
}
