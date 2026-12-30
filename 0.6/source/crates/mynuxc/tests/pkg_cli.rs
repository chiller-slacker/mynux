//! `mynux pkg` CLI 端到端集成测试：通过 fresh 构建的 `mynux` 可执行文件实跑子命令。
//!
//! 不联网：注册表为临时本地目录；断言退出码与关键输出。
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use mynux_package::{ProjectManifest, PublishInput, RegistryPublisher, MANIFEST_FILE};

fn tmp_dir(label: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "mynux-cli-pkg-{}-{}-{}",
        label,
        std::process::id(),
        nanos
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn run_pkg(args: &[&str]) -> std::process::Output {
    let exe = env!("CARGO_BIN_EXE_mynux");
    Command::new(exe)
        .args(args)
        .output()
        .expect("启动 mynux 可执行文件失败")
}

fn stdout_string(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr_string(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// 构造临时注册表：a 1.0.0 依赖 b 0.9.1。
fn publish_registry(reg_dir: &PathBuf) {
    let reg = RegistryPublisher::new(reg_dir).unwrap();
    let mut b_deps = std::collections::BTreeMap::new();
    reg.publish(
        &PublishInput {
            name: "b".to_string(),
            version: "0.9.1".to_string(),
            dependencies: b_deps.clone(),
        },
        &[("lib/b.mynux", b"source-b-0.9.1")],
    )
    .unwrap();
    b_deps.insert("b".to_string(), "^0.9.0".to_string());
    reg.publish(
        &PublishInput {
            name: "a".to_string(),
            version: "1.0.0".to_string(),
            dependencies: b_deps,
        },
        &[("lib/a.mynux", b"source-a-1.0.0")],
    )
    .unwrap();
}

#[test]
fn cli_help_exits_zero() {
    let out = run_pkg(&["pkg", "--help"]);
    assert!(out.status.success(), "help 应退出 0");
    let text = stdout_string(&out);
    assert!(text.contains("install"), "帮助应列出 install");
    assert!(text.contains("verify"), "帮助应列出 verify");
    assert!(text.contains("退出码"), "帮助应说明退出码");
}

#[test]
fn cli_usage_errors_exit_two() {
    let out = run_pkg(&["pkg"]);
    assert_eq!(out.status.code(), Some(2), "缺子命令应退出 2");

    let out = run_pkg(&["pkg", "no-such-subcommand"]);
    assert_eq!(out.status.code(), Some(2), "未知子命令应退出 2");

    let out = run_pkg(&["pkg", "add"]);
    assert_eq!(out.status.code(), Some(2), "add 缺包名应退出 2");
}

#[test]
fn cli_add_list_verify_remove_e2e() {
    let root = tmp_dir("e2e");
    let reg_dir = root.join("registry");
    publish_registry(&reg_dir);

    let project = root.join("project");
    let mut manifest = ProjectManifest::new("my-app", "0.1.0");
    manifest.dependencies = Default::default();
    manifest.to_path(&project.join(MANIFEST_FILE)).unwrap();

    let reg_arg = reg_dir.to_string_lossy().into_owned();
    let proj_arg = project.to_string_lossy().into_owned();

    // add <name> <req>
    let out = run_pkg(&[
        "pkg",
        "add",
        "a",
        "^1.0.0",
        "--registry",
        &reg_arg,
        "--project",
        &proj_arg,
    ]);
    assert!(
        out.status.success(),
        "add 应成功: stderr={}",
        stderr_string(&out)
    );
    let text = stdout_string(&out);
    assert!(text.contains("a 1.0.0"), "输出应含 a 1.0.0");
    assert!(text.contains("b 0.9.1"), "输出应含传递依赖 b 0.9.1");

    // list
    let out = run_pkg(&["pkg", "list", "--project", &proj_arg]);
    assert!(out.status.success(), "list 应成功");
    let text = stdout_string(&out);
    assert!(text.contains("a"), "list 应列出 a");
    assert!(text.contains("b"), "list 应列出 b");

    // verify 干净安装通过
    let out = run_pkg(&[
        "pkg",
        "verify",
        "--registry",
        &reg_arg,
        "--project",
        &proj_arg,
    ]);
    assert!(
        out.status.success(),
        "干净安装 verify 应通过: stderr={}",
        stderr_string(&out)
    );

    // 篡改已安装文件，verify 必须非 0 退出。
    let tampered = project.join("vendor/a/1.0.0/lib/a.mynux");
    fs::write(&tampered, b"tampered").unwrap();
    let out = run_pkg(&[
        "pkg",
        "verify",
        "--registry",
        &reg_arg,
        "--project",
        &proj_arg,
    ]);
    assert!(!out.status.success(), "篡改后 verify 应非 0");
    let err = stderr_string(&out);
    assert!(
        err.contains("哈希") || err.contains("篡改"),
        "错误应指出哈希/篡改: {}",
        err
    );

    // 重新干净安装后移除 a。
    let _ = fs::remove_dir_all(project.join("vendor"));
    let out = run_pkg(&[
        "pkg",
        "install",
        "--registry",
        &reg_arg,
        "--project",
        &proj_arg,
    ]);
    assert!(
        out.status.success(),
        "install 应成功: stderr={}",
        stderr_string(&out)
    );

    let out = run_pkg(&["pkg", "remove", "a", "--project", &proj_arg]);
    assert!(
        out.status.success(),
        "remove 应成功: stderr={}",
        stderr_string(&out)
    );
    assert!(!project.join("vendor/a").exists(), "vendor/a 应被清理");
}

#[test]
fn cli_install_accepts_file_scheme_registry() {
    let root = tmp_dir("file-scheme");
    let reg_dir = root.join("registry");
    let reg = RegistryPublisher::new(&reg_dir).unwrap();
    reg.publish(
        &PublishInput {
            name: "alpha".to_string(),
            version: "1.2.0".to_string(),
            dependencies: std::collections::BTreeMap::new(),
        },
        &[(
            "lib/alpha.mynux",
            b"module alpha\n\npub function ping returns:Text {\n    return \"pong\"\n}\n",
        )],
    )
    .unwrap();

    let project = root.join("project");
    let mut manifest = ProjectManifest::new("my-app", "0.1.0");
    manifest.dependencies = Default::default();
    manifest.to_path(&project.join(MANIFEST_FILE)).unwrap();

    let file_spec = format!("file://{}", reg_dir.display());
    let proj_arg = project.to_string_lossy().into_owned();

    let out = run_pkg(&[
        "pkg",
        "add",
        "alpha",
        "^1.2.0",
        "--registry",
        &file_spec,
        "--project",
        &proj_arg,
    ]);
    assert!(
        out.status.success(),
        "file:// 注册表 add 应成功: stderr={}",
        stderr_string(&out)
    );
    let text = stdout_string(&out);
    assert!(
        text.contains("alpha 1.2.0"),
        "输出应含 alpha 1.2.0: {}",
        text
    );

    let out = run_pkg(&[
        "pkg",
        "verify",
        "--registry",
        &file_spec,
        "--project",
        &proj_arg,
    ]);
    assert!(
        out.status.success(),
        "file:// 安装后 verify 应通过: stderr={}",
        stderr_string(&out)
    );
}
