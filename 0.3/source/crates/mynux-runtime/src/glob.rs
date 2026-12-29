//! Portable glob expansion for command arguments (0.2: * ? [..], ~ handled by runtime).
//! Quoted arguments never reach this module (the parser marks them quoted).

use std::fs;
use std::path::{Path, PathBuf};

pub fn has_glob_meta(s: &str) -> bool {
    s.chars().any(|c| c == '*' || c == '?' || c == '[')
}

/// Expand a wildcard pattern relative to `cwd`.  If nothing matches, the
/// original pattern is returned (bash default behaviour, nullglob off).
pub fn glob_expand(pattern: &str, cwd: &Path) -> Vec<String> {
    if !has_glob_meta(pattern) {
        return vec![pattern.to_string()];
    }
    let sep = if pattern.contains('\\') && !pattern.contains('/') {
        '\\'
    } else {
        '/'
    };
    // Split prefix (root or drive) from relative components.
    let (root_prefix, rest): (String, &str) = split_root(pattern);
    let comps: Vec<&str> = rest
        .split(|c| c == '/' || c == '\\')
        .filter(|s| !s.is_empty())
        .collect();
    if comps.is_empty() {
        return vec![pattern.to_string()];
    }
    // base_dir is where the first component is listed; display_prefix is what
    // appears before the first component in returned paths.
    let (base_dir, display_prefix): (PathBuf, String) = if !root_prefix.is_empty() {
        (PathBuf::from(&root_prefix), root_prefix.clone())
    } else {
        (cwd.to_path_buf(), String::new())
    };
    let mut current: Vec<(PathBuf, String)> = vec![(base_dir, display_prefix)];
    for (idx, comp) in comps.iter().enumerate() {
        let mut next: Vec<(PathBuf, String)> = Vec::new();
        let is_last = idx + 1 == comps.len();
        if has_glob_meta(comp) {
            for (dir, disp) in &current {
                let rd = match fs::read_dir(dir) {
                    Ok(r) => r,
                    Err(_) => continue,
                };
                let mut names: Vec<String> = Vec::new();
                for ent in rd.flatten() {
                    let name = ent.file_name().to_string_lossy().to_string();
                    if name.starts_with('.') && !comp.starts_with('.') {
                        continue;
                    }
                    if match_component(comp, &name) {
                        names.push(name);
                    }
                }
                names.sort();
                for name in names {
                    let full = dir.join(&name);
                    let disp_new = join_display(&disp, &name, sep, idx == 0 && !disp.is_empty());
                    // For intermediate components only descend into directories.
                    if !is_last && !full.is_dir() {
                        continue;
                    }
                    next.push((full, disp_new));
                }
            }
        } else {
            for (dir, disp) in &current {
                let full = dir.join(comp);
                if full.exists() {
                    let disp_new = join_display(&disp, comp, sep, idx == 0 && !disp.is_empty());
                    next.push((full, disp_new));
                }
            }
        }
        current = next;
        if current.is_empty() {
            break;
        }
    }
    let mut out: Vec<String> = current.into_iter().map(|(_, d)| d).collect();
    out.sort();
    if out.is_empty() {
        vec![pattern.to_string()]
    } else {
        out
    }
}

fn split_root(pattern: &str) -> (String, &str) {
    if pattern.starts_with('/') {
        return ("/".to_string(), &pattern[1..]);
    }
    let bytes = pattern.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        // Windows drive path: C:/... or C:\...
        let prefix = pattern[..2].to_string();
        let mut rest = &pattern[2..];
        if rest.starts_with('/') || rest.starts_with('\\') {
            rest = &rest[1..];
        }
        return (prefix, rest);
    }
    (String::new(), pattern)
}

fn join_display(prefix: &str, name: &str, sep: char, prefix_is_root: bool) -> String {
    if prefix.is_empty() {
        name.to_string()
    } else if prefix_is_root {
        // prefix already ends with a separator ('/' or 'C:' handled separately)
        if prefix.ends_with('/') || prefix.ends_with('\\') {
            format!("{}{}", prefix, name)
        } else {
            format!("{}{}{}", prefix, sep, name)
        }
    } else {
        format!("{}{}{}", prefix, sep, name)
    }
}

fn match_component(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let s: Vec<char> = name.chars().collect();
    match_chars(&p, 0, &s, 0)
}

fn match_chars(p: &[char], pi: usize, s: &[char], si: usize) -> bool {
    if pi == p.len() {
        return si == s.len();
    }
    match p[pi] {
        '*' => {
            // collapse consecutive *
            let mut pj = pi + 1;
            while pj < p.len() && p[pj] == '*' {
                pj += 1;
            }
            if pj == p.len() {
                return true;
            }
            let mut k = si;
            while k <= s.len() {
                if match_chars(p, pj, s, k) {
                    return true;
                }
                k += 1;
            }
            false
        }
        '?' => si < s.len() && match_chars(p, pi + 1, s, si + 1),
        '[' => {
            if si >= s.len() {
                return false;
            }
            if let Some((matched, next_pi)) = match_class(p, pi, s[si]) {
                matched && match_chars(p, next_pi, s, si + 1)
            } else {
                // unmatched '[' is literal
                s[si] == '[' && match_chars(p, pi + 1, s, si + 1)
            }
        }
        c => si < s.len() && s[si] == c && match_chars(p, pi + 1, s, si + 1),
    }
}

fn match_class(p: &[char], start: usize, ch: char) -> Option<(bool, usize)> {
    // start points at '['; find closing ']'
    let mut i = start + 1;
    let mut negate = false;
    if i < p.len() && (p[i] == '!' || p[i] == '^') {
        negate = true;
        i += 1;
    }
    let mut matched = false;
    let mut first = true;
    while i < p.len() {
        if p[i] == ']' && !first {
            return Some((if negate { !matched } else { matched }, i + 1));
        }
        first = false;
        if i + 2 < p.len() && p[i + 1] == '-' && p[i + 2] != ']' {
            let lo = p[i];
            let hi = p[i + 2];
            if lo <= ch && ch <= hi {
                matched = true;
            }
            i += 3;
        } else {
            if p[i] == ch {
                matched = true;
            }
            i += 1;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wildcard_matching() {
        assert!(match_component("*.rs", "main.rs"));
        assert!(!match_component("*.rs", "main.txt"));
        assert!(match_component("a?c", "abc"));
        assert!(match_component("[a-c]x", "bx"));
        assert!(!match_component("[!a-c]x", "bx"));
        assert!(match_component("[!a-c]x", "dx"));
    }
}
