//! 响应体字符集检测与解码。
//!
//! 检测顺序：`Content-Type: ...; charset=...` 头 → HTML 内 `<meta charset="...">` /
//! `<meta http-equiv="Content-Type" content="...; charset=...">` → BOM → 回退 UTF-8。
//!
//! 解码范围：
//! - `utf-8`：UTF-8 损失解码（非法序列替换为 U+FFFD）；`decode_utf8_strict` 提供严格校验。
//! - `utf-16` / `utf-16le` / `utf-16be`：完整转码（BOM 优先，缺省按标签判定字节序）。
//! - `gbk` / `gb2312` / `gb18030`：表驱动解码（见 `gbk_table`），GB18030 四字节区亦支持。
//! - `iso-8859-1` / `latin-1`：字节 1:1 映射为 Unicode 码位。
//! - `windows-1252` / `cp1252`：0x80–0x9F 按 CP1252 表映射，其余字节 1:1。
//! - `big5` 等其余标签：正文按 UTF-8 损失解码，并在 `unsupported` 中标注，由上层
//!   决定是否降级为 `ok=false`（不允许静默吞下乱码）。

#[path = "gbk_table.rs"]
mod gbk_table;

/// 解码结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedText {
    pub text: String,
    /// 实际采用的字符集标签（小写）。
    pub charset: String,
    /// 检测到但本引擎不支持解码的字符集标签（如 big5）；无则为 `None`。
    pub unsupported: Option<String>,
}

/// 规范化常见字符集别名。
fn normalize_label(label: &str) -> String {
    let l = label.trim().to_ascii_lowercase();
    match l.as_str() {
        "utf8" | "utf-8" | "" => "utf-8".to_string(),
        "utf16" | "utf-16" => "utf-16".to_string(),
        "utf-16le" | "utf16le" => "utf-16le".to_string(),
        "utf-16be" | "utf16be" => "utf-16be".to_string(),
        "gb2312" | "gb_2312-80" | "gbk" | "cp936" | "ms936" | "x-gbk" => "gbk".to_string(),
        "gb18030" => "gb18030".to_string(),
        "latin1" | "latin-1" | "iso8859-1" | "iso-8859-1" | "iso_8859-1" => {
            "iso-8859-1".to_string()
        }
        "cp1252" | "windows-1252" | "x-cp1252" => "windows-1252".to_string(),
        other => other.to_string(),
    }
}

/// 从 Content-Type 头提取 charset 标签。
pub fn charset_from_content_type(ct: Option<&str>) -> Option<String> {
    let ct = ct?;
    let lower = ct.to_ascii_lowercase();
    let idx = lower.find("charset=")?;
    let rest = &ct[idx + 8..];
    let label = rest
        .split(|c| c == ';' || c == ' ' || c == '"' || c == '\'')
        .next()?;
    let label = normalize_label(label);
    if label.is_empty() {
        None
    } else {
        Some(label)
    }
}

/// 从 HTML 片段扫描 `<meta charset>` 或 Content-Type meta 中的 charset。
pub fn charset_from_html(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let pos = lower.find("charset=")?;
    let mut rest = &html[pos + 8..];
    rest = rest.trim_start();
    let quote = rest.chars().next()?;
    if quote == '"' || quote == '\'' {
        rest = &rest[1..];
    }
    let end = rest
        .find(|c: char| matches!(c, '"' | '\'' | ' ' | ';' | '>' | '/'))
        .unwrap_or(rest.len());
    let label = normalize_label(&rest[..end]);
    if label.is_empty() {
        None
    } else {
        Some(label)
    }
}

/// 是否为可完整解码的字符集。
fn is_decodable(label: &str) -> bool {
    matches!(
        label,
        "utf-8"
            | "utf-16"
            | "utf-16le"
            | "utf-16be"
            | "gbk"
            | "gb18030"
            | "iso-8859-1"
            | "windows-1252"
            | "ascii"
            | "us-ascii"
    )
}

