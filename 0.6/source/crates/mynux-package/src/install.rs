//! 安装 / 锁定 / 校验 / 修剪引擎门面。
//!
//! 库 API：
//! - [`Engine::install`]：按 manifest 解析依赖、校验归档哈希、提取到 `vendor/`、写锁文件；
//! - [`Engine::install_locked`]：严格按既有锁文件安装，不重新解析；
//! - [`Engine::add`]：向 manifest 追加依赖并执行安装；
//! - [`Engine::remove`]：移除 manifest 依赖并清理对应 vendor 残留与锁条目；
//! - [`Engine::prune`]：清理 manifest 已不再依赖的 vendor 残留与锁条目；
//! - [`Engine::verify`]：依据锁文件复核归档哈希与已安装文件哈希，检出篡改。
//!
//! 本模块只提供库 API；CLI（`mynux pkg ...`）接入见 `mynuxc`。

use crate::archive;
use crate::cache::PackageCache;
use crate::error::{PackageError, PackageResult};
use crate::lockfile::Lockfile;
use crate::manifest::ProjectManifest;
use crate::registry::{registry_from_spec, RegistrySource};
use crate::resolve::resolve;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

/// 项目 manifest 文件名。
pub const MANIFEST_FILE: &str = "mynux-package.json";
/// 锁文件名。
pub const LOCK_FILE: &str = "mynux.lock";

/// 安装结果报告。
#[derive(Debug, Clone)]
pub struct InstallReport {
    /// 已安装包（包名, 版本），按包名排序。
    pub packages: Vec<(String, String)>,
    /// vendor 目录绝对/相对路径。
    pub vendor_dir: PathBuf,
    /// 锁文件路径。
    pub lock_path: PathBuf,
}

/// 校验结果报告。
#[derive(Debug, Clone)]
pub struct VerifyReport {
    /// 复核的包数量。
    pub packages: usize,
    /// 复核的文件数量。
    pub files: usize,
}

/// 修剪结果报告。
#[derive(Debug, Clone, Default)]
pub struct PruneReport {
    /// 因 manifest 移除而被删除 vendor 目录的包名。
    pub removed: Vec<String>,
    /// 锁文件之外被清理的孤儿 vendor 目录名。
    pub orphan_dirs: Vec<String>,
}

/// 包管理引擎：绑定一个注册表来源与一个项目目录。
pub struct Engine {
    source: Box<dyn RegistrySource>,
    project_dir: PathBuf,
    cache: PackageCache,
    offline: bool,
}

impl Engine {
    /// 以本地路径/目录形式的注册表构造引擎（兼容既有 API）。
    pub fn new(registry_dir: &Path, project_dir: &Path) -> PackageResult<Self> {
        Self::from_spec(&registry_dir.to_string_lossy(), project_dir)
    }

    /// 按注册表 spec 构造引擎。
    ///
    /// `spec` 可为本地目录、`file://` 或 `http(s)://`；缓存目录按项目/全局规则解析。
    pub fn from_spec(spec: &str, project_dir: &Path) -> PackageResult<Self> {
        let source = registry_from_spec(spec)?;
        Self::with_source(source, project_dir)
    }

    /// 以显式注册表来源构造引擎（自定义 / 注入镜像与鉴权配置的库级入口）。
    pub fn with_source(source: Box<dyn RegistrySource>, project_dir: &Path) -> PackageResult<Self> {
        let cache = PackageCache::resolve(project_dir)?;
        std::fs::create_dir_all(project_dir)
            .map_err(|e| PackageError::io(format!("创建项目目录 {}", project_dir.display()), e))?;
        Ok(Engine {
            source,
            project_dir: project_dir.to_path_buf(),
            cache,
            offline: false,
        })
    }

    /// 切换离线模式：离线时不从远端注册表下载，仅命中缓存或读取本地来源。
    pub fn set_offline(&mut self, offline: bool) {
        self.offline = offline;
    }

