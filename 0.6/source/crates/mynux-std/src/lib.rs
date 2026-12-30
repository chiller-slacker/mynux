//! Pure helper implementations behind Mynux's built-in standard modules.
//!
//! The runtime wraps these functions with Mynux `Value` objects.  Keeping
//! JSON/text/filesystem logic here makes the helpers independently testable
//! and keeps `mynux-runtime` focused on evaluation and command execution.

pub mod text {
    pub fn lines(s: &str) -> Vec<String> {
        // Rust's str::lines handles both \n and \r\n and does not yield an
        // extra empty item for a trailing newline, matching shell tools.
        s.lines().map(|l| l.to_string()).collect()
    }

    pub fn trim(s: &str) -> String {
        s.trim().to_string()
    }

    pub fn split(s: &str, sep: &str) -> Vec<String> {
        if sep.is_empty() {
            return s.chars().map(|c| c.to_string()).collect();
        }
        s.split(sep).map(|x| x.to_string()).collect()
    }

    pub fn join(items: &[String], sep: &str) -> String {
        items.join(sep)
    }

    pub fn lower(s: &str) -> String {
        s.to_lowercase()
    }

    pub fn upper(s: &str) -> String {
        s.to_uppercase()
    }

    pub fn contains(s: &str, needle: &str) -> bool {
        s.contains(needle)
    }

    pub fn replace(s: &str, from: &str, to: &str) -> String {
        s.replace(from, to)
    }

    pub fn len(s: &str) -> usize {
        s.chars().count()
    }

    /// Parse a decimal integer.  Accepts an optional leading `+` / `-`
    /// (surrounding ASCII whitespace is trimmed).  Anything else, including
    /// an empty string or a value outside the i64 range, is an explicit error:
    /// silently yielding `0` would hide bad input in scripts.
    pub fn to_int(s: &str) -> Result<i64, String> {
        let t = s.trim();
        let body = t
            .strip_prefix('+')
            .or_else(|| t.strip_prefix('-'))
            .unwrap_or(t);
        if t.is_empty() || body.is_empty() || !body.bytes().all(|b| b.is_ascii_digit()) {
            return Err(format!(
                "text.to_int 无法把 '{}' 解析为 Int（只接受十进制整数，可带 +/- 号）",
                s
            ));
        }
        t.parse::<i64>()
            .map_err(|_| format!("text.to_int '{}' 超出 Int（i64）表示范围", s))
    }

    /// Parse a floating point literal.  Accepts the same shapes Rust's `f64`
    /// parser accepts (`1.5`, `-2`, `1e3`, `.5`); everything else errors.
    pub fn to_float(s: &str) -> Result<f64, String> {
        let t = s.trim();
        let shaped = !t.is_empty()
            && t.bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'.' | b'e' | b'E'));
        if shaped {
            if let Ok(f) = t.parse::<f64>() {
                return Ok(f);
            }
        }
        Err(format!(
            "text.to_float 无法把 '{}' 解析为 Float（只接受十进制浮点数，可带 +/- 号与指数）",
            s
        ))
    }

    /// Character based slice.  `start` is inclusive, `end` exclusive, both are
    /// 0-based and negative values count from the end.  Out-of-range indices are
    /// clamped to the string bounds instead of erroring.
    pub fn slice(s: &str, start: i64, end: i64) -> String {
        let chars: Vec<char> = s.chars().collect();
        let n = chars.len() as i64;
        let norm = |i: i64| -> i64 {
            if i < 0 {
                (n + i).max(0)
            } else {
                i.min(n)
            }
        };
        let a = norm(start);
        let b = norm(end);
        if a >= b {
            String::new()
        } else {
            chars[a as usize..b as usize].iter().collect()
        }
    }

    /// Single-character Text at `i`; negative indices count from the end.
    /// `None` when the index is out of range.
    pub fn char_at(s: &str, i: i64) -> Option<char> {
        let chars: Vec<char> = s.chars().collect();
        let n = chars.len() as i64;
        let idx = if i < 0 { n + i } else { i };
        if idx < 0 || idx >= n {
            None
        } else {
            Some(chars[idx as usize])
        }
    }

    pub fn startswith(s: &str, prefix: &str) -> bool {
        s.starts_with(prefix)
    }

    pub fn endswith(s: &str, suffix: &str) -> bool {
        s.ends_with(suffix)
    }

    /// Character index of the first occurrence of `needle`, or `-1` when it is
    /// absent.  A character index (not a byte offset) so it composes with
    /// [`slice`] / [`char_at`].
    pub fn index_of(s: &str, needle: &str) -> i64 {
        match s.find(needle) {
            Some(byte) => s[..byte].chars().count() as i64,
            None => -1,
        }
    }

    pub fn repeat(s: &str, n: usize) -> String {
        s.repeat(n)
    }

    fn pad_to(s: &str, width: i64, fill: &str, on_left: bool) -> Result<String, String> {
        if fill.is_empty() {
            return Err("填充文本不能为空（fill 至少需要 1 个字符）".to_string());
        }
        let cur = s.chars().count() as i64;
        if width <= cur {
            return Ok(s.to_string());
        }
        let need = (width - cur) as usize;
        let pattern: Vec<char> = fill.chars().collect();
        let padding: String = (0..need).map(|i| pattern[i % pattern.len()]).collect();
        Ok(if on_left {
            format!("{}{}", padding, s)
        } else {
            format!("{}{}", s, padding)
        })
    }

    /// Left-pad `s` to `width` characters using `fill` (repeated / truncated as
    /// needed).  Never truncates an already wide string.
    pub fn pad_left(s: &str, width: i64, fill: &str) -> Result<String, String> {
        pad_to(s, width, fill, true)
    }

    pub fn pad_right(s: &str, width: i64, fill: &str) -> Result<String, String> {
        pad_to(s, width, fill, false)
    }

    /// Split one shell-style argument string into argv words (POSIX-ish):
    /// unquoted whitespace separates, single quotes keep everything literal,
    /// double quotes keep everything literal, a backslash escapes the next
    /// character.  An empty / all-whitespace input yields no words.
    pub fn shell_words(s: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut cur = String::new();
        let mut has_word = false;
        let mut it = s.chars().peekable();
        while let Some(c) = it.next() {
            match c {
                ' ' | '\t' | '\r' | '\n' => {
                    if has_word {
                        out.push(std::mem::take(&mut cur));
                        has_word = false;
                    }
                }
                '\'' => {
                    has_word = true;
                    for q in it.by_ref() {
                        if q == '\'' {
                            break;
                        }
                        cur.push(q);
                    }
                }
                '"' => {
                    has_word = true;
                    while let Some(q) = it.next() {
                        if q == '"' {
                            break;
                        }
                        if q == '\\' {
                            if let Some(n) = it.next() {
                                cur.push(n);
                                continue;
                            }
                            break;
                        }
                        cur.push(q);
                    }
                }
                '\\' => {
                    if let Some(n) = it.next() {
                        has_word = true;
                        cur.push(n);
                    }
                }
                _ => {
                    has_word = true;
                    cur.push(c);
                }
            }
        }
        if has_word {
            out.push(cur);
        }
        out
    }
}

