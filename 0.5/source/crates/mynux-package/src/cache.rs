//! 远端归档下载缓存（按归档 SHA256 寻址）。
//!
//! 缓存布局：
//!
//! ```text
//! <cache-dir>/
//!   archives/<sha256>.zip   # 归档字节，文件名即归档整体哈希
//! ```
//!
//! 命中条件：缓存文件存在，且其内容重算 SHA256 与期望哈希一致；不一致视为未命中，
//! 不把损坏/被替换的缓存字节交回安装层。缓存只服务远端下载；本地目录注册表直读磁盘。
//!
//! 目录解析优先级：
//! 1. 环境变量 `MYNUX_CACHE_DIR`；
//! 2. 项目目录下 `.mynux/cache`；
//! 3. 用户主目录下 `.mynux/cache`。

use crate::archive::sha256_hex;
use crate::error::{PackageError, PackageResult};
use std::fs;
use std::path::{Path, PathBuf};

/// 归档缓存句柄。
#[derive(Debug, Clone)]
pub struct PackageCache {
    dir: PathBuf,
}

impl PackageCache {
    /// 解析缓存目录（见模块文档优先级），目录不存在时创建。
    pub fn resolve(project_dir: &Path) -> PackageResult<Self> {
        let dir = if let Some(env_dir) = std::env::var_os("MYNUX_CACHE_DIR") {
            PathBuf::from(env_dir)
        } else {
            // 默认项目内缓存；项目目录不可写时才回退用户主目录。
            let project_cache = project_dir.join(".mynux").join("cache");
            match fs::create_dir_all(&project_cache) {
                Ok(()) => project_cache,
                Err(_) => match home_dir() {
                    Some(home) => home.join(".mynux").join("cache"),
                    None => project_cache,
                },
            }
        };
        fs::create_dir_all(dir.join("archives"))
            .map_err(|e| PackageError::io(format!("创建缓存目录 {}", dir.display()), e))?;
        Ok(PackageCache { dir })
    }

    /// 缓存根目录。
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// 按归档哈希取缓存路径。
    fn archive_path(&self, sha: &str) -> PathBuf {
        self.dir.join("archives").join(format!("{}.zip", sha))
    }

    /// 命中则返回缓存归档字节；未命中 / 哈希不符返回 `None`。
    pub fn get_archive(&self, expected_sha: &str) -> PackageResult<Option<Vec<u8>>> {
        let path = self.archive_path(expected_sha);
        if !path.exists() {
            return Ok(None);
        }
        let bytes = fs::read(&path).map_err(|e| {
            PackageError::io(format!("读取缓存归档 {}", path.display()), e)
        })?;
        let actual = sha256_hex(&bytes);
        if actual != expected_sha {
            // 缓存损坏/被替换：不删除（避免并发竞争），按未命中处理。
            return Ok(None);
        }
        Ok(Some(bytes))
    }

    /// 写入缓存归档；`sha` 为归档整体哈希。
    pub fn put_archive(&self, sha: &str, bytes: &[u8]) -> PackageResult<()> {
        let path = self.archive_path(sha);
        fs::write(&path, bytes)
            .map_err(|e| PackageError::io(format!("写入缓存归档 {}", path.display()), e))?;
        Ok(())
    }
}

/// 取用户主目录（跨平台：`HOME` / `USERPROFILE`）。
fn home_dir() -> Option<PathBuf> {
    if let Some(h) = std::env::var_os("HOME") {
        return Some(PathBuf::from(h));
    }
    if let Some(h) = std::env::var_os("USERPROFILE") {
        return Some(PathBuf::from(h));
    }
    None
}
