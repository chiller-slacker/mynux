//! 真实 ZIP 归档的读写与安装路径安全校验。
//!
//! 归档格式：标准 ZIP（store，无压缩）。本模块自带 CRC32（IEEE 802.3）与
//! SHA256 计算，提取时强制做 Zip Slip / 绝对路径 / 父目录穿越 / 符号链接防护。
//!
//! 安全约定：
//! - 条目名必须是相对路径，禁止 `/`、`\` 开头；
//! - 禁止盘符（`C:`）与 UNC（`\\`）；
//! - 路径分量中禁止 `..`；
//! - 符号链接条目（UNIX mode `0o120000`）一律拒绝；
//! - 提取结果必须落在安装根目录之内，否则报错并中止。

use crate::error::{PackageError, PackageResult};
use crate::manifest::FileHash;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

// ---------- 基础哈希 ----------

/// 计算字节串的 SHA256，返回小写 hex（64 字符）。
pub fn sha256_hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    digest.iter().map(|b| format!("{:02x}", b)).collect()
}

const CRC_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut crc = i as u32;
        let mut j = 0;
        while j < 8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            j += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
};

/// CRC32（IEEE 多项式）。
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        let idx = ((crc ^ b as u32) & 0xFF) as usize;
        crc = (crc >> 8) ^ CRC_TABLE[idx];
    }
    !crc
}

// ---------- 条目结构 ----------

/// 待写入归档的条目。
#[derive(Clone, Debug)]
pub struct ArchiveEntry {
    /// 归档内相对路径（使用 `/` 分隔）。
    pub name: String,
    /// 文件内容。
    pub bytes: Vec<u8>,
    /// UNIX 模式位；缺省为普通文件 `0o644`。
    pub mode: u32,
}

impl ArchiveEntry {
    pub fn file(name: impl Into<String>, bytes: impl Into<Vec<u8>>) -> Self {
        ArchiveEntry {
            name: name.into(),
            bytes: bytes.into(),
            mode: 0o644,
        }
    }
}

/// 从归档读出的条目。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredEntry {
    pub name: String,
    pub bytes: Vec<u8>,
    pub unix_mode: u32,
}

// ---------- 路径安全 ----------

/// 校验归档条目名是否为安全的相对路径；返回规范化后的相对路径分量。
fn validate_entry_name(name: &str) -> PackageResult<Vec<&str>> {
    if name.is_empty() {
        return Err(PackageError::UnsafeArchiveEntry {
            entry: name.to_string(),
            reason: "条目名为空".to_string(),
        });
    }
    if name.contains('\0') {
        return Err(PackageError::UnsafeArchiveEntry {
            entry: name.to_string(),
            reason: "条目名含 NUL 字节".to_string(),
        });
    }
    if name.starts_with('/') || name.starts_with('\\') {
        return Err(PackageError::UnsafeArchiveEntry {
            entry: name.to_string(),
            reason: "绝对路径（以分隔符开头）".to_string(),
        });
    }
    // 盘符：第二个字符为 `:`
    let bytes = name.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' {
        return Err(PackageError::UnsafeArchiveEntry {
            entry: name.to_string(),
            reason: "Windows 盘符路径".to_string(),
        });
    }
    if name.starts_with("\\\\") {
        return Err(PackageError::UnsafeArchiveEntry {
            entry: name.to_string(),
            reason: "UNC 网络路径".to_string(),
        });
    }

    let mut components: Vec<&str> = Vec::new();
    for part in name.split(['/', '\\']) {
        match part {
            "" | "." => continue,
            ".." => {
                return Err(PackageError::UnsafeArchiveEntry {
                    entry: name.to_string(),
                    reason: "包含父目录分量 `..`".to_string(),
                })
            }
            other => components.push(other),
        }
    }
    if components.is_empty() {
        return Err(PackageError::UnsafeArchiveEntry {
            entry: name.to_string(),
            reason: "规范化后路径为空".to_string(),
        });
    }
    Ok(components)
}

/// 校验注册表归档文件名：扁平单文件，拒绝绝对路径、盘符、UNC、`..`、子目录穿越。
pub fn validate_archive_file_name(name: &str) -> PackageResult<()> {
    let components = validate_entry_name(name)?;
    if components.len() != 1 {
        return Err(PackageError::UnsafeArchiveEntry {
            entry: name.to_string(),
            reason: "归档文件名必须为扁平单文件，不得含子目录分量".to_string(),
        });
    }
    Ok(())
}

