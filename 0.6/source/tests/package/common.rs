//! 集成测试公共辅助：构造临时注册表 / 项目目录、发布版本、写 manifest。
#![allow(dead_code)]
use mynux_package::{
    PackageMetadata, ProjectManifest, PublishInput, RegistryPublisher, MANIFEST_FILE,
};
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

/// 生成一个进程内唯一的临时目录。
pub fn tmp_dir(label: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let id = std::process::id();
    let dir = std::env::temp_dir().join(format!("mynux-pkg-{}-{}-{}", label, id, nanos));
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// 打开注册表发布器。
pub fn publisher(root: &Path) -> RegistryPublisher {
    RegistryPublisher::new(root).unwrap()
}

/// 发布一个版本。
pub fn publish(
    reg: &RegistryPublisher,
    name: &str,
    version: &str,
    deps: &[(&str, &str)],
    files: &[(&str, &[u8])],
) -> PackageMetadata {
    let mut dep_map = BTreeMap::new();
    for (n, r) in deps {
        dep_map.insert(n.to_string(), r.to_string());
    }
    let input = PublishInput {
        name: name.to_string(),
        version: version.to_string(),
        dependencies: dep_map,
    };
    reg.publish(&input, files).unwrap()
}

/// 在项目目录写入 manifest。
pub fn write_project(dir: &Path, name: &str, version: &str, deps: &[(&str, &str)]) {
    let mut dep_map = BTreeMap::new();
    for (n, r) in deps {
        dep_map.insert(n.to_string(), r.to_string());
    }
    let mut manifest = ProjectManifest::new(name, version);
    manifest.dependencies = dep_map;
    manifest.to_path(&dir.join(MANIFEST_FILE)).unwrap();
}

/// 本地回环 HTTP mock 注册表：把磁盘注册表目录映射成 `http://127.0.0.1:<port>`。
///
/// 仅用于离线测试，不访问外网；按 URL 前缀分发：
/// - `/archive/<file>`：归档文件；
/// - `/index/<name>/<version>.json`：单版本元数据；
/// - `/index/<name>/index.json`：聚合版本元数据数组。
pub struct MockHttpServer {
    pub base: String,
    pub archive_requests: Arc<AtomicUsize>,
}

pub fn spawn_mock_server(registry_dir: &Path) -> MockHttpServer {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let dir = registry_dir.to_path_buf();
    let archive_requests = Arc::new(AtomicUsize::new(0));
    let arch_clone = archive_requests.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            if let Ok(mut stream) = stream {
                let dir = dir.clone();
                let arch = arch_clone.clone();
                std::thread::spawn(move || handle_conn(&mut stream, &dir, &arch));
            }
        }
    });
    MockHttpServer {
        base: format!("http://127.0.0.1:{}", port),
        archive_requests,
    }
}

fn handle_conn(stream: &mut TcpStream, dir: &Path, arch: &AtomicUsize) {
    let mut head = [0u8; 4096];
    let n = stream.read(&mut head).unwrap_or(0);
    let text = String::from_utf8_lossy(&head[..n]);
    let path = text
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .unwrap_or("/")
        .to_string();
    let is_archive = path.starts_with("/archive/");
    if is_archive {
        arch.fetch_add(1, Ordering::Relaxed);
    }
    let body = serve_path(dir, &path);
    let (status, body) = match body {
        Some(b) => (200u16, b),
        None => (404u16, b"not found".to_vec()),
    };
    let status_text = if status == 200 { "OK" } else { "Not Found" };
    let resp = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        status,
        status_text,
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.write_all(&body);
}

fn serve_path(dir: &Path, path: &str) -> Option<Vec<u8>> {
    let rel = path.trim_start_matches('/');
    if let Some(file) = rel.strip_prefix("archive/") {
        return fs::read(dir.join("archive").join(file)).ok();
    }
    if let Some(idx) = rel.strip_prefix("index/") {
        if let Some(name) = idx.strip_suffix("/index.json") {
            let name_dir = dir.join("index").join(name);
            let mut metas: Vec<PackageMetadata> = Vec::new();
            if let Ok(entries) = fs::read_dir(&name_dir) {
                for e in entries.flatten() {
                    let fname = e.file_name().to_string_lossy().to_string();
                    if fname.ends_with(".json") && fname != "index.json" {
                        if let Ok(bytes) = fs::read(e.path()) {
                            if let Ok(m) = serde_json::from_slice::<PackageMetadata>(&bytes) {
                                metas.push(m);
                            }
                        }
                    }
                }
            }
            return Some(serde_json::to_vec_pretty(&metas).unwrap());
        }
        return fs::read(dir.join("index").join(idx)).ok();
    }
    None
}
