//! Mynux 0.5 独立包管理引擎。
//!
//! 本 crate 是与语言运行时、CLI 解耦的纯库实现：
//!
//! - 项目 manifest：`mynux-package.json`（[`manifest::ProjectManifest`]）
//! - 本地目录注册表：索引元数据 + store ZIP 归档（[`registry::LocalRegistry`] /
//!   [`registry::RegistryPublisher`]）
//! - semver 约束解析与最高兼容版本选择、传递依赖、冲突/闭环检测（[`resolve`]）
//! - ZIP 归档 SHA256 完整性、文件级哈希、Zip Slip / 绝对路径 / 父目录穿越 /
//!   符号链接防护（[`archive`]）
//! - 锁文件 `mynux.lock`、可复现安装、安装后校验（[`install::Engine`]）
//!
//! 边界说明：本工作包只交付库 API。`mynux pkg` CLI、模块查找接入、运行时集成
//! 均未实现，不属于本 crate 的完成范围。

pub mod archive;
pub mod cache;
pub mod error;
pub mod http_fetch;
pub mod install;
pub mod lockfile;
pub mod manifest;
pub mod registry;
pub mod resolve;
pub mod version;

pub use error::{PackageError, PackageResult};
pub use install::{
    Engine, InstallReport, PruneReport, VerifyReport, LOCK_FILE, MANIFEST_FILE,
};
pub use lockfile::{LockedPackage, Lockfile};
pub use manifest::{
    is_sha256_hex, is_valid_package_name, validate_module_segments, FileHash, PackageMetadata,
    ProjectManifest,
};
pub use registry::{
    registry_from_spec, LocalRegistry, PublishInput, RegistryPublisher, RegistrySource,
    RemoteFetcher, RemoteRegistry,
};
pub use resolve::{resolve, Resolution};
pub use version::{Version, VersionReq};
pub use cache::PackageCache;
pub use http_fetch::FetchConfig;
