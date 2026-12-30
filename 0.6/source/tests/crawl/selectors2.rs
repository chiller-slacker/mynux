//! 增强选择器：属性子串操作符、子代/兄弟组合符、逗号分组与伪类（离线纯逻辑）。

mod common;

use mynux_crawl::lang::{select_attr, select_text};

const HTML: &str = r#"
<html><body>
<div id="page">
  <ul class="list">
    <li class="item first" data-role="article">A</li>
    <li class="item" data-role="article">B</li>
    <li class="item" data-role="note">C</li>
    <li class="item" data-role="article">D</li>
  </ul>
  <p class="lead">Intro</p>
  <div class="card"><span class="title">Card T</span></div>
</div>
</body></html>
"#;

fn texts(sel: &str) -> Vec<String> {
    select_text(HTML, sel).expect("选择器合法")
}

#[test]
fn attribute_existence_and_equality() {
    assert_eq!(texts("[data-role]"), vec!["A", "B", "C", "D"]);
    assert_eq!(texts("[data-role=article]"), vec!["A", "B", "D"]);
}

#[test]
fn attribute_substring_ops() {
    assert_eq!(texts("[class^=item]"), vec!["A", "B", "C", "D"]);
    assert_eq!(texts("[data-role$=note]"), vec!["C"]);
    assert_eq!(texts("[data-role*=rtic]"), vec!["A", "B", "D"]);
    assert_eq!(texts("[class~=first]"), vec!["A"]);
}

#[test]
fn combinators_child_sibling() {
    assert_eq!(texts("ul > li"), vec!["A", "B", "C", "D"]);
    assert_eq!(texts("li.first + li"), vec!["B"]);
    assert_eq!(texts("li.first ~ li"), vec!["B", "C", "D"]);
}

#[test]
fn comma_group_union() {
    assert_eq!(texts(".lead, .title"), vec!["Intro", "Card T"]);
}

#[test]
fn pseudo_child_positions() {
    assert_eq!(texts("li:first-child"), vec!["A"]);
    assert_eq!(texts("li:last-child"), vec!["D"]);
    assert_eq!(texts("li:nth-child(2)"), vec!["B"]);
    assert_eq!(texts("li:nth-child(odd)"), vec!["A", "C"]);
}

#[test]
fn not_pseudo() {
    assert_eq!(texts("li:not([data-role=note])"), vec!["A", "B", "D"]);
}

#[test]
fn attr_values_decoded_entities() {
    let html = r#"<a href="/x?a=1&amp;b=2" title="It&#39;s &lt;ok&gt;">link</a>"#;
    let href = select_attr(html, "a", "href").unwrap();
    assert_eq!(href, vec!["/x?a=1&b=2"]);
    let title = select_attr(html, "a", "title").unwrap();
    assert_eq!(title, vec!["It's <ok>"]);
}
