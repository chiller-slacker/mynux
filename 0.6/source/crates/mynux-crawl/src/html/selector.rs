//! CSS 选择器（0.5 子集）。
//!
//! 支持：标签 `div`、类 `.item`、id `#main`、属性存在 `[href]`、属性等于 `[href="/x"]`、
//! 属性前缀/后缀/包含/词匹配 `[a^=v]` `[a$=v]` `[a*=v]` `[a~=v]`；
//! 组合符：后代（空格）、子代 `>`、相邻兄弟 `+`、通用兄弟 `~`；逗号分组 `,`；
//! 伪类 `:first-child`、`:last-child`、`:nth-child(an+b|odd|even)`、`:not(简单选择器)`。
//!
//! 不支持：伪元素、属性大小写不敏感修饰 `i`、复杂 `:not(组合符)`、通配符 `*`。

use crate::error::CrawlError;
use crate::html::node::{Document, NodeId};

/// 属性比较操作符。
#[derive(Clone, Debug, PartialEq, Eq)]
enum AttrOp {
    Eq,
    Prefix,
    Suffix,
    Contains,
    Word,
}

/// 伪类。
#[derive(Clone, Debug, PartialEq, Eq)]
enum Pseudo {
    FirstChild,
    LastChild,
    NthChild(i32, i32),
    Not(Box<SimpleSelector>),
}

/// 单条件选择器。
#[derive(Clone, Debug, PartialEq, Eq)]
enum SimpleSelector {
    /// CSS universal selector (`*`).
    Universal,
    Tag(String),
    Class(String),
    Id(String),
    Attr(String),
    AttrOp(String, AttrOp, String),
    Pseudo(Pseudo),
}

/// 组合符。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Combinator {
    Descendant,
    Child,
    AdjSibling,
    Sibling,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Step {
    combinator: Combinator,
    compound: Vec<SimpleSelector>,
}

/// 一个复合选择器（头条件 + 组合符链）。
#[derive(Clone, Debug, PartialEq, Eq)]
struct Complex {
    head: Vec<SimpleSelector>,
    steps: Vec<Step>,
}

/// 解析后的选择器（逗号分组的并集）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selector {
    alternatives: Vec<Complex>,
}

impl Selector {
    /// 解析选择器字符串。
    pub fn parse(input: &str) -> Result<Selector, CrawlError> {
        let alternatives = split_commas(input)
            .iter()
            .map(|part| parse_complex(part))
            .collect::<Result<Vec<_>, _>>()?;
        if alternatives.is_empty() {
            return Err(CrawlError::parse("empty selector"));
        }
        Ok(Self { alternatives })
    }

    /// 按文档顺序返回所有匹配节点。
    pub fn select(&self, doc: &Document) -> Vec<NodeId> {
        doc.element_ids()
            .into_iter()
            .filter(|id| self.matches(doc, *id))
            .collect()
    }

    fn matches(&self, doc: &Document, id: NodeId) -> bool {
        self.alternatives
            .iter()
            .any(|complex| matches_complex(doc, id, complex))
    }
}

fn matches_complex(doc: &Document, id: NodeId, complex: &Complex) -> bool {
    if !compound_match(doc, id, &complex.head) {
        return false;
    }
    let mut cur = id;
    for step in complex.steps.iter().rev() {
        let Some(next) = (match step.combinator {
            Combinator::Descendant => match_ancestor(doc, cur, &step.compound),
            Combinator::Child => match_parent(doc, cur, &step.compound),
            Combinator::AdjSibling => match_prev_sibling(doc, cur, &step.compound),
            Combinator::Sibling => match_any_earlier_sibling(doc, cur, &step.compound),
        }) else {
            return false;
        };
        cur = next;
    }
    true
}

fn compound_match(doc: &Document, id: NodeId, selectors: &[SimpleSelector]) -> bool {
    selectors.iter().all(|s| simple_match(doc, id, s))
}