pub mod fs_helpers {
    use std::fs;
    use std::path::Path;

    pub fn read_file(path: &str) -> Result<String, String> {
        let raw = fs::read(path).map_err(|e| format!("读取文件 '{}' 失败: {}", path, e))?;
        match String::from_utf8(raw) {
            Ok(s) => Ok(s),
            Err(e) => {
                let bad = e.utf8_error().valid_up_to();
                Err(format!(
                    "读取文件 '{}' 失败: 文件不是合法 UTF-8 文本（二进制文件，首个非法字节位于偏移 {}）；如需按原始字节读取请用 fs.read_bytes",
                    path, bad
                ))
            }
        }
    }

    pub fn read_bytes(path: &str) -> Result<Vec<u8>, String> {
        fs::read(path).map_err(|e| format!("读取文件 '{}' 失败: {}", path, e))
    }

    pub fn write_bytes(path: &str, bytes: &[u8]) -> Result<(), String> {
        fs::write(path, bytes).map_err(|e| format!("写入文件 '{}' 失败: {}", path, e))
    }

    pub fn write_file(path: &str, content: &str) -> Result<(), String> {
        fs::write(path, content).map_err(|e| format!("写入文件 '{}' 失败: {}", path, e))
    }

    pub fn append_file(path: &str, content: &str) -> Result<(), String> {
        use std::io::Write;
        let mut f = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .map_err(|e| format!("打开文件 '{}' 失败: {}", path, e))?;
        f.write_all(content.as_bytes())
            .map_err(|e| format!("追加文件 '{}' 失败: {}", path, e))
    }

    pub fn exists(path: &str) -> bool {
        Path::new(path).exists()
    }

    pub fn list_dir(path: &str) -> Result<Vec<String>, String> {
        let rd = fs::read_dir(path).map_err(|e| format!("读取目录 '{}' 失败: {}", path, e))?;
        let mut names = Vec::new();
        for ent in rd {
            let ent = ent.map_err(|e| format!("读取目录项失败: {}", e))?;
            names.push(ent.file_name().to_string_lossy().to_string());
        }
        names.sort();
        Ok(names)
    }

    pub fn mkdir(path: &str) -> Result<(), String> {
        fs::create_dir_all(path).map_err(|e| format!("创建目录 '{}' 失败: {}", path, e))
    }

    pub fn remove(path: &str) -> Result<(), String> {
        let p = Path::new(path);
        if p.is_dir() {
            fs::remove_dir_all(p).map_err(|e| format!("删除目录 '{}' 失败: {}", path, e))
        } else {
            fs::remove_file(p).map_err(|e| format!("删除文件 '{}' 失败: {}", path, e))
        }
    }

    /// Delete `path` if it exists; returns whether something was removed.
    /// Errors other than "already absent" are still reported.
    pub fn remove_if_exists(path: &str) -> Result<bool, String> {
        let p = Path::new(path);
        let meta = match fs::symlink_metadata(p) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(format!("检查路径 '{}' 失败: {}", path, e)),
        };
        if meta.is_dir() {
            match fs::remove_dir_all(p) {
                Ok(()) => Ok(true),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
                Err(e) => Err(format!("删除目录 '{}' 失败: {}", path, e)),
            }
        } else {
            match fs::remove_file(p) {
                Ok(()) => Ok(true),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
                Err(e) => Err(format!("删除文件 '{}' 失败: {}", path, e)),
            }
        }
    }

    pub fn read_line(path: &str) -> Result<Option<String>, String> {
        use std::io::BufRead;
        let f = fs::File::open(path).map_err(|e| format!("打开文件 '{}' 失败: {}", path, e))?;
        let mut lines = std::io::BufReader::new(f).lines();
        match lines.next() {
            None => Ok(None),
            Some(Ok(l)) => Ok(Some(l)),
            Some(Err(e)) => Err(format!("读取文件 '{}' 失败: {}", path, e)),
        }
    }
}

