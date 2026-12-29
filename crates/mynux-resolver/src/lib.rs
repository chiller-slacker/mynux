//! Command-name resolution and PATH indexing for Mynux.
//!
//! Resolution order is fixed by the 0.2 guide:
//! language keyword -> Mynux builtin -> user function / type -> Linux external.
//! This crate owns keyword/builtin tables and dynamic PATH discovery; the
//! runtime owns user symbol tables.

use std::collections::BTreeMap;
use std::env;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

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
            let p = if Path::new(name).is_absolute() {
                PathBuf::from(name)
            } else {
                self.cwd.join(name)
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

/// 0.2 rule: user functions and type names may not shadow PATH commands,
/// language keywords or Mynux builtins.  Returns an explanatory message.
pub fn check_user_symbol(kind: &str, name: &str, index: &PathIndex) -> Result<(), String> {
    if is_keyword(name) {
        return Err(format!("{} '{}' 与 Mynux 关键字同名，不能定义", kind, name));
    }
    if is_builtin(name) {
        return Err(format!(
            "{} '{}' 与 Mynux 内建命令同名，不能定义",
            kind, name
        ));
    }
    if let Some(p) = index.find_external(name) {
        return Err(format!(
            "{} '{}' 与 PATH 中的 Linux 命令同名（{}），0.2 禁止覆盖外部命令；需要原命令请直接调用，绕过内建/关键字请用 command 前缀",
            kind,
            name,
            p.display()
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
