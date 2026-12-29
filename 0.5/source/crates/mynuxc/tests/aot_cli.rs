//! `mynux aot` CLI 接线测试：转发到同目录 `mynux-aot`，校验 post-M2 制品契约
//! （rc=0 + 独立制品存在且非空 + PE32+/ELF64 魔数 + 无中间文件残留）、
//! 用法错误 rc=2、构建期拒绝 rc=1 且不留损坏制品。
//!
//! 不直接调用 AOT 库；本层只做子命令接线与退出码契约核对。产物独立运行行为
//! （stdout、类型守卫退出码）归 WP-AOT 进程级 E2E，不在本测试范围。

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
        "mynux-cli-aot-{}-{}-{}",
        label,
        std::process::id(),
        nanos
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn artifact_ext() -> &'static str {
    if cfg!(target_os = "windows") {
        "exe"
    } else {
        "elf"
    }
}

const SUCCESS: &str = r#"
function main {
    let a 40
    let b 2
    echo "sum" $a + $b
    return 0
}
"#;

const OUT_OF_SUBSET: &str = r#"
function main {
    let xs (collections.list 1 2 3)
    return 0
}
"#;

#[test]
fn aot_produces_standalone_artifact() {
    // post-M2 制品契约：子集内程序经 `mynux aot` 编译为独立可执行制品：
    // rc=0、制品存在且非空、PE32+/ELF64 魔数正确；不留 `.aot-partial` 中间文件。
    let dir = tmp_dir("ok");
    let src = dir.join("src.mynux");
    fs::write(&src, SUCCESS).unwrap();
    let artifact = dir.join(format!("prog.{}", artifact_ext()));

    let result = Command::new(mynux_exe())
        .arg("aot")
        .arg(&src)
        .arg("-o")
        .arg(&artifact)
        .output()
        .expect("运行 mynux aot");

    assert_eq!(
        result.status.code(),
        Some(0),
        "子集内程序应构建成功 rc=0，stderr={}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(artifact.exists(), "产物应写出到 -o 路径");
    let bytes = fs::read(&artifact).expect("制品可读");
    assert!(!bytes.is_empty(), "制品非空，实际 0 字节");
    if cfg!(target_os = "windows") {
        assert_eq!(&bytes[0..2], b"MZ", "PE 镜像魔数");
    } else {
        assert_eq!(&bytes[0..4], &[0x7f, b'E', b'L', b'F'], "ELF 魔数");
    }

    let partials: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.file_name().to_string_lossy().ends_with(".aot-partial"))
        .collect();
    assert!(
        partials.is_empty(),
        "不应残留 .aot-partial 中间文件: {:?}",
        partials
    );
}

#[test]
fn aot_missing_args_is_usage_error() {
    // 完全缺参数：rc=2。
    let none = Command::new(mynux_exe())
        .arg("aot")
        .output()
        .expect("运行 mynux aot（无参数）");
    assert_eq!(
        none.status.code(),
        Some(2),
        "缺参数应 rc=2，实际 {:?}",
        none.status.code()
    );

    // 有 src 但缺 -o：rc=2。
    let dir = tmp_dir("no-o");
    let src = dir.join("src.mynux");
    fs::write(&src, SUCCESS).unwrap();
    let no_o = Command::new(mynux_exe())
        .arg("aot")
        .arg(&src)
        .output()
        .expect("运行 mynux aot（缺 -o）");
    assert_eq!(
        no_o.status.code(),
        Some(2),
        "缺 -o 应 rc=2，stderr={}",
        String::from_utf8_lossy(&no_o.stderr)
    );
}

#[test]
fn aot_rejects_out_of_subset_at_build_time() {
    let dir = tmp_dir("reject");
    let src = dir.join("src.mynux");
    fs::write(&src, OUT_OF_SUBSET).unwrap();
    let artifact = dir.join(format!("prog.{}", artifact_ext()));

    let result = Command::new(mynux_exe())
        .arg("aot")
        .arg(&src)
        .arg("-o")
        .arg(&artifact)
        .output()
        .expect("运行 mynux aot（子集外）");

    assert_eq!(
        result.status.code(),
        Some(1),
        "子集外功能应构建期拒绝 rc=1，实际 {:?} stderr={}",
        result.status.code(),
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(!artifact.exists(), "构建期拒绝不应留下损坏制品");
}

#[test]
fn aot_missing_source_is_build_error() {
    let dir = tmp_dir("nofile");
    let src = dir.join("missing.mynux");
    let artifact = dir.join(format!("prog.{}", artifact_ext()));

    let result = Command::new(mynux_exe())
        .arg("aot")
        .arg(&src)
        .arg("-o")
        .arg(&artifact)
        .output()
        .expect("运行 mynux aot（源文件缺失）");

    assert_eq!(
        result.status.code(),
        Some(1),
        "源文件缺失应 rc=1，实际 {:?}",
        result.status.code()
    );
}

#[test]
fn aot_invalid_max_steps_is_usage_error() {
    let dir = tmp_dir("badstep");
    let src = dir.join("src.mynux");
    fs::write(&src, SUCCESS).unwrap();
    let artifact = dir.join(format!("prog.{}", artifact_ext()));

    let result = Command::new(mynux_exe())
        .arg("aot")
        .arg(&src)
        .arg("-o")
        .arg(&artifact)
        .arg("--max-steps")
        .arg("abc")
        .output()
        .expect("运行 mynux aot（非法步数）");

    assert_eq!(
        result.status.code(),
        Some(2),
        "非法 --max-steps 应 rc=2，实际 {:?}",
        result.status.code()
    );
    assert!(!artifact.exists(), "用法错误不应产出制品");
}
