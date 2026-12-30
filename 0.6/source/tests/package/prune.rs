//! 依赖移除 / vendor 修剪 / 孤儿目录清理集成测试（正、负向）。
mod common;

use common::*;
use mynux_package::{Engine, PackageError, MANIFEST_FILE};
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
    publish(
        &reg,
        "c",
        "1.2.0",
        &[],
        &[("lib/c.mynux", b"source-c-1.2.0")],
    );
    root.join("registry")
}

#[test]
fn remove_dependency_clears_vendor_and_lock_entry() {
    let root = tmp_dir("remove-package");
    let reg_dir = fresh_registry(&root);
    let project = root.join("project");
    write_project(&project, "my-app", "0.1.0", &[("a", "^1.0.0")]);

    let engine = Engine::new(&reg_dir, &project).unwrap();
    engine.install().unwrap();

    engine.remove("a").unwrap();

    // vendor/a 已清理。
    assert!(!project.join("vendor/a").exists());
    // 锁文件只剩传递依赖 b。
    let lock = mynux_package::Lockfile::from_path(&project.join(mynux_package::LOCK_FILE))
        .unwrap()
        .unwrap();
    assert_eq!(lock.packages.len(), 1);
    assert_eq!(lock.packages[0].name, "b");

    // manifest 不再含任何直接依赖。
    let manifest = mynux_package::ProjectManifest::from_path(&project.join(MANIFEST_FILE)).unwrap();
    assert!(manifest.dependencies.is_empty());
}

#[test]
fn prune_removes_orphan_dirs_and_unreachable_entries() {
    let root = tmp_dir("prune-orphan");
    let reg_dir = fresh_registry(&root);
    let project = root.join("project");
    write_project(
        &project,
        "my-app",
        "0.1.0",
        &[("a", "^1.0.0"), ("c", "^1.2.0")],
    );

    let engine = Engine::new(&reg_dir, &project).unwrap();
    engine.install().unwrap();

    // 塞入锁外孤儿包目录。
    let ghost = project.join("vendor/ghost-pkg");
    fs::create_dir_all(&ghost).unwrap();
    fs::write(ghost.join("x.mynux"), b"ghost").unwrap();

    // 手动从 manifest 删除独立包 c（a 仍经 b 传递依赖，应保留）。
    let mut manifest =
        mynux_package::ProjectManifest::from_path(&project.join(MANIFEST_FILE)).unwrap();
    manifest.dependencies.remove("c");
    manifest.to_path(&project.join(MANIFEST_FILE)).unwrap();

    let report = engine.prune().unwrap();

    assert!(!project.join("vendor/ghost-pkg").exists());
    assert!(!project.join("vendor/c").exists());
    assert!(project.join("vendor/a").exists());
    assert!(project.join("vendor/b").exists());
    assert!(report.orphan_dirs.iter().any(|n| n == "ghost-pkg"));
    assert!(report.removed.iter().any(|n| n == "c"));

    let lock = mynux_package::Lockfile::from_path(&project.join(mynux_package::LOCK_FILE))
        .unwrap()
        .unwrap();
    let names: Vec<&str> = lock.packages.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, vec!["a", "b"]);

    engine.verify().unwrap();
}

#[test]
fn remove_missing_dependency_is_error() {
    let root = tmp_dir("remove-missing");
    let reg_dir = fresh_registry(&root);
    let project = root.join("project");
    write_project(&project, "my-app", "0.1.0", &[("a", "^1.0.0")]);

    let engine = Engine::new(&reg_dir, &project).unwrap();
    engine.install().unwrap();

    let err = engine.remove("not-a-package").unwrap_err();
    match err {
        PackageError::MissingPackage { name, .. } => assert_eq!(name, "not-a-package"),
        other => panic!("期望 MissingPackage，得到 {:?}", other),
    }
}

#[test]
fn prune_clean_project_removes_nothing() {
    let root = tmp_dir("prune-clean");
    let reg_dir = fresh_registry(&root);
    let project = root.join("project");
    write_project(&project, "my-app", "0.1.0", &[("a", "^1.0.0")]);

    let engine = Engine::new(&reg_dir, &project).unwrap();
    engine.install().unwrap();

    let report = engine.prune().unwrap();
    assert!(report.removed.is_empty());
    assert!(report.orphan_dirs.is_empty());
    engine.verify().unwrap();
}
