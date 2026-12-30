//! HTML 字符实体解码（子集）。
//!
//! 支持常见命名实体（`amp/lt/gt/quot/apos/nbsp/copy/reg/...`）、十进制 `&#..;`
//! 与十六进制 `&#x..;`。未知命名实体原样保留（不吞掉 `&name;`），非法数值码位替换为 U+FFFD。

/// 常见命名实体表。
const NAMED: &[(&str, char)] = &[
    ("amp", '&'),
    ("lt", '<'),
    ("gt", '>'),
    ("quot", '"'),
    ("apos", '\''),
    ("nbsp", '\u{00A0}'),
    ("copy", '©'),
    ("reg", '®'),
    ("trade", '™'),
    ("cent", '¢'),
    ("pound", '£'),
    ("yen", '¥'),
    ("euro", '€'),
    ("times", '×'),
    ("divide", '÷'),
    ("deg", '°'),
    ("sup2", '²'),
    ("sup3", '³'),
    ("micro", 'µ'),
    ("para", '¶'),
    ("sect", '§'),
    ("middot", '·'),
    ("ndash", '–'),
    ("mdash", '—'),
    ("hellip", '…'),
    ("bull", '•'),
    ("laquo", '«'),
    ("raquo", '»'),
    ("lsquo", '‘'),
    ("rsquo", '’'),
    ("ldquo", '“'),
    ("rdquo", '”'),
    ("dagger", '†'),
    ("Dagger", '‡'),
    ("brvbar", '¦'),
    ("shy", '\u{00AD}'),
    ("acute", '´'),
    ("cedil", '¸'),
    ("uml", '¨'),
    ("zwj", '\u{200D}'),
    ("zwnj", '\u{200C}'),
    ("ensp", '\u{2002}'),
    ("emsp", '\u{2003}'),
    ("thinsp", '\u{2009}'),
];

/// 解码一段文本中的 HTML 实体。
pub fn decode_entities(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'&' {
            if let Some((replacement, next)) = decode_at(input, i) {
                out.push(replacement);
                i = next;
                continue;
            }
        }
        out.push(input[i..].chars().next().unwrap());
        i += input[i..].chars().next().unwrap().len_utf8();
    }
    out
}

/// 若 `input[i]` 起为合法实体，返回 (替换字符, 下一偏移)；否则 None。
fn decode_at(input: &str, i: usize) -> Option<(char, usize)> {
    let rest = &input[i + 1..];
    let end = rest.find(';')?;
    let entity = &rest[..end];
    let next = i + 1 + end + 1;

    if let Some(hex) = entity
        .strip_prefix("#x")
        .or_else(|| entity.strip_prefix("#X"))
    {
        let code = u32::from_str_radix(hex, 16).ok()?;
        return Some((char::from_u32(code).unwrap_or('\u{FFFD}'), next));
    }
    if let Some(dec) = entity.strip_prefix('#') {
        let code = dec.parse::<u32>().ok()?;
        return Some((char::from_u32(code).unwrap_or('\u{FFFD}'), next));
    }
    for (name, ch) in NAMED {
        if *name == entity {
            return Some((*ch, next));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_common_named() {
        assert_eq!(
            decode_entities("a &amp; b &lt; c &gt; d &quot; e &apos; f"),
            "a & b < c > d \" e ' f"
        );
    }

    #[test]
    fn decode_numeric() {
        assert_eq!(decode_entities("&#65;&#66;"), "AB");
        assert_eq!(decode_entities("&#x41;&#x42;"), "AB");
    }

    #[test]
    fn unknown_entity_preserved() {
        assert_eq!(decode_entities("&nosuchen;"), "&nosuchen;");
        assert_eq!(decode_entities("&ampx;"), "&ampx;");
    }

    #[test]
    fn invalid_numeric_replaced() {
        assert_eq!(decode_entities("&#99999999;"), "\u{FFFD}");
    }

    #[test]
    fn bare_ampersand_kept() {
        assert_eq!(decode_entities("a & b"), "a & b");
    }
}
