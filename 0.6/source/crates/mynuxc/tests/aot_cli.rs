//! `mynux aot` CLI 接线测试：转发到同目录 `mynux-aot`，校验 post-M2 制品契约
//! （rc=0 + 独立制品存在且非空 + PE32+/ELF64 魔数 + 无中间文件残留）、
//! 用法错误 rc=2、构建期拒绝 rc=1 且不留损坏制品。
//!
//! 不直接调用 AOT 库；本层只做子命令接线与退出码契约核对。产物独立运行行为
//! （stdout、类型守卫退出码）归 WP-AOT 进程级 E2E，不在本测试范围。

use std::fs;
use std::path::PathBuf;
use std::process::Command;

#[cfg(unix)]
use std::os::unix::process::ExitStatusExt;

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

#[cfg(unix)]
fn exit_signal(status: &std::process::ExitStatus) -> Option<i32> {
    status.signal()
}

#[cfg(not(unix))]
fn exit_signal(_status: &std::process::ExitStatus) -> Option<i32> {
    None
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
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .ends_with(".aot-partial")
        })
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

// --- 段布局规模回归：字面量表增长不得让 .rdata / .data 重叠 ----------------

/// 按给定字面量数量生成程序：每条 `echo` 注册一个新字面量。
fn literal_src(n: usize) -> String {
    let mut s = String::from("function main {\n");
    for i in 0..n {
        s.push_str(&format!("  echo \"msg_{i:03}_padpadpadpad\"\n"));
    }
    s.push_str("}\n");
    s
}

/// 解析 PE 段表，返回 (name, va, vsize)。
fn pe_sections(bytes: &[u8]) -> Vec<(String, u32, u32)> {
    if &bytes[0..2] != b"MZ" {
        panic!("不是 PE 镜像");
    }
    let pe = u32::from_le_bytes(bytes[0x3c..0x40].try_into().unwrap()) as usize;
    let nsec = u16::from_le_bytes(bytes[pe + 6..pe + 8].try_into().unwrap()) as usize;
    let optsz = u16::from_le_bytes(bytes[pe + 20..pe + 22].try_into().unwrap()) as usize;
    let start = pe + 24 + optsz;
    let mut out = Vec::new();
    for i in 0..nsec {
        let o = start + i * 40;
        let name = String::from_utf8_lossy(&bytes[o..o + 8])
            .trim_end_matches('\0')
            .to_string();
        let vsize = u32::from_le_bytes(bytes[o + 8..o + 12].try_into().unwrap());
        let va = u32::from_le_bytes(bytes[o + 12..o + 16].try_into().unwrap());
        out.push((name, va, vsize));
    }
    out
}

/// 解析 ELF64 PT_LOAD 段表，返回 (file offset, file size, virtual address, memory size)。
fn elf_load_segments(bytes: &[u8]) -> Vec<(u64, u64, u64, u64)> {
    assert_eq!(&bytes[0..4], &[0x7f, b'E', b'L', b'F'], "不是 ELF 镜像");
    let phoff = u64::from_le_bytes(bytes[32..40].try_into().unwrap()) as usize;
    let phentsize = u16::from_le_bytes(bytes[54..56].try_into().unwrap()) as usize;
    let phnum = u16::from_le_bytes(bytes[56..58].try_into().unwrap()) as usize;
    let mut out = Vec::new();
    for i in 0..phnum {
        let offset = phoff + i * phentsize;
        let p_type = u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
        if p_type != 1 {
            // PT_LOAD
            continue;
        }
        let file_offset = u64::from_le_bytes(bytes[offset + 8..offset + 16].try_into().unwrap());
        let vaddr = u64::from_le_bytes(bytes[offset + 16..offset + 24].try_into().unwrap());
        let filesz = u64::from_le_bytes(bytes[offset + 32..offset + 40].try_into().unwrap());
        let memsz = u64::from_le_bytes(bytes[offset + 40..offset + 48].try_into().unwrap());
        out.push((file_offset, filesz, vaddr, memsz));
    }
    out
}