    /// 注入缓存句柄（测试/自定义缓存目录用）。
    pub fn set_cache(&mut self, cache: PackageCache) {
        self.cache = cache;
    }

    /// 项目目录。
    pub fn project_dir(&self) -> &Path {
        &self.project_dir
    }

    /// vendor 目录路径。
    pub fn vendor_dir(&self) -> PathBuf {
        self.project_dir.join("vendor")
    }

    /// 某包版本的安装目录。
    pub fn vendor_package_dir(&self, name: &str, version: &str) -> PathBuf {
        self.vendor_dir().join(name).join(version)
    }

    fn manifest_path(&self) -> PathBuf {
        self.project_dir.join(MANIFEST_FILE)
    }

    fn lock_path(&self) -> PathBuf {
        self.project_dir.join(LOCK_FILE)
    }

    /// 读取项目 manifest。
    pub fn manifest(&self) -> PackageResult<ProjectManifest> {
        ProjectManifest::from_path(&self.manifest_path())
    }

    /// 读取既有锁文件（不存在返回空）。
    pub fn lock(&self) -> PackageResult<Lockfile> {
        Ok(Lockfile::from_path(&self.lock_path())?.unwrap_or_default())
    }

    /// 列出锁文件中已锁定的包。
    pub fn list_packages(&self) -> PackageResult<Vec<crate::lockfile::LockedPackage>> {
        Ok(self.lock()?.packages)
    }

    /// 取归档字节：先命中哈希寻址缓存，未命中再从注册表来源读取；离线模式下
    /// 远端来源未命中缓存即报错。
    fn fetch_archive(&self, meta: &crate::manifest::PackageMetadata) -> PackageResult<Vec<u8>> {
        if let Some(bytes) = self.cache.get_archive(&meta.sha256)? {
            return Ok(bytes);
        }
        if self.offline && is_remote_label(&self.source.source_label()) {
            return Err(PackageError::OfflineUnavailable {
                source: self.source.source_label(),
            });
        }
        let bytes = self.source.archive_bytes(meta)?;
        let actual = archive::sha256_hex(&bytes);
        if actual != meta.sha256 {
            return Err(PackageError::BadArchiveHash {
                name: meta.name.clone(),
                expected: meta.sha256.clone(),
                actual,
            });
        }
        self.cache.put_archive(&meta.sha256, &bytes)?;
        Ok(bytes)
    }

    /// 执行安装：解析 → 归档哈希校验 → 安全提取 → 写锁文件。
    pub fn install(&self) -> PackageResult<InstallReport> {
        let manifest = self.manifest()?;
        let lock = Lockfile::from_path(&self.lock_path())?;
        let resolution = resolve(self.source.as_ref(), &manifest.dependencies, lock.as_ref())?;

        let locked = lock.as_ref().map(|l| l.by_name()).unwrap_or_default();

        let sources: BTreeMap<String, String> = resolution
            .packages
            .iter()
            .map(|m| (m.name.clone(), self.source.source_label()))
            .collect();

        for meta in &resolution.packages {
            let archive_bytes = self.fetch_archive(meta)?;
            let actual_sha = archive::sha256_hex(&archive_bytes);

            // 归档哈希必须与注册表元数据一致。
            if actual_sha != meta.sha256 {
                return Err(PackageError::BadArchiveHash {
                    name: meta.name.clone(),
                    expected: meta.sha256.clone(),
                    actual: actual_sha,
                });
            }
            // 若已有锁文件，归档哈希还必须与锁文件一致（重复安装保持一致）。
            if let Some(existing) = locked.get(&meta.name) {
                if existing.sha256 != actual_sha {
                    return Err(PackageError::BadArchiveHash {
                        name: meta.name.clone(),
                        expected: existing.sha256.clone(),
                        actual: actual_sha,
                    });
                }
            }

            let dest = self.vendor_package_dir(&meta.name, &meta.version);
            archive::extract_archive(&archive_bytes, &dest)?;
        }

        let new_lock = Lockfile::build(&manifest.name, &resolution.packages, &sources);
        new_lock.to_path(&self.lock_path())?;

        let packages = resolution
            .packages
            .iter()
            .map(|p| (p.name.clone(), p.version.clone()))
            .collect();

        Ok(InstallReport {
            packages,
            vendor_dir: self.vendor_dir(),
            lock_path: self.lock_path(),
        })
    }

