//! `std.regex` — linear-time regular expression matching backed by the
//! [`regex`](https://crates.io/crates/regex) crate's finite-state-engine.
//!
//! All functions here are pure helpers: the runtime (`stdmod.rs`) wraps them
//! with Mynux `Value` objects, enforces strict Text argument types, and maps
//! every error into a `RuntimeError`.
//!
//! Contract (mirrored by the golden tests):
//!
//! * `is_match(pattern, text) -> Bool`
//! * `find(pattern, text) -> Text | Null` (first match, or Null when none)
//! * `find_all(pattern, text) -> List[Text]` (every non-overlapping match)
//! * `captures(pattern, text) -> List[Text] | Null` (whole match + capture
//!   groups; absent optional groups are the empty string)
//! * `replace(pattern, text, replacement) -> Text` (replace every match)
//! * `split(pattern, text) -> List[Text]`
//!
//! A pattern that fails to compile, or uses syntax the engine does not
//! support (backreferences, look-around, …), returns an explicit `Err` with
//! the engine's diagnostic message rather than silently falling back to a
//! substring search.

use regex::Regex;

/// Compile a pattern, turning the engine's diagnostic into a plain `String`
/// error the runtime can surface as a `RuntimeError`.
fn compile(pattern: &str) -> Result<Regex, String> {
    Regex::new(pattern).map_err(|e| format!("正则表达式编译失败: {}", e))
}

/// Does `text` contain any match for `pattern`?
pub fn is_match(pattern: &str, text: &str) -> Result<bool, String> {
    let re = compile(pattern)?;
    Ok(re.is_match(text))
}

/// Return the first match, or `None` when the pattern does not match.
pub fn find(pattern: &str, text: &str) -> Result<Option<String>, String> {
    let re = compile(pattern)?;
    Ok(re.find(text).map(|m| m.as_str().to_string()))
}

/// Return every non-overlapping match in left-to-right order.
pub fn find_all(pattern: &str, text: &str) -> Result<Vec<String>, String> {
    let re = compile(pattern)?;
    Ok(re.find_iter(text).map(|m| m.as_str().to_string()).collect())
}

/// Return the whole match followed by every capture group.  Absent optional
/// groups are reported as the empty string.  `None` when there is no match.
pub fn captures(pattern: &str, text: &str) -> Result<Option<Vec<String>>, String> {
    let re = compile(pattern)?;
    let Some(caps) = re.captures(text) else {
        return Ok(None);
    };
    let mut out: Vec<String> = Vec::with_capacity(caps.len());
    for i in 0..caps.len() {
        out.push(
            caps.get(i)
                .map(|m| m.as_str().to_string())
                .unwrap_or_default(),
        );
    }
    Ok(Some(out))
}

/// Replace every match with `replacement`.  The replacement string follows
/// the engine's conventional `$1` / `$name` group substitution syntax.
pub fn replace(pattern: &str, text: &str, replacement: &str) -> Result<String, String> {
    let re = compile(pattern)?;
    Ok(re.replace_all(text, replacement).into_owned())
}

/// Split `text` on every match of `pattern`.
pub fn split(pattern: &str, text: &str) -> Result<Vec<String>, String> {
    let re = compile(pattern)?;
    Ok(re.split(text).map(|s| s.to_string()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_match_basic() {
        assert_eq!(is_match(r"\d+", "abc 123").unwrap(), true);
        assert_eq!(is_match(r"^x", "abc").unwrap(), false);
    }

    #[test]
    fn find_and_find_all() {
        assert_eq!(find(r"\d+", "abc 123 def 45").unwrap(), Some("123".into()));
        assert_eq!(find(r"z+", "abc").unwrap(), None);
        assert_eq!(
            find_all(r"\d+", "a1 b22 c333").unwrap(),
            vec!["1".to_string(), "22".to_string(), "333".to_string()]
        );
    }

    #[test]
    fn captures_includes_groups_and_missing_as_empty() {
        let caps = captures(r"(\d+)(?:-(\d+))?", "id 42-7").unwrap().unwrap();
        assert_eq!(caps, vec!["42-7", "42", "7"]);
        let caps = captures(r"(\d+)(?:-(\d+))?", "id 42").unwrap().unwrap();
        assert_eq!(caps, vec!["42", "42", ""]);
        assert!(captures(r"[a-z]+", "123").unwrap().is_none());
    }

    #[test]
    fn replace_all_and_split() {
        assert_eq!(replace(r"\s+", "a  b\tc", " ").unwrap(), "a b c");
        assert_eq!(split(r"[;,]", "a;b,c;d").unwrap(), vec!["a", "b", "c", "d"]);
    }

    #[test]
    fn unsupported_or_invalid_pattern_is_explicit_error() {
        // Unclosed bracket.
        assert!(is_match(r"[a-z", "abc").is_err());
        // Backreferences are not supported by the linear-time engine.
        assert!(is_match(r"(a)\1", "aa").is_err());
        // Look-around is not supported.
        assert!(is_match(r"a(?=b)", "ab").is_err());
    }
}