fn simple_match(doc: &Document, id: NodeId, sel: &SimpleSelector) -> bool {
    let node = match doc.node(id) {
        Some(n) => n,
        None => return false,
    };
    match sel {
        SimpleSelector::Universal => true,
        SimpleSelector::Tag(t) => node.tag() == Some(t.as_str()),
        SimpleSelector::Class(c) => node.classes().iter().any(|x| x == c),
        SimpleSelector::Id(i) => node.id() == Some(i.as_str()),
        SimpleSelector::Attr(a) => node.attr(a).is_some(),
        SimpleSelector::AttrOp(a, op, v) => match node.attr(a) {
            Some(attr) => match op {
                AttrOp::Eq => attr == v,
                AttrOp::Prefix => attr.starts_with(v.as_str()),
                AttrOp::Suffix => attr.ends_with(v.as_str()),
                AttrOp::Contains => attr.contains(v.as_str()),
                AttrOp::Word => attr.split_whitespace().any(|w| w == v.as_str()),
            },
            None => false,
        },
        SimpleSelector::Pseudo(p) => pseudo_match(doc, id, p),
    }
}

fn pseudo_match(doc: &Document, id: NodeId, p: &Pseudo) -> bool {
    let r = match p {
        Pseudo::FirstChild => doc.element_sibling_index(id) == 0,
        Pseudo::LastChild => doc.element_sibling_index(id) == doc.element_sibling_count(id) - 1,
        Pseudo::NthChild(a, b) => {
            // CSS nth-child 为 1-based 序号。
            let idx = doc.element_sibling_index(id) as i32 + 1;
            if *a == 0 {
                idx == *b
            } else {
                (idx - b) >= 0 && (idx - b) % a == 0
            }
        }
        Pseudo::Not(inner) => !simple_match(doc, id, inner),
    };
    r
}

fn match_ancestor(doc: &Document, id: NodeId, compound: &[SimpleSelector]) -> Option<NodeId> {
    let mut cur = doc.node(id).and_then(|n| n.parent);
    while let Some(a) = cur {
        if compound_match(doc, a, compound) {
            return Some(a);
        }
        cur = doc.node(a).and_then(|n| n.parent);
    }
    None
}

fn match_parent(doc: &Document, id: NodeId, compound: &[SimpleSelector]) -> Option<NodeId> {
    let parent = doc.node(id).and_then(|n| n.parent)?;
    if compound_match(doc, parent, compound) {
        Some(parent)
    } else {
        None
    }
}

fn match_prev_sibling(doc: &Document, id: NodeId, compound: &[SimpleSelector]) -> Option<NodeId> {
    let siblings = doc.element_children(id);
    let pos = siblings.iter().position(|c| *c == id)?;
    if pos == 0 {
        return None;
    }
    let prev = siblings[pos - 1];
    if compound_match(doc, prev, compound) {
        Some(prev)
    } else {
        None
    }
}

fn match_any_earlier_sibling(
    doc: &Document,
    id: NodeId,
    compound: &[SimpleSelector],
) -> Option<NodeId> {
    let siblings = doc.element_children(id);
    let pos = siblings.iter().position(|c| *c == id)?;
    for &s in &siblings[..pos] {
        if compound_match(doc, s, compound) {
            return Some(s);
        }
    }
    None
}

