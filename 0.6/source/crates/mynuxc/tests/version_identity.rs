//! Release identity checks.
//!
//! 0.6 shipped briefly with a `--version` banner that still said "Mynux 0.5"
//! because three separate merges each restored the old literal.  These tests
//! read the binary's own output so that cannot happen again silently.

use std::process::Command;

fn mynux() -> Command {
    Command::new(env!("CARGO_BIN_EXE_mynux"))
}

fn stdout_of(args: &[&str]) -> String {
    let out = mynux()
        .args(args)
        .output()
        .unwrap_or_else(|e| panic!("无法运行 mynux {:?}: {}", args, e));
    String::from_utf8_lossy(&out.stdout).to_string()
}

#[test]
fn version_banner_reports_the_workspace_version() {
    let banner = stdout_of(&["--version"]);
    let expected = env!("CARGO_PKG_VERSION");
    assert!(
        banner.starts_with(&format!("mynux {}", expected)),
        "--version 应以 `mynux {}` 开头，实际：{}",
        expected,
        banner.trim()
    );
    // No stale release train in the parenthesised description either.
    assert!(
        !banner.contains("Mynux 0.5") && !banner.contains("Mynux 0.4"),
        "--version 仍含旧版本描述：{}",
        banner.trim()
    );
    assert!(
        !banner.contains("-dev"),
        "--version 不应出现 -dev 标记：{}",
        banner.trim()
    );
}

#[test]
fn subcommand_help_has_no_dev_banner() {
    for sub in [&["crawl", "--help"][..], &["pkg", "help"][..]] {
        let out = stdout_of(sub);
        assert!(
            !out.contains("-dev"),
            "`mynux {}` 帮助仍含 -dev：{}",
            sub.join(" "),
            out.lines().next().unwrap_or("")
        );
    }
}

#[test]
fn subcommand_help_exits_zero() {
    // aot / prof / lsp / debug used to treat `--help` as a bad argument.
    for sub in ["aot", "prof", "lsp", "debug", "run", "vm", "native"] {
        let status = mynux()
            .args([sub, "--help"])
            .output()
            .unwrap_or_else(|e| panic!("无法运行 mynux {} --help: {}", sub, e))
            .status;
        assert_eq!(
            status.code(),
            Some(0),
            "`mynux {} --help` 应退出 0，实际 {:?}",
            sub,
            status.code()
        );
    }
}
