//! 选择器测试：tag / .class / #id / [attr] / [attr=value] / 后代组合。

use mynux_crawl::{parse, Selector};

const FIXTURE: &str = r#"
<div id="page">
  <div class="card" data-role="article">
    <h2 class="title">A</h2>
    <p class="title">B</p>
  </div>
  <span class="card">C</span>
</div>"#;

fn count(selector: &str) -> usize {
    let doc = parse(FIXTURE);
    Selector::parse(selector).unwrap().select(&doc).len()
}

#[test]
fn tag_selector() {
    assert_eq!(count("div"), 2);
    assert_eq!(count("h2"), 1);
    assert_eq!(count("section"), 0);
}

#[test]
fn class_selector() {
    assert_eq!(count(".card"), 2);
    assert_eq!(count(".title"), 2);
}

#[test]
fn id_selector() {
    assert_eq!(count("#page"), 1);
}

#[test]
fn attribute_selectors() {
    assert_eq!(count("[data-role]"), 1);
    assert_eq!(count("[data-role=article]"), 1);
    assert_eq!(count("[data-role=missing]"), 0);
}

#[test]
fn descendant_combinator() {
    assert_eq!(count("div h2"), 1);
    assert_eq!(count(".card p"), 1);
    assert_eq!(count("div .title"), 2);
    assert_eq!(count("span .title"), 0);
}

#[test]
fn compound_selector() {
    let doc = parse(FIXTURE);
    let ids = Selector::parse("div.card").unwrap().select(&doc);
    assert_eq!(ids.len(), 1);
    assert_eq!(doc.node(ids[0]).unwrap().attr("data-role"), Some("article"));
}
