//! Command-name resolution and PATH indexing for Mynux.
//!
//! Resolution order is fixed by the 0.2 guide:
//! language keyword -> Mynux builtin -> user function / type -> Linux external.
//! This crate owns keyword/builtin tables and dynamic PATH discovery; the
//! runtime owns user symbol tables.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::env;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

pub const KEYWORDS_02: &[&str] = &[
    "let",
    "const",
    "set",
    "function",
    "return",
    "class",
    "field",
    "method",
    "constructor",
    "if",
    "else",
    "for",
    "in",
    "while",
    "match",
    "case",
    "default",
    "break",
    "continue",
    "module",
    "import",
    "pub",
    "try",
    "catch",
    "throw",
    "capture",
    "run",
    "command",
    "shell",
    "true",
    "false",
    "null",
    "self",
    "async",
    "await",
];

pub const BUILTINS_02: &[&str] = &[
    "cd", "pwd", "echo", "read", "export", "unset", "exit", "command", "shell",
];

pub fn is_keyword(name: &str) -> bool {
    KEYWORDS_02.contains(&name)
}

pub fn is_builtin(name: &str) -> bool {
    BUILTINS_02.contains(&name)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Resolution {
    Keyword,
    Builtin,
    External(PathBuf),
    NotFound,
}

#[derive(Clone, Debug)]
pub struct PathIndex {
    dirs: Vec<PathBuf>,
    #[cfg(windows)]
    pathext: Vec<String>,
    cwd: PathBuf,
    /// PATH + PATHEXT 原始环境值指纹：环境变化自动换键，旧缓存自然失效。
    env_key: String,
    /// 实例内正结果缓存（仅裸命令名命中项）；避免同一实例重复 `find_external`
    /// 时反复拼接 PATHEXT。负结果只在全局缓存中做带存在性复检的正缓存，不做负缓存，
    /// 以保证进程中途新建脚本/可执行文件后立即可见。
    hit_cache: RefCell<std::collections::HashMap<String, PathBuf>>,
}

/// 进程内跨 `PathIndex` 实例共享的正结果缓存（runtime 每次外部命令查找都会新建
/// `PathIndex::from_path_var`，仅靠实例缓存无法命中）。键为
/// `(env_key, cwd, name)`；命中后仍以一次 `metadata` 复检文件可执行性，
/// 文件被删除/替换时立即回退重扫，不做负缓存（新建命令永远不被负缓存挡住）。
type GlobalHitKey = (String, PathBuf, String);
static GLOBAL_HITS: OnceLock<Mutex<std::collections::HashMap<GlobalHitKey, PathBuf>>> =
    OnceLock::new();

const GLOBAL_HITS_CAP: usize = 4096;

fn global_hits() -> &'static Mutex<std::collections::HashMap<GlobalHitKey, PathBuf>> {
    GLOBAL_HITS.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

impl PathIndex {
    pub fn from_env() -> Self {
        let path = env::var_os("PATH").unwrap_or_default();
        let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        Self::build(path, cwd)
    }

    pub fn from_path_var(path: Option<&str>, cwd: PathBuf) -> Self {
        Self::build(OsString::from(path.unwrap_or("")), cwd)
    }

    fn build(path: OsString, cwd: PathBuf) -> Self {
        #[allow(unused_mut)]
        let mut env_key = path.to_string_lossy().to_string();
        let mut dirs = Vec::new();
        for d in env::split_paths(&path) {
            if !d.as_os_str().is_empty() {
                dirs.push(d);
            }
        }
        #[cfg(windows)]
        let mut pathext = Vec::new();
        #[cfg(windows)]
        {
            let raw = env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string());
            env_key.push('\u{0}');
            env_key.push_str(&raw);
            for ext in raw.split(';') {
                let e = ext.trim().to_ascii_lowercase();
                // Keep only executables that CreateProcess can launch directly.
                // Windows PATHEXT may include .CPL/.MSC/.VBS etc. which are not
                // command-line programs (e.g. main.cpl would otherwise shadow
                // the required Mynux entry function `main`).
                if matches!(e.as_str(), ".exe" | ".com" | ".bat" | ".cmd") {
                    pathext.push(e);
                }
            }
            if pathext.is_empty() {
                pathext = vec![".exe".into(), ".cmd".into(), ".bat".into(), ".com".into()];
            }
        }
        Self {
            dirs,
            #[cfg(windows)]
            pathext,
            cwd,
            env_key,
            hit_cache: RefCell::new(std::collections::HashMap::new()),
        }
    }

    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    pub fn dirs(&self) -> &[PathBuf] {
        &self.dirs
    }

    pub fn resolve(&self, name: &str) -> Resolution {
        if is_keyword(name) {
            return Resolution::Keyword;
        }
        if is_builtin(name) {
            return Resolution::Builtin;
        }
        match self.find_external(name) {
            Some(p) => Resolution::External(p),
            None => Resolution::NotFound,
        }
    }

    /// Find an executable on PATH.  A name containing a path separator is
    /// treated as a path and is not searched on PATH.
    pub fn find_external(&self, name: &str) -> Option<PathBuf> {
        if name.is_empty() {
            return None;
        }
        if name.contains('/') || name.contains('\\') || Path::new(name).is_absolute() {
            // `Path` follows the host grammar. On Unix, accept Windows-style
            // separators for explicit command paths while keeping command names
            // and shell backslash escapes untouched at the lexer layer.
            let input = compat_path(name);
            let p = if input.is_absolute() {
                input
            } else {
                self.cwd.join(input)
            };
            if is_executable_file(&p) {
                return Some(p);
            }
            #[cfg(windows)]
            {
                if p.extension().is_none() {
                    for ext in &self.pathext {
                        let candidate = append_ext(&p, ext);
                        if is_executable_file(&candidate) {
                            return Some(candidate);
                        }
                    }
                }
            }
            return None;
        }
        if let Some(cached) = self.hit_cache.borrow().get(name) {
            if is_executable_file(cached) {
                return Some(cached.clone());
            }
        }
        let global_key = (self.env_key.clone(), self.cwd.clone(), name.to_string());
        {
            let guard = global_hits().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(cached) = guard.get(&global_key) {
                if is_executable_file(cached) {
                    self.hit_cache
                        .borrow_mut()
                        .insert(name.to_string(), cached.clone());
                    return Some(cached.clone());
                }
            }
        }
        if let Some(found) = self.find_on_path(name) {
            self.hit_cache
                .borrow_mut()
                .insert(name.to_string(), found.clone());
            let mut guard = global_hits().lock().unwrap_or_else(|e| e.into_inner());
            if guard.len() >= GLOBAL_HITS_CAP {
                guard.clear();
            }
            guard.insert(global_key, found.clone());
            return Some(found);
        }
        None
    }

    fn find_on_path(&self, name: &str) -> Option<PathBuf> {
        for dir in &self.dirs {
            let base = dir.join(name);
            if is_executable_file(&base) {
                return Some(base);
            }
            #[cfg(windows)]
            {
                // If the caller already supplied an extension, also check exact;
                // otherwise try PATHEXT entries.
                if base.extension().is_none() {
                    for ext in &self.pathext {
                        let candidate = append_ext(&base, ext);
                        if is_executable_file(&candidate) {
                            return Some(candidate);
                        }
                    }
                } else {
                    let lower = base.to_string_lossy().to_ascii_lowercase();
                    for ext in &self.pathext {
                        if lower.ends_with(ext) && is_executable_file(&base) {
                            return Some(base.clone());
                        }
                    }
                }
            }
        }
        None
    }

    /// All executable command names discoverable on PATH, sorted by name.
    /// Duplicate PATH entries are collapsed (first entry wins).
    pub fn list_commands(&self) -> Vec<(String, PathBuf)> {
        let mut map: BTreeMap<String, PathBuf> = BTreeMap::new();
        for dir in &self.dirs {
            let entries = match std::fs::read_dir(dir) {
                Ok(e) => e,
                Err(_) => continue,
            };
            for ent in entries.flatten() {
                let path = ent.path();
                if !is_executable_file(&path) {
                    continue;
                }
                let fname = ent.file_name().to_string_lossy().to_string();
                #[cfg(windows)]
                {
                    let lower = fname.to_ascii_lowercase();
                    let mut matched_ext = None;
                    for ext in &self.pathext {
                        if lower.ends_with(ext) && lower.len() > ext.len() {
                            matched_ext = Some(ext.clone());
                            break;
                        }
                    }
                    if let Some(ext) = matched_ext {
                        let stem = &fname[..fname.len() - ext.len()];
                        map.entry(stem.to_string()).or_insert(path);
                    }
                }
                #[cfg(not(windows))]
                {
                    map.entry(fname).or_insert(path);
                }
            }
        }
        map.into_iter().collect()
    }

    pub fn external_names(&self) -> Vec<String> {
        self.list_commands().into_iter().map(|(n, _)| n).collect()
    }
}

