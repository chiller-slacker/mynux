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
}

pub mod fs_helpers {
    use std::fs;
    use std::path::Path;

    pub fn read_file(path: &str) -> Result<String, String> {
        fs::read_to_string(path).map_err(|e| format!("读取文件 '{}' 失败: {}", path, e))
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

pub mod regex;
pub mod csv;
pub mod net;

/// 爬虫桥接层：复用独立引擎 `mynux-crawl` 的纯逻辑，供运行时 stdmod 接线。
pub mod crawl {
    pub use mynux_crawl::lang::{
        crawl_seeds, crawl_seeds_with_stats, decode_text, extract_links, extract_meta,
        extract_title, fetch, robots_allowed, select_attr, select_text, FetchOptions,
        CrawlOptions, LangMeta, LangRecord, LangStats, FetchResult,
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
