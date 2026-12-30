//! 项目 manifest 与注册表版本元数据的数据模型。
//!
//! - 项目 manifest 文件名：`mynux-package.json`
//! - 注册表内每个版本一份元数据 JSON，记录依赖、归档名、归档 SHA256 与文件级哈希。

use crate::error::{PackageError, PackageResult};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

/// 校验包名是否符合契约：小写字母、数字、`-`、`_`，长度 1–64。
pub fn is_valid_package_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 64 {
        return false;
    }
    name.bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

/// 校验语言模块名（点分段）安全：拒绝空段、`..`、路径分隔符、盘符分量与 NUL 字节。
///
/// 返回拆分后的分段；供包引擎（vendor 安装清单 / 后续 runtime 与 CLI 接入）统一复用。
/// 该校验只约束名字段本身，不负责磁盘路径拼接。
pub fn validate_module_segments(full_name: &str) -> PackageResult<Vec<&str>> {
    if full_name.is_empty() {
        return Err(PackageError::InvalidManifest {
            message: "模块名为空".to_string(),
        });
    }
    if full_name.contains('\0') {
        return Err(PackageError::InvalidManifest {
            message: format!("模块名 `{}` 含 NUL 字节", full_name),
        });
    }
    let mut out: Vec<&str> = Vec::new();
    for seg in full_name.split('.') {
        if seg.is_empty() {
            return Err(PackageError::InvalidManifest {
                message: format!("模块名 `{}` 含空分段", full_name),
            });
        }
        if seg == ".." {
            return Err(PackageError::InvalidManifest {
                message: format!("模块名 `{}` 包含父目录分量 `..`", full_name),
            });
        }
        if seg.contains('/') || seg.contains('\\') {
            return Err(PackageError::InvalidManifest {
                message: format!("模块名 `{}` 包含路径分隔符", full_name),
            });
        }
        let bytes = seg.as_bytes();
        if bytes.len() >= 2 && bytes[1] == b':' {
            return Err(PackageError::InvalidManifest {
                message: format!("模块名 `{}` 包含盘符分量", full_name),
            });
        }
        out.push(seg);
    }
    Ok(out)
}

/// 校验字符串是否为 64 位小写 SHA256 hex。
pub fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// 项目 manifest（`mynux-package.json`）。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ProjectManifest {
    /// 项目名（包名规则与注册表条目一致：小写字母、数字、`-`、`_`）。
    pub name: String,
    /// 项目自身语义化版本，例如 `0.1.0`。
    pub version: String,
    /// 依赖表：包名 -> 版本约束串。
    #[serde(default)]
    pub dependencies: BTreeMap<String, String>,
}

impl ProjectManifest {
    /// 从路径读取并反序列化 manifest。
    pub fn from_path(path: &Path) -> PackageResult<Self> {
        let text = fs::read_to_string(path)
            .map_err(|e| PackageError::io(format!("读取 manifest {}", path.display()), e))?;
        let manifest: ProjectManifest =
            serde_json::from_str(&text).map_err(|source| PackageError::ParseManifest {
                path: path.display().to_string(),
                source,
            })?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// 序列化并写入 manifest（覆盖写）。
    pub fn to_path(&self, path: &Path) -> PackageResult<()> {
        self.validate()?;
        let text =
            serde_json::to_string_pretty(self).map_err(|e| PackageError::InvalidManifest {
                message: format!("序列化 manifest 失败: {e}"),
            })?;
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| PackageError::io(format!("创建目录 {}", parent.display()), e))?;
            }
        }
        fs::write(path, text)
            .map_err(|e| PackageError::io(format!("写入 manifest {}", path.display()), e))?;
        Ok(())
    }

    /// 构造一个仅含根包信息、依赖为空的 manifest。
    pub fn new(name: impl Into<String>, version: impl Into<String>) -> Self {
        ProjectManifest {
            name: name.into(),
            version: version.into(),
            dependencies: BTreeMap::new(),
        }
    }

    /// 增加 / 更新一条依赖，返回旧约束（若存在）。
    pub fn add_dependency(
        &mut self,
        name: impl Into<String>,
        req: impl Into<String>,
    ) -> Option<String> {
        self.dependencies.insert(name.into(), req.into())
    }

    /// 字段合法性校验。
    pub fn validate(&self) -> PackageResult<()> {
        if !is_valid_package_name(&self.name) {
            return Err(PackageError::InvalidManifest {
                message: format!(
                    "包名 `{}` 不合法：仅限小写字母、数字、`-`、`_`，长度 1–64",
                    self.name
                ),
            });
        }
        if self.version.trim().is_empty() {
            return Err(PackageError::InvalidManifest {
                message: format!("包 `{}` 缺少 version 字段", self.name),
            });
        }
        for (dep, req) in &self.dependencies {
            if !is_valid_package_name(dep) {
                return Err(PackageError::InvalidManifest {
                    message: format!("依赖名 `{}` 不合法", dep),
                });
            }
            if req.trim().is_empty() {
                return Err(PackageError::InvalidManifest {
                    message: format!("依赖 `{}` 的版本约束为空", dep),
                });
            }
        }
        Ok(())
    }
}

/// 归档内单个文件的路径与哈希（路径相对归档根）。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct FileHash {
    pub path: String,
    pub sha256: String,
}

/// 注册表中某一发布版本的元数据。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PackageMetadata {
    pub name: String,
    pub version: String,
    /// 该版本声明的依赖：包名 -> 版本约束。
    #[serde(default)]
    pub dependencies: BTreeMap<String, String>,
    /// 归档文件名（相对注册表 `archive/` 目录）。
    pub archive: String,
    /// 归档整体 SHA256（小写 hex）。
    pub sha256: String,
    /// 归档内文件级哈希清单。
    pub files: Vec<FileHash>,
}

impl PackageMetadata {
    /// 元数据合法性校验。
    pub fn validate(&self) -> PackageResult<()> {
        if !is_valid_package_name(&self.name) || self.version.trim().is_empty() {
            return Err(PackageError::InvalidManifest {
                message: "注册表元数据 name/version 不合法".to_string(),
            });
        }
        if self.archive.trim().is_empty() {
            return Err(PackageError::InvalidManifest {
                message: format!("元数据 `{}` 缺少 archive 字段", self.name),
            });
        }
        if !is_sha256_hex(&self.sha256) {
            return Err(PackageError::InvalidManifest {
                message: format!("元数据 `{}` 归档哈希不是 64 位小写 hex", self.name),
            });
        }
        for file in &self.files {
            if !is_sha256_hex(&file.sha256) {
                return Err(PackageError::InvalidManifest {
                    message: format!(
                        "元数据 `{}` 文件 `{}` 哈希不是 64 位小写 hex",
                        self.name, file.path
                    ),
                });
            }
        }
        Ok(())
    }
}
