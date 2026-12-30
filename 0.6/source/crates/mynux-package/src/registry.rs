//! 本地目录注册表：版本元数据索引与归档存储。
//!
//! 目录布局：
//!
//! ```text
//! <registry-root>/
//!   index/<name>/<version>.json   # 版本元数据
//!   archive/<name>-<version>.zip # 归档（store ZIP）
//! ```
//!
//! `RegistryPublisher` 提供真实的发布/构造注册表 API；`LocalRegistry` 提供解析与
//! 安装阶段使用的只读查询 API。

use crate::archive::{self, ArchiveEntry};
use crate::error::{PackageError, PackageResult};
use crate::manifest::FileHash;
use crate::manifest::PackageMetadata;
use crate::version::parse_version;
use serde::Serialize;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// 注册表来源抽象：本地目录、`file://`、`http(s)://` 只读注册表共用同一接口。
///
/// 实现方负责把“按包名/版本取元数据、取归档字节”的差异屏蔽掉；解析与安装层
/// 只依赖本 trait，不关心归档来自磁盘还是远端。
pub trait RegistrySource: Send + Sync + std::fmt::Debug {
    /// 列出某包全部已发布版本（按语义化版本升序）。
    fn list_versions(&self, name: &str) -> PackageResult<Vec<PackageMetadata>>;

    /// 读取指定包 + 版本的元数据；不存在时返回 `MissingPackage`。
    fn metadata(&self, name: &str, version: &str) -> PackageResult<PackageMetadata>;

    /// 读取归档字节（哈希校验由安装/校验层完成）。
    fn archive_bytes(&self, meta: &PackageMetadata) -> PackageResult<Vec<u8>>;

    /// 来源标识（写入锁文件，用于跨注册表复现与诊断）。
    fn source_label(&self) -> String;
}

/// 按 spec 构造注册表来源。
///
/// 支持：
/// - 本地目录路径（绝对或相对）；
/// - `file://` 指向本地目录；
/// - `http://` / `https://` 远端只读注册表。
///
/// 本地目录是否存在延迟到首次读取元数据/归档时判定；`list`/`verify`/`remove`/
/// `prune` 等不依赖注册表可达性的子命令不会因目录缺失而在构造阶段失败。
pub fn registry_from_spec(spec: &str) -> PackageResult<Box<dyn RegistrySource>> {
    let trimmed = spec.trim();
    if let Some(rest) = trimmed.strip_prefix("file://") {
        let path = PathBuf::from(normalize_file_spec_path(rest));
        Ok(Box::new(LocalRegistry::new_unchecked(path)))
    } else if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        Ok(Box::new(RemoteRegistry::new(trimmed)))
    } else {
        let path = PathBuf::from(trimmed);
        Ok(Box::new(LocalRegistry::new_unchecked(path)))
    }
}

