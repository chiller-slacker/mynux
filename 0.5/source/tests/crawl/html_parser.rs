//! HTML 容错解析节点树测试。

use mynux_crawl::{parse, Document, NodeKind};

const FIXTURE: &str = r#"<!DOCTYPE html>
<html>
<head><title>页面标题</title></head>
<body>
  <h1 class="main" id="top">你好</h1>
  <p class="intro" data-x="123">正文<a href="/next">链接</a></p>
  <!-- 这是一条注释 -->
  <img src="/pic.png" alt="示意图">
</body>
</html>"#;

fn find_by_tag(doc: &Document, tag: &str) -> Option<mynux_crawl::NodeId> {
    doc.element_ids()
        .into_iter()
        .find(|id| doc.node(*id).and_then(|n| n.tag()) == Some(tag))
}

#[test]
fn parses_doctype_comment_and_elements() {
    let doc = parse(FIXTURE);

    // doctype 保留为节点。
    let has_doctype = doc
        .descendants(doc.root())
        .iter()
        .any(|id| matches!(&doc.node(*id).unwrap().kind, NodeKind::Doctype(_)));
    assert!(has_doctype);

    // 注释保留。
    let has_comment = doc
        .descendants(doc.root())
        .iter()
        .any(|id| {
            matches!(&doc.node(*id).unwrap().kind, NodeKind::Comment(c) if c.contains("注释"))
        });
    assert!(has_comment);
}

#[test]
fn extracts_element_attrs_and_text() {
    let doc = parse(FIXTURE);

    let h1 = find_by_tag(&doc, "h1").expect("h1");
    let h1 = doc.node(h1).unwrap();
    assert_eq!(h1.tag(), Some("h1"));
    assert_eq!(h1.classes(), &["main".to_string()]);
    assert_eq!(h1.id(), Some("top"));
    assert_eq!(doc.text(h1.id), "你好");

    let p = find_by_tag(&doc, "p").expect("p");
    let p = doc.node(p).unwrap();
    assert_eq!(p.attr("data-x"), Some("123"));
    assert_eq!(p.classes(), &["intro".to_string()]);
}

#[test]
fn parses_nested_text_and_anchor() {
    let doc = parse(FIXTURE);
    let a = find_by_tag(&doc, "a").expect("a");
    let a = doc.node(a).unwrap();
    assert_eq!(a.attr("href"), Some("/next"));
    assert_eq!(doc.text(a.id), "链接");

    let img = find_by_tag(&doc, "img").expect("img");
    let img = doc.node(img).unwrap();
    assert_eq!(img.attr("src"), Some("/pic.png"));
    assert_eq!(img.attr("alt"), Some("示意图"));
}

#[test]
fn tolerates_malformed_markup() {
    // 未闭合标签、错配标签、非法属性值不应导致解析 panic。
    let messy = "<div><span>文本<p class=quoted>后半";
    let doc = parse(messy);
    let div = find_by_tag(&doc, "div").expect("div");
    assert!(!doc.descendants(div).is_empty());
}

#[test]
fn keeps_text_across_siblings() {
    let doc = parse("<p>第一段<strong>加粗</strong>第二段</p>");
    let p = find_by_tag(&doc, "p").expect("p");
    assert_eq!(doc.text(p), "第一段加粗第二段");
}
