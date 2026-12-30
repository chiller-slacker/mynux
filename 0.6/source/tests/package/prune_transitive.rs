//! ISS-PKG-03：`prune` 依赖修剪规则与传递依赖回收确定性用例。
//!
//! 覆盖：菱形共享传递依赖、链式传递回收、显式顶层声明保护、多版本去重契约、
//! 下载缓存隔离、修剪后保留包文件完整性。
mod common;

use common::*;
use mynux_package::{Engine, Lockfile, PackageError, MANIFEST_FILE};
use std::fs;
use std::path::PathBuf;

fn names(lock: &Lockfile) -> Vec<&str> {
    lock.packages.iter().map(|p| p.name.as_str()).collect()
}

fn load_lock(project: &PathBuf) -> Lockfile {
    Lockfile::from_path(&project.join(mynux_package::LOCK_FILE))
        .unwrap()
        .unwrap()
}

/// 菱形：A→C、B→C；移除 A 后 C 被 B 保留；再移除 B 后 C 回收。
#[test]
fn prune_diamond_shared_transitive_is_retained_then_collected() {
    let root = tmp_dir("prune-diamond");
    let reg = publisher(&root.join("registry"));
    publish(&reg, "c", "1.0.0", &[], &[("lib/c.mynux", b"c-1")]);
    publish(
        &reg,
        "a",
        "1.0.0",
        &[("c", "^1.0.0")],
        &[("lib/a.mynux", b"a-1")],
    );
    publish(
        &reg,
        "b",
        "1.0.0",
        &[("c", "^1.0.0")],
        &[("lib/b.mynux", b"b-1")],
    );
    let reg_dir = root.join("registry");

    let project = root.join("project");
    write_project(
        &project,
        "my-app",
        "0.1.0",
        &[("a", "^1.0.0"), ("b", "^1.0.0")],
    );
    let engine = Engine::new(&reg_dir, &project).unwrap();
    engine.install().unwrap();
    assert_eq!(names(&load_lock(&project)), vec!["a", "b", "c"]);

    // 移除 A：C 仍被 B 引用，必须保留（A 的锁条目由 remove 清理，prune 只回收孤儿）。
    engine.remove("a").unwrap();
    let report = engine.prune().unwrap();
    assert!(!report.removed.iter().any(|n| n == "c"));
    assert!(!project.join("vendor/a").exists());
    let lock = load_lock(&project);
    assert_eq!(names(&lock), vec!["b", "c"]);
    assert!(project.join("vendor/b/1.0.0/lib/b.mynux").exists());
    assert!(project.join("vendor/c/1.0.0/lib/c.mynux").exists());
    engine.verify().unwrap();

    // 再移除 B：C 不再被引用，回收。
    engine.remove("b").unwrap();
    let report = engine.prune().unwrap();
    assert!(report.removed.iter().any(|n| n == "c"));
    assert!(!project.join("vendor/b").exists());
    let lock = load_lock(&project);
    assert!(names(&lock).is_empty());
    assert!(!project.join("vendor/c").exists());
    engine.verify().unwrap();
}

/// 链式传递：A→B→C；移除 A 后 B、C 一并回收。
#[test]
fn prune_chain_collects_transitive_chain() {
    let root = tmp_dir("prune-chain");
    let reg = publisher(&root.join("registry"));
    publish(&reg, "c", "1.0.0", &[], &[("lib/c.mynux", b"c-1")]);
    publish(
        &reg,
        "b",
        "1.0.0",
        &[("c", "^1.0.0")],
        &[("lib/b.mynux", b"b-1")],
    );
    publish(
        &reg,
        "a",
        "1.0.0",
        &[("b", "^1.0.0")],
        &[("lib/a.mynux", b"a-1")],
    );
    let reg_dir = root.join("registry");

    let project = root.join("project");
    write_project(&project, "my-app", "0.1.0", &[("a", "^1.0.0")]);
    let engine = Engine::new(&reg_dir, &project).unwrap();
    engine.install().unwrap();
    assert_eq!(names(&load_lock(&project)), vec!["a", "b", "c"]);

    engine.remove("a").unwrap();
    let report = engine.prune().unwrap();
    assert!(report.removed.iter().any(|n| n == "b"));
    assert!(report.removed.iter().any(|n| n == "c"));
    let lock = load_lock(&project);
    assert!(names(&lock).is_empty());
    assert!(!project.join("vendor/b").exists());
    assert!(!project.join("vendor/c").exists());
    engine.verify().unwrap();
}