pub mod json {
    #[derive(Clone, Debug, PartialEq)]
    pub enum JsonValue {
        Null,
        Bool(bool),
        Int(i64),
        Float(f64),
        String(String),
        Array(Vec<JsonValue>),
        Object(Vec<(String, JsonValue)>),
    }

    pub fn parse(src: &str) -> Result<JsonValue, String> {
        let mut p = JsonParser { src, pos: 0 };
        p.skip_ws();
        let v = p.parse_value()?;
        p.skip_ws();
        if p.pos != src.len() {
            return Err(format!("JSON 末尾有多余内容（字节 {}）", p.pos));
        }
        Ok(v)
    }

    pub fn stringify(v: &JsonValue, pretty: bool) -> String {
        let mut out = String::new();
        write_value(v, &mut out, pretty, 0);
        out
    }

    fn write_value(v: &JsonValue, out: &mut String, pretty: bool, indent: usize) {
        match v {
            JsonValue::Null => out.push_str("null"),
            JsonValue::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            JsonValue::Int(i) => out.push_str(&i.to_string()),
            JsonValue::Float(f) => {
                if f.is_finite() {
                    let s = format!("{}", f);
                    out.push_str(&s);
                    if !s.contains('.') && !s.contains('e') && !s.contains('E') {
                        out.push_str(".0");
                    }
                } else {
                    out.push_str("null");
                }
            }
            JsonValue::String(s) => write_escaped(s, out),
            JsonValue::Array(items) => {
                if items.is_empty() {
                    out.push_str("[]");
                    return;
                }
                out.push('[');
                if pretty {
                    out.push('\n');
                }
                for (i, item) in items.iter().enumerate() {
                    if pretty {
                        push_indent(out, indent + 1);
                    }
                    write_value(item, out, pretty, indent + 1);
                    if i + 1 < items.len() {
                        out.push(',');
                    }
                    if pretty {
                        out.push('\n');
                    }
                }
                if pretty {
                    push_indent(out, indent);
                }
                out.push(']');
            }
            JsonValue::Object(entries) => {
                if entries.is_empty() {
                    out.push_str("{}");
                    return;
                }
                out.push('{');
                if pretty {
                    out.push('\n');
                }
                for (i, (k, val)) in entries.iter().enumerate() {
                    if pretty {
                        push_indent(out, indent + 1);
                    }
                    write_escaped(k, out);
                    out.push(':');
                    if pretty {
                        out.push(' ');
                    }
                    write_value(val, out, pretty, indent + 1);
                    if i + 1 < entries.len() {
                        out.push(',');
                    }
                    if pretty {
                        out.push('\n');
                    }
                }
                if pretty {
                    push_indent(out, indent);
                }
                out.push('}');
            }
        }
    }

    fn push_indent(out: &mut String, n: usize) {
        for _ in 0..n {
            out.push_str("  ");
        }
    }

