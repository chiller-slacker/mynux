//! Regression tests for I15 (`mynux help <command|module>`), ensuring help
//! never falls through to executing an external command named `test`/`collections`.

use std::process::Command;

fn mynux_bin() -> std::path::PathBuf {
    if let Ok(p) = std::env::var("MYNUX_BIN") {
        let pb = std::path::PathBuf::from(p);
        if pb.is_file() {
            return pb;
        }
    }
    env!("CARGO_BIN_EXE_mynux").into()
}

#[test]
fn help_test_returns_builtin_help_without_running_external_test() {
    let out = Command::new(mynux_bin())
        .args(["help", "test"])
        .output()
        .expect("run mynux help test");
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("mynux test") || stdout.contains("test"),
        "unexpected help: {stdout}"
    );
    assert!(
        out.stderr.is_empty(),
        "help should not write stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn check_help_returns_builtin_help_instead_of_reading_help_as_a_file() {
    let out = Command::new(mynux_bin())
        .args(["check", "--help"])
        .output()
        .expect("run mynux check --help");
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("mynux check") || stdout.contains("strict-borrow"),
        "unexpected help: {stdout}"
    );
    assert!(
        out.stderr.is_empty(),
        "help should not write stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn help_collections_reports_module_guidance_instead_of_command_not_found() {
    let out = Command::new(mynux_bin())
        .args(["help", "collections"])
        .output()
        .expect("run mynux help collections");
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("模块") || stderr.contains("collections"),
        "unexpected guidance: {stderr}"
    );
    assert!(
        !stderr.contains("未找到命令 'collections'"),
        "must not fall through to PATH lookup: {stderr}"
    );
}