    /// 严格按既有锁文件安装：不重新解析，锁内每个包必须在注册表存在且哈希一致。
    pub fn install_locked(&self) -> PackageResult<InstallReport> {
        let lock = self.lock()?;
        if lock.packages.is_empty() {
            return Err(PackageError::InvalidManifest {
                message: format!("缺少锁文件 {}，无法按锁定版本安装", LOCK_FILE),
            });
        }
        for locked in &lock.packages {
            let meta = self.source.metadata(&locked.name, &locked.version)?;
            let archive_bytes = self.fetch_archive(&meta)?;
            let actual_sha = archive::sha256_hex(&archive_bytes);
            if actual_sha != locked.sha256 {
                return Err(PackageError::BadArchiveHash {
                    name: locked.name.clone(),
                    expected: locked.sha256.clone(),
                    actual: actual_sha,
                });
            }
            let dest = self.vendor_package_dir(&locked.name, &locked.version);
            archive::extract_archive(&archive_bytes, &dest)?;
        }
        Ok(InstallReport {
            packages: lock
                .packages
                .iter()
                .map(|p| (p.name.clone(), p.version.clone()))
                .collect(),
            vendor_dir: self.vendor_dir(),
            lock_path: self.lock_path(),
        })
    }

    /// 库 API：向 manifest 追加/更新一条依赖并执行安装。
    ///
    /// **事务性**：`add` 先记录原 manifest 内容，把新依赖写进 manifest 供解析器
    /// 看到，然后执行安装；如果安装失败，manifest 立即回滚到原内容。旧实现只要
    /// 安装失败（例如包名在 registry 里不存在）就把这条幽灵依赖永久留在
    /// manifest 里，之后**任何** `pkg add`/`pkg install` 都会因它而失败，用户只能
    /// 手工编辑 JSON 才能恢复。
    pub fn add(&self, name: &str, requirement: &str) -> PackageResult<InstallReport> {
        let manifest_path = self.manifest_path();
        // 原文件内容（可能不存在：新工程还没有 manifest）。
        let original = fs::read(&manifest_path).ok();

        let mut manifest = self.manifest()?;
        manifest.add_dependency(name, requirement);
        manifest.to_path(&manifest_path)?;

        match self.install() {
            Ok(report) => Ok(report),
            Err(e) => {
                // 回滚：把 manifest 恢复成调用前的样子，不留下半条依赖。
                let rollback = match &original {
                    Some(bytes) => fs::write(&manifest_path, bytes),
                    // 之前没有 manifest：删除本次新建的文件。
                    None => match fs::remove_file(&manifest_path) {
                        Ok(()) => Ok(()),
                        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
                        Err(err) => Err(err),
                    },
                };
                if let Err(err) = rollback {
                    // 回滚失败时明确告知，避免用户以为清单是干净的。
                    return Err(PackageError::io(
                        format!(
                            "安装失败且无法回滚 {}（请手工删除其中的 '{}'）；原始错误：{}",
                            manifest_path.display(),
                            name,
                            e
                        ),
                        err,
                    ));
                }
                Err(e)
            }
        }
    }

    /// 移除一条依赖：从 manifest 删除，清理 `vendor/<name>` 目录与对应锁条目。
    pub fn remove(&self, name: &str) -> PackageResult<()> {
        let mut manifest = self.manifest()?;
        if !manifest.dependencies.contains_key(name) {
            return Err(PackageError::MissingPackage {
                name: name.to_string(),
                requirement: "manifest 中不存在该依赖".to_string(),
            });
        }
        manifest.dependencies.remove(name);
        manifest.to_path(&self.manifest_path())?;

        let vendor_dir = self.vendor_dir().join(name);
        if vendor_dir.exists() {
            fs::remove_dir_all(&vendor_dir).map_err(|e| {
                PackageError::io(format!("删除 vendor 目录 {}", vendor_dir.display()), e)
            })?;
        }

        let mut lock = self.lock()?;
        lock.packages.retain(|p| p.name != name);
        lock.to_path(&self.lock_path())?;
        Ok(())
    }