/// `.rdata` 超过 4 KB 时，`.data` 的 VA 必须由 `.rdata` 的真实 vsize 推导，
/// 不能按固定 0x1000 步进；ELF 的文件 payload 与虚拟地址区间也都必须互不重叠。
#[test]
fn aot_sections_never_overlap_across_literal_counts() {
    for n in [1usize, 36, 37, 100, 145, 600, 2000] {
        let dir = tmp_dir(&format!("scale-{n}"));
        let src = dir.join("src.mynux");
        fs::write(&src, literal_src(n)).unwrap();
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
            "{n} 字面量应构建成功，stderr={}",
            String::from_utf8_lossy(&result.stderr)
        );

        let bytes = fs::read(&artifact).expect("制品可读");
        if cfg!(target_os = "windows") {
            let secs = pe_sections(&bytes);
            for i in 0..secs.len() {
                for j in (i + 1)..secs.len() {
                    let (ref na, va_a, vs_a) = secs[i];
                    let (ref nb, va_b, vs_b) = secs[j];
                    let a = (va_a, va_a + vs_a);
                    let b = (va_b, va_b + vs_b);
                    assert!(
                        a.0 >= b.1 || b.0 >= a.1,
                        "{n} 字面量: 段重叠 {na} [{:#x},{:#x}) vs {nb} [{:#x},{:#x})",
                        a.0,
                        a.1,
                        b.0,
                        b.1
                    );
                }
            }
        } else {
            let segments = elf_load_segments(&bytes);
            for i in 0..segments.len() {
                for j in (i + 1)..segments.len() {
                    let (file_a, size_a, va_a, mem_a) = segments[i];
                    let (file_b, size_b, va_b, mem_b) = segments[j];
                    assert!(
                        file_a + size_a <= file_b || file_b + size_b <= file_a,
                        "{n} 字面量: ELF PT_LOAD 文件区间重叠 [{file_a:#x},{:#x}) vs [{file_b:#x},{:#x})",
                        file_a + size_a,
                        file_b + size_b
                    );
                    assert!(
                        va_a + mem_a <= va_b || va_b + mem_b <= va_a,
                        "{n} 字面量: ELF PT_LOAD 虚拟地址区间重叠 [{va_a:#x},{:#x}) vs [{va_b:#x},{:#x})",
                        va_a + mem_a,
                        va_b + mem_b
                    );
                }
            }
        }

        // 制品必须真的能跑，且输出完整（不只是「文件存在」）。
        let run = Command::new(&artifact).output().expect("运行 AOT 制品");
        assert_eq!(
            run.status.code(),
            Some(0),
            "{n} 字面量: 制品运行失败；code={:?} signal={:?} stdout_bytes={} stderr={}",
            run.status.code(),
            exit_signal(&run.status),
            run.stdout.len(),
            String::from_utf8_lossy(&run.stderr)
        );
        let out = String::from_utf8_lossy(&run.stdout);
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), n, "{n} 字面量: 输出行数不符");
        assert_eq!(lines[n - 1], format!("msg_{:03}_padpadpadpad", n - 1));

        let _ = fs::remove_dir_all(&dir);
    }
}

/// 构建失败必须删掉上一次留下的旧产物（否则 CI 会发一个陈旧 exe）。
#[test]
fn aot_failure_removes_stale_artifact() {
    let dir = tmp_dir("stale");
    let good = dir.join("good.mynux");
    fs::write(&good, SUCCESS).unwrap();
    let artifact = dir.join(format!("prog.{}", artifact_ext()));
    let ok = Command::new(mynux_exe())
        .arg("aot")
        .arg(&good)
        .arg("-o")
        .arg(&artifact)
        .output()
        .expect("运行 mynux aot（成功）");
    assert_eq!(ok.status.code(), Some(0));
    assert!(artifact.exists(), "第一次构建应产出制品");

    // 第二次用子集外程序覆盖同一路径：必须失败且清掉旧文件。
    let bad = dir.join("bad.mynux");
    fs::write(&bad, OUT_OF_SUBSET).unwrap();
    let fail = Command::new(mynux_exe())
        .arg("aot")
        .arg(&bad)
        .arg("-o")
        .arg(&artifact)
        .output()
        .expect("运行 mynux aot（失败）");
    assert_eq!(fail.status.code(), Some(1), "子集外应 rc=1");
    assert!(!artifact.exists(), "构建失败后旧产物必须被删除，实际仍存在");
    let _ = fs::remove_dir_all(&dir);
}

/// 重定向（`echo x > f`）在 AOT 里必须构建期拒绝，不能编译成功却静默丢弃。
#[test]
fn aot_rejects_redirect_instead_of_dropping_it() {
    let dir = tmp_dir("redirect");
    let src = dir.join("src.mynux");
    fs::write(
        &src,
        "function main {\n  echo \"hi\" > f.txt\n  return 0\n}\n",
    )
    .unwrap();
    let artifact = dir.join(format!("prog.{}", artifact_ext()));
    let result = Command::new(mynux_exe())
        .arg("aot")
        .arg(&src)
        .arg("-o")
        .arg(&artifact)
        .output()
        .expect("运行 mynux aot（重定向）");
    assert!(
        result.status.code() != Some(0),
        "重定向必须被拒绝，不能 rc=0 后静默丢弃文件写入"
    );
    assert!(!artifact.exists(), "拒绝时不应留下制品");
    let _ = fs::remove_dir_all(&dir);
}

/// Text 拼接（`s + "b"`）在 native/AOT 子集里没有堆可用：必须构建期拒绝，
/// 且诊断要能指出替代方案（不是笼统的 "expected Int"）。
#[test]
fn aot_text_concat_is_rejected_with_actionable_message() {
    let dir = tmp_dir("text-concat");
    let src = dir.join("src.mynux");
    fs::write(
        &src,
        "function main {\n  let s \"a\"\n  let t s + \"b\"\n  echo $t\n  return 0\n}\n",
    )
    .unwrap();
    let artifact = dir.join(format!("prog.{}", artifact_ext()));
    let result = Command::new(mynux_exe())
        .arg("aot")
        .arg(&src)
        .arg("-o")
        .arg(&artifact)
        .output()
        .expect("运行 mynux aot（Text 拼接）");
    assert_eq!(result.status.code(), Some(1), "应构建期拒绝 rc=1");
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(
        stderr.contains("Text") && stderr.contains("mynux run"),
        "诊断必须指出 Text 限制与替代方案，实际 {stderr}"
    );
    assert!(!artifact.exists());
    let _ = fs::remove_dir_all(&dir);
}
