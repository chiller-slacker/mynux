//! 锁定文件 `mynux.lock`：记录已解析的精确版本、归档名、归档哈希与文件级哈希。
//!
//! 锁文件是可复现安装与安装后校验的基准；重复安装在锁文件存在时保持一致。

use crate::error::{PackageError, PackageResult};
use crate::manifest::{FileHash, PackageMetadata};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

/// 锁文件中单个锁定包。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct LockedPackage {
    pub name: String,
    pub version: String,
    pub archive: String,
    pub sha256: String,
    pub files: Vec<FileHash>,
    /// 来源注册表标识（本地目录 / `file://` / `http(s)://`）。
    /// 旧锁文件无该字段，反序列化时缺省为空串。
    #[serde(default)]
    pub source: String,
    /// 直接依赖（包名 -> 版本约束），用于修剪时做传递可达性遍历。
    /// 旧锁文件无该字段，反序列化时缺省为空表。
    #[serde(default)]
    pub dependencies: BTreeMap<String, String>,
}

impl LockedPackage {
    pub fn from_meta(meta: &PackageMetadata, source: &str) -> Self {
        LockedPackage {
            name: meta.name.clone(),
            version: meta.version.clone(),
            archive: meta.archive.clone(),
            sha256: meta.sha256.clone(),
            files: meta.files.clone(),
            source: source.to_string(),
            dependencies: meta.dependencies.clone(),
        }
    }
}

/// 项目锁文件。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
pub struct Lockfile {
    /// 锁文件格式版本。
    pub version: u32,
    /// 根项目名。
    pub root: String,
    /// 锁定的包清单（序列化时按包名排序，保证稳定输出）。
    pub packages: Vec<LockedPackage>,
}

impl Lockfile {
    /// 读取锁文件；文件不存在时返回空（`Option` 由调用层判断）。
    pub fn from_path(path: &Path) -> PackageResult<Option<Lockfile>> {
        if !path.exists() {
            return Ok(None);
        }
        let text = fs::read_to_string(path)
            .map_err(|e| PackageError::io(format!("读取锁文件 {}", path.display()), e))?;
        let lock: Lockfile = serde_json::from_str(&text).map_err(|source| {
            PackageError::ParseManifest {
                path: path.display().to_string(),
                source,
            }
        })?;
        Ok(Some(lock))
    }

    /// 写入锁文件（pretty JSON，包名排序）。
    pub fn to_path(&self, path: &Path) -> PackageResult<()> {
        let text = serde_json::to_string_pretty(self).map_err(|e| {
            PackageError::InvalidManifest {
                message: format!("序列化锁文件失败: {e}"),
            }
        })?;
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| PackageError::io(format!("创建锁文件目录 {}", parent.display()), e))?;
            }
        }
        fs::write(path, text)
            .map_err(|e| PackageError::io(format!("写入锁文件 {}", path.display()), e))?;
        Ok(())
    }

    /// 按包名索引。
    pub fn by_name(&self) -> BTreeMap<String, LockedPackage> {
        self.packages
            .iter()
            .map(|p| (p.name.clone(), p.clone()))
            .collect()
    }

    /// 由解析结果构建锁文件（按包名排序输出）。
    ///
    /// `sources` 为包名 -> 来源注册表标识；缺省记为空串。
    pub fn build(
        root: &str,
        resolved: &[PackageMetadata],
        sources: &BTreeMap<String, String>,
    ) -> Self {
        let mut packages: Vec<LockedPackage> = resolved
            .iter()
            .map(|m| {
                let source = sources.get(&m.name).cloned().unwrap_or_default();
                LockedPackage::from_meta(m, &source)
            })
            .collect();
        packages.sort_by(|a, b| a.name.cmp(&b.name));
        Lockfile {
            version: 1,
            root: root.to_string(),
            packages,
        }
    }
}
