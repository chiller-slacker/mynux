//! Session state: working directory, environment variables, last exit status
//! and background jobs.  Builtins mutate this session; external commands
//! receive a copy of its environment and cwd.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

use crate::value::JobState;

pub struct Session {
    pub cwd: PathBuf,
    pub env: BTreeMap<String, String>,
    pub last_status: i32,
    pub jobs: HashMap<u64, Rc<RefCell<JobState>>>,
    pub last_job: Option<Rc<RefCell<JobState>>>,
    pub next_job_id: u64,
}

impl Session {
    pub fn from_current() -> Self {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let mut env = BTreeMap::new();
        for (k, v) in std::env::vars() {
            env.insert(k, v);
        }
        Self {
            cwd,
            env,
            last_status: 0,
            jobs: HashMap::new(),
            last_job: None,
            next_job_id: 1,
        }
    }

    pub fn with_cwd_env(cwd: PathBuf, env: BTreeMap<String, String>) -> Self {
        Self {
            cwd,
            env,
            last_status: 0,
            jobs: HashMap::new(),
            last_job: None,
            next_job_id: 1,
        }
    }

    pub fn env_get(&self, name: &str) -> Option<&String> {
        if let Some(v) = self.env.get(name) {
            return Some(v);
        }
        #[cfg(windows)]
        {
            for (k, v) in &self.env {
                if k.eq_ignore_ascii_case(name) {
                    return Some(v);
                }
            }
        }
        None
    }

    pub fn env_set(&mut self, name: &str, value: String) {
        #[cfg(windows)]
        {
            let existing: Option<String> = self
                .env
                .keys()
                .find(|k| k.eq_ignore_ascii_case(name))
                .cloned();
            if let Some(k) = existing {
                self.env.remove(&k);
            }
        }
        self.env.insert(name.to_string(), value);
    }

    pub fn env_unset(&mut self, name: &str) -> bool {
        let removed = self.env.remove(name).is_some();
        #[cfg(windows)]
        let mut removed = removed;
        #[cfg(windows)]
        {
            let keys: Vec<String> = self
                .env
                .keys()
                .filter(|k| k.eq_ignore_ascii_case(name))
                .cloned()
                .collect();
            for k in keys {
                self.env.remove(&k);
                removed = true;
            }
        }
        removed
    }

    pub fn env_vec(&self) -> Vec<(String, String)> {
        self.env
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    pub fn home_dir(&self) -> Option<PathBuf> {
        if let Some(h) = self.env_get("HOME") {
            if !h.is_empty() {
                return Some(PathBuf::from(h));
            }
        }
        if let Some(h) = self.env_get("USERPROFILE") {
            if !h.is_empty() {
                return Some(PathBuf::from(h));
            }
        }
        None
    }

    pub fn resolve_path(&self, p: &str) -> PathBuf {
        // Windows has no `/dev` tree.  Map the standard character devices so
        // POSIX-style scripts keep working: `/dev/null` becomes the `NUL`
        // device; stdout/stderr are handled as descriptor redirects below.
        // Without this a script writing `> /dev/null` failed with
        // `无法写入 'C:\dev\null'` and aborted mid-run.
        #[cfg(windows)]
        if let Some(dev) = windows_device_path(p) {
            return PathBuf::from(dev);
        }
        let raw = compat_path(Path::new(p));
        if raw.is_absolute() {
            normalize_path(&raw)
        } else {
            normalize_path(&self.cwd.join(raw))
        }
    }

    pub fn set_cwd(&mut self, target: PathBuf) {
        self.cwd = normalize_path(&target);
    }

    pub fn allocate_job(&mut self, mut job: JobState) -> Rc<RefCell<JobState>> {
        let id = self.next_job_id;
        self.next_job_id += 1;
        job.id = id;
        let rc = Rc::new(RefCell::new(job));
        self.jobs.insert(id, rc.clone());
        self.last_job = Some(rc.clone());
        rc
    }
}

/// POSIX character-device paths accepted by the language on Windows.
#[cfg(windows)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WindowsDevice {
    Null,
    Stdout,
    Stderr,
}

/// Classify POSIX character-device paths before they are opened as files.
///
/// `/dev/stdout` and `/dev/stderr` must remain handles to the corresponding
/// process descriptors. Treating both as `CONOUT$` would bypass capture pipes
/// and merge stderr into stdout.
#[cfg(windows)]
pub(crate) fn windows_device(p: &str) -> Option<WindowsDevice> {
    let normalised: String = p
        .chars()
        .map(|c| if c == '\\' { '/' } else { c })
        .collect::<String>()
        .to_ascii_lowercase();
    match normalised.as_str() {
        "/dev/null" => Some(WindowsDevice::Null),
        "/dev/stdout" => Some(WindowsDevice::Stdout),
        "/dev/stderr" => Some(WindowsDevice::Stderr),
        _ => None,
    }
}

/// Map POSIX character-device paths onto their Windows filesystem names.
#[cfg(windows)]
fn windows_device_path(p: &str) -> Option<&'static str> {
    match windows_device(p) {
        Some(WindowsDevice::Null) => Some("NUL"),
        // stdout/stderr are handled as inherited descriptors by command
        // redirection; never turn them into a file path such as CONOUT$.
        Some(WindowsDevice::Stdout | WindowsDevice::Stderr) | None => None,
    }
}

