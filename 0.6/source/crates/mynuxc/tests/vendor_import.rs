//! vendor 包导入 E2E：经包管理引擎把本地 fixture 包安装到 `vendor/`，
//! 再由 `mynux run` 的 `import` 真实解析并执行；负例错误消息列出已搜索路径。
//!
//! 布局对齐 `docs/next/包管理引擎契约与验证.md` §10.5：
//! `vendor/<name>/<version>/lib/<name>.mynux`；可选 `vendor/modules.json` 清单。

use mynux_package::{Engine, ProjectManifest, PublishInput, RegistryPublisher, MANIFEST_FILE};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn mynux_exe() -> String {
    std::env::var("CARGO_BIN_EXE_mynux").expect("CARGO_BIN_EXE_mynux 未设置")
}

fn tmp_dir(label: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "mynux-vendor-{}-{}-{}",
        label,
        std::process::id(),
        nanos
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn publish_greeter(reg: &RegistryPublisher, version: &str, source: &str) {
    reg.publish(
        &PublishInput {
            name: "greeter".to_string(),
            version: version.to_string(),
            dependencies: BTreeMap::new(),
        },
        &[("lib/greeter.mynux", source.as_bytes())],
    )
    .unwrap();
}

fn write_project(project: &PathBuf, deps: &[(&str, &str)]) {
    let mut dep_map = BTreeMap::new();
    for (n, r) in deps {
        dep_map.insert(n.to_string(), r.to_string());
    }
    let mut manifest = ProjectManifest::new("vendor-app", "0.1.0");
    manifest.dependencies = dep_map;
    manifest.to_path(&project.join(MANIFEST_FILE)).unwrap();
}

#[test]
fn import_vendor_package_after_install() {
    let root = tmp_dir("install");
    let reg_dir = root.join("registry");
    let reg = RegistryPublisher::new(&reg_dir).unwrap();
    publish_greeter(
        &reg,
        "1.0.0",
        "module greeter\n\npub function greet returns:Text {\n    return \"hello-vendor\"\n}\n",
    );

    let project = root.join("project");
    fs::create_dir_all(&project).unwrap();
    write_project(&project, &[("greeter", "^1.0.0")]);

    let engine = Engine::new(&reg_dir, &project).unwrap();
    let report = engine.install().unwrap();
    assert_eq!(report.packages.len(), 1);
    let installed = project.join("vendor/greeter/1.0.0/lib/greeter.mynux");
    assert!(installed.is_file(), "包入口应落盘: {}", installed.display());

    let app = project.join("app.mynux");
    fs::write(
        &app,
        "import greeter\n\nfunction main {\n    let msg greeter.greet\n    echo $msg\n    return 0\n}\n",
    )
    .unwrap();

    let out = Command::new(mynux_exe())
        .arg("run")
        .arg(&app)
        .current_dir(&project)
        .output()
        .expect("启动 mynux run");
    assert!(
        out.status.success(),
        "vendor 包导入后应退出 0，stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("hello-vendor"),
        "stdout 应回传包函数结果: {}",
        stdout
    );
}

#[test]
fn modules_json_manifest_redirects_entry() {
    let root = tmp_dir("manifest");
    let reg_dir = root.join("registry");
    let reg = RegistryPublisher::new(&reg_dir).unwrap();
    // 入口放在 src/ 下（非默认 lib/ 布局），靠 modules.json 显式映射。
    reg.publish(
        &PublishInput {
            name: "greeter".to_string(),
            version: "2.0.0".to_string(),
            dependencies: BTreeMap::new(),
        },
        &[("src/greeter.mynux", "module greeter\n\npub function greet returns:Text {\n    return \"from-manifest\"\n}\n".as_bytes())],
    )
    .unwrap();

    let project = root.join("project");
    fs::create_dir_all(&project).unwrap();
    write_project(&project, &[("greeter", "^2.0.0")]);
    Engine::new(&reg_dir, &project).unwrap().install().unwrap();

    // 可选清单：导入名 → 入口相对路径。
    fs::write(
        project.join("vendor/modules.json"),
        r#"{ "greeter": { "entry": "src/greeter.mynux", "version": "2.0.0" } }"#,
    )
    .unwrap();

    let app = project.join("app.mynux");
    fs::write(
        &app,
        "import greeter\n\nfunction main {\n    let msg greeter.greet\n    echo $msg\n    return 0\n}\n",
    )
    .unwrap();

    let out = Command::new(mynux_exe())
        .arg("run")
        .arg(&app)
        .current_dir(&project)
        .output()
        .expect("启动 mynux run");
    assert!(
        out.status.success(),
        "modules.json 映射后应退出 0，stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("from-manifest"),
        "stdout 应回传清单入口结果: {}",
        String::from_utf8_lossy(&out.stdout)
    );
}

#[test]
fn missing_module_lists_searched_paths() {
    let root = tmp_dir("missing");
    let project = root.join("project");
    fs::create_dir_all(&project).unwrap();
    let app = project.join("app.mynux");
    fs::write(
        &app,
        "import nowhere.thing\n\nfunction main {\n    echo \"x\"\n    return 0\n}\n",
    )
    .unwrap();

    let out = Command::new(mynux_exe())
        .arg("run")
        .arg(&app)
        .current_dir(&project)
        .output()
        .expect("启动 mynux run");
    assert_ne!(out.status.code(), Some(0), "未安装模块应失败");
    let stderr = String::from_utf8_lossy(&out.stderr);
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
}
