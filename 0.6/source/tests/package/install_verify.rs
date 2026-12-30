//! 安装 / 锁文件 / 校验集成测试：传递依赖安装、篡改检出、锁定一致性、坏哈希负测、add API。
mod common;

use common::*;
use mynux_package::{Engine, Lockfile, PackageError, MANIFEST_FILE};
use std::fs;

fn fresh_registry(root: &std::path::Path) -> std::path::PathBuf {
    let reg = publisher(&root.join("registry"));
    publish(
        &reg,
        "b",
        "0.9.1",
        &[],
        &[("lib/b.mynux", b"source-b-0.9.1")],
    );
    publish(
        &reg,
        "a",
        "1.0.0",
        &[("b", "^0.9.0")],
        &[("lib/a.mynux", b"source-a-1.0.0")],
    );
    root.join("registry")
}

#[test]
fn install_resolves_transitive_and_writes_lock() {
    let root = tmp_dir("install-transitive");
    let reg_dir = fresh_registry(&root);
    let project = root.join("project");
    write_project(&project, "my-app", "0.1.0", &[("a", "^1.0.0")]);

    let engine = Engine::new(&reg_dir, &project).unwrap();
    let report = engine.install().unwrap();

    assert_eq!(report.packages.len(), 2);
    let names: Vec<&str> = report.packages.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, vec!["a", "b"]);

    // 源码文件落盘可用。
    let a_src = fs::read(project.join("vendor/a/1.0.0/lib/a.mynux")).unwrap();
    assert_eq!(a_src, b"source-a-1.0.0");
    let b_src = fs::read(project.join("vendor/b/0.9.1/lib/b.mynux")).unwrap();
    assert_eq!(b_src, b"source-b-0.9.1");

    // 锁文件存在且记录精确版本。
    let lock = Lockfile::from_path(&project.join(mynux_package::LOCK_FILE))
        .unwrap()
        .unwrap();
    let by_name = lock.by_name();
    assert_eq!(by_name.get("a").unwrap().version, "1.0.0");
    assert_eq!(by_name.get("b").unwrap().version, "0.9.1");
    assert!(by_name.get("a").unwrap().sha256.len() == 64);
    assert!(by_name.get("b").unwrap().sha256.len() == 64);
}

#[test]
fn verify_passes_on_clean_install() {
    let root = tmp_dir("verify-clean");
    let reg_dir = fresh_registry(&root);
    let project = root.join("project");
    write_project(&project, "my-app", "0.1.0", &[("a", "^1.0.0")]);

    let engine = Engine::new(&reg_dir, &project).unwrap();
    engine.install().unwrap();
    let report = engine.verify().unwrap();
    assert_eq!(report.packages, 2);
    assert!(report.files >= 2);
}

#[test]
fn verify_detects_tampered_installed_file() {
    let root = tmp_dir("verify-tamper-file");
    let reg_dir = fresh_registry(&root);
    let project = root.join("project");
    write_project(&project, "my-app", "0.1.0", &[("a", "^1.0.0")]);

    let engine = Engine::new(&reg_dir, &project).unwrap();
    engine.install().unwrap();

    // 篡改已安装的 B 源码。
    let b_path = project.join("vendor/b/0.9.1/lib/b.mynux");
    fs::write(&b_path, b"tampered content").unwrap();

    let err = engine.verify().unwrap_err();
    match err {
        PackageError::VerifyMismatch { details } => {
            assert!(details.iter().any(|d| d.contains("b.mynux")));
        }
        other => panic!("期望 VerifyMismatch，得到 {:?}", other),
    }
}

#[test]
fn newer_registry_version_does_not_change_locked_install() {
    let root = tmp_dir("verify-lock-stable");
    let reg_dir = fresh_registry(&root);
    let project = root.join("project");
    write_project(&project, "my-app", "0.1.0", &[("a", "^1.0.0")]);

    let engine = Engine::new(&reg_dir, &project).unwrap();
    engine.install().unwrap();

    // 注册表发布 B 更新版本，已锁定安装不应改变。
    let reg = publisher(&reg_dir);
    publish(
        &reg,
        "b",
        "0.9.2",
        &[],
        &[("lib/b.mynux", b"source-b-0.9.2")],
    );

    engine.install().unwrap();
    let lock = Lockfile::from_path(&project.join(mynux_package::LOCK_FILE))
        .unwrap()
        .unwrap();
    assert_eq!(lock.by_name().get("b").unwrap().version, "0.9.1");

    // 锁定版本源码仍是旧内容。
    let b_src = fs::read(project.join("vendor/b/0.9.1/lib/b.mynux")).unwrap();
    assert_eq!(b_src, b"source-b-0.9.1");
    engine.verify().unwrap();
}

#[test]
fn repeat_install_is_consistent_with_lock() {
    let root = tmp_dir("repeat-install");
    let reg_dir = fresh_registry(&root);
    let project = root.join("project");
    write_project(&project, "my-app", "0.1.0", &[("a", "^1.0.0")]);

    let engine = Engine::new(&reg_dir, &project).unwrap();
    let first = engine.install().unwrap();
    let first_lock = fs::read_to_string(project.join(mynux_package::LOCK_FILE)).unwrap();

    engine.install().unwrap();
    let second_lock = fs::read_to_string(project.join(mynux_package::LOCK_FILE)).unwrap();
    assert_eq!(first_lock, second_lock);
    assert_eq!(first.packages.len(), 2);
}