/// Decode bytes produced by an external child process into a Rust `String`.
///
/// On Unix (and for any well-formed UTF-8 payload) this is the usual lossy
/// UTF-8 path.  On Windows a native program such as `cmd.exe` writes bytes in
/// the active ANSI code page (936/GBK on a Chinese system), which decodes to
/// mojibake or replacement characters when treated as UTF-8.  For those bytes
/// we ask Windows to convert from the console output code page, so
/// `cmd /c echo 中文` round-trips.
pub fn decode_child_output(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => {
            #[cfg(windows)]
            {
                if let Some(s) = decode_ansi(bytes) {
                    return s;
                }
            }
            String::from_utf8_lossy(bytes).to_string()
        }
    }
}

/// Convert ANSI/GBK bytes to UTF-8 through the Windows code page machinery.
#[cfg(windows)]
fn decode_ansi(bytes: &[u8]) -> Option<String> {
    // Try the console output code page first (what a console program emits),
    // then the system ANSI code page (what a GUI-subsystem program emits).
    let out_cp = unsafe { windows_sys::Win32::System::Console::GetConsoleOutputCP() };
    let acp = unsafe { windows_sys::Win32::Globalization::GetACP() };
    let mut cps: Vec<u32> = Vec::new();
    if out_cp != 0 && out_cp != 65001 {
        cps.push(out_cp);
    }
    if acp != 0 && acp != 65001 && Some(&acp) != cps.first() {
        cps.push(acp);
    }
    for cp in cps {
        if let Some(wide) = multi_byte_to_wide(bytes, cp) {
            return Some(wide);
        }
    }
    None
}

#[cfg(windows)]
fn multi_byte_to_wide(bytes: &[u8], cp: u32) -> Option<String> {
    use windows_sys::Win32::Globalization::MultiByteToWideChar;
    if bytes.is_empty() {
        return Some(String::new());
    }
    // First call sizes the output buffer.
    let need = unsafe {
        MultiByteToWideChar(
            cp,
            0,
            bytes.as_ptr(),
            bytes.len() as i32,
            std::ptr::null_mut(),
            0,
        )
    };
    if need <= 0 {
        return None;
    }
    let mut buf: Vec<u16> = vec![0; need as usize];
    let written = unsafe {
        MultiByteToWideChar(
            cp,
            0,
            bytes.as_ptr(),
            bytes.len() as i32,
            buf.as_mut_ptr(),
            need,
        )
    };
    if written <= 0 {
        return None;
    }
    buf.truncate(written as usize);
    Some(String::from_utf16_lossy(&buf))
}

/// Put the Windows console into UTF-8 mode so Chinese output is readable.
///
/// A Chinese Windows console defaults to code page 936 (GBK), so UTF-8 bytes
/// from Mynux render as mojibake.  This switches the console output code page
/// to 65001 for the lifetime of the process.  It is a no-op when stdout is
/// redirected (no console attached) or already UTF-8.
#[cfg(windows)]
pub fn init_console_utf8() {
    use windows_sys::Win32::System::Console::{
        GetConsoleMode, GetConsoleOutputCP, GetStdHandle, SetConsoleOutputCP, STD_OUTPUT_HANDLE,
    };
    unsafe {
        let handle = GetStdHandle(STD_OUTPUT_HANDLE);
        // GetStdHandle returns an isize HANDLE; 0 means "no handle".
        if handle == 0 {
            return;
        }
        let mut mode = 0u32;
        // No console attached (redirected output): leave the code page alone.
        if GetConsoleMode(handle, &mut mode) == 0 {
            return;
        }
        if GetConsoleOutputCP() != 65001 {
            SetConsoleOutputCP(65001);
        }
    }
}

/// No-op on non-Windows: the locale encoding is already UTF-8.
#[cfg(not(windows))]
pub fn init_console_utf8() {}

/// Lexically normalize a path (remove `.` and `..`) without touching disk or
/// resolving symlinks.  Keeps Windows drive prefixes intact.
pub fn normalize_path(path: &Path) -> PathBuf {
    let path = compat_path(path);
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        out
    }
}

/// Parse both native and POSIX path separators on every host. `Path` follows
/// the host grammar, so Linux would otherwise treat a Windows `\\` separator as
/// an ordinary filename character. This conversion only happens at path APIs;
/// shell lexing still treats a backslash as an escape.
fn compat_path(path: &Path) -> PathBuf {
    if std::path::MAIN_SEPARATOR == '/' {
        let text = path.as_os_str().to_string_lossy();
        if text.contains('\\') {
            return PathBuf::from(text.replace('\\', "/"));
        }
    }
    path.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(windows))]
    #[test]
    fn normalize_path_accepts_windows_separators() {
        let got = normalize_path(Path::new("nested\\dir/../tool"));
        assert_eq!(got, PathBuf::from("nested/tool"));
    }

    #[cfg(windows)]
    #[test]
    fn windows_devices_keep_stdout_and_stderr_distinct() {
        assert_eq!(windows_device("\\dev\\null"), Some(WindowsDevice::Null));
        assert_eq!(windows_device("/dev/stdout"), Some(WindowsDevice::Stdout));
        assert_eq!(windows_device("\\dev\\stderr"), Some(WindowsDevice::Stderr));
    }

    #[test]
    fn decode_child_output_preserves_utf8() {
        assert_eq!(decode_child_output("中文\n".as_bytes()), "中文\n");
    }
}