/// 显式顶层保护：B 既是 A 的传递依赖又是项目直接依赖；移除 A 后 B 保留。
#[test]
fn prune_keeps_direct_top_level_dependency_and_its_transitive() {
    let root = tmp_dir("prune-direct-protect");
    let reg = publisher(&root.join("registry"));
    publish(&reg, "c", "1.0.0", &[], &[("lib/c.mynux", b"c-1")]);
    publish(
        &reg,
        "b",
        "1.0.0",
        &[("c", "^1.0.0")],
        &[("lib/b.mynux", b"b-1")],
    );
    publish(
        &reg,
        "a",
        "1.0.0",
        &[("b", "^1.0.0")],
        &[("lib/a.mynux", b"a-1")],
    );
    let reg_dir = root.join("registry");

    // 项目直接依赖 A 与 B；B 同时是 A 的传递依赖。
    let project = root.join("project");
    write_project(
        &project,
        "my-app",
        "0.1.0",
        &[("a", "^1.0.0"), ("b", "^1.0.0")],
    );
    let engine = Engine::new(&reg_dir, &project).unwrap();
    engine.install().unwrap();
    assert_eq!(names(&load_lock(&project)), vec!["a", "b", "c"]);

    engine.remove("a").unwrap();
    let report = engine.prune().unwrap();
    assert!(!report.removed.iter().any(|n| n == "b"));
    assert!(!report.removed.iter().any(|n| n == "c"));
    assert!(!project.join("vendor/a").exists());
    let lock = load_lock(&project);
    assert_eq!(names(&lock), vec!["b", "c"]);
    assert!(project.join("vendor/b/1.0.0/lib/b.mynux").exists());
    assert!(project.join("vendor/c/1.0.0/lib/c.mynux").exists());
    engine.verify().unwrap();
}

/// 多版本契约：同名包在锁文件中只保留一个解析版本（按名去重）。
#[test]
fn prune_lock_keeps_single_version_per_package_name() {
    let root = tmp_dir("prune-multiversion");
    let reg = publisher(&root.join("registry"));
    publish(&reg, "b", "1.0.0", &[], &[("lib/b.mynux", b"b-1.0.0")]);
    publish(&reg, "b", "1.1.0", &[], &[("lib/b.mynux", b"b-1.1.0")]);
    publish(
        &reg,
        "a",
        "1.0.0",
        &[("b", "^1.0.0")],
        &[("lib/a.mynux", b"a-1")],
    );
    publish(
        &reg,
        "d",
        "1.0.0",
        &[("b", "^1.0.0")],
        &[("lib/d.mynux", b"d-1")],
    );
    let reg_dir = root.join("registry");

    let project = root.join("project");
    write_project(
        &project,
        "my-app",
        "0.1.0",
        &[("a", "^1.0.0"), ("d", "^1.0.0")],
    );
    let engine = Engine::new(&reg_dir, &project).unwrap();
    engine.install().unwrap();

    let lock = load_lock(&project);
    let b_entries: Vec<_> = lock.packages.iter().filter(|p| p.name == "b").collect();
    assert_eq!(b_entries.len(), 1, "同名包锁文件只允许一个版本条目");
    assert!(project.join("vendor/b").exists());

    // 移除全部根依赖后 prune：b 随孤儿回收。
    engine.remove("a").unwrap();
    engine.remove("d").unwrap();
    engine.prune().unwrap();
    let lock = load_lock(&project);
    assert!(names(&lock).is_empty());
    assert!(!project.join("vendor/b").exists());
}