#[test]
fn tampered_registry_archive_fails_verify() {
    let root = tmp_dir("verify-tamper-archive");
    let reg_dir = fresh_registry(&root);
    let project = root.join("project");
    write_project(&project, "my-app", "0.1.0", &[("a", "^1.0.0")]);

    let engine = Engine::new(&reg_dir, &project).unwrap();
    engine.install().unwrap();

    // 用坏数据替换注册表归档。
    let archive_path = reg_dir.join("archive/b-0.9.1.zip");
    fs::write(&archive_path, b"not a real archive").unwrap();

    let err = engine.verify().unwrap_err();
    match err {
        PackageError::VerifyMismatch { details } => {
            assert!(details
                .iter()
                .any(|d| d.contains("b-0.9.1") || d.contains("b.mynux") || d.contains("归档")));
        }
        other => panic!("期望 VerifyMismatch，得到 {:?}", other),
    }
}

#[test]
fn bad_archive_hash_fails_install() {
    let root = tmp_dir("bad-archive-hash");
    let reg_dir = fresh_registry(&root);
    let project = root.join("project");
    write_project(&project, "my-app", "0.1.0", &[("a", "^1.0.0")]);

    // 覆盖归档为坏数据，元数据哈希仍是原值。
    let archive_path = reg_dir.join("archive/a-1.0.0.zip");
    fs::write(&archive_path, b"garbage archive").unwrap();

    let engine = Engine::new(&reg_dir, &project).unwrap();
    let err = engine.install().unwrap_err();
    match err {
        PackageError::BadArchiveHash { name, .. } => assert_eq!(name, "a"),
        other => panic!("期望 BadArchiveHash，得到 {:?}", other),
    }
}

#[test]
fn verify_detects_orphan_file() {
    let root = tmp_dir("verify-orphan-file");
    let reg_dir = fresh_registry(&root);
    let project = root.join("project");
    write_project(&project, "my-app", "0.1.0", &[("a", "^1.0.0")]);

    let engine = Engine::new(&reg_dir, &project).unwrap();
    engine.install().unwrap();

    // 塞入锁文件未登记的多余文件。
    let extra = project.join("vendor/a/1.0.0/ghost.mynux");
    fs::write(&extra, b"ghost").unwrap();

    let err = engine.verify().unwrap_err();
    match err {
        PackageError::VerifyMismatch { details } => {
            assert!(details
                .iter()
                .any(|d| d.contains("孤儿文件") && d.contains("ghost.mynux")));
        }
        other => panic!("期望 VerifyMismatch，得到 {:?}", other),
    }
}

#[test]
fn verify_detects_orphan_vendor_dir() {
    let root = tmp_dir("verify-orphan-dir");
    let reg_dir = fresh_registry(&root);
    let project = root.join("project");
    write_project(&project, "my-app", "0.1.0", &[("a", "^1.0.0")]);

    let engine = Engine::new(&reg_dir, &project).unwrap();
    engine.install().unwrap();

    // 塞入锁文件未登记的包目录。
    let ghost = project.join("vendor/ghost-pkg");
    fs::create_dir_all(&ghost).unwrap();

    let err = engine.verify().unwrap_err();
    match err {
        PackageError::VerifyMismatch { details } => {
            assert!(details
                .iter()
                .any(|d| d.contains("未登记包目录") && d.contains("ghost-pkg")));
        }
        other => panic!("期望 VerifyMismatch，得到 {:?}", other),
    }
}

#[test]
fn invalid_project_name_is_rejected() {
    let root = tmp_dir("bad-name");
    let reg_dir = fresh_registry(&root);
    let project = root.join("project");

    let engine = Engine::new(&reg_dir, &project).unwrap();

    // 直接写原始 JSON，绕过构造期校验，让 install/解析阶段触发非法名校验。
    let value = serde_json::json!({
        "name": "Bad Name",
        "version": "0.1.0",
        "dependencies": { "a": "^1.0.0" }
    });
    fs::write(
        project.join(MANIFEST_FILE),
        serde_json::to_string_pretty(&value).unwrap(),
    )
    .unwrap();

    let err = engine.install().unwrap_err();
    assert!(matches!(err, PackageError::InvalidManifest { .. }));
}

#[test]
fn add_api_updates_manifest_and_installs() {
    let root = tmp_dir("add-api");
    let reg_dir = fresh_registry(&root);
    let reg = publisher(&reg_dir);
    publish(&reg, "c", "1.2.0", &[], &[("lib/c.mynux", b"source-c")]);

    let project = root.join("project");
    write_project(&project, "my-app", "0.1.0", &[("a", "^1.0.0")]);

    let engine = Engine::new(&reg_dir, &project).unwrap();
    engine.install().unwrap();
    engine.add("c", "^1.2.0").unwrap();

    let manifest = mynux_package::ProjectManifest::from_path(&project.join(MANIFEST_FILE)).unwrap();
    assert_eq!(manifest.dependencies.get("c").unwrap(), "^1.2.0");
    let c_src = fs::read(project.join("vendor/c/1.2.0/lib/c.mynux")).unwrap();
    assert_eq!(c_src, b"source-c");
    engine.verify().unwrap();
}