#[cfg(windows)]
fn append_ext(base: &Path, ext: &str) -> PathBuf {
    let mut s = base.as_os_str().to_os_string();
    s.push(ext);
    PathBuf::from(s)
}

fn compat_path(path: &str) -> PathBuf {
    if std::path::MAIN_SEPARATOR == '/' && path.contains('\\') {
        PathBuf::from(path.replace('\\', "/"))
    } else {
        PathBuf::from(path)
    }
}

pub fn is_executable_file(path: &Path) -> bool {
    let md = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(_) => return false,
    };
    if !md.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        md.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

mod borrow;

pub use borrow::{borrow_check, BorrowDiagnostic};

#[cfg(test)]
mod tests;

/// 0.2 rule: user functions and type names may not shadow PATH commands,
/// language keywords or Mynux builtins.  Returns an explanatory message.
///
/// **0.6 change — no longer consults the host PATH.**  The old rule asked
/// `PathIndex::find_external`, so the same source file compiled on one machine
/// and failed on another purely because `/usr/bin/make` or `id.exe` happened to
/// exist there.  Whether `function id` is legal is now a property of the
/// program, not of the developer's machine.  A user definition wins over an
/// external command of the same name; to reach the external command write
/// `command id` or give an explicit path.  That is stricter about intent and
/// removes the last machine-dependent compile result.
pub fn check_user_symbol(kind: &str, name: &str, _index: &PathIndex) -> Result<(), String> {
    if is_keyword(name) {
        return Err(format!("{} '{}' 与 Mynux 关键字同名，不能定义", kind, name));
    }
    if is_builtin(name) {
        return Err(format!(
            "{} '{}' 与 Mynux 内建命令同名，不能定义。需要调用系统命令请写 command {}",
            kind, name, name
        ));
    }
    Ok(())
}