/// 按检测到的字符集解码响应体。
pub fn decode_body(body: &[u8], content_type: Option<&str>, html_head: &str) -> DecodedText {
    // BOM 优先于声明（RFC 6266 / HTML 规范均如此）。
    let bom = detect_bom(body);
    let declared = charset_from_content_type(content_type)
        .or_else(|| charset_from_html(html_head))
        .map(|l| normalize_label(&l));

    let label = match (bom, declared) {
        (Some(Bom::Utf8), _) => "utf-8".to_string(),
        (Some(Bom::Utf16Le), _) => "utf-16le".to_string(),
        (Some(Bom::Utf16Be), _) => "utf-16be".to_string(),
        (None, Some(l)) => l,
        (None, None) => "utf-8".to_string(),
    };

    let unsupported = if is_decodable(&label) {
        None
    } else {
        Some(label.clone())
    };

    let (bytes, bom_len) = match bom {
        Some(Bom::Utf8) => (body, 3),
        Some(Bom::Utf16Le) | Some(Bom::Utf16Be) => (body, 2),
        None => (body, 0),
    };
    let bytes = &bytes[bom_len.min(bytes.len())..];

    let text = match label.as_str() {
        "utf-16" => decode_utf16(bytes, bom),
        "utf-16le" => decode_utf16_with_order(bytes, true),
        "utf-16be" => decode_utf16_with_order(bytes, false),
        "gbk" => decode_gbk(bytes),
        "gb18030" => decode_gb18030(bytes),
        "iso-8859-1" => decode_latin1(bytes),
        "windows-1252" => decode_cp1252(bytes),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    };
    DecodedText {
        text,
        charset: label,
        unsupported,
    }
}

/// UTF-8 严格解码；非法序列返回错误。供 VM/native 上层按需使用，lib 内部走损失解码。
#[allow(dead_code)]
pub fn decode_utf8_strict(body: &[u8]) -> Result<String, String> {
    let (bytes, _) = strip_bom(body);
    String::from_utf8(bytes.to_vec()).map_err(|e| format!("非法 UTF-8 序列: {}", e))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Bom {
    Utf8,
    Utf16Le,
    Utf16Be,
}

fn detect_bom(body: &[u8]) -> Option<Bom> {
    if body.starts_with(&[0xEF, 0xBB, 0xBF]) {
        Some(Bom::Utf8)
    } else if body.starts_with(&[0xFF, 0xFE]) {
        Some(Bom::Utf16Le)
    } else if body.starts_with(&[0xFE, 0xFF]) {
        Some(Bom::Utf16Be)
    } else {
        None
    }
}

fn strip_bom(body: &[u8]) -> (&[u8], bool) {
    match detect_bom(body) {
        Some(Bom::Utf8) => (&body[3..], true),
        Some(_) => (&body[2..], true),
        None => (body, false),
    }
}

/// UTF-16 解码：BOM 决定字节序，无 BOM 时按 LE 处理（Windows 侧约定）。
fn decode_utf16(bytes: &[u8], bom: Option<Bom>) -> String {
    decode_utf16_with_order(bytes, bom != Some(Bom::Utf16Be))
}

fn decode_utf16_with_order(bytes: &[u8], little_endian: bool) -> String {
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| {
            if little_endian {
                u16::from_le_bytes([c[0], c[1]])
            } else {
                u16::from_be_bytes([c[0], c[1]])
            }
        })
        .collect();
    let mut out = String::with_capacity(units.len());
    for c in char::decode_utf16(units) {
        // 孤立代理项替换为 U+FFFD，不 panic、不静默丢字节。
        out.push(c.unwrap_or('\u{FFFD}'));
    }
    // 末尾奇数字节按 U+FFFD 提示。
    if bytes.len() % 2 == 1 {
        out.push('\u{FFFD}');
    }
    out
}

fn decode_latin1(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| char::from_u32(*b as u32).unwrap_or('\u{FFFD}'))
        .collect()
}

fn decode_cp1252(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| match cp1252_char(*b) {
            Some(c) => c,
            None => char::from_u32(*b as u32).unwrap_or('\u{FFFD}'),
        })
        .collect()
}

/// CP1252 0x80–0x9F 映射；未定义位置返回 None（回退 1:1）。
fn cp1252_char(b: u8) -> Option<char> {
    Some(match b {
        0x80 => '€',
        0x82 => '‚',
        0x83 => 'ƒ',
        0x84 => '„',
        0x85 => '…',
        0x86 => '†',
        0x87 => '‡',
        0x88 => 'ˆ',
        0x89 => '‰',
        0x8A => 'Š',
        0x8B => '‹',
        0x8C => 'Œ',
        0x8E => 'Ž',
        0x91 => '‘',
        0x92 => '’',
        0x93 => '“',
        0x94 => '”',
        0x95 => '•',
        0x96 => '–',
        0x97 => '—',
        0x98 => '˜',
        0x99 => '™',
        0x9A => 'š',
        0x9B => '›',
        0x9C => 'œ',
        0x9E => 'ž',
        0x9F => 'Ÿ',
        _ => return None,
    })
}

