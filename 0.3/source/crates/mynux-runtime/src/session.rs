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
        let raw = PathBuf::from(p);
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

/// Lexically normalize a path (remove `.` and `..`) without touching disk or
/// resolving symlinks.  Keeps Windows drive prefixes intact.
pub fn normalize_path(path: &Path) -> PathBuf {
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