fn normalize_file_spec_path(raw: &str) -> String {
    #[cfg(windows)]
    {
        return raw.strip_prefix(r"\\?\").unwrap_or(raw).to_string();
    }
    #[cfg(not(windows))]
    {
        raw.to_string()
    }
}

/// 发布一个版本所需的输入（不含归档字节内容）。
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct PublishInput {
    pub name: String,
    pub version: String,
    pub dependencies: BTreeMap<String, String>,
}

impl PublishInput {
    pub fn new(name: impl Into<String>, version: impl Into<String>) -> Self {
        PublishInput {
            name: name.into(),
            version: version.into(),
            dependencies: BTreeMap::new(),
        }
    }
}

/// 注册表构造 / 发布器（写入侧 API）。
pub struct RegistryPublisher {
    root: std::path::PathBuf,
}

impl RegistryPublisher {
    /// 在 `root` 处准备注册表目录（不存在则创建）。
    pub fn new(root: &Path) -> PackageResult<Self> {
        fs::create_dir_all(root)
            .map_err(|e| PackageError::io(format!("创建注册表根 {}", root.display()), e))?;
        fs::create_dir_all(root.join("index"))
            .map_err(|e| PackageError::io("创建 index 目录", e))?;
        fs::create_dir_all(root.join("archive"))
            .map_err(|e| PackageError::io("创建 archive 目录", e))?;
        Ok(RegistryPublisher {
            root: root.to_path_buf(),
        })
    }

    /// 发布一个版本：构造归档、计算哈希、写入索引与归档。
    ///
    /// `files` 元素为 `(归档内相对路径, 文件内容)`。归档内还会自动写入一份
    /// `package.json` 自描述清单。
    pub fn publish(
        &self,
        input: &PublishInput,
        files: &[(&str, &[u8])],
    ) -> PackageResult<PackageMetadata> {
        // 先校验版本号可解析。
        parse_version(&input.version)?;

        let mut entries: Vec<ArchiveEntry> = Vec::with_capacity(files.len() + 1);

        // 归档内自描述清单
        let self_describe = serde_json::to_string_pretty(&serde_json::json!({
            "name": input.name,
            "version": input.version,
            "dependencies": input.dependencies,
        }))
        .map_err(|e| PackageError::InvalidManifest {
            message: format!("序列化归档内 package.json 失败: {e}"),
        })?;
        entries.push(ArchiveEntry::file(
            "package.json",
            self_describe.as_bytes().to_vec(),
        ));

        for (path, bytes) in files {
            entries.push(ArchiveEntry::file(*path, bytes.to_vec()));
        }

        let archive_bytes = archive::build_archive(&entries);
        let archive_sha = archive::sha256_hex(&archive_bytes);
        let files_hash: Vec<FileHash> = archive::archive_file_hashes(&archive_bytes)?;

        let archive_name = format!("{}-{}.zip", input.name, input.version);
        let meta = PackageMetadata {
            name: input.name.clone(),
            version: input.version.clone(),
            dependencies: input.dependencies.clone(),
            archive: archive_name.clone(),
            sha256: archive_sha,
            files: files_hash,
        };
        meta.validate()?;

        // 写归档
        let archive_path = self.root.join("archive").join(&archive_name);
        fs::write(&archive_path, &archive_bytes)
            .map_err(|e| PackageError::io(format!("写入归档 {}", archive_path.display()), e))?;

        // 写索引
        let index_dir = self.root.join("index").join(&input.name);
        fs::create_dir_all(&index_dir)
            .map_err(|e| PackageError::io(format!("创建索引目录 {}", index_dir.display()), e))?;
        let index_path = index_dir.join(format!("{}.json", input.version));
        let index_text =
            serde_json::to_string_pretty(&meta).map_err(|e| PackageError::InvalidManifest {
                message: format!("序列化索引 JSON 失败: {e}"),
            })?;
        fs::write(&index_path, index_text)
            .map_err(|e| PackageError::io(format!("写入索引 {}", index_path.display()), e))?;

        Ok(meta)
    }
}

/// 注册表只读句柄（解析 / 安装 / 校验阶段使用）。
#[derive(Debug)]
pub struct LocalRegistry {
    root: std::path::PathBuf,
}

impl LocalRegistry {
    /// 打开已有注册表目录。
    pub fn open(root: &Path) -> PackageResult<Self> {
        if !root.exists() {
            return Err(PackageError::InvalidManifest {
                message: format!("注册表目录不存在: {}", root.display()),
            });
        }
        Ok(LocalRegistry {
            root: root.to_path_buf(),
        })
    }

    /// 不做存在性检查地构造本地注册表；存在性延迟到首次读取。
    pub fn new_unchecked(root: PathBuf) -> Self {
        LocalRegistry { root }
    }

    /// 注册表根目录。
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// 列出某包全部已发布版本（按语义化版本升序）。
    pub fn list_versions(&self, name: &str) -> PackageResult<Vec<PackageMetadata>> {
        let index_dir = self.root.join("index").join(name);
        let mut metas: Vec<PackageMetadata> = Vec::new();
        if !index_dir.exists() {
            return Ok(metas);
        }
        for entry in fs::read_dir(&index_dir)
            .map_err(|e| PackageError::io(format!("读取索引目录 {}", index_dir.display()), e))?
        {
            let entry = entry.map_err(|e| PackageError::io("读取索引条目", e))?;
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            let meta = self.read_metadata(&path)?;
            metas.push(meta);
        }
        metas.sort_by(|a, b| {
            let va = parse_version(&a.version).unwrap_or_else(|_| semver::Version::new(0, 0, 0));
            let vb = parse_version(&b.version).unwrap_or_else(|_| semver::Version::new(0, 0, 0));
            va.cmp(&vb)
        });
        Ok(metas)
    }

    /// 读取指定包 + 版本的元数据；不存在则 MissingPackage。
    pub fn metadata(&self, name: &str, version: &str) -> PackageResult<PackageMetadata> {
        let path = self
            .root
            .join("index")
            .join(name)
            .join(format!("{}.json", version));
        if !path.exists() {
            return Err(PackageError::MissingPackage {
                name: name.to_string(),
                requirement: version.to_string(),
            });
        }
        self.read_metadata(&path)
    }

    /// 读取归档字节（尚未做哈希校验，校验由安装/校验层完成）。
    ///
    /// 元数据中的 `archive` 字段先做路径净化：拒绝绝对路径、盘符、UNC、`..` 与子目录。
    pub fn archive_bytes(&self, meta: &PackageMetadata) -> PackageResult<Vec<u8>> {
        archive::validate_archive_file_name(&meta.archive)?;
        let path = self.root.join("archive").join(&meta.archive);
        fs::read(&path).map_err(|e| PackageError::io(format!("读取归档 {}", path.display()), e))
    }

    fn read_metadata(&self, path: &Path) -> PackageResult<PackageMetadata> {
        let text = fs::read_to_string(path)
            .map_err(|e| PackageError::io(format!("读取元数据 {}", path.display()), e))?;
        let meta: PackageMetadata =
            serde_json::from_str(&text).map_err(|source| PackageError::ParseRegistryMeta {
                path: path.display().to_string(),
                source,
            })?;
        meta.validate()?;
        Ok(meta)
    }
}

impl RegistrySource for LocalRegistry {
    fn list_versions(&self, name: &str) -> PackageResult<Vec<PackageMetadata>> {
        LocalRegistry::list_versions(self, name)
    }

    fn metadata(&self, name: &str, version: &str) -> PackageResult<PackageMetadata> {
        LocalRegistry::metadata(self, name, version)
    }

    fn archive_bytes(&self, meta: &PackageMetadata) -> PackageResult<Vec<u8>> {
        LocalRegistry::archive_bytes(self, meta)
    }

    fn source_label(&self) -> String {
        let path = self
            .root
            .canonicalize()
            .unwrap_or_else(|_| self.root.clone());
        file_url(&path)
    }
}

fn file_url(path: &Path) -> String {
    let raw = path.to_string_lossy();
    #[cfg(windows)]
    {
        let raw = raw.strip_prefix(r"\\?\").unwrap_or(&raw).replace('\\', "/");
        if raw.starts_with('/') {
            format!("file://{}", raw)
        } else {
            format!("file:///{}", raw)
        }
    }
    #[cfg(not(windows))]
    {
        format!("file://{}", raw)
    }
}

/// 远端只读注册表：经 HTTP(S) 拉取索引元数据与归档。
///
/// 远端布局（与本地目录注册表同构）：
///
/// ```text
/// <base>/index/<name>/index.json          # 版本元数据数组
/// <base>/index/<name>/<version>.json      # 单版本元数据
/// <base>/archive/<name>-<version>.zip     # store ZIP 归档
/// ```
///
/// 下载只做只读 GET；归档整体 SHA256 与文件级哈希仍由安装/校验层复核。
/// 主注册表不可用（传输错误 / 5xx）时按配置镜像列表顺序回退。
#[derive(Debug, Clone)]
pub struct RemoteRegistry {
    bases: Vec<String>,
    fetcher: RemoteFetcher,
}

impl RemoteRegistry {
    /// 以远端基础 URL 构造注册表；配置（镜像 / 令牌 / 超时）从环境变量读取。
    pub fn new(base: &str) -> Self {
        Self::with_config(base, crate::http_fetch::FetchConfig::from_env())
    }

    /// 以显式下载配置构造注册表。
    pub fn with_config(base: &str, config: crate::http_fetch::FetchConfig) -> Self {
        let primary = base.trim_end_matches('/').to_string();
        let mirrors = config.mirrors.clone();
        let mut bases = vec![primary];
        bases.extend(mirrors);
        RemoteRegistry {
            bases,
            fetcher: RemoteFetcher::with_config(config),
        }
    }

    /// 注册表来源标签（首个主 base；镜像列表不写入 provenance）。
    pub fn primary(&self) -> &str {
        self.bases.first().map(|s| s.as_str()).unwrap_or("")
    }

    fn get_json<T: serde::de::DeserializeOwned>(&self, rel: &str) -> PackageResult<T> {
        let bytes = self.fetcher.fetch(self.primary(), rel)?;
        serde_json::from_slice::<T>(&bytes).map_err(|source| PackageError::ParseRegistryMeta {
            path: rel.to_string(),
            source,
        })
    }
}

impl RegistrySource for RemoteRegistry {
    fn list_versions(&self, name: &str) -> PackageResult<Vec<PackageMetadata>> {
        let rel = format!("index/{}/index.json", name);
        let metas: Vec<PackageMetadata> = self.get_json(&rel)?;
        let mut metas = metas;
        metas.sort_by(|a, b| {
            let va = parse_version(&a.version).unwrap_or_else(|_| semver::Version::new(0, 0, 0));
            let vb = parse_version(&b.version).unwrap_or_else(|_| semver::Version::new(0, 0, 0));
            va.cmp(&vb)
        });
        for m in &metas {
            m.validate()?;
        }
        Ok(metas)
    }

    fn metadata(&self, name: &str, version: &str) -> PackageResult<PackageMetadata> {
        let rel = format!("index/{}/{}.json", name, version);
        let meta: PackageMetadata = self.get_json(&rel)?;
        if meta.name != *name || meta.version != *version {
            return Err(PackageError::InvalidManifest {
                message: format!(
                    "远端元数据与请求不一致: 请求 {}/{}，返回 {}/{}",
                    name, version, meta.name, meta.version
                ),
            });
        }
        meta.validate()?;
        Ok(meta)
    }

    fn archive_bytes(&self, meta: &PackageMetadata) -> PackageResult<Vec<u8>> {
        archive::validate_archive_file_name(&meta.archive)?;
        let rel = format!("archive/{}", meta.archive);
        self.fetcher.fetch(self.primary(), &rel)
    }

    fn source_label(&self) -> String {
        self.primary().to_string()
    }
}

/// 远端注册表字节下载器（std 最小 HTTP/1.1 GET，见 [`crate::http_fetch`]）。
///
/// 该类型只做错误归一化；传输层不依赖第三方 crate。待 `mynux-crawl` 稳定后，
/// 可在不改 `RegistrySource` 接口的前提下把下载器换回 crawl 传输。
#[derive(Debug, Default, Clone)]
pub struct RemoteFetcher {
    inner: crate::http_fetch::RemoteFetcher,
}

impl RemoteFetcher {
    pub fn new() -> Self {
        RemoteFetcher {
            inner: crate::http_fetch::RemoteFetcher::new(),
        }
    }

    pub fn with_config(config: crate::http_fetch::FetchConfig) -> Self {
        RemoteFetcher {
            inner: crate::http_fetch::RemoteFetcher::with_config(config),
        }
    }

    /// GET 一个 URL，返回响应体字节；非 2xx 或传输错误归一化为 `PackageError::Network`。
    pub fn get(&self, url: &str) -> PackageResult<Vec<u8>> {
        self.inner.get(url)
    }

    /// 主 base 失败后按镜像顺序回退的下载（`base + rel`）。
    pub fn fetch(&self, base: &str, rel: &str) -> PackageResult<Vec<u8>> {
        self.inner.fetch(base, rel)
    }
}
