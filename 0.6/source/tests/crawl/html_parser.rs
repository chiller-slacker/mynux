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
    let has_comment = doc.descendants(doc.root()).iter().any(
        |id| matches!(&doc.node(*id).unwrap().kind, NodeKind::Comment(c) if c.contains("注释")),
    );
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

#[test]
fn bare_fragment_siblings_keep_document_order() {
    // 无包裹容器的顶层兄弟节点必须按文档顺序返回（0.5 曾逆序返回）。
    let doc = parse("<a>1</a><a>2</a><a>3</a>");
    let ids = doc.element_ids();
    let texts: Vec<String> = ids.iter().map(|id| doc.text(*id)).collect();
    assert_eq!(texts, vec!["1", "2", "3"]);

    // links / select_attr 走同一顺序。
    let links =
        mynux_crawl::lang::extract_links("<a href='/x'>1</a><a href='/y'>2</a>", "http://h.test/");
    assert_eq!(links, vec!["http://h.test/x", "http://h.test/y"]);
    let attrs = mynux_crawl::lang::select_attr("<a href='/x'>1</a><a href='/y'>2</a>", "a", "href")
        .unwrap();
    assert_eq!(attrs, vec!["/x", "/y"]);
}

#[test]
fn script_and_style_raw_text_do_not_create_markup_or_visible_text() {
    let html = r#"<html><head><script>const fake = "<a href='/fake'>x</a>";</script><style>.x::after{content:"<img src='/fake.png'>"}</style><title>Real title</title></head><body><p>Visible</p></body></html>"#;
    let doc = parse(html);
    let elements = doc.element_ids();
    assert_eq!(
        elements
            .iter()
            .filter(|id| doc.node(**id).and_then(|n| n.tag()) == Some("a"))
            .count(),
        0
    );
    assert_eq!(
        elements
            .iter()
            .filter(|id| doc.node(**id).and_then(|n| n.tag()) == Some("img"))
            .count(),
        0
    );
    let body = find_by_tag(&doc, "body").expect("body");
    assert_eq!(doc.text_normalized(body), "Visible");
    assert_eq!(
        mynux_crawl::lang::extract_links(html, "http://example.test/"),
        Vec::<String>::new()
    );
}

#[test]
fn unterminated_script_and_style_tags_do_not_panic_or_index_past_input() {
    for html in [
        "<script",
        "<style foo",
        "<script>中文 <b>",
        "<style>颜色 <a>",
        "<script 中文",
        "<style css",
    ] {
        let doc = parse(html);
        assert!(
            !doc.element_ids().is_empty(),
            "parser should preserve a malformed tag node: {html}"
        );
    }
    for html in ["<script>中文 <b>", "<style>颜色 <a>"] {
        let doc = parse(html);
        assert!(
            !doc.text(doc.root()).is_empty(),
            "parser should preserve raw tail: {html}"
        );
    }
}

#[test]
fn wrapped_fragment_siblings_keep_document_order() {
    let doc = parse("<div><a>1</a><a>2</a><a>3</a></div>");
    let texts: Vec<String> = doc.element_ids().iter().map(|id| doc.text(*id)).collect();
    // 第一个元素是 div（其文本为 123），随后是三个 a。
    assert_eq!(texts[0], "123");
    assert_eq!(&texts[1..], &["1", "2", "3"]);
}

#[test]
fn descendant_order_is_document_order_for_deep_tree() {
    let doc = parse("<r><b><i>1</i><i>2</i></b><b><i>3</i></b></r>");
    let texts: Vec<String> = doc
        .element_ids()
        .iter()
        .map(|id| {
            format!(
                "{}:{}",
                doc.node(*id).and_then(|n| n.tag()).unwrap_or(""),
                doc.text(*id)
            )
        })
        .collect();
    assert_eq!(texts, vec!["r:123", "b:12", "i:1", "i:2", "b:3", "i:3"]);
}