    fn write_escaped(s: &str, out: &mut String) {
        out.push('"');
        for c in s.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                '\u{08}' => out.push_str("\\b"),
                '\u{0c}' => out.push_str("\\f"),
                c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
                c => out.push(c),
            }
        }
        out.push('"');
    }

    struct JsonParser<'a> {
        src: &'a str,
        pos: usize,
    }

    impl<'a> JsonParser<'a> {
        fn rest(&self) -> &'a str {
            &self.src[self.pos..]
        }

        fn peek(&self) -> Option<u8> {
            self.src.as_bytes().get(self.pos).copied()
        }

        fn skip_ws(&mut self) {
            while let Some(b) = self.peek() {
                if b == b' ' || b == b'\t' || b == b'\n' || b == b'\r' {
                    self.pos += 1;
                } else {
                    break;
                }
            }
        }

        fn parse_value(&mut self) -> Result<JsonValue, String> {
            self.skip_ws();
            let b = self.peek().ok_or_else(|| "JSON 意外结束".to_string())?;
            match b {
                b'n' => {
                    self.expect_kw("null")?;
                    Ok(JsonValue::Null)
                }
                b't' => {
                    self.expect_kw("true")?;
                    Ok(JsonValue::Bool(true))
                }
                b'f' => {
                    self.expect_kw("false")?;
                    Ok(JsonValue::Bool(false))
                }
                b'"' => Ok(JsonValue::String(self.parse_string()?)),
                b'[' => self.parse_array(),
                b'{' => self.parse_object(),
                b'-' | b'0'..=b'9' => self.parse_number(),
                other => Err(format!(
                    "JSON 值无效（字节 {}，字符 '{}'）",
                    self.pos, other as char
                )),
            }
        }

        fn expect_kw(&mut self, kw: &str) -> Result<(), String> {
            if self.rest().starts_with(kw) {
                self.pos += kw.len();
                Ok(())
            } else {
                Err(format!("JSON 需要 '{}'（字节 {}）", kw, self.pos))
            }
        }

        fn parse_string(&mut self) -> Result<String, String> {
            if self.peek() != Some(b'"') {
                return Err(format!("JSON 字符串缺少引号（字节 {}）", self.pos));
            }
            self.pos += 1;
            let mut out = String::new();
            loop {
                let b = self
                    .peek()
                    .ok_or_else(|| "JSON 字符串没有闭合".to_string())?;
                match b {
                    b'"' => {
                        self.pos += 1;
                        return Ok(out);
                    }
                    b'\\' => {
                        self.pos += 1;
                        let esc = self.peek().ok_or_else(|| "JSON 转义不完整".to_string())?;
                        self.pos += 1;
                        match esc {
                            b'"' => out.push('"'),
                            b'\\' => out.push('\\'),
                            b'/' => out.push('/'),
                            b'b' => out.push('\u{08}'),
                            b'f' => out.push('\u{0c}'),
                            b'n' => out.push('\n'),
                            b'r' => out.push('\r'),
                            b't' => out.push('\t'),
                            b'u' => {
                                let hi = self.parse_hex4()?;
                                if (0xD800..=0xDBFF).contains(&hi) {
                                    if self.rest().starts_with("\\u") {
                                        self.pos += 2;
                                        let lo = self.parse_hex4()?;
                                        if (0xDC00..=0xDFFF).contains(&lo) {
                                            let cp = 0x10000
                                                + (((hi - 0xD800) as u32) << 10)
                                                + (lo - 0xDC00) as u32;
                                            out.push(char::from_u32(cp).unwrap_or('\u{FFFD}'));
                                        } else {
                                            out.push('\u{FFFD}');
                                        }
                                    } else {
                                        out.push('\u{FFFD}');
                                    }
                                } else {
                                    out.push(char::from_u32(hi as u32).unwrap_or('\u{FFFD}'));
                                }
                            }
                            _ => return Err(format!("JSON 转义无效（字节 {}）", self.pos)),
                        }
                    }
                    _ => {
                        // copy one UTF-8 char
                        let ch = self.rest().chars().next().unwrap();
                        if (ch as u32) < 0x20 {
                            return Err(format!(
                                "JSON 字符串中存在未转义控制字符（字节 {}）",
                                self.pos
                            ));
                        }
                        out.push(ch);
                        self.pos += ch.len_utf8();
                    }
                }
            }
        }

        fn parse_hex4(&mut self) -> Result<u16, String> {
            if self.pos + 4 > self.src.len() {
                return Err("JSON \\u 转义不足 4 位".into());
            }
            let hex = &self.src[self.pos..self.pos + 4];
            let v =
                u16::from_str_radix(hex, 16).map_err(|_| format!("JSON \\u 转义无效: {}", hex))?;
            self.pos += 4;
            Ok(v)
        }

        fn parse_number(&mut self) -> Result<JsonValue, String> {
            let start = self.pos;
            if self.peek() == Some(b'-') {
                self.pos += 1;
            }
            while let Some(b) = self.peek() {
                if b.is_ascii_digit() {
                    self.pos += 1;
                } else {
                    break;
                }
            }
            let mut is_float = false;
            if self.peek() == Some(b'.') {
                is_float = true;
                self.pos += 1;
                let d0 = self.pos;
                while let Some(b) = self.peek() {
                    if b.is_ascii_digit() {
                        self.pos += 1;
                    } else {
                        break;
                    }
                }
                if self.pos == d0 {
                    return Err("JSON 数字小数点后缺少数字".into());
                }
            }
            if matches!(self.peek(), Some(b'e') | Some(b'E')) {
                is_float = true;
                self.pos += 1;
                if matches!(self.peek(), Some(b'+') | Some(b'-')) {
                    self.pos += 1;
                }
                let d0 = self.pos;
                while let Some(b) = self.peek() {
                    if b.is_ascii_digit() {
                        self.pos += 1;
                    } else {
                        break;
                    }
                }
                if self.pos == d0 {
                    return Err("JSON 指数部分缺少数字".into());
                }
            }
            let raw = &self.src[start..self.pos];
            if is_float {
                raw.parse::<f64>()
                    .map(JsonValue::Float)
                    .map_err(|_| format!("JSON 浮点数无效: {}", raw))
            } else {
                match raw.parse::<i64>() {
                    Ok(i) => Ok(JsonValue::Int(i)),
                    Err(_) => raw
                        .parse::<f64>()
                        .map(JsonValue::Float)
                        .map_err(|_| format!("JSON 数字无效: {}", raw)),
                }
            }
        }

        fn parse_array(&mut self) -> Result<JsonValue, String> {
            self.pos += 1; // [
            self.skip_ws();
            let mut items = Vec::new();
            if self.peek() == Some(b']') {
                self.pos += 1;
                return Ok(JsonValue::Array(items));
            }
            loop {
                let v = self.parse_value()?;
                items.push(v);
                self.skip_ws();
                match self.peek() {
                    Some(b',') => {
                        self.pos += 1;
                    }
                    Some(b']') => {
                        self.pos += 1;
                        return Ok(JsonValue::Array(items));
                    }
                    _ => return Err(format!("JSON 数组缺少 ',' 或 ']'（字节 {}）", self.pos)),
                }
            }
        }

        fn parse_object(&mut self) -> Result<JsonValue, String> {
            self.pos += 1; // {
            self.skip_ws();
            let mut entries: Vec<(String, JsonValue)> = Vec::new();
            if self.peek() == Some(b'}') {
                self.pos += 1;
                return Ok(JsonValue::Object(entries));
            }
            loop {
                self.skip_ws();
                let key = self.parse_string()?;
                self.skip_ws();
                if self.peek() != Some(b':') {
                    return Err(format!("JSON 对象缺少 ':'（字节 {}）", self.pos));
                }
                self.pos += 1;
                let val = self.parse_value()?;
                if let Some(existing) = entries.iter_mut().find(|(k, _)| k == &key) {
                    existing.1 = val;
                } else {
                    entries.push((key, val));
                }
                self.skip_ws();
                match self.peek() {
                    Some(b',') => {
                        self.pos += 1;
                    }
                    Some(b'}') => {
                        self.pos += 1;
                        return Ok(JsonValue::Object(entries));
                    }
                    _ => return Err(format!("JSON 对象缺少 ',' 或 '}}'（字节 {}）", self.pos)),
                }
            }
        }
    }
}

