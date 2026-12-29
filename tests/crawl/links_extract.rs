//! 链接提取：`javascript:/mailto:/data:` scheme 前缀 ASCII 大小写不敏感跳过；
//! 形态相似的相对路径/文本不得被误伤。

use mynux_crawl::{links, parse, Url};

fn base() -> Url {
    Url::parse("http://example.com/docs/index.html").unwrap()
}

#[test]
fn skips_javascript_mailto_data_in_upper_and_mixed_case() {
    let html = r##"
      <a href="JAVASCRIPT:alert(1)">upper js</a>
      <a href="JavaScript:doThings()">mixed js</a>
      <a href="MailTo:foo@example.com">mixed mailto</a>
      <a href="MAILTO:bar@example.com">upper mailto</a>
      <a href="DATA:text/plain,xxxx">upper data</a>
      <a href="Data:,bin">mixed data</a>
      <a href="#fragment">fragment</a>
    "##;
    let doc = parse(html);
    let extracted = links(&doc, &base());
    assert!(extracted.is_empty(), "unexpected links: {:?}", extracted);
}

#[test]
fn keeps_relative_text_looking_like_scheme_prefix() {
    let html = r#"
      <a href="/javascript-guide.html">relative js guide</a>
      <a href="notes/mailto-faq.html">relative mailto faq</a>
      <a href="data-sheet.pdf">relative data sheet</a>
      <a href="JavaScript">bare word javascript</a>
    "#;
    let doc = parse(html);
    let extracted = links(&doc, &base());
    let resolved: Vec<&str> = extracted.iter().map(|l| l.resolved.as_str()).collect();

    assert!(
        resolved.contains(&"http://example.com/javascript-guide.html"),
        "resolved: {:?}",
        resolved
    );
    assert!(
        resolved.contains(&"http://example.com/docs/notes/mailto-faq.html"),
        "resolved: {:?}",
        resolved
    );
    assert!(
        resolved.contains(&"http://example.com/docs/data-sheet.pdf"),
        "resolved: {:?}",
        resolved
    );
    assert!(
        resolved.contains(&"http://example.com/docs/JavaScript"),
        "resolved: {:?}",
        resolved
    );
}
