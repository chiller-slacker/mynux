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
fn gbk_marked_unsupported() {
    let d = decode_charset(&[0xC4, 0xE3], Some("text/html; charset=gbk"), "");
    assert_eq!(d.unsupported.as_deref(), Some("gbk"));
}
