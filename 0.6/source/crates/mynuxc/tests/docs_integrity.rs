//! Documentation integrity checks for the user guide.
//!
//! During the 0.6 integration the guide was replaced wholesale by a branch that
//! had forked before chapter 18 (the 0.5→0.6 migration chapter) was written.
//! The chapter and the 0.6 version banner disappeared without a single test
//! failing, because nothing in the suite reads the manual.  These tests pin the
//! parts a release cannot ship without.

use std::path::{Path, PathBuf};

fn guide_path() -> PathBuf {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut cur = Some(manifest);
    while let Some(dir) = cur {
        let candidate = dir.join("docs").join("Mynux语言用户与AI使用指南.md");
        if candidate.is_file() {
            return candidate;
        }
        cur = dir.parent();
    }
    panic!(
        "找不到 docs/Mynux语言用户与AI使用指南.md（从 {} 向上查找）",
        manifest.display()
    );
}

fn guide() -> String {
    std::fs::read_to_string(guide_path()).expect("读取用户指南失败")
}

#[test]
fn guide_has_the_06_migration_chapter() {
    let text = guide();
    assert!(
        text.contains("## 18. 0.6.0 的行为变更与新增能力"),
        "用户指南缺少第 18 章（0.5→0.6 迁移必读）——合并时被旧分支整文件覆盖了？"
    );
    // The chapter is only useful if its subsections survived with it.
    for sub in [
        "### 18.1 会改变 0.5 程序行为的改动",
        "### 18.2 命令行参数",
        "### 18.3 新增标准库函数",
        "### 18.4 爬虫",
        "### 18.5 后端一致性",
        "### 18.6 诊断",
        "### 18.7 性能",
        "### 18.8 从 0.5 迁移的检查清单",
    ] {
        assert!(text.contains(sub), "用户指南第 18 章缺少小节：{sub}");
    }
}

#[test]
fn guide_has_the_seven_step_migration_checklist() {
    let text = guide();
    let start = text
        .find("### 18.8 从 0.5 迁移的检查清单")
        .expect("缺少 18.8 检查清单");
    let tail = &text[start..];
    // The checklist ends the document; count the numbered items in it.
    let items: Vec<&str> = tail
        .lines()
        .filter(|l| {
            let t = l.trim_start();
            t.starts_with(|c: char| c.is_ascii_digit())
                && t.split('.')
                    .next()
                    .is_some_and(|n| n.parse::<u32>().is_ok())
                && t.contains(". ")
        })
        .collect();
    assert!(
        items.len() >= 7,
        "18.8 迁移检查清单应有 7 步，实际找到 {} 条：{:?}",
        items.len(),
        items
    );
}

#[test]
fn guide_banner_is_06_not_05() {
    let text = guide();
    let head: String = text.lines().take(8).collect::<Vec<_>>().join("\n");
    assert!(
        head.contains("Mynux 0.6.0"),
        "用户指南头部横幅没有写 0.6.0：\n{head}"
    );
    assert!(
        !head.contains("Mynux 0.5.0（正文"),
        "用户指南头部横幅退回了 0.5.0：\n{head}"
    );
    // Installer artifact names in the install chapter follow the version.
    assert!(
        !text.contains("Mynux-Setup-0.5.0.run") && !text.contains("Mynux-Setup-0.4.0.exe"),
        "用户指南仍引用旧版本安装包文件名"
    );
}

#[test]
fn guide_is_lf_not_crlf() {
    // Every other source file in this repo is LF; a CRLF rewrite makes the diff
    // unreadable and hides a real change inside 4000 lines of line-ending churn.
    let bytes = std::fs::read(guide_path()).expect("读取用户指南失败");
    assert!(
        !bytes.contains(&b'\r'),
        "用户指南出现 CRLF 行尾（本仓库统一 LF）"
    );
}
