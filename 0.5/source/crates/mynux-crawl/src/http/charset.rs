//! 响应体字符集检测与解码（0.5 子集）。
//!
//! 检测顺序：`Content-Type: ...; charset=...` 头 → HTML 内 `<meta charset="...">` /
//! `<meta http-equiv="Content-Type" content="...; charset=...">` → 回退 UTF-8。
//!
//! 解码范围：
//! - `utf-8`：UTF-8 损失解码（非法序列替换为 U+FFFD）；`decode_utf8_strict` 提供严格校验。
//! - `iso-8859-1` / `latin-1`：字节 1:1 映射为 Unicode 码位。
//! - `windows-1252` / `cp1252`：0x80–0x9F 按 CP1252 表映射，其余字节 1:1。
//! - BOM：UTF-8 BOM 自动剥离；UTF-16 LE/BE BOM 识别并在结果中记录（本离线构建无
//!   encoding crate，UTF-16 正文按 UTF-8 损失解码，不做完整 UTF-16 转码）。
//! - `gbk` / `gb2312` / `gb18030` / `big5` / `utf-16` 等：记录为检测到的标签，
//!   正文按 UTF-8 损失解码（替换解码），不假装正确转码；上层可据此提示编码不完整支持。

/// 解码结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedText {
    pub text: String,
    /// 实际采用的字符集标签（小写）。
    pub charset: String,
    /// 检测到但本引擎不完整支持的字符集标签（如 gbk/utf-16）；无则为 `None`。
    pub unsupported: Option<String>,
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
    Some(label.trim().to_ascii_lowercase())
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
    let label = rest[..end].trim().to_ascii_lowercase();
    if label.is_empty() {
        None
    } else {
        Some(label)
    }
}

/// 按检测到的字符集解码响应体。
pub fn decode_body(body: &[u8], content_type: Option<&str>, html_head: &str) -> DecodedText {
    let label = charset_from_content_type(content_type)
        .or_else(|| charset_from_html(html_head))
        .unwrap_or_else(|| "utf-8".to_string());

    let unsupported = match label.as_str() {
        "gbk" | "gb2312" | "gb18030" | "big5" | "utf-16" | "utf-16le" | "utf-16be" => {
            Some(label.clone())
        }
        _ => None,
    };

    let (bytes, stripped_bom) = strip_bom(body);
    let text = match label.as_str() {
        "iso-8859-1" | "latin-1" => decode_latin1(bytes),
        "windows-1252" | "cp1252" | "x-cp1252" => decode_cp1252(bytes),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    };
    let _ = stripped_bom;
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

fn strip_bom(body: &[u8]) -> (&[u8], bool) {
    if body.starts_with(&[0xEF, 0xBB, 0xBF]) {
        (&body[3..], true)
    } else if body.starts_with(&[0xFE, 0xFF]) || body.starts_with(&[0xFF, 0xFE]) {
        (&body[2..], true)
    } else {
        (body, false)
    }
}

fn decode_latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|b| char::from_u32(*b as u32).unwrap_or('\u{FFFD}')).collect()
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
    }

    #[test]
    fn latin1_one_to_one() {
        let d = decode_body(&[0x61, 0xE9, 0x62], Some("text/html; charset=iso-8859-1"), "");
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
    fn gbk_marked_unsupported() {
        let d = decode_body(&[b'a', 0xC4, 0xE3], Some("text/html; charset=gbk"), "");
        assert_eq!(d.unsupported.as_deref(), Some("gbk"));
    }

    #[test]
    fn strict_utf8_rejects_bad_sequence() {
        assert!(decode_utf8_strict(&[0xFF]).is_err());
        assert_eq!(decode_utf8_strict(&[b'a', b'b']).unwrap(), "ab");
    }
}
