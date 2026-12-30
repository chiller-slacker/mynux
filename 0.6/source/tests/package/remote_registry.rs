//! 远端注册表（本地回环 HTTP mock）+ 哈希寻址缓存 + file:// 来源集成测试。
//!
//! 全部不联网：HTTP 服务由 `common::spawn_mock_server` 在 127.0.0.1 回环端口拉起，
//! 服务对象是磁盘上的临时注册表目录。
mod common;

use common::*;
use mynux_package::{Engine, Lockfile, PackageError, LOCK_FILE};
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
fn remote_installs_from_loopback_http_and_records_source() {
    let root = tmp_dir("remote-install");
    let reg_dir = fresh_registry(&root);
    let server = spawn_mock_server(&reg_dir);

    let project = root.join("project");
    write_project(&project, "my-app", "0.1.0", &[("a", "^1.0.0")]);

    let engine = Engine::from_spec(&server.base, &project).unwrap();
    let report = engine.install().unwrap();
    assert_eq!(report.packages.len(), 2);

    engine.verify().unwrap();

    // 锁文件记录来源地址（远端 base）。
    let lock = Lockfile::from_path(&project.join(LOCK_FILE))
        .unwrap()
        .unwrap();
    for locked in &lock.packages {
        assert_eq!(locked.source, server.base, "包 {} 来源未记录", locked.name);
    }

    // 缓存目录按哈希寻址落地归档。
    let cache_archives = project.join(".mynux").join("cache").join("archives");
    let cached: Vec<_> = fs::read_dir(&cache_archives)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(cached.len(), 2, "应有两个归档进入缓存");
    for locked in &lock.packages {
        assert!(cached.contains(&format!("{}.zip", locked.sha256)));
    }
}

#[test]
fn remote_tampered_archive_is_rejected() {
    let root = tmp_dir("remote-tamper");
    let reg_dir = fresh_registry(&root);
    let server = spawn_mock_server(&reg_dir);

    // 远端归档被替换成坏数据。
    fs::write(reg_dir.join("archive/a-1.0.0.zip"), b"not a real archive").unwrap();

    let project = root.join("project");
    write_project(&project, "my-app", "0.1.0", &[("a", "^1.0.0")]);

    let engine = Engine::from_spec(&server.base, &project).unwrap();
    let err = engine.install().unwrap_err();
    match err {
        PackageError::BadArchiveHash { name, .. } => assert_eq!(name, "a"),
        other => panic!("期望 BadArchiveHash，得到 {:?}", other),
    }
}

#[test]
fn reinstall_hits_cache_without_refetching_archive() {
    let root = tmp_dir("remote-cache-hit");
    let reg_dir = fresh_registry(&root);
    let server = spawn_mock_server(&reg_dir);

    let project = root.join("project");
    write_project(&project, "my-app", "0.1.0", &[("a", "^1.0.0")]);

    let engine = Engine::from_spec(&server.base, &project).unwrap();
    engine.install().unwrap();

    let before = server
        .archive_requests
        .load(std::sync::atomic::Ordering::Relaxed);

    // 清空 vendor（保留缓存），再次安装应命中缓存，不再请求远端归档。
    let vendor = project.join("vendor");
    let _ = fs::remove_dir_all(&vendor);

    let engine2 = Engine::from_spec(&server.base, &project).unwrap();
    engine2.install().unwrap();

    let after = server
        .archive_requests
        .load(std::sync::atomic::Ordering::Relaxed);
    assert_eq!(before, after, "缓存命中后不应再次下载归档");
    engine2.verify().unwrap();
}

#[test]
fn offline_remote_cache_miss_is_an_error() {
    let root = tmp_dir("remote-offline-miss");
    let reg_dir = fresh_registry(&root);
    let server = spawn_mock_server(&reg_dir);

    // 全新项目、空缓存，离线模式访问远端注册表。
    let project = root.join("project");
    write_project(&project, "my-app", "0.1.0", &[("a", "^1.0.0")]);

    let mut engine = Engine::from_spec(&server.base, &project).unwrap();
    engine.set_offline(true);
    let err = engine.install().unwrap_err();
    match err {
        PackageError::OfflineUnavailable { .. } => {}
        other => panic!("期望 OfflineUnavailable，得到 {:?}", other),
    }
}

#[test]
fn file_url_registry_installs() {
    let root = tmp_dir("file-url");
    let reg_dir = fresh_registry(&root);
    let file_spec = format!("file://{}", reg_dir.display());

    let project = root.join("project");
    write_project(&project, "my-app", "0.1.0", &[("a", "^1.0.0")]);

    let engine = Engine::from_spec(&file_spec, &project).unwrap();
    let report = engine.install().unwrap();
    assert_eq!(report.packages.len(), 2);
    engine.verify().unwrap();
}
