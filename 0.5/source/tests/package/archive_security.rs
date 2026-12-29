//! 归档安全负测：Zip Slip、绝对路径、盘符、符号链接、损坏归档、可复现归档。
mod common;

use common::tmp_dir;
use mynux_package::archive::{build_archive, read_archive, sha256_hex, ArchiveEntry};
use mynux_package::PackageError;
use std::fs;

#[test]
fn rejects_parent_traversal() {
    let entries = vec![ArchiveEntry::file("../../evil.sh", b"#!/bin/sh")];
    let bytes = build_archive(&entries);
    let err = read_archive(&bytes).unwrap_err();
    assert!(matches!(err, PackageError::UnsafeArchiveEntry { .. }));
}

#[test]
fn rejects_absolute_path() {
    let entries = vec![ArchiveEntry::file("/etc/passwd", b"x")];
    let bytes = build_archive(&entries);
    assert!(read_archive(&bytes).is_err());
}

#[test]
fn rejects_drive_letter() {
    let entries = vec![ArchiveEntry::file("C:/Windows/system32/x", b"x")];
    let bytes = build_archive(&entries);
    assert!(read_archive(&bytes).is_err());
}

#[test]
fn rejects_unc_path() {
    let entries = vec![ArchiveEntry::file(r"\\server\share\file.txt", b"x")];
    let bytes = build_archive(&entries);
    let err = read_archive(&bytes).unwrap_err();
    assert!(matches!(err, PackageError::UnsafeArchiveEntry { .. }));
}

#[test]
fn archive_filename_rejects_escape() {
    assert!(mynux_package::archive::validate_archive_file_name("../../x.zip").is_err());
    assert!(mynux_package::archive::validate_archive_file_name("a/b.zip").is_err());
    assert!(mynux_package::archive::validate_archive_file_name(r"C:/x.zip").is_err());
    assert!(mynux_package::archive::validate_archive_file_name("b-1.0.0.zip").is_ok());
}

#[test]
fn name_and_hex_validation() {
    assert!(mynux_package::is_valid_package_name("a-b_1"));
    assert!(!mynux_package::is_valid_package_name("Bad-Name"));
    assert!(!mynux_package::is_valid_package_name(""));
    assert!(!mynux_package::is_valid_package_name("a b"));

    let lower = "0123456789abcdef".repeat(4);
    assert!(mynux_package::is_sha256_hex(&lower));
    assert!(!mynux_package::is_sha256_hex(&"a".repeat(63)));
    assert!(!mynux_package::is_sha256_hex(&"A".repeat(64))); // 大写 hex 拒绝
}

#[test]
fn rejects_symlink_entry() {
    let mut link = ArchiveEntry::file("link", b"target");
    link.mode = 0o120777;
    let bytes = build_archive(&[link]);
    let err = read_archive(&bytes).unwrap_err();
    assert!(matches!(err, PackageError::UnsafeArchiveEntry { .. }));
}

#[test]
fn rejects_corrupted_payload() {
    let entries = vec![
        ArchiveEntry::file("lib/a.mynux", b"original content"),
        ArchiveEntry::file("README", b"readme"),
    ];
    let mut bytes = build_archive(&entries);
    // 篡改数据区一个字节（数据位于本地头之后），CRC32 必须失败。
    let mid = bytes.len() / 2;
    bytes[mid] ^= 0xFF;
    assert!(read_archive(&bytes).is_err());
}

#[test]
fn rejects_truncated_archive() {
    let entries = vec![ArchiveEntry::file("lib/a.mynux", b"hello")];
    let bytes = build_archive(&entries);
    let truncated = &bytes[..bytes.len() - 10];
    assert!(read_archive(truncated).is_err());
}

#[test]
fn archive_is_reproducible() {
    let entries = vec![
        ArchiveEntry::file("lib/a.mynux", b"v1"),
        ArchiveEntry::file("README", b"readme"),
    ];
    let first = build_archive(&entries);
    let second = build_archive(&entries);
    assert_eq!(first, second);
    assert_eq!(sha256_hex(&first), sha256_hex(&second));
}

#[test]
fn normal_extraction_writes_files_inside_dest() {
    let root = tmp_dir("archive-extract");
    let entries = vec![
        ArchiveEntry::file("lib/a.mynux", b"source-a"),
        ArchiveEntry::file("doc/README", b"readme"),
    ];
    let bytes = build_archive(&entries);
    let dest = root.join("vendor").join("a").join("1.0.0");
    mynux_package::archive::extract_archive(&bytes, &dest).unwrap();
    let a = fs::read(dest.join("lib/a.mynux")).unwrap();
    assert_eq!(a, b"source-a");
    let readme = fs::read(dest.join("doc/README")).unwrap();
    assert_eq!(readme, b"readme");
}
