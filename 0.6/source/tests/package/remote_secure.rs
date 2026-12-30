//! 远端注册表安全下载集成测试（全部本地回环 mock，不联网）。
//!
//! 覆盖：鉴权 header 发送、401 不泄露令牌、503 镜像回退、篡改归档拒绝且无半成品
//! vendor/lock、`file://` 重定向拒绝、跨域重定向剥离 Authorization、响应体上限、
//! 令牌不落入锁文件 / 诊断。
mod common;

use common::*;
use mynux_package::{
    Engine, FetchConfig, Lockfile, PackageError, PackageMetadata, RegistrySource, RemoteRegistry,
    LOCK_FILE,
};
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

const SECRET_TOKEN: &str = "test-secret-token-7f3a91c2";

#[derive(Default)]
struct MockState {
    auth: Arc<Mutex<Option<String>>>,
    status: Arc<Mutex<Option<u16>>>,
    redirect: Arc<Mutex<Option<String>>>,
    big_body: Arc<Mutex<bool>>,
    archive_hits: Arc<AtomicUsize>,
    index_hits: Arc<AtomicUsize>,
}

struct SecureMock {
    base: String,
    state: Arc<MockState>,
}

impl SecureMock {
    fn spawn(dir: &PathBuf) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(MockState::default());
        let dir_worker = dir.clone();
        let state_clone = state.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                if let Ok(mut stream) = stream {
                    let dir = dir_worker.clone();
                    let st = state_clone.clone();
                    std::thread::spawn(move || handle_conn(&mut stream, &dir, &st));
                }
            }
        });
        SecureMock {
            base: format!("http://127.0.0.1:{}", port),
            state,
        }
    }

    fn set_status(&self, code: Option<u16>) {
        *self.state.status.lock().unwrap() = code;
    }

    fn set_redirect(&self, loc: Option<&str>) {
        *self.state.redirect.lock().unwrap() = loc.map(|s| s.to_string());
    }

    fn last_auth(&self) -> Option<String> {
        self.state.auth.lock().unwrap().clone()
    }

    fn archive_hits(&self) -> usize {
        self.state.archive_hits.load(Ordering::Relaxed)
    }
}

fn handle_conn(stream: &mut TcpStream, dir: &Path, st: &Arc<MockState>) {
    let mut head = [0u8; 8192];
    let mut buf = Vec::new();
    while buf.len() < 8192 {
        let n_read = match stream.read(&mut head) {
            Ok(n) => n,
            Err(_) => return,
        };
        if n_read == 0 {
            break;
        }
        buf.extend_from_slice(&head[..n_read]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    let text = String::from_utf8_lossy(&buf).into_owned();
    let mut lines = text.lines();
    let first = lines.next().unwrap_or("");
    let path = first.split_whitespace().nth(1).unwrap_or("/").to_string();
    let mut auth: Option<String> = None;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("authorization") {
                auth = Some(v.trim().to_string());
            }
        }
    }
    *st.auth.lock().unwrap() = auth;

    let redirect = st.redirect.lock().unwrap().clone();
    let status = *st.status.lock().unwrap();
    let big = *st.big_body.lock().unwrap();

    let body: Vec<u8>;
    let mut out_status: u16 = 200;
    let mut location: Option<String> = None;

    if let Some(loc) = redirect {
        out_status = 302;
        location = Some(loc);
        body = Vec::new();
    } else if let Some(code) = status {
        out_status = code;
        body = Vec::new();
    } else if path.starts_with("/archive/") {
        st.archive_hits.fetch_add(1, Ordering::Relaxed);
        body = serve_path(dir, &path).unwrap_or_default();
    } else {
        st.index_hits.fetch_add(1, Ordering::Relaxed);
        body = serve_path(dir, &path).unwrap_or_default();
    }

    let declared_len = if big {
        "999999999"
    } else {
        &body.len().to_string()
    };
    let mut resp = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n",
        out_status,
        if out_status == 200 { "OK" } else { "ERR" },
        declared_len
    );
    if let Some(loc) = location {
        resp.push_str(&format!("Location: {}\r\n", loc));
    }
    resp.push_str("\r\n");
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

