//! 包管理引擎统一错误类型。
//!
//! 本引擎不依赖 `thiserror`，`Display` 与 `std::error::Error` 由本模块直接实现，
//! 保证错误信息在测试报告与 CLI 接入时可直接展示。

use std::fmt;
use std::io;

/// 包管理引擎结果别名。
pub type PackageResult<T> = Result<T, PackageError>;

/// 包管理引擎全部可失败的错误类别。
#[derive(Debug)]
pub enum PackageError {
    /// 底层文件读写失败，附加上下文路径。
    Io {
        context: String,
        source: io::Error,
    },
    /// 项目 manifest（mynux-package.json）解析失败。
    ParseManifest {
        path: String,
        source: serde_json::Error,
    },
    /// 注册表版本元数据 JSON 解析失败。
    ParseRegistryMeta {
        path: String,
        source: serde_json::Error,
    },
    /// 语义化版本或版本约束串无法解析。
    VersionParse {
        input: String,
        source: semver::Error,
    },
    /// 注册表中不存在满足约束的包版本。
    MissingPackage {
        name: String,
        requirement: String,
    },
    /// 同一包被多条互斥约束要求，无共同兼容版本。
    Conflict {
        name: String,
        requirements: Vec<String>,
    },
    /// 依赖图存在闭环。
    Cycle {
        path: Vec<String>,
    },
    /// 归档整体 SHA256 与注册表元数据 / 锁文件记录不一致。
    BadArchiveHash {
        name: String,
        expected: String,
        actual: String,
    },
    /// 安装目录内某文件哈希与锁文件记录不一致（安装后被篡改）。
    BadFileHash {
        path: String,
        expected: String,
        actual: String,
    },
    /// 归档内存在危险条目：绝对路径、`..` 穿越、符号链接等。
    UnsafeArchiveEntry {
        entry: String,
        reason: String,
    },
    /// ZIP 归档结构损坏或含本引擎不支持的压缩方式。
    ArchiveCorrupt {
        entry: String,
        reason: String,
    },
    /// 安装后校验汇总到的全部不一致项。
    VerifyMismatch {
        details: Vec<String>,
    },
    /// manifest 内容本身不合法（缺字段、空名等）。
    InvalidManifest {
        message: String,
    },
    /// 远端注册表 HTTP(S)/file 下载失败（网络、非 2xx、响应损坏等）。
    Network {
        url: String,
        message: String,
    },
    /// 离线模式下需要访问远端注册表或缓存未命中。
    OfflineUnavailable {
        source: String,
    },
}

impl PackageError {
    /// 便捷构造：IO 错误带上下文。
    pub fn io(context: impl Into<String>, source: io::Error) -> Self {
        PackageError::Io {
            context: context.into(),
            source,
        }
    }
}

impl fmt::Display for PackageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PackageError::Io { context, source } => {
                write!(f, "IO 失败（{}）: {}", context, source)
            }
            PackageError::ParseManifest { path, source } => {
                write!(f, "解析 manifest 失败 {}: {}", path, source)
            }
            PackageError::ParseRegistryMeta { path, source } => {
                write!(f, "解析注册表元数据失败 {}: {}", path, source)
            }
            PackageError::VersionParse { input, source } => {
                write!(f, "版本约束无法解析 `{}`: {}", input, source)
            }
            PackageError::MissingPackage { name, requirement } => {
                write!(f, "注册表中缺少满足 `{}` 的版本（要求 `{}`）", name, requirement)
            }
            PackageError::Conflict { name, requirements } => {
                write!(
                    f,
                    "依赖冲突：包 `{}` 的约束无共同兼容版本 [{}]",
                    name,
                    requirements.join(", ")
                )
            }
            PackageError::Cycle { path } => {
                write!(f, "依赖闭环检测到: {}", path.join(" -> "))
            }
            PackageError::BadArchiveHash {
                name,
                expected,
                actual,
            } => {
                write!(
                    f,
                    "归档哈希不一致 `{}`: 期望 {}，实际 {}",
                    name, expected, actual
                )
            }
            PackageError::BadFileHash {
                path,
                expected,
                actual,
            } => {
                write!(
                    f,
                    "安装文件哈希不一致 `{}`: 期望 {}，实际 {}",
                    path, expected, actual
                )
            }
            PackageError::UnsafeArchiveEntry { entry, reason } => {
                write!(f, "拒绝危险归档条目 `{}`: {}", entry, reason)
            }
            PackageError::ArchiveCorrupt { entry, reason } => {
                write!(f, "归档损坏 `{}`: {}", entry, reason)
            }
            PackageError::VerifyMismatch { details } => {
                write!(f, "安装后校验失败: {}", details.join("; "))
            }
            PackageError::InvalidManifest { message } => {
                write!(f, "manifest 不合法: {}", message)
            }
            PackageError::Network { url, message } => {
                write!(f, "远端注册表请求失败 {}: {}", url, message)
            }
            PackageError::OfflineUnavailable { source } => {
                write!(f, "离线模式下无法访问注册表/缓存未命中: {}", source)
            }
        }
    }
}

impl std::error::Error for PackageError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            PackageError::Io { source, .. } => Some(source),
            PackageError::ParseManifest { source, .. } => Some(source),
            PackageError::ParseRegistryMeta { source, .. } => Some(source),
            PackageError::VersionParse { source, .. } => Some(source),
            _ => None,
        }
    }
}

impl From<io::Error> for PackageError {
    fn from(source: io::Error) -> Self {
        PackageError::Io {
            context: "未附带上下文".to_string(),
            source,
        }
    }
}