/// 校验条目并返回相对于 `root` 的安全落盘路径。
fn safe_join(root: &Path, name: &str) -> PackageResult<PathBuf> {
    let components = validate_entry_name(name)?;
    let mut joined = root.to_path_buf();
    for comp in components {
        joined.push(comp);
    }
    // 双重保险：按路径分量比较，拼接结果必须仍位于 root 之内。
    use std::path::Component;
    let root_comps: Vec<Component> = root.components().collect();
    let joined_comps: Vec<Component> = joined.components().collect();
    let inside = joined_comps.len() >= root_comps.len()
        && joined_comps[..root_comps.len()] == root_comps[..];
    if !inside {
        return Err(PackageError::UnsafeArchiveEntry {
            entry: name.to_string(),
            reason: "落盘路径逃逸安装根目录".to_string(),
        });
    }
    Ok(joined)
}

// ---------- 写入 ZIP ----------

fn le_u16(v: u16) -> [u8; 2] {
    v.to_le_bytes()
}
fn le_u32(v: u32) -> [u8; 4] {
    v.to_le_bytes()
}

/// 由条目列表构造标准 ZIP（store 方法）字节串。确定性输出：固定时间戳。
pub fn build_archive(entries: &[ArchiveEntry]) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    let mut central: Vec<(u32, &ArchiveEntry, u32)> = Vec::new();
    // 固定 DOS 时间/日期：2026-01-01 00:00，保证可复现。
    let dos_time: u16 = 0;
    let dos_date: u16 = ((2026 - 1980) as u16) << 9 | 1 << 5 | 1;

    for entry in entries {
        let name_bytes = entry.name.as_bytes();
        let crc = crc32(&entry.bytes);
        let local_offset = out.len() as u32;

        // Local file header
        out.extend_from_slice(&le_u32(0x0403_4B50));
        out.extend_from_slice(&le_u16(20)); // version needed
        out.extend_from_slice(&le_u16(0)); // flags
        out.extend_from_slice(&le_u16(0)); // method: store
        out.extend_from_slice(&le_u16(dos_time));
        out.extend_from_slice(&le_u16(dos_date));
        out.extend_from_slice(&le_u32(crc));
        out.extend_from_slice(&le_u32(entry.bytes.len() as u32)); // comp size
        out.extend_from_slice(&le_u32(entry.bytes.len() as u32)); // uncomp size
        out.extend_from_slice(&le_u16(name_bytes.len() as u16));
        out.extend_from_slice(&le_u16(0)); // extra len
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(&entry.bytes);

        central.push((local_offset, entry, crc));
    }

    let cd_start = out.len() as u32;
    for (offset, entry, crc) in central {
        let name_bytes = entry.name.as_bytes();
        let unix_mode = entry.mode & 0xFFFF;
        let ext_attrs: u32 = unix_mode << 16;
        // Central directory header
        out.extend_from_slice(&le_u32(0x0201_4B50));
        out.extend_from_slice(&le_u16(20)); // version made by (host: 0 DOS)
        out.extend_from_slice(&le_u16(20)); // version needed
        out.extend_from_slice(&le_u16(0)); // flags
        out.extend_from_slice(&le_u16(0)); // method
        out.extend_from_slice(&le_u16(dos_time));
        out.extend_from_slice(&le_u16(dos_date));
        out.extend_from_slice(&le_u32(crc));
        out.extend_from_slice(&le_u32(entry.bytes.len() as u32));
        out.extend_from_slice(&le_u32(entry.bytes.len() as u32));
        out.extend_from_slice(&le_u16(name_bytes.len() as u16));
        out.extend_from_slice(&le_u16(0)); // extra
        out.extend_from_slice(&le_u16(0)); // comment
        out.extend_from_slice(&le_u16(0)); // disk start
        out.extend_from_slice(&le_u16(0)); // internal attrs
        out.extend_from_slice(&le_u32(ext_attrs));
        out.extend_from_slice(&le_u32(offset));
        out.extend_from_slice(name_bytes);
    }
    let cd_end = out.len() as u32;
    let cd_size = cd_end - cd_start;

    // End of central directory
    out.extend_from_slice(&le_u32(0x0605_4B50));
    out.extend_from_slice(&le_u16(0)); // disk
    out.extend_from_slice(&le_u16(0)); // cd disk
    out.extend_from_slice(&le_u16(entries.len() as u16));
    out.extend_from_slice(&le_u16(entries.len() as u16));
    out.extend_from_slice(&le_u32(cd_size));
    out.extend_from_slice(&le_u32(cd_start));
    out.extend_from_slice(&le_u16(0)); // comment len

    out
}

// ---------- 读取 ZIP ----------