/// GBK 双字节码位查表；未定义组合返回 `None`。
fn gbk_lookup(hi: u8, lo: u8) -> Option<char> {
    if !(0x81..=0xFE).contains(&hi) || !(0x40..=0xFE).contains(&lo) {
        return None;
    }
    let row = (hi - 0x81) as usize;
    let cell = (lo - 0x40) as usize;
    let index = row * gbk_table::GBK_CELLS + cell;
    let delta = gbk_table::GBK_ROW_DELTA[index] as u32;
    if delta == 0 {
        return None;
    }
    let cp = gbk_table::GBK_ROW_BASE[row] + delta - 1;
    char::from_u32(cp)
}

/// GBK/GB2312 解码：ASCII 直通，双字节查表，无法识别的字节替换为 U+FFFD。
fn decode_gbk(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b < 0x80 {
            out.push(b as char);
            i += 1;
            continue;
        }
        if i + 1 < bytes.len() {
            if let Some(c) = gbk_lookup(b, bytes[i + 1]) {
                out.push(c);
                i += 2;
                continue;
            }
        }
        // 无法成对解码：单字节替换并前进 1 字节（不吞掉后续合法对）。
        out.push('\u{FFFD}');
        i += 1;
    }
    out
}

/// GB18030 解码：ASCII 直通；双字节同 GBK；四字节 `81-FE 30-39 81-FE 30-39` 查线性段表。
fn decode_gb18030(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b < 0x80 {
            out.push(b as char);
            i += 1;
            continue;
        }
        // 四字节序列
        if (0x81..=0xFE).contains(&b) && i + 3 < bytes.len() {
            let (b2, b3, b4) = (bytes[i + 1], bytes[i + 2], bytes[i + 3]);
            if (0x30..=0x39).contains(&b2)
                && (0x81..=0xFE).contains(&b3)
                && (0x30..=0x39).contains(&b4)
            {
                let index = (b as u32 - 0x81) * 10 * 126 * 10
                    + (b2 as u32 - 0x30) * 126 * 10
                    + (b3 as u32 - 0x81) * 10
                    + (b4 as u32 - 0x30);
                if let Some(cp) = gb18030_lookup(index) {
                    out.push(cp);
                    i += 4;
                    continue;
                }
            }
        }
        // 双字节（GBK 兼容区）
        if i + 1 < bytes.len() {
            if let Some(c) = gbk_lookup(b, bytes[i + 1]) {
                out.push(c);
                i += 2;
                continue;
            }
        }
        out.push('\u{FFFD}');
        i += 1;
    }
    out
}

