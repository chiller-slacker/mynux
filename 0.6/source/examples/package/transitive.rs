//! E2E：项目 -> A -> B 传递依赖安装。
//!
//! 步骤：
//! 1. 本地注册表发布 B 0.9.1；发布 A 1.0.0（依赖 B `^0.9.0`）。
//! 2. 项目 manifest 依赖 A `^1.0.0`，执行安装；断言精确版本、锁文件、归档哈希、源码可用。
//! 3. 注册表再发布 B 0.9.2，重复安装；已锁定的 B 仍为 0.9.1，verify 通过。
//! 4. 篡改已安装文件，verify 必须检出不一致。
//!
//! 运行：`cargo run --example package_transitive_e2e`
//!
//! 说明：本示例只验证库 API；`mynux pkg` CLI 尚未接入。

use mynux_package::{
    Engine, Lockfile, ProjectManifest, PublishInput, RegistryPublisher, MANIFEST_FILE,
};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    let root = std::env::temp_dir().join(format!("mynux-pkg-e2e-{}-{}", std::process::id(), nanos));
    let reg_dir = root.join("registry");
    let project = root.join("project");
    fs::create_dir_all(&project)?;

    println!("[1] 构造本地注册表");
    let publisher = RegistryPublisher::new(&reg_dir)?;
    publisher.publish(
        &PublishInput::new("b", "0.9.1"),
        &[("lib/b.mynux", b"source-b-0.9.1")],
    )?;
    let mut a_deps = BTreeMap::new();
    a_deps.insert("b".to_string(), "^0.9.0".to_string());
    publisher.publish(
        &PublishInput {
            name: "a".to_string(),
            version: "1.0.0".to_string(),
            dependencies: a_deps,
        },
        &[("lib/a.mynux", b"source-a-1.0.0")],
    )?;

    println!("[2] 写项目 manifest 并安装");
    let mut manifest = ProjectManifest::new("e2e-app", "0.1.0");
    manifest.add_dependency("a", "^1.0.0");
    manifest.to_path(&project.join(MANIFEST_FILE))?;

    let engine = Engine::new(&reg_dir, &project)?;
    let report = engine.install()?;
    println!("    安装包: {:?}", report.packages);
    assert_eq!(
        report.packages,
        vec![
            ("a".to_string(), "1.0.0".to_string()),
            ("b".to_string(), "0.9.1".to_string()),
        ]
    );

    let lock =
        Lockfile::from_path(&project.join(mynux_package::LOCK_FILE))?.expect("安装后应存在锁文件");
    let by_name = lock.by_name();
    assert_eq!(by_name.get("a").unwrap().version, "1.0.0");
    assert_eq!(by_name.get("b").unwrap().version, "0.9.1");
    assert_eq!(by_name.get("a").unwrap().sha256.len(), 64);
    assert_eq!(by_name.get("b").unwrap().sha256.len(), 64);

    let a_src = fs::read(project.join("vendor/a/1.0.0/lib/a.mynux"))?;
    let b_src = fs::read(project.join("vendor/b/0.9.1/lib/b.mynux"))?;
    assert_eq!(a_src, b"source-a-1.0.0");
    assert_eq!(b_src, b"source-b-0.9.1");
    println!("    源码文件已落盘并可读回");

    println!("[3] 注册表发布 B 0.9.2，重复安装后锁定版本不应改变");
    publisher.publish(
        &PublishInput::new("b", "0.9.2"),
        &[("lib/b.mynux", b"source-b-0.9.2")],
    )?;
    engine.install()?;
    let lock2 = Lockfile::from_path(&project.join(mynux_package::LOCK_FILE))?
        .expect("第二次安装后应存在锁文件");
    assert_eq!(lock2.by_name().get("b").unwrap().version, "0.9.1");
    let b_src = fs::read(project.join("vendor/b/0.9.1/lib/b.mynux"))?;
    assert_eq!(b_src, b"source-b-0.9.1");
    engine.verify()?;
    println!("    锁定 B 仍为 0.9.1，verify 通过");

    println!("[4] 篡改已安装文件，verify 必须失败");
    let b_path: PathBuf = project.join("vendor/b/0.9.1/lib/b.mynux");
    fs::write(&b_path, b"tampered")?;
    match engine.verify() {
        Ok(_) => panic!("篡改后 verify 应当失败"),
        Err(e) => println!("    按预期检出篡改: {}", e),
    }

    println!("E2E 通过：传递依赖、锁定一致性、完整性校验均符合契约。");
    Ok(())
}