fn take_u16(data: &[u8], at: &mut usize, what: &str) -> PackageResult<u16> {
    if *at + 2 > data.len() {
        return Err(PackageError::ArchiveCorrupt {
            entry: what.to_string(),
            reason: "读取 u16 越界".to_string(),
        });
    }
    let v = u16::from_le_bytes([data[*at], data[*at + 1]]);
    *at += 2;
    Ok(v)
}

fn take_u32(data: &[u8], at: &mut usize, what: &str) -> PackageResult<u32> {
    if *at + 4 > data.len() {
        return Err(PackageError::ArchiveCorrupt {
            entry: what.to_string(),
            reason: "读取 u32 越界".to_string(),
        });
    }
    let v = u32::from_le_bytes([data[*at], data[*at + 1], data[*at + 2], data[*at + 3]]);
    *at += 4;
    Ok(v)
}

/// 解析归档字节，返回全部条目（已做条目名安全校验，但尚未落盘）。
pub fn read_archive(data: &[u8]) -> PackageResult<Vec<StoredEntry>> {
    if data.len() < 22 {
        return Err(PackageError::ArchiveCorrupt {
            entry: "<archive>".to_string(),
            reason: "归档长度不足".to_string(),
        });
    }

    // 定位 EOCD：从尾部最多 64KiB 扫描签名。
    let eocd_sig = 0x0605_4B50u32;
    let search_start = data.len().saturating_sub(65557);
    let mut eocd_off: Option<usize> = None;
    for i in (search_start..data.len().saturating_sub(21)).rev() {
        let sig = u32::from_le_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]]);
        if sig == eocd_sig {
            eocd_off = Some(i);
            break;
        }
    }
    let eocd_off = eocd_off.ok_or_else(|| PackageError::ArchiveCorrupt {
        entry: "<archive>".to_string(),
        reason: "找不到 EOCD 记录".to_string(),
    })?;

    let mut at = eocd_off;
    let _sig = take_u32(data, &mut at, "EOCD")?;
    let _disk = take_u16(data, &mut at, "EOCD")?;
    let _cd_disk = take_u16(data, &mut at, "EOCD")?;
    let _entries_disk = take_u16(data, &mut at, "EOCD")?;
    let total = take_u16(data, &mut at, "EOCD")? as usize;
    let _cd_size = take_u32(data, &mut at, "EOCD")?;
    let cd_offset = take_u32(data, &mut at, "EOCD")? as usize;

    let mut entries: Vec<StoredEntry> = Vec::new();
    let mut seen_names = BTreeSet::new();
    let mut cursor = cd_offset;

    for _ in 0..total {
        let sig = take_u32(data, &mut cursor, "CD header")?;
        if sig != 0x0201_4B50 {
            return Err(PackageError::ArchiveCorrupt {
                entry: "<cd>".to_string(),
                reason: "中央目录头签名不匹配".to_string(),
            });
        }
        let _version_made = take_u16(data, &mut cursor, "CD")?;
        let _version_needed = take_u16(data, &mut cursor, "CD")?;
        let _flags = take_u16(data, &mut cursor, "CD")?;
        let method = take_u16(data, &mut cursor, "CD")?;
        let _time = take_u16(data, &mut cursor, "CD")?;
        let _date = take_u16(data, &mut cursor, "CD")?;
        let crc = take_u32(data, &mut cursor, "CD")?;
        let comp_size = take_u32(data, &mut cursor, "CD")? as usize;
        let uncomp_size = take_u32(data, &mut cursor, "CD")? as usize;
        let name_len = take_u16(data, &mut cursor, "CD")? as usize;
        let extra_len = take_u16(data, &mut cursor, "CD")? as usize;
        let comment_len = take_u16(data, &mut cursor, "CD")? as usize;
        let _disk_start = take_u16(data, &mut cursor, "CD")?;
        let _int_attrs = take_u16(data, &mut cursor, "CD")?;
        let ext_attrs = take_u32(data, &mut cursor, "CD")?;
        let local_offset = take_u32(data, &mut cursor, "CD")? as usize;

        if cursor + name_len > data.len() {
            return Err(PackageError::ArchiveCorrupt {
                entry: "<name>".to_string(),
                reason: "条目名越界".to_string(),
            });
        }
        let name = String::from_utf8_lossy(&data[cursor..cursor + name_len]).into_owned();
        cursor += name_len;
        cursor += extra_len + comment_len;

        if method != 0 {
            return Err(PackageError::ArchiveCorrupt {
                entry: name.clone(),
                reason: format!("不支持的压缩方式 method={method}（本引擎仅支持 store）"),
            });
        }

        // 读取本地头以拿到数据
        let mut loc = local_offset;
        let local_sig = take_u32(data, &mut loc, "local header")?;
        if local_sig != 0x0403_4B50 {
            return Err(PackageError::ArchiveCorrupt {
                entry: name.clone(),
                reason: "本地头签名不匹配".to_string(),
            });
        }
        let _lv = take_u16(data, &mut loc, "local")?;
        let _lf = take_u16(data, &mut loc, "local")?;
        let _lm = take_u16(data, &mut loc, "local")?;
        let _lt = take_u16(data, &mut loc, "local")?;
        let _ld = take_u16(data, &mut loc, "local")?;
        let _lcrc = take_u32(data, &mut loc, "local")?;
        let _lcs = take_u32(data, &mut loc, "local")?;
        let _lus = take_u32(data, &mut loc, "local")?;
        let lname_len = take_u16(data, &mut loc, "local")? as usize;
        let lextra_len = take_u16(data, &mut loc, "local")? as usize;
        loc += lname_len + lextra_len;

        if loc + comp_size > data.len() {
            return Err(PackageError::ArchiveCorrupt {
                entry: name.clone(),
                reason: "数据区越界".to_string(),
            });
        }
        let bytes = data[loc..loc + comp_size].to_vec();
        if bytes.len() != uncomp_size {
            return Err(PackageError::ArchiveCorrupt {
                entry: name.clone(),
                reason: "解压后大小不一致".to_string(),
            });
        }
        if crc32(&bytes) != crc {
            return Err(PackageError::ArchiveCorrupt {
                entry: name.clone(),
                reason: "CRC32 校验失败".to_string(),
            });
        }

        let unix_mode = (ext_attrs >> 16) & 0xFFFF;
        if unix_mode & 0o170000 == 0o120000 {
            return Err(PackageError::UnsafeArchiveEntry {
                entry: name.clone(),
                reason: "符号链接条目被禁止".to_string(),
            });
        }

        // 条目名安全校验（绝对路径 / `..` / NUL 等）。
        validate_entry_name(&name)?;

        if !seen_names.insert(name.clone()) {
            return Err(PackageError::ArchiveCorrupt {
                entry: name.clone(),
                reason: "归档内条目名重复".to_string(),
            });
        }
        entries.push(StoredEntry {
            name,
            bytes,
            unix_mode,
        });
    }

    Ok(entries)
}