pub mod csv;
pub mod net;
pub mod regex;

/// 爬虫桥接层：复用独立引擎 `mynux-crawl` 的纯逻辑，供运行时 stdmod 接线。
pub mod crawl {
    pub use mynux_crawl::lang::{
        crawl_seeds, crawl_seeds_with_stats, decode_text, extract_links, extract_meta,
        extract_title, fetch, robots_allowed, select_attr, select_text, CrawlOptions, FetchOptions,
        FetchResult, LangMeta, LangRecord, LangStats, OptValue, OptionError, CRAWL_EXPORTS,
        FETCH_RESULT_KEYS,
    };
}

pub mod math {
    /// Absolute value for i64, preserving the existing wrapping integer
    /// contract: `i64::MIN` stays `i64::MIN` (`wrapping_abs`), no panic.
    pub fn abs_int(x: i64) -> i64 {
        x.wrapping_abs()
    }

    pub fn abs_float(x: f64) -> f64 {
        x.abs()
    }

    pub fn max_int(a: i64, b: i64) -> i64 {
        a.max(b)
    }

    pub fn min_int(a: i64, b: i64) -> i64 {
        a.min(b)
    }

    pub fn max_float(a: f64, b: f64) -> f64 {
        a.max(b)
    }

    pub fn min_float(a: f64, b: f64) -> f64 {
        a.min(b)
    }

    /// Square root. Callers must reject negatives before calling this.
    pub fn sqrt(x: f64) -> f64 {
        x.sqrt()
    }

    /// Floor a float to i64. Returns an error when the value is NaN,
    /// infinite, or outside the i64 representable range.
    ///
    /// Lower edge: `-2^63` (`i64::MIN`) is accepted. Upper edge: any value
    /// that rounds to `2^63` (`i64::MAX as f64`, i.e. just above i64::MAX)
    /// is rejected, since it cannot saturate down to i64::MAX.
    pub fn floor_int(x: f64) -> Result<i64, String> {
        let f = x.floor();
        if !f.is_finite() || f < i64::MIN as f64 || f >= i64::MAX as f64 {
            return Err(format!("floor 结果 {} 超出 i64 表示范围", x));
        }
        Ok(f as i64)
    }

    /// Round to the nearest integer, halves away from zero.  Same range
    /// contract as [`floor_int`].
    pub fn round_int(x: f64) -> Result<i64, String> {
        let f = x.round();
        if !f.is_finite() || f < i64::MIN as f64 || f >= i64::MAX as f64 {
            return Err(format!("round 结果 {} 超出 i64 表示范围", x));
        }
        Ok(f as i64)
    }

    /// Int -> Float.  `i64` values above 2^53 lose precision, which is inherent
    /// to IEEE-754 doubles; no error is raised.
    pub fn int_to_float(i: i64) -> f64 {
        i as f64
    }

    /// Float -> Int, truncating toward zero (matches `as i64` in Rust).
    /// Rejects NaN / infinite / out-of-range values instead of saturating.
    pub fn float_to_int(f: f64) -> Result<i64, String> {
        if !f.is_finite() || f < i64::MIN as f64 || f >= i64::MAX as f64 {
            return Err(format!("math.to_int 参数 {} 超出 i64 表示范围", f));
        }
        Ok(f.trunc() as i64)
    }

    /// `base ^ exp` for floats.  Delegates to `f64::powf`; the caller decides
    /// whether a non-finite result is acceptable.
    pub fn pow_float(base: f64, exp: f64) -> f64 {
        base.powf(exp)
    }

    /// Integer power with wrap-around multiplication (never panics, matches the
    /// existing wrapping integer contract of `abs_int`).  Negative exponents are
    /// rejected by the caller.
    pub fn pow_int(base: i64, exp: u32) -> i64 {
        base.wrapping_pow(exp)
    }
}

/// Calendar / clock formatting without external crates.
///
/// Timestamps are Unix epoch milliseconds in UTC; the civil date conversion is
/// Howard Hinnant's `civil_from_days` algorithm.
pub mod time {
    /// Decompose `days` (days since 1970-01-01) into `(year, month, day)`.
    ///
    /// Works for the whole proleptic Gregorian calendar supported by i64 days.
    pub fn civil_from_days(days: i64) -> (i64, u32, u32) {
        let z = days + 719_468;
        let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
        let doe = (z - era * 146_097) as u64; // [0, 146096]
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365; // [0, 399]
        let y = yoe as i64 + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
        let mp = (5 * doy + 2) / 153; // [0, 11]
        let d = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
        let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32; // [1, 12]
        (if m <= 2 { y + 1 } else { y }, m, d)
    }