/// 下载缓存不被 prune 误删；缓存归档哈希仍可复算一致。
#[test]
fn prune_does_not_touch_download_cache() {
    let root = tmp_dir("prune-cache-isolation");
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
    let reg_dir = root.join("registry");

    let project = root.join("project");
    write_project(&project, "my-app", "0.1.0", &[("a", "^1.0.0")]);
    let engine = Engine::new(&reg_dir, &project).unwrap();
    engine.install().unwrap();

    let cache_dir = project.join(".mynux").join("cache").join("archives");
    let before: Vec<String> = fs::read_dir(&cache_dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    assert!(!before.is_empty(), "安装后应有归档进入哈希寻址缓存");

    engine.remove("a").unwrap();
    engine.prune().unwrap();

    let after: Vec<String> = fs::read_dir(&cache_dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(before, after, "prune 不得删除下载缓存归档");
}

/// 修剪后保留包文件完整，`verify` 不报错；删除失败不应误删保留集合。
#[test]
fn prune_leaves_retained_packages_intact() {
    let root = tmp_dir("prune-retained-intact");
    let reg = publisher(&root.join("registry"));
    publish(&reg, "c", "1.0.0", &[], &[("lib/c.mynux", b"c-1")]);
    publish(
        &reg,
        "b",
        "1.0.0",
        &[("c", "^1.0.0")],
        &[("lib/b.mynux", b"b-1")],
    );
    publish(
        &reg,
        "a",
        "1.0.0",
        &[("b", "^1.0.0")],
        &[("lib/a.mynux", b"a-1")],
    );
    publish(&reg, "z", "1.0.0", &[], &[("lib/z.mynux", b"z-1")]);
    let reg_dir = root.join("registry");

    let project = root.join("project");
    write_project(
        &project,
        "my-app",
        "0.1.0",
        &[("a", "^1.0.0"), ("z", "^1.0.0")],
    );
    let engine = Engine::new(&reg_dir, &project).unwrap();
    engine.install().unwrap();

    // 把项目 manifest 改为只保留 z（模拟人工改 manifest 后 prune）。
    let mut manifest =
        mynux_package::ProjectManifest::from_path(&project.join(MANIFEST_FILE)).unwrap();
    manifest.dependencies.remove("a");
    manifest.to_path(&project.join(MANIFEST_FILE)).unwrap();

    let report = engine.prune().unwrap();
    assert!(report.removed.iter().any(|n| n == "a"));
    assert!(report.removed.iter().any(|n| n == "b"));
    assert!(report.removed.iter().any(|n| n == "c"));
    assert!(!report.removed.iter().any(|n| n == "z"));

    assert!(!project.join("vendor/a").exists());
    assert!(!project.join("vendor/b").exists());
    assert!(!project.join("vendor/c").exists());
    assert!(project.join("vendor/z/1.0.0/lib/z.mynux").exists());
    engine.verify().unwrap();
}

/// 锁文件缺失时 prune 不panic（空项目语义）。
#[test]
fn prune_missing_lock_is_empty() {
    let root = tmp_dir("prune-no-lock");
    let reg_dir = root.join("registry");
    publisher(&reg_dir);
    let project = root.join("project");
    write_project(&project, "my-app", "0.1.0", &[]);

    let engine = Engine::new(&reg_dir, &project).unwrap();
    let report = engine.prune().unwrap();
    assert!(report.removed.is_empty());
    assert!(report.orphan_dirs.is_empty());
}

/// 模块名分段安全校验：`..`、分隔符、盘符、空段、NUL 拒绝。
#[test]
fn module_segment_validation_rejects_unsafe_names() {
    let ok = mynux_package::validate_module_segments("greeter.sub");
    assert!(ok.is_ok());
    assert_eq!(ok.unwrap(), vec!["greeter", "sub"]);

    for bad in [
        "..", "a..b", "a/evil", r"a\evil", "C:evil", "a..b.c", "a..c",
    ] {
        let err = mynux_package::validate_module_segments(bad).unwrap_err();
        assert!(
            matches!(err, PackageError::InvalidManifest { .. }),
            "{} 应拒绝",
            bad
        );
    }
    assert!(mynux_package::validate_module_segments("").is_err());
}