    /// 计算从 manifest 直接依赖出发、沿锁文件依赖边可达的包名集合（传递闭包）。
    ///
    /// 被保留包的传递依赖一定落在可达集合内；不可达包才允许被修剪。
    fn reachable_packages(
        &self,
        manifest: &ProjectManifest,
        lock: &crate::lockfile::Lockfile,
    ) -> BTreeSet<String> {
        let by_name: BTreeMap<&str, &crate::lockfile::LockedPackage> =
            lock.packages.iter().map(|p| (p.name.as_str(), p)).collect();

        let mut reachable: BTreeSet<String> = BTreeSet::new();
        let mut stack: Vec<String> = manifest.dependencies.keys().cloned().collect();
        while let Some(name) = stack.pop() {
            if !reachable.insert(name.clone()) {
                continue;
            }
            if let Some(pkg) = by_name.get(name.as_str()) {
                for dep in pkg.dependencies.keys() {
                    stack.push(dep.clone());
                }
            }
        }
        reachable
    }

    /// 修剪：删除 manifest 已不再可达的 vendor 包目录与锁条目，以及锁外孤儿 vendor 目录。
    ///
    /// 可达性以 manifest 直接依赖为根，沿锁文件内记录的依赖边做传递闭包；
    /// 被其他保留包共享引用的传递依赖不会被误删。删除前先算定保留集合，
    /// 仅对不可达包目录执行删除；删除失败直接返回错误，不静默吞掉。
    pub fn prune(&self) -> PackageResult<PruneReport> {
        let manifest = self.manifest()?;
        let mut lock = self.lock()?;

        let reachable = self.reachable_packages(&manifest, &lock);

        // 先算定不可达集合，再逐目录删除；保留集合内的包目录零触碰。
        let unreachable: Vec<crate::lockfile::LockedPackage> = lock
            .packages
            .iter()
            .filter(|p| !reachable.contains(&p.name))
            .cloned()
            .collect();
        let removed: Vec<String> = unreachable.iter().map(|p| p.name.clone()).collect();

        for locked in &unreachable {
            let dir = self.vendor_dir().join(&locked.name);
            if dir.exists() {
                fs::remove_dir_all(&dir).map_err(|e| {
                    PackageError::io(format!("修剪删除 vendor 目录 {}", dir.display()), e)
                })?;
            }
        }

        lock.packages.retain(|p| reachable.contains(&p.name));

        let mut orphan_dirs: Vec<String> = Vec::new();
        if let Ok(entries) = fs::read_dir(self.vendor_dir()) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    let name = entry.file_name().to_string_lossy().to_string();
                    if !lock.packages.iter().any(|p| p.name == name) {
                        fs::remove_dir_all(&path).map_err(|e| {
                            PackageError::io(format!("清理孤儿 vendor 目录 {}", path.display()), e)
                        })?;
                        orphan_dirs.push(name);
                    }
                }
            }
        }

        lock.to_path(&self.lock_path())?;
        Ok(PruneReport {
            removed,
            orphan_dirs,
        })
    }

    /// 依据锁文件复核已安装内容：归档哈希、文件哈希、文件存在性。
    ///
    /// 任一不一致即返回 `VerifyMismatch`，明细见错误信息。
    pub fn verify(&self) -> PackageResult<VerifyReport> {
        let manifest = self.manifest()?;
        let lock = Lockfile::from_path(&self.lock_path())?.ok_or_else(|| {
            PackageError::InvalidManifest {
                message: format!("缺少锁文件 {}，无法校验", LOCK_FILE),
            }
        })?;

        let mut details: Vec<String> = Vec::new();
        let mut checked_files = 0usize;
        let lock_map = lock.by_name();

        // 1) 锁内每个包：注册表归档哈希、安装文件哈希逐项复核。
        for locked in &lock.packages {
            // 注册表元数据必须存在且归档哈希与锁一致。
            match self.source.metadata(&locked.name, &locked.version) {
                Ok(meta) => {
                    if meta.sha256 != locked.sha256 {
                        details.push(format!(
                            "包 `{}` 注册表归档哈希与锁文件不一致：锁 {}，元数据 {}",
                            locked.name, locked.sha256, meta.sha256
                        ));
                    }
                    match self.source.archive_bytes(&meta) {
                        Ok(bytes) => {
                            let actual = archive::sha256_hex(&bytes);
                            if actual != locked.sha256 {
                                details.push(format!(
                                    "包 `{}` 归档已被篡改：锁 {}，实际 {}",
                                    locked.name, locked.sha256, actual
                                ));
                            }
                        }
                        Err(e) => details.push(format!("包 `{}` 归档读取失败: {}", locked.name, e)),
                    }
                }
                Err(e) => details.push(format!("包 `{}` 注册表元数据缺失: {}", locked.name, e)),
            }

            // 安装目录内文件逐项复核 + 孤儿文件检测。
            let base = self.vendor_package_dir(&locked.name, &locked.version);
            let expected: BTreeSet<&str> = locked.files.iter().map(|f| f.path.as_str()).collect();
            for file in &locked.files {
                checked_files += 1;
                let target = base.join(&file.path);
                if !target.exists() {
                    details.push(format!("缺少已安装文件 `{}`", target.display()));
                    continue;
                }
                let bytes = match fs::read(&target) {
                    Ok(b) => b,
                    Err(e) => {
                        details.push(format!("读取文件 `{}` 失败: {}", target.display(), e));
                        continue;
                    }
                };
                let actual = archive::sha256_hex(&bytes);
                if actual != file.sha256 {
                    details.push(format!(
                        "文件 `{}` 哈希不一致：期望 {}，实际 {}",
                        target.display(),
                        file.sha256,
                        actual
                    ));
                }
            }
            // 锁文件未登记但实际存在的文件，记为孤儿文件。
            for actual in walk_files(&base) {
                let rel = actual
                    .strip_prefix(&base)
                    .map(|p| {
                        p.components()
                            .map(|c| c.as_os_str().to_string_lossy())
                            .collect::<Vec<_>>()
                            .join("/")
                    })
                    .unwrap_or_else(|_| actual.to_string_lossy().to_string());
                if !expected.contains(rel.as_str()) {
                    details.push(format!("孤儿文件（未登记于锁文件）`{}`", actual.display()));
                }
            }
        }

        // vendor 根下未登记的包目录。
        if let Ok(vendor_entries) = fs::read_dir(self.vendor_dir()) {
            for entry in vendor_entries.flatten() {
                let dir_name = entry.file_name().to_string_lossy().to_string();
                if entry.path().is_dir() && !lock_map.contains_key(&dir_name) {
                    details.push(format!("vendor 存在未登记包目录 `{}`", dir_name));
                }
            }
        }

        // 2) manifest 依赖必须全部被锁文件覆盖。
        for dep in manifest.dependencies.keys() {
            if !lock_map.contains_key(dep) {
                details.push(format!("manifest 依赖 `{}` 未被锁文件覆盖", dep));
            }
        }

        if !details.is_empty() {
            return Err(PackageError::VerifyMismatch { details });
        }

        Ok(VerifyReport {
            packages: lock.packages.len(),
            files: checked_files,
        })
    }
}

/// 判断来源标识是否为远端 HTTP(S)。
fn is_remote_label(label: &str) -> bool {
    label.starts_with("http://") || label.starts_with("https://")
}

/// 递归收集目录下全部普通文件。
fn walk_files(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut stack: Vec<PathBuf> = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        if let Ok(entries) = fs::read_dir(&d) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    out.push(path);
                }
            }
        }
    }
    out
}