/// 按顶层逗号切分（括号/方括号内的逗号不切）。
fn split_commas(input: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    for (i, c) in input.char_indices() {
        match c {
            '[' | '(' => depth += 1,
            ']' | ')' => depth -= 1,
            ',' if depth == 0 => {
                out.push(input[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    let tail = input[start..].trim();
    if !tail.is_empty() {
        out.push(tail);
    }
    out
}

fn parse_complex(part: &str) -> Result<Complex, CrawlError> {
    let bytes = part.as_bytes();
    let mut i = 0usize;
    let mut compounds: Vec<Vec<SimpleSelector>> = Vec::new();
    // combinators[j] 为 C[j] 与 C[j+1] 之间的组合符。
    let mut combinators: Vec<Combinator> = Vec::new();
    let mut pending = Combinator::Descendant;

    while i < bytes.len() {
        match bytes[i] {
            b'>' | b'+' | b'~' => {
                pending = match bytes[i] {
                    b'>' => Combinator::Child,
                    b'+' => Combinator::AdjSibling,
                    _ => Combinator::Sibling,
                };
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
            }
            c if c.is_ascii_whitespace() => {
                i += 1;
            }
            _ => {
                let (compound, next) = parse_compound(part, i)?;
                if !compounds.is_empty() {
                    combinators.push(pending);
                }
                compounds.push(compound);
                pending = Combinator::Descendant;
                i = next;
            }
        }
    }

    if compounds.is_empty() {
        return Err(CrawlError::parse(format!("invalid selector '{}'", part)));
    }

    // 最右 compound 作为匹配目标（head），其余由近及远入链。
    let head = compounds.pop().unwrap();
    let k = compounds.len();
    let mut steps = Vec::new();
    for j in (0..k).rev() {
        steps.push(Step {
            combinator: combinators[j],
            compound: compounds[j].clone(),
        });
    }
    Ok(Complex { head, steps })
}

/// 解析从 `offset` 起的一个复合选择器，返回 (条件列表, 下一偏移)。
fn parse_compound(input: &str, offset: usize) -> Result<(Vec<SimpleSelector>, usize), CrawlError> {
    let bytes = input.as_bytes();
    let mut i = offset;
    let mut out = Vec::new();

    while i < bytes.len() {
        match bytes[i] {
            b'*' => {
                out.push(SimpleSelector::Universal);
                i += 1;
            }
            b'#' => {
                i += 1;
                let start = i;
                while i < bytes.len() && is_ident(bytes[i]) {
                    i += 1;
                }
                out.push(SimpleSelector::Id(input[start..i].to_string()));
            }
            b'.' => {
                i += 1;
                let start = i;
                while i < bytes.len() && is_ident(bytes[i]) {
                    i += 1;
                }
                out.push(SimpleSelector::Class(input[start..i].to_string()));
            }
            b'[' => {
                let (attr, next) = parse_attr(input, i)?;
                out.push(attr);
                i = next;
            }
            b':' => {
                let (pseudo, next) = parse_pseudo(input, i)?;
                out.push(SimpleSelector::Pseudo(pseudo));
                i = next;
            }
            b'>' | b'+' | b'~' | b',' | b')' | b']' => break,
            c if c.is_ascii_whitespace() => break,
            _ => {
                let start = i;
                while i < bytes.len() && is_ident(bytes[i]) {
                    i += 1;
                }
                if start == i {
                    return Err(CrawlError::parse(format!(
                        "invalid selector at '{}'",
                        &input[offset..]
                    )));
                }
                out.push(SimpleSelector::Tag(input[start..i].to_string()));
            }
        }
    }

    if out.is_empty() {
        Err(CrawlError::parse("empty compound selector"))
    } else {
        Ok((out, i))
    }
}

fn parse_attr(input: &str, offset: usize) -> Result<(SimpleSelector, usize), CrawlError> {
    let bytes = input.as_bytes();
    let mut i = offset + 1; // 跳过 '['
    let name_start = i;
    while i < bytes.len()
        && bytes[i] != b'='
        && bytes[i] != b']'
        && bytes[i] != b'^'
        && bytes[i] != b'$'
        && bytes[i] != b'*'
        && bytes[i] != b'~'
    {
        i += 1;
    }
    let name = input[name_start..i].trim().to_string();
    if name.is_empty() {
        return Err(CrawlError::parse("empty attribute name"));
    }

    let op = match bytes.get(i).copied() {
        Some(b'=') => {
            i += 1;
            Some(AttrOp::Eq)
        }
        Some(b'^') if bytes.get(i + 1) == Some(&b'=') => {
            i += 2;
            Some(AttrOp::Prefix)
        }
        Some(b'$') if bytes.get(i + 1) == Some(&b'=') => {
            i += 2;
            Some(AttrOp::Suffix)
        }
        Some(b'*') if bytes.get(i + 1) == Some(&b'=') => {
            i += 2;
            Some(AttrOp::Contains)
        }
        Some(b'~') if bytes.get(i + 1) == Some(&b'=') => {
            i += 2;
            Some(AttrOp::Word)
        }
        _ => None,
    };

    let value = match op {
        None => String::new(),
        Some(_) => {
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            read_attr_value(input, &mut i)?
        }
    };

    while i < bytes.len() && bytes[i] != b']' {
        i += 1;
    }
    if i < bytes.len() {
        i += 1; // 跳过 ']'
    }

    let sel = match op {
        None => SimpleSelector::Attr(name),
        Some(op) => SimpleSelector::AttrOp(name, op, value),
    };
    Ok((sel, i))
}

fn read_attr_value(input: &str, i: &mut usize) -> Result<String, CrawlError> {
    let bytes = input.as_bytes();
    if *i >= bytes.len() {
        return Ok(String::new());
    }
    let quote = bytes[*i];
    if quote == b'"' || quote == b'\'' {
        *i += 1;
        let start = *i;
        while *i < bytes.len() && bytes[*i] != quote {
            *i += 1;
        }
        let v = input[start..*i].to_string();
        if *i < bytes.len() {
            *i += 1;
        }
        Ok(v)
    } else {
        let start = *i;
        while *i < bytes.len() && bytes[*i] != b']' && !bytes[*i].is_ascii_whitespace() {
            *i += 1;
        }
        Ok(input[start..*i].to_string())
    }
}

fn parse_pseudo(input: &str, offset: usize) -> Result<(Pseudo, usize), CrawlError> {
    let bytes = input.as_bytes();
    let mut i = offset + 1; // 跳过 ':'
    let name_start = i;
    while i < bytes.len() && (is_ident(bytes[i]) || bytes[i] == b'-') {
        i += 1;
    }
    let name = input[name_start..i].to_ascii_lowercase();

    match name.as_str() {
        "first-child" => Ok((Pseudo::FirstChild, i)),
        "last-child" => Ok((Pseudo::LastChild, i)),
        "nth-child" => {
            if bytes.get(i) != Some(&b'(') {
                return Err(CrawlError::parse(":nth-child 缺少参数括号"));
            }
            let (a, b, next) = parse_nth(input, i)?;
            Ok((Pseudo::NthChild(a, b), next))
        }
        "not" => {
            if bytes.get(i) != Some(&b'(') {
                return Err(CrawlError::parse(":not 缺少参数括号"));
            }
            i += 1;
            let (inner, next) = parse_compound(input, i)?;
            if inner.len() != 1 {
                return Err(CrawlError::parse(":not 仅支持简单选择器"));
            }
            let mut j = next;
            while j < bytes.len() && bytes[j] != b')' {
                j += 1;
            }
            if j < bytes.len() {
                j += 1;
            }
            Ok((Pseudo::Not(Box::new(inner.into_iter().next().unwrap())), j))
        }
        other => Err(CrawlError::parse(format!("不支持的伪类 :{}", other))),
    }
}

/// 解析 `an+b` / `odd` / `even` / `n`，返回 (a, b) 与下一偏移。
fn parse_nth(input: &str, offset: usize) -> Result<(i32, i32, usize), CrawlError> {
    let bytes = input.as_bytes();
    let mut i = offset + 1; // '('
    let start = i;
    while i < bytes.len() && bytes[i] != b')' {
        i += 1;
    }
    let arg = input[start..i].trim().to_ascii_lowercase();
    if i < bytes.len() {
        i += 1; // ')'
    }

    let (a, b) = match arg.as_str() {
        "odd" => (2, 1),
        "even" => (2, 0),
        "n" => (1, 0),
        "" => (0, 0),
        _ => parse_an_b(&arg)?,
    };
    Ok((a, b, i))
}

fn parse_an_b(arg: &str) -> Result<(i32, i32), CrawlError> {
    let Some(n_pos) = arg.find('n') else {
        let b: i32 = arg
            .parse()
            .map_err(|_| CrawlError::parse(format!("非法 nth-child 参数 {}", arg)))?;
        return Ok((0, b));
    };
    let a_str = arg[..n_pos].trim();
    let a: i32 = match a_str {
        "" | "+" => 1,
        "-" => -1,
        _ => a_str
            .parse()
            .map_err(|_| CrawlError::parse(format!("非法 nth-child 参数 {}", arg)))?,
    };
    let b_str = arg[n_pos + 1..].trim();
    let b: i32 = if b_str.is_empty() {
        0
    } else {
        b_str
            .parse()
            .map_err(|_| CrawlError::parse(format!("非法 nth-child 参数 {}", arg)))?
    };
    Ok((a, b))
}

fn is_ident(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'-' || c == b'_'
}

#[cfg(test)]
mod tests {
    use super::Selector;
    use crate::html::parser::parse;

    #[test]
    fn universal_selector_matches_all_elements() {
        let doc = parse("<html><body><div>A</div><span>B</span></body></html>");
        let selector = Selector::parse("*").expect("universal selector parses");
        assert_eq!(selector.select(&doc).len(), 4);
    }

    #[test]
    fn universal_selector_works_in_compounds_and_combinators() {
        let doc = parse("<div><span>A</span><span>B</span></div><p>C</p>");
        let selector = Selector::parse("div > *").expect("compound universal parses");
        assert_eq!(selector.select(&doc).len(), 2);
    }
}
