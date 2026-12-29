//! Low-level Linux command compatibility layer for Mynux.
//!
//! External programs are always executed with an argv array (never through a
//! shell), except for the explicit `shell "..."` escape hatch and the small
//! `command set ...` shell-builtin fallback required by the 0.2 guide.

use std::io;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};

use mynux_resolver::{find_system_shell, is_shell_builtin_name, PathIndex};

#[derive(Clone, Debug)]
pub struct ExternalSpec {
    pub program: PathBuf,
    pub display_name: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
}

impl ExternalSpec {
    pub fn new(
        program: PathBuf,
        display_name: impl Into<String>,
        args: Vec<String>,
        cwd: PathBuf,
        env: Vec<(String, String)>,
    ) -> Self {
        Self {
            program,
            display_name: display_name.into(),
            args,
            cwd,
            env,
        }
    }
}

pub fn spawn_external(
    spec: &ExternalSpec,
    stdin: Stdio,
    stdout: Stdio,
    stderr: Stdio,
) -> io::Result<Child> {
    let mut cmd = Command::new(&spec.program);
    // On Unix, preserve argv[0] as the command name as typed by the user.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.arg0(&spec.display_name);
    }
    cmd.args(&spec.args);
    cmd.current_dir(&spec.cwd);
    cmd.env_clear();
    for (k, v) in &spec.env {
        cmd.env(k, v);
    }
    cmd.stdin(stdin);
    cmd.stdout(stdout);
    cmd.stderr(stderr);
    cmd.spawn()
}

pub fn exit_code(status: ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        return code;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = status.signal() {
            return 128 + sig;
        }
    }
    1
}

/// Execute an external command asynchronously with inherited stdio.
pub fn spawn_inherit(spec: &ExternalSpec, background: bool) -> io::Result<Child> {
    let stdin = if background {
        Stdio::null()
    } else {
        Stdio::inherit()
    };
    spawn_external(spec, stdin, Stdio::inherit(), Stdio::inherit())
}

/// Shell `command ...` fallback: `set`, `umask`, `source`, ... are shell
/// builtins, not standalone binaries.  The 0.2 guide explicitly preserves
/// `command set -e`; when no external executable exists we hand the argv to
/// the system shell with POSIX single-quote escaping.
pub fn run_shell_builtin(
    name: &str,
    args: &[String],
    index: &PathIndex,
    cwd: &std::path::Path,
    env: &[(String, String)],
) -> io::Result<ExitStatus> {
    let (shell, posix) = find_system_shell(index).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "找不到系统 Shell（sh / cmd.exe），无法执行 shell 内建命令",
        )
    })?;
    let mut parts = Vec::new();
    parts.push(shell_quote(name, posix));
    for a in args {
        parts.push(shell_quote(a, posix));
    }
    let script = parts.join(" ");
    run_shell_script(&shell, posix, &script, cwd, env)
}

/// Run a raw shell script string with inherited stdio.
pub fn run_shell_script_inherit(
    script: &str,
    index: &PathIndex,
    cwd: &std::path::Path,
    env: &[(String, String)],
) -> io::Result<ExitStatus> {
    let (shell, posix) = find_system_shell(index).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "找不到系统 Shell（sh / cmd.exe），无法执行 shell 字符串",
        )
    })?;
    run_shell_script(&shell, posix, script, cwd, env)
}

pub fn run_shell_script(
    shell: &std::path::Path,
    posix: bool,
    script: &str,
    cwd: &std::path::Path,
    env: &[(String, String)],
) -> io::Result<ExitStatus> {
    let mut cmd = Command::new(shell);
    if posix {
        cmd.arg("-c").arg(script);
    } else {
        cmd.arg("/C").arg(script);
    }
    cmd.current_dir(cwd);
    cmd.env_clear();
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd.stdin(Stdio::inherit());
    cmd.stdout(Stdio::inherit());
    cmd.stderr(Stdio::inherit());
    cmd.status()
}

pub fn shell_quote(s: &str, posix: bool) -> String {
    if posix {
        let mut out = String::from("'");
        for c in s.chars() {
            if c == '\'' {
                out.push_str("'\\''");
            } else {
                out.push(c);
            }
        }
        out.push('\'');
        out
    } else {
        if s.is_empty() {
            "\"\"".into()
        } else {
            format!("\"{}\"", s.replace('"', "\\\""))
        }
    }
}

pub fn is_posix_shell(index: &PathIndex) -> bool {
    find_system_shell(index).map(|(_, p)| p).unwrap_or(false)
}

/// Resolve a command word to an external executable, including the special
/// `command <shell-builtin>` fallback marker.
pub enum ExternalLookup {
    Program(PathBuf),
    ShellBuiltin,
    NotFound,
}

pub fn lookup_external(name: &str, index: &PathIndex) -> ExternalLookup {
    if let Some(p) = index.find_external(name) {
        return ExternalLookup::Program(p);
    }
    if is_shell_builtin_name(name) {
        return ExternalLookup::ShellBuiltin;
    }
    ExternalLookup::NotFound
}
