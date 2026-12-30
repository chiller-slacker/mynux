//! vendor 包安装后经 `mynux run` 真实加载的端到端探针（库引擎 + fresh mynux 二进制）。
//!
//! 二进制路径由显式环境变量 `MYNUX_BIN` 传入；未设置或路径不存在时测试**显式失败**，
//! 不假 PASS、不静默跳过。库级哈希/隔离用例不依赖二进制。
//!
//! 覆盖：包入口与子模块 import 调用、本地项目模块遮蔽 vendor、vendor 不得覆盖内置 std、
//! 缺失模块负例路径列举、已安装文件被篡改后 `verify` 检出。
mod common;

use common::*;
use mynux_package::{Engine, PackageError};
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn mynux_exe() -> PathBuf {
    let raw = std::env::var("MYNUX_BIN").unwrap_or_else(|_| {
        panic!(
            "MYNUX_BIN 未设置：vendor import 端到端探针需要 fresh mynux 二进制绝对路径；\
             库级用例无需此 env（见 REPORT.md 双端测试命令）"
        )
    });
    let pb = PathBuf::from(raw);
    assert!(
        pb.exists(),
        "MYNUX_BIN 指向的二进制不存在: {}",
        pb.display()
    );
    pb
}

/// 运行 `mynux run <app>`，带 10s 超时；超时即杀进程并返回错误标记。
fn run_app(project: &PathBuf, app: &PathBuf) -> (Option<i32>, String, String) {
    let exe = mynux_exe();
    let mut child = Command::new(exe)
        .arg("run")
        .arg(app)
        .current_dir(project)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("启动 mynux run");
    let start = Instant::now();
    let status = loop {
        match child.try_wait().unwrap() {
            Some(status) => break Some(status),
            None => {
                if start.elapsed() > Duration::from_secs(10) {
                    let _ = child.kill();
                    let _ = child.wait();
                    return (
                        Some(-1),
                        String::new(),
                        "mynux 运行超时（>10s）".to_string(),
                    );
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    };
    let out = child.wait_with_output().unwrap();
    let code = status.and_then(|s| s.code());
    (
        code,
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn publish_greeter(reg: &PathBuf) {
    let publisher = publisher(reg);
    publish(
        &publisher,
        "greeter",
        "1.0.0",
        &[],
        &[
            ("lib/greeter.mynux", "module greeter\n\npub function greet returns:Text {\n    return \"hello-vendor\"\n}\n".as_bytes()),
            ("lib/helper.mynux", "module greeter.helper\n\npub function answer returns:Int {\n    return 42\n}\n".as_bytes()),
        ],
    );
}

#[test]
fn e2e_vendor_package_and_submodule_importable() {
    let root = tmp_dir("e2e-greeter");
    let reg_dir = root.join("registry");
    publish_greeter(&reg_dir);

    let project = root.join("project");
    write_project(&project, "my-app", "0.1.0", &[("greeter", "^1.0.0")]);
    let engine = Engine::new(&reg_dir, &project).unwrap();
    let report = engine.install().unwrap();
    assert_eq!(report.packages.len(), 1);

    let app = project.join("app.mynux");
    fs::write(
        &app,
        "module app.main\n\nimport greeter\nimport greeter.helper\n\npub function main {\n    let msg greeter.greet\n    echo $msg\n    let n helper.answer\n    echo $n\n    return 0\n}\n",
    )
    .unwrap();

    let (code, stdout, stderr) = run_app(&project, &app);
    assert_eq!(code, Some(0), "vendor 包应退出 0，stderr={}", stderr);
    assert!(
        stdout.contains("hello-vendor"),
        "stdout 应回传包函数结果: {}",
        stdout
    );
    assert!(
        stdout.contains("42"),
        "stdout 应回传子模块函数结果: {}",
        stdout
    );
}

#[test]
fn e2e_local_project_module_shadows_vendor() {
    let root = tmp_dir("e2e-shadow");
    let reg_dir = root.join("registry");
    let reg = publisher(&reg_dir);
    publish(
        &reg,
        "ghost",
        "1.0.0",
        &[],
        &[("lib/ghost.mynux", "module ghost\n\npub function ghost_tag returns:Text {\n    return \"vendor-shadow\"\n}\n".as_bytes())],
    );

    let project = root.join("project");
    write_project(&project, "my-app", "0.1.0", &[("ghost", "^1.0.0")]);
    let engine = Engine::new(&reg_dir, &project).unwrap();
    engine.install().unwrap();

    // 项目根同名模块（项目树优先于 vendor 解析）。
    fs::write(
        project.join("ghost.mynux"),
        "module ghost\n\npub function ghost_tag returns:Text {\n    return \"local-shadow\"\n}\n",
    )
    .unwrap();

    let app = project.join("app.mynux");
    fs::write(
        &app,
        "module app.main\n\nimport ghost\n\npub function main {\n    let who ghost.ghost_tag\n    echo $who\n    return 0\n}\n",
    )
    .unwrap();

    let (code, stdout, stderr) = run_app(&project, &app);
    assert_eq!(code, Some(0), "本地遮蔽应退出 0，stderr={}", stderr);
    assert!(
        stdout.contains("local-shadow"),
        "本地项目模块应遮蔽 vendor: {}",
        stdout
    );
    assert!(
        !stdout.contains("vendor-shadow"),
        "不得加载 vendor 同名模块: {}",
        stdout
    );
}

#[test]
fn e2e_vendor_cannot_shadow_builtin_std() {
    let root = tmp_dir("e2e-std-shadow");
    let reg_dir = root.join("registry");
    let reg = publisher(&reg_dir);
    // vendor 里伪造 net 包，内容故意写成非法语法；若运行时被内置优先顺序绕过，
    // 加载 vendor 内容会触发解析错误。
    publish(
        &reg,
        "net",
        "1.0.0",
        &[],
        &[(
            "lib/net.mynux",
            "module net\n\nthis is not valid syntax !!!\n".as_bytes(),
        )],
    );

    let project = root.join("project");
    write_project(&project, "my-app", "0.1.0", &[("net", "^1.0.0")]);
    let engine = Engine::new(&reg_dir, &project).unwrap();
    engine.install().unwrap();

    let app = project.join("app.mynux");
    fs::write(
        &app,
        "module app.main\n\nimport std.net\n\npub function main {\n    echo \"std-ok\"\n    return 0\n}\n",
    )
    .unwrap();

    let (code, stdout, stderr) = run_app(&project, &app);
    assert_eq!(
        code,
        Some(0),
        "import std.net 应解析为内置模块，stderr={}",
        stderr
    );
    assert!(stdout.contains("std-ok"));
}

#[test]
fn e2e_missing_module_lists_searched_paths() {
    let root = tmp_dir("e2e-missing");
    let reg_dir = root.join("registry");
    publish_greeter(&reg_dir);

    let project = root.join("project");
    write_project(&project, "my-app", "0.1.0", &[("greeter", "^1.0.0")]);
    let engine = Engine::new(&reg_dir, &project).unwrap();
    engine.install().unwrap();

    let app = project.join("app.mynux");
    // 已安装包内缺失子模块：vendor 搜索候选应出现在错误消息中。
    fs::write(
        &app,
        "module app.main\n\nimport greeter.nowhere\n\npub function main {\n    echo \"x\"\n    return 0\n}\n",
    )
    .unwrap();

    let (code, stdout, stderr) = run_app(&project, &app);
    assert_ne!(code, Some(0), "未安装模块应失败");
    assert!(
        stderr.contains("找不到模块"),
        "stderr 应报模块缺失: {}",
        stderr
    );
    assert!(
        stderr.contains("vendor"),
        "stderr 应列出 vendor 搜索路径: {}",
        stderr
    );
    let _ = stdout;
}

/// 库级：已安装 vendor 文件被篡改后，`verify` 必须检出文件级哈希不一致。
#[test]
fn verify_detects_tampered_installed_vendor_file() {
    let root = tmp_dir("e2e-tamper-verify");
    let reg_dir = root.join("registry");
    publish_greeter(&reg_dir);

    let project = root.join("project");
    write_project(&project, "my-app", "0.1.0", &[("greeter", "^1.0.0")]);
    let engine = Engine::new(&reg_dir, &project).unwrap();
    engine.install().unwrap();
    engine.verify().unwrap();

    let file = project.join("vendor/greeter/1.0.0/lib/greeter.mynux");
    let mut bytes = fs::read(&file).unwrap();
    bytes[0] ^= 0xFF;
    fs::write(&file, &bytes).unwrap();

    let err = engine.verify().unwrap_err();
    assert!(
        matches!(
            err,
            PackageError::VerifyMismatch { .. } | PackageError::BadFileHash { .. }
        ),
        "应检出文件级哈希不一致: {}",
        err
    );
}