/// Locate the system shell used by the `shell` escape hatch.
pub fn find_system_shell(index: &PathIndex) -> Option<(PathBuf, bool)> {
    // Returns (program, is_posix_sh).  Prefer sh from PATH so that a bundled
    // BusyBox/MSYS environment works on Windows as well.
    if let Some(p) = index.find_external("sh") {
        return Some((p, true));
    }
    #[cfg(unix)]
    {
        let p = PathBuf::from("/bin/sh");
        if p.exists() {
            return Some((p, true));
        }
    }
    #[cfg(windows)]
    {
        if let Ok(comspec) = env::var("COMSPEC") {
            let p = PathBuf::from(comspec);
            if p.exists() {
                return Some((p, false));
            }
        }
        let p = PathBuf::from("cmd.exe");
        return Some((p, false));
    }
    #[cfg(not(windows))]
    {
        let p = PathBuf::from("/bin/sh");
        return Some((p, true));
    }
}

// Shell builtins that the guide expects `command set ...` (bypassing Mynux's
// assignment keyword) to reach.  They are not standalone executables on Linux,
// so the command executor falls back to the system shell only for this list.
pub const SHELL_BUILTIN_NAMES: &[&str] = &[
    "set", "umask", "alias", "unalias", "source", ".", "jobs", "bg", "fg", "trap", "ulimit",
    "shift", "wait", "hash", "type", "readonly", "local", "declare", "typeset",
];

pub fn is_shell_builtin_name(name: &str) -> bool {
    SHELL_BUILTIN_NAMES.contains(&name)
}