fn fresh_registry(root: &PathBuf) -> PathBuf {
    let reg = publisher(&root.join("registry"));
    publish(
        &reg,
        "b",
        "0.9.1",
        &[],
        &[("lib/b.mynux", b"source-b-0.9.1")],
    );
    publish(
        &reg,
        "a",
        "1.0.0",
        &[("b", "^0.9.0")],
        &[("lib/a.mynux", b"source-a-1.0.0")],
    );
    root.join("registry")
}

#[test]
fn auth_header_is_sent_to_configured_registry() {
    let root = tmp_dir("secure-auth");
    let reg_dir = fresh_registry(&root);
    let mock = SecureMock::spawn(&reg_dir);

    let cfg = FetchConfig {
        auth_token: Some(SECRET_TOKEN.to_string()),
        ..Default::default()
    };
    let source = Box::new(RemoteRegistry::with_config(&mock.base, cfg));
    let project = root.join("project");
    write_project(&project, "my-app", "0.1.0", &[("a", "^1.0.0")]);
    let engine = Engine::with_source(source, &project).unwrap();
    engine.install().unwrap();

    assert_eq!(
        mock.last_auth().as_deref(),
        Some(format!("Bearer {}", SECRET_TOKEN)).as_deref()
    );
}

#[test]
fn rejected_auth_error_does_not_echo_token() {
    let root = tmp_dir("secure-401");
    let reg_dir = fresh_registry(&root);
    let mock = SecureMock::spawn(&reg_dir);
    mock.set_status(Some(401));

    let cfg = FetchConfig {
        auth_token: Some(SECRET_TOKEN.to_string()),
        ..Default::default()
    };
    let source = Box::new(RemoteRegistry::with_config(&mock.base, cfg));
    let project = root.join("project");
    write_project(&project, "my-app", "0.1.0", &[("a", "^1.0.0")]);
    let engine = Engine::with_source(source, &project).unwrap();

    let err = engine.install().unwrap_err();
    let msg = format!("{}", err);
    assert!(!msg.contains(SECRET_TOKEN), "错误消息不得携带令牌: {}", msg);
    // 请求头确实发出了令牌（鉴权由服务端拒绝，而非客户端漏发）。
    assert_eq!(
        mock.last_auth().as_deref(),
        Some(format!("Bearer {}", SECRET_TOKEN)).as_deref()
    );
}

#[test]
fn mirror_fallback_after_primary_503() {
    let root = tmp_dir("secure-mirror");
    let reg_dir = fresh_registry(&root);
    let primary = SecureMock::spawn(&reg_dir);
    let mirror = SecureMock::spawn(&reg_dir);
    // 主来源对归档返回 503；索引仍正常。
    *primary.state.status.lock().unwrap() = Some(503);

    let cfg = FetchConfig {
        mirrors: vec![mirror.base.clone()],
        ..Default::default()
    };
    let source = Box::new(RemoteRegistry::with_config(&primary.base, cfg));
    let project = root.join("project");
    write_project(&project, "my-app", "0.1.0", &[("a", "^1.0.0")]);
    let engine = Engine::with_source(source, &project).unwrap();
    let report = engine.install().unwrap();

    assert_eq!(report.packages.len(), 2);
    assert!(mirror.archive_hits() > 0, "归档应从镜像取回");
    engine.verify().unwrap();
}

