//! 编码/实体/meta/链接过滤（离线纯逻辑 + 字符集解码）。

mod common;

use mynux_crawl::http::decode_charset;
use mynux_crawl::lang::{decode_text, extract_links, extract_meta, select_text};

const HTML: &str = r#"
<html><head>
<title> T &amp; C </title>
<meta name="description" content="A &amp; B">
<link rel="canonical" href="/c">
</head><body>
<p>  a   b  </p>
<a href="tel:12345">t</a>
<a href="mailto:x@y.com">m</a>
<a href="javascript:void(0)">j</a>
<a href="/page">p</a>
</body></html>
"#;

#[test]
fn meta_title_description_canonical_decoded() {
    let m = extract_meta(HTML);
    assert_eq!(m.title.as_deref(), Some("T & C"));
    assert_eq!(m.description.as_deref(), Some("A & B"));
    assert_eq!(m.canonical.as_deref(), Some("/c"));
}

#[test]
fn links_filter_non_http_schemes() {
    let links = extract_links(HTML, "http://127.0.0.1/");
    assert_eq!(links, vec!["http://127.0.0.1/page"]);
}

#[test]
fn entity_decode_pure() {
    assert_eq!(decode_text("&lt;b&gt; &amp; &quot;x&quot;"), "<b> & \"x\"");
    assert_eq!(decode_text("&#65;&#x42;"), "AB");
}

#[test]
fn text_collapses_whitespace() {
    let t = select_text(HTML, "p").unwrap();
    assert_eq!(t, vec!["a b"]);
}

#[test]
fn charset_decode_latin1_and_cp1252() {
    let d = decode_charset(&[0x61, 0xE9], Some("text/html; charset=iso-8859-1"), "");
    assert_eq!(d.text, "aé");
    let d = decode_charset(&[0x80, 0x99], Some("text/html; charset=windows-1252"), "");
    assert_eq!(d.text, "€™");
}

#[test]
fn big5_marked_unsupported() {
    let d = decode_charset(&[0xA4, 0xA4], Some("text/html; charset=big5"), "");
    assert_eq!(d.unsupported.as_deref(), Some("big5"));
}

// ---- GBK / GB18030 全量对照（数据文件由 Python 标准库编解码器导出）----

#[test]
fn gbk_decodes_every_defined_double_byte_combination() {
    let bin = include_bytes!("data/gbk_all.bin");
    let want =
        std::str::from_utf8(include_bytes!("data/gbk_all.txt")).expect("对照文本必须是 UTF-8");
    let d = decode_charset(bin, Some("text/html; charset=gbk"), "");
    assert_eq!(d.text, want, "GBK 全量 21791 个双字节组合必须逐字符一致");
    assert!(d.unsupported.is_none());
}

#[test]
fn gb18030_decodes_sampled_four_byte_sequences() {
    let bin = include_bytes!("data/gb18030_sample.bin");
    let want = std::str::from_utf8(include_bytes!("data/gb18030_sample.txt"))
        .expect("对照文本必须是 UTF-8");
    let d = decode_charset(bin, Some("text/html; charset=gb18030"), "");
    assert_eq!(d.text, want, "GB18030 四字节区抽样必须逐字符一致");
}

#[test]
fn gbk_no_longer_reported_unsupported() {
    let d = decode_charset(&[0xC4, 0xE3], Some("text/html; charset=gbk"), "");
    assert_eq!(d.text, "你");
    assert!(d.unsupported.is_none());
}

#[test]
fn utf16_decoded_families() {
    let mut le = vec![0xFF, 0xFE];
    for u in "中文".encode_utf16() {
        le.extend_from_slice(&u.to_le_bytes());
    }
    assert_eq!(decode_charset(&le, None, "").text, "中文");

    let mut be = vec![0xFE, 0xFF];
    for u in "中文".encode_utf16() {
        be.extend_from_slice(&u.to_be_bytes());
    }
    assert_eq!(decode_charset(&be, None, "").text, "中文");
}