/// 将归档安全提取到 `dest` 目录；返回实际落盘的条目。
pub fn extract_archive(data: &[u8], dest: &Path) -> PackageResult<Vec<StoredEntry>> {
    let entries = read_archive(data)?;
    fs::create_dir_all(dest)
        .map_err(|e| PackageError::io(format!("创建提取目录 {}", dest.display()), e))?;

    let mut written = Vec::new();
    for entry in &entries {
        let target = safe_join(dest, &entry.name)?;
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| PackageError::io(format!("创建条目目录 {}", parent.display()), e))?;
        }
        if target.exists() && target.is_dir() {
            return Err(PackageError::UnsafeArchiveEntry {
                entry: entry.name.clone(),
                reason: "目标已存在为目录".to_string(),
            });
        }
        fs::write(&target, &entry.bytes)
            .map_err(|e| PackageError::io(format!("写入条目 {}", target.display()), e))?;
        written.push(entry.clone());
    }
    Ok(written)
}

/// 读取归档后仅做清单比对，不写盘：返回名字 -> SHA256。
pub fn archive_file_hashes(data: &[u8]) -> PackageResult<Vec<FileHash>> {
    let entries = read_archive(data)?;
    Ok(entries
        .iter()
        .map(|e| FileHash {
            path: e.name.clone(),
            sha256: sha256_hex(&e.bytes),
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_store_archive() {
        let entries = vec![
            ArchiveEntry::file("lib/a.mynux", b"echo hello"),
            ArchiveEntry::file("README", b"readme"),
        ];
        let bytes = build_archive(&entries);
        let read = read_archive(&bytes).unwrap();
        assert_eq!(read.len(), 2);
        assert_eq!(read[0].name, "lib/a.mynux");
        assert_eq!(read[0].bytes, b"echo hello");
    }

    #[test]
    fn rejects_traversal_absolute_symlink() {
        let evil = ArchiveEntry::file("../../evil.sh", b"x");
        let bytes = build_archive(&[evil]);
        assert!(matches!(
            read_archive(&bytes),
            Err(PackageError::UnsafeArchiveEntry { .. })
        ));

        let abs = ArchiveEntry::file("/etc/passwd", b"x");
        let bytes = build_archive(&[abs]);
        assert!(read_archive(&bytes).is_err());

        let mut link = ArchiveEntry::file("link", b"target");
        link.mode = 0o120777;
        let bytes = build_archive(&[link]);
        assert!(read_archive(&bytes).is_err());
    }
}