#[test]
fn tampered_archive_rejects_without_half_install() {
    let root = tmp_dir("secure-tamper-rollback");
    let reg_dir = fresh_registry(&root);
    let mock = SecureMock::spawn(&reg_dir);

    // 远端归档被替换成坏数据（元数据哈希仍是原值）。
    fs::write(reg_dir.join("archive/a-1.0.0.zip"), b"not a real archive").unwrap();

    let source = Box::new(RemoteRegistry::with_config(
        &mock.base,
        FetchConfig::default(),
    ));
    let project = root.join("project");
    write_project(&project, "my-app", "0.1.0", &[("a", "^1.0.0")]);
    let engine = Engine::with_source(source, &project).unwrap();

    let err = engine.install().unwrap_err();
    assert!(matches!(err, PackageError::BadArchiveHash { name, .. } if name == "a"));

    // 不得留下半成品 vendor 目录或锁文件。
    assert!(!project.join("vendor/a").exists(), "vendor/a 不应落盘");
    assert!(!project.join(LOCK_FILE).exists(), "失败安装不应写锁文件");
    let vendor = project.join("vendor");
    if let Ok(entries) = fs::read_dir(&vendor) {
        assert!(entries.count() == 0, "vendor 目录应为空: {:?}", vendor);
    }
}

#[test]
fn redirect_to_file_scheme_is_rejected() {
    let root = tmp_dir("secure-redirect-file");
    let reg_dir = fresh_registry(&root);
    let mock = SecureMock::spawn(&reg_dir);
    mock.set_redirect(Some("file:///etc/passwd"));

    let source = Box::new(RemoteRegistry::with_config(
        &mock.base,
        FetchConfig::default(),
    ));
    let rel = "index/a/1.0.0.json";
    let err = source.metadata("a", "1.0.0").unwrap_err();
    let msg = format!("{}", err);
    assert!(
        msg.contains("非 http(s)") || msg.contains("scheme"),
        "{}",
        msg
    );
    assert!(!rel.is_empty());
}

#[test]
fn cross_origin_redirect_strips_authorization() {
    let root = tmp_dir("secure-redirect-auth");
    let reg_dir = fresh_registry(&root);
    let primary = SecureMock::spawn(&reg_dir);
    let mirror = SecureMock::spawn(&reg_dir);
    // 主来源 302 到镜像（跨端口 = 跨域）。
    primary.set_redirect(Some(&format!("{}/index/a/1.0.0.json", mirror.base)));

    let cfg = FetchConfig {
        auth_token: Some(SECRET_TOKEN.to_string()),
        mirrors: vec![],
        ..Default::default()
    };
    let source = Box::new(RemoteRegistry::with_config(&primary.base, cfg));
    let meta = source.metadata("a", "1.0.0").unwrap();
    assert_eq!(meta.name, "a");

    // 镜像侧不应收到 Authorization 头。
    assert!(mirror.last_auth().is_none(), "跨域重定向不得携带令牌");
}

#[test]
fn oversized_body_is_rejected() {
    let root = tmp_dir("secure-body-cap");
    let reg_dir = fresh_registry(&root);
    let mock = SecureMock::spawn(&reg_dir);
    *mock.state.big_body.lock().unwrap() = true;

    let cfg = FetchConfig {
        max_body_bytes: 1024,
        ..Default::default()
    };
    let source = Box::new(RemoteRegistry::with_config(&mock.base, cfg));
    let err = source.metadata("a", "1.0.0").unwrap_err();
    let msg = format!("{}", err);
    assert!(msg.contains("上限"), "{}", msg);
}

#[test]
fn token_not_recorded_in_lockfile() {
    let root = tmp_dir("secure-lock-no-token");
    let reg_dir = fresh_registry(&root);
    let mock = SecureMock::spawn(&reg_dir);

    let cfg = FetchConfig {
        auth_token: Some(SECRET_TOKEN.to_string()),
        ..Default::default()
    };
    let source = Box::new(RemoteRegistry::with_config(&mock.base, cfg));
    let project = root.join("project");
    write_project(&project, "my-app", "0.1.0", &[("a", "^1.0.0")]);
    let engine = Engine::with_source(source, &project).unwrap();
    engine.install().unwrap();

    let lock = Lockfile::from_path(&project.join(LOCK_FILE))
        .unwrap()
        .unwrap();
    let lock_text = fs::read_to_string(project.join(LOCK_FILE)).unwrap();
    assert!(!lock_text.contains(SECRET_TOKEN), "锁文件不得记录令牌");
    for locked in &lock.packages {
        assert!(!locked.source.contains(SECRET_TOKEN));
    }
}