/// 四字节 GB18030 线性序号 → 码位。
fn gb18030_lookup(index: u32) -> Option<char> {
    // 区间数很少（207）且有序，二分查找即可。
    let ranges = &gbk_table::GB18030_RANGES;
    let pos = ranges.partition_point(|r| r.0 <= index);
    if pos == 0 {
        return None;
    }
    let (_start, end, delta) = ranges[pos - 1];
    if index > end {
        return None;
    }
    let cp = index as i64 + delta;
    if cp < 0 {
        return None;
    }
    char::from_u32(cp as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_type_charset() {
        assert_eq!(
            charset_from_content_type(Some("text/html; charset=GBK")),
            Some("gbk".to_string())
        );
        assert_eq!(charset_from_content_type(Some("text/plain")), None);
        assert_eq!(
            charset_from_content_type(Some("text/html; charset=\"UTF-8\"")),
            Some("utf-8".to_string())
        );
    }

    #[test]
    fn meta_charset_detected() {
        let h = "<html><meta charset=\"UTF-8\"><body>x</body></html>";
        assert_eq!(charset_from_html(h), Some("utf-8".to_string()));
    }

    #[test]
    fn utf8_lossy_replaces_bad_bytes() {
        let d = decode_body(&[0x61, 0xFF, 0x62], None, "");
        assert_eq!(d.text, "a\u{FFFD}b");
        assert_eq!(d.charset, "utf-8");
        assert!(d.unsupported.is_none());
    }

    #[test]
    fn latin1_one_to_one() {
        let d = decode_body(
            &[0x61, 0xE9, 0x62],
            Some("text/html; charset=iso-8859-1"),
            "",
        );
        assert_eq!(d.text, "aéb");
    }

    #[test]
    fn cp1252_high_bytes() {
        let d = decode_body(&[0x80, 0x99], Some("text/html; charset=windows-1252"), "");
        assert_eq!(d.text, "€™");
    }

    #[test]
    fn bom_stripped() {
        let d = decode_body(&[0xEF, 0xBB, 0xBF, b'a'], None, "");
        assert_eq!(d.text, "a");
    }

    #[test]
    fn gbk_decodes_common_chinese() {
        // "你好" 的 GBK 编码
        let d = decode_body(
            &[0xC4, 0xE3, 0xBA, 0xC3],
            Some("text/html; charset=gbk"),
            "",
        );
        assert_eq!(d.text, "你好");
        assert_eq!(d.charset, "gbk");
        assert!(d.unsupported.is_none());
    }

    #[test]
    fn gbk_decodes_fullwidth_and_symbols() {
        // "Ａ①" 等 GBK 扩展区的经典样本
        let d = decode_body(
            &[0xA3, 0xC1, 0xA2, 0xD9],
            Some("text/html; charset=gbk"),
            "",
        );
        assert_eq!(d.text, "Ａ①");
    }

    #[test]
    fn gbk_invalid_byte_becomes_replacement() {
        let d = decode_body(&[0xFF, b'a'], Some("text/html; charset=gbk"), "");
        assert_eq!(d.text, "\u{FFFD}a");
    }

    #[test]
    fn gb18030_four_byte_sequence() {
        // U+0080 在 GB18030 中编码为 81 30 81 30
        let d = decode_body(
            &[0x81, 0x30, 0x81, 0x30],
            Some("text/html; charset=gb18030"),
            "",
        );
        assert_eq!(d.text, "\u{80}");
    }

    #[test]
    fn gb18030_emoji_range() {
        // U+1F600 的 GB18030 编码为 94 39 FC 36
        let d = decode_body(
            &[0x94, 0x39, 0xFC, 0x36],
            Some("text/html; charset=gb18030"),
            "",
        );
        assert_eq!(d.text, "\u{1F600}");
    }

    #[test]
    fn gbk_alias_gb2312() {
        let d = decode_body(&[0xC4, 0xE3], Some("text/html; charset=gb2312"), "");
        assert_eq!(d.charset, "gbk");
        assert_eq!(d.text, "你");
    }

    #[test]
    fn utf16le_bom_decoded() {
        let mut bytes = vec![0xFF, 0xFE];
        for u in "你好ab".encode_utf16() {
            bytes.extend_from_slice(&u.to_le_bytes());
        }
        let d = decode_body(&bytes, None, "");
        assert_eq!(d.text, "你好ab");
        assert_eq!(d.charset, "utf-16le");
        assert!(d.unsupported.is_none());
    }

    #[test]
    fn utf16be_bom_decoded() {
        let mut bytes = vec![0xFE, 0xFF];
        for u in "你好ab".encode_utf16() {
            bytes.extend_from_slice(&u.to_be_bytes());
        }
        let d = decode_body(&bytes, Some("text/html; charset=utf-16"), "");
        assert_eq!(d.text, "你好ab");
        assert_eq!(d.charset, "utf-16be");
    }

    #[test]
    fn utf16_without_bom_follows_label() {
        let mut bytes = Vec::new();
        for u in "AB".encode_utf16() {
            bytes.extend_from_slice(&u.to_le_bytes());
        }
        let d = decode_body(&bytes, Some("text/plain; charset=utf-16le"), "");
        assert_eq!(d.text, "AB");
        let d = decode_body(&bytes, Some("text/plain; charset=utf-16be"), "");
        assert_eq!(d.text, "\u{4100}\u{4200}");
    }

    #[test]
    fn utf16_surrogate_pair() {
        // 😀 = U+1F600，UTF-16 为 D83D DE00
        let bytes = [0xFF, 0xFE, 0x3D, 0xD8, 0x00, 0xDE];
        let d = decode_body(&bytes, None, "");
        assert_eq!(d.text, "😀");
    }

    #[test]
    fn big5_still_marked_unsupported() {
        let d = decode_body(&[0xA4, 0xA4], Some("text/html; charset=big5"), "");
        assert_eq!(d.unsupported.as_deref(), Some("big5"));
    }

    #[test]
    fn strict_utf8_rejects_bad_sequence() {
        assert!(decode_utf8_strict(&[0xFF]).is_err());
        assert_eq!(decode_utf8_strict(&[b'a', b'b']).unwrap(), "ab");
    }

    #[test]
    fn gbk_table_covers_expected_cell_count() {
        assert_eq!(gbk_table::GBK_ROW_DELTA.len(), 126 * 191);
        let defined = gbk_table::GBK_ROW_DELTA.iter().filter(|d| **d != 0).count();
        assert_eq!(defined, 21791, "GBK 已定义双字节组合数");
    }
}