    /// Split epoch milliseconds into `(year, month, day, hour, min, sec, ms)`,
    /// all UTC.  Negative timestamps (before 1970) are handled with floor
    /// division so the sub-second remainder stays non-negative.
    pub fn breakdown_ms(ms: i64) -> (i64, u32, u32, u32, u32, u32, u32) {
        let secs = ms.div_euclid(1000);
        let millis = ms.rem_euclid(1000) as u32;
        let days = secs.div_euclid(86_400);
        let sod = secs.rem_euclid(86_400) as u32;
        let (y, mo, d) = civil_from_days(days);
        (y, mo, d, sod / 3600, (sod / 60) % 60, sod % 60, millis)
    }

    /// Format epoch milliseconds with a strftime subset.
    ///
    /// Supported specifiers: `%Y %m %d %H %M %S %f` (milliseconds, 3 digits),
    /// `%%`.  An unknown specifier is an error so a typo never silently prints
    /// nothing.
    pub fn format_ms(ms: i64, fmt: &str) -> Result<String, String> {
        let (y, mo, d, h, mi, s, milli) = breakdown_ms(ms);
        let mut out = String::new();
        let mut it = fmt.chars().peekable();
        while let Some(c) = it.next() {
            if c != '%' {
                out.push(c);
                continue;
            }
            match it.next() {
                Some('Y') => out.push_str(&format!("{:04}", y)),
                Some('m') => out.push_str(&format!("{:02}", mo)),
                Some('d') => out.push_str(&format!("{:02}", d)),
                Some('H') => out.push_str(&format!("{:02}", h)),
                Some('M') => out.push_str(&format!("{:02}", mi)),
                Some('S') => out.push_str(&format!("{:02}", s)),
                Some('f') => out.push_str(&format!("{:03}", milli)),
                Some('%') => out.push('%'),
                Some(other) => {
                    return Err(format!(
                        "time.format_ms 不支持格式符 '%{}'（可用：%Y %m %d %H %M %S %f %%）",
                        other
                    ))
                }
                None => return Err(
                    "time.format_ms 格式串以 '%' 结尾，缺少格式符（可用：%Y %m %d %H %M %S %f %%）"
                        .to_string(),
                ),
            }
        }
        Ok(out)
    }
}

/// Deterministic non-cryptographic PRNG (SplitMix64).
///
/// This is intentionally NOT a CSPRNG: seeded values produce a repeatable
/// sequence, but the stream must never be used as a secret.
pub mod random {
    /// Internal PRNG state. Cheap to store on the runtime; holds no GC edge.
    #[derive(Clone, Debug)]
    pub struct Rng {
        state: u64,
    }

    /// Fixed seed used when `random.seed` has not been called yet, so an
    /// unseeded program still produces a deterministic sequence.
    pub const DEFAULT_SEED: u64 = 0x9E37_79B9_7F4A_7C15;

    impl Rng {
        pub fn new(seed: u64) -> Self {
            Self { state: seed }
        }

        /// Reset the state from an i64 seed (the i64 is reinterpreted as u64).
        pub fn seed(&mut self, seed: i64) {
            self.state = seed as u64;
        }

        pub fn next_u64(&mut self) -> u64 {
            self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.state;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }

        /// Uniform value in the inclusive range `[min, max]`.
        ///
        /// Callers must ensure `min <= max`. The span may cover the full i64
        /// range (length 2^64), so the interval length is computed in
        /// i128/u128.
        ///
        /// Uses rejection sampling to eliminate the modulo bias of a plain
        /// `next_u64() % span`: values falling in the incomplete trailing
        /// bucket are discarded and resampled, so every outcome in the
        /// range has equal probability. The stream stays deterministic for a
        /// fixed seed (rejected draws are simply skipped).
        pub fn next_i64(&mut self, min: i64, max: i64) -> i64 {
            let span = (max as i128) - (min as i128) + 1;
            let offset: u128 = if span <= 1 {
                0
            } else if span == 1 << 64 {
                // Full i64 range: the entire u64 output maps directly.
                self.next_u64() as u128
            } else {
                let span_u64 = span as u64; // < 2^64
                let limit = u64::MAX - (u64::MAX % span_u64);
                loop {
                    let r = self.next_u64();
                    if r < limit {
                        break (r % span_u64) as u128;
                    }
                }
            };
            (min as i128 + offset as i128) as i64
        }
    }
}

/// 全部内建标准模块名（`std.<name>` 的短名）。三后端共用同一份名单。
pub const STD_MODULE_NAMES: &[&str] = &[
    "fs",
    "text",
    "collections",
    "json",
    "process",
    "math",
    "time",
    "random",
    "regex",
    "csv",
    "net",
    "crawl",
];

/// 模块公开成员表（短模块名 → 导出函数名）。
///
/// 这是三后端**唯一**的导出名来源：`mynux-runtime` 的 `std.mod.<x>` 绑定、
/// `mynux-vm` 的 `PushModule`/成员取值、以及 CLI `help <模块>` 都从这里取。
/// 新增标准函数时只改这一处，不会出现「run 有、vm 没有」的漂移。
pub fn std_module_exports(name: &str) -> Option<&'static [&'static str]> {
    let exports: &'static [&'static str] = match name {
        "fs" => &[
            "read_file",
            "read_bytes",
            "write_file",
            "write_bytes",
            "append_file",
            "exists",
            "list_dir",
            "mkdir",
            "remove",
            "remove_if_exists",
            "cwd",
        ],
        "text" => &[
            "lines",
            "split",
            "trim",
            "join",
            "lower",
            "upper",
            "contains",
            "replace",
            "len",
            "from_int",
            "from_float",
            "from_bool",
            "to_int",
            "to_float",
            "slice",
            "char_at",
            "startswith",
            "endswith",
            "index_of",
            "repeat",
            "pad_left",
            "pad_right",
        ],
        "collections" => &[
            "len", "keys", "values", "has", "get", "set", "push", "pop", "range", "list", "map",
            "unique", "sort", "reverse", "slice",
        ],
        "json" => &["parse", "stringify"],
        "process" => &["capture", "run", "spawn"],
        "math" => &[
            "abs", "max", "min", "sqrt", "floor", "round", "pow", "to_float", "to_int",
        ],
        "time" => &["now_ms", "sleep_ms", "format_ms"],
        "random" => &["seed", "rand_int"],
        "regex" => &[
            "is_match", "find", "find_all", "captures", "replace", "split",
        ],
        "csv" => &["parse", "stringify"],
        "net" => &[
            "listen",
            "local_addr",
            "local_port",
            "connect",
            "accept",
            "send",
            "recv",
            "close",
        ],
        // Shared with the crawl engine so the three backends cannot drift.
        "crawl" => mynux_crawl::lang::CRAWL_EXPORTS,
        _ => return None,
    };
    Some(exports)
}

/// 该导出在**零参数取值**时应被隐式调用、直接产出结果（而不是返回一个函数句柄）。
///
/// 目前只有空容器构造器：`let xs collections.list` 必须得到 `[]`，
/// 而不是一个 `Native` 句柄（否则 `collections.push $xs 10` 报
/// 「需要 List，实际为 Native」）。三后端共用这一判定。
pub fn std_zero_arg_value_callable(module: &str, name: &str) -> bool {
    matches!(
        (module, name),
        ("collections", "list") | ("collections", "map")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_roundtrip() {
        let v = json::parse(r#"{"a": 1, "b": [true, null, "x\n"], "c": 1.5}"#).unwrap();
        let s = json::stringify(&v, false);
        let v2 = json::parse(&s).unwrap();
        assert_eq!(v, v2);
    }

    #[test]
    fn text_helpers() {
        assert_eq!(text::lines("a\r\nb\n"), vec!["a", "b"]);
        assert_eq!(text::split("a,b", ","), vec!["a", "b"]);
        assert_eq!(text::join(&["a".into(), "b".into()], "-"), "a-b");
    }

    #[test]
    fn math_int_abs_keeps_wrapping_min() {
        assert_eq!(math::abs_int(17), 17);
        assert_eq!(math::abs_int(-17), 17);
        // i64::MIN keeps wrapping semantics: abs(MIN) == MIN, no panic.
        assert_eq!(math::abs_int(i64::MIN), i64::MIN);
        assert_eq!(math::max_int(3, 9), 9);
        assert_eq!(math::min_int(3, 9), 3);
    }

    #[test]
    fn math_floor_rejects_out_of_range() {
        assert_eq!(math::floor_int(3.7), Ok(3));
        assert_eq!(math::floor_int(-3.2), Ok(-4));
        assert!(math::floor_int(f64::INFINITY).is_err());
        assert!(math::floor_int(f64::NAN).is_err());
        assert!(math::floor_int(1e30).is_err());
    }

    #[test]
    fn math_floor_i64_boundaries() {
        // Lower edge: -2^63 is representable and accepted.
        assert_eq!(math::floor_int(i64::MIN as f64), Ok(i64::MIN));
        assert_eq!(math::floor_int((-2.0_f64).powi(63)), Ok(i64::MIN));
        // Upper edge: 2^63 is just past i64::MAX and must be rejected,
        // not saturated to i64::MAX.
        assert!(math::floor_int(i64::MAX as f64).is_err());
        assert!(math::floor_int(2.0_f64.powi(63)).is_err());
    }

    #[test]
    fn text_to_int_accepts_signs_and_rejects_garbage() {
        assert_eq!(text::to_int("12"), Ok(12));
        assert_eq!(text::to_int("-7"), Ok(-7));
        assert_eq!(text::to_int("+7"), Ok(7));
        assert_eq!(text::to_int("  42  "), Ok(42));
        assert!(text::to_int("").is_err());
        assert!(text::to_int("12a").is_err());
        assert!(text::to_int("1.5").is_err());
        assert!(text::to_int("+").is_err());
        assert!(text::to_int("99999999999999999999").is_err());
    }

    #[test]
    fn text_to_float_parses_and_rejects() {
        assert_eq!(text::to_float("1.5"), Ok(1.5));
        assert_eq!(text::to_float("-2"), Ok(-2.0));
        assert_eq!(text::to_float("1e3"), Ok(1000.0));
        assert!(text::to_float("abc").is_err());
        assert!(text::to_float("").is_err());
        assert!(text::to_float("1.2.3").is_err());
        assert!(text::to_float("inf").is_err());
    }

    #[test]
    fn text_slice_and_char_at() {
        assert_eq!(text::slice("abcdef", 1, 3), "bc");
        assert_eq!(text::slice("abcdef", -2, 6), "ef");
        assert_eq!(text::slice("abcdef", 0, -1), "abcde");
        // Out-of-range clamps instead of erroring.
        assert_eq!(text::slice("abc", -100, 100), "abc");
        assert_eq!(text::slice("abc", 2, 1), "");
        // Character based, not byte based.
        assert_eq!(text::slice("中文abc", 0, 2), "中文");
        assert_eq!(text::char_at("abc", 1), Some('b'));
        assert_eq!(text::char_at("abc", -1), Some('c'));
        assert_eq!(text::char_at("abc", 3), None);
        assert_eq!(text::char_at("abc", -4), None);
    }

    #[test]
    fn text_search_and_padding() {
        assert!(text::startswith("hello", "he"));
        assert!(!text::startswith("hello", "eh"));
        assert!(text::endswith("hello", "lo"));
        assert_eq!(text::index_of("hello", "ll"), 2);
        assert_eq!(text::index_of("hello", "zz"), -1);
        assert_eq!(text::index_of("中文abc", "a"), 2);
        assert_eq!(text::repeat("ab", 3), "ababab");
        assert_eq!(text::pad_left("7", 3, "0").unwrap(), "007");
        assert_eq!(text::pad_right("ab", 5, "-").unwrap(), "ab---");
        // Multi-char fills repeat, then truncate.
        assert_eq!(text::pad_left("x", 5, "ab").unwrap(), "ababx");
        // Already wide enough: returned unchanged.
        assert_eq!(text::pad_left("abcdef", 3, "0").unwrap(), "abcdef");
        assert!(text::pad_left("x", 3, "").is_err());
    }

    #[test]
    fn shell_words_splits_like_the_shell() {
        assert_eq!(text::shell_words("a b  c"), vec!["a", "b", "c"]);
        assert_eq!(text::shell_words("  "), Vec::<String>::new());
        assert_eq!(text::shell_words("a 'b c' d"), vec!["a", "b c", "d"]);
        assert_eq!(text::shell_words("a \"b c\" d"), vec!["a", "b c", "d"]);
        assert_eq!(text::shell_words("a\\ b c"), vec!["a b", "c"]);
        assert_eq!(text::shell_words("''"), vec![""]);
    }

    #[test]
    fn math_conversions_pow_round() {
        assert_eq!(math::int_to_float(3), 3.0);
        assert_eq!(math::float_to_int(3.9), Ok(3));
        assert_eq!(math::float_to_int(-3.9), Ok(-3));
        assert!(math::float_to_int(f64::NAN).is_err());
        assert!(math::float_to_int(1e30).is_err());
        assert_eq!(math::round_int(2.5), Ok(3));
        assert_eq!(math::round_int(-2.5), Ok(-3));
        assert!(math::round_int(f64::INFINITY).is_err());
        assert_eq!(math::pow_int(2, 10), 1024);
        assert_eq!(math::pow_float(2.0, 0.5), 2.0_f64.sqrt());
    }

    #[test]
    fn civil_from_days_matches_known_dates() {
        assert_eq!(time::civil_from_days(0), (1970, 1, 1));
        assert_eq!(time::civil_from_days(19_000), (2022, 1, 8));
        assert_eq!(time::civil_from_days(-1), (1969, 12, 31));
        // Leap day
        assert_eq!(time::civil_from_days(18_321), (2020, 2, 29));
    }

    #[test]
    fn format_ms_renders_utc() {
        // 2020-02-29T12:34:56.789Z
        let ms = 1_582_979_696_789;
        assert_eq!(
            time::format_ms(ms, "%Y-%m-%d %H:%M:%S").unwrap(),
            "2020-02-29 12:34:56"
        );
        assert_eq!(time::format_ms(ms, "%f").unwrap(), "789");
        assert_eq!(time::format_ms(0, "%Y-%m-%d %%").unwrap(), "1970-01-01 %");
        assert!(time::format_ms(0, "%Q").is_err());
        assert!(time::format_ms(0, "abc%").is_err());
    }

    #[test]
    fn random_same_seed_is_reproducible() {
        let mut a = random::Rng::new(42);
        let mut b = random::Rng::new(42);
        for _ in 0..100 {
            assert_eq!(a.next_i64(-100, 100), b.next_i64(-100, 100));
        }
    }

    #[test]
    fn rand_int_stays_in_inclusive_range() {
        let mut rng = random::Rng::new(7);
        for _ in 0..200 {
            let v = rng.next_i64(5, 8);
            assert!((5..=8).contains(&v));
        }
        // Single-point interval returns exactly the point.
        assert_eq!(random::Rng::new(1).next_i64(123, 123), 123);
    }

    #[test]
    fn rand_int_full_i64_range_does_not_panic_and_is_reproducible() {
        let mut a = random::Rng::new(20240624);
        let mut b = random::Rng::new(20240624);
        for _ in 0..200 {
            let va = a.next_i64(i64::MIN, i64::MAX);
            let vb = b.next_i64(i64::MIN, i64::MAX);
            assert_eq!(va, vb);
        }
        // A narrow full-width interval still maps correctly.
        let mut c = random::Rng::new(9);
        for _ in 0..50 {
            let v = c.next_i64(i64::MIN, i64::MIN);
            assert_eq!(v, i64::MIN);
        }
    }
}
