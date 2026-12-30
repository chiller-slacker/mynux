//! 容错 HTML 解析器：扫描标签/属性/文本/注释，构建节点树。
//!
//! 设计目标是爬虫场景下的稳健性：不要求良构 HTML，未闭合标签、错配标签、
//! 非法属性值都尽量保留为节点，而不是直接报错。

use crate::html::node::{Attr, Document, NodeId, NodeKind};

/// 不闭合的空元素（void elements）。
const VOID_ELEMENTS: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

/// 把 HTML 片段解析为文档树。
pub fn parse(input: &str) -> Document {
    let mut doc = Document::new();
    let root = doc.root();
    let mut stack: Vec<NodeId> = vec![root];

    let bytes = input.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        // HTML script/style contents are raw text: `<a>` and `<` inside JS/CSS
        // strings are not markup. Consume the whole body before resuming tag scan.
        if let Some(tag) = doc
            .node(*stack.last().expect("root stack"))
            .and_then(|node| node.tag())
        {
            if tag == "script" || tag == "style" {
                let close = format!("</{tag}");
                if let Some(relative) = find_ascii_case_insensitive(&input[i..], &close) {
                    let end = i + relative;
                    doc.push_text(
                        *stack.last().expect("open raw-text element"),
                        &input[i..end],
                    );
                    stack.pop();
                    i = end;
                    continue;
                }
                doc.push_text(*stack.last().expect("open raw-text element"), &input[i..]);
                break;
            }
        }
        if bytes[i] != b'<' {
            // 文本节点：读到下一个 '<'。
            let end = match bytes[i..].iter().position(|&c| c == b'<') {
                Some(p) => i + p,
                None => bytes.len(),
            };
            let text = &input[i..end];
            doc.push_text(stack[stack.len() - 1], text);
            i = end;
            continue;
        }

        // 注释 `<!-- ... -->`
        if input[i..].starts_with("<!--") {
            let start = i + 4;
            let end = match input[start..].find("-->") {
                Some(p) => start + p,
                None => bytes.len(),
            };
            let comment = &input[start..end];
            doc.push(
                NodeKind::Comment(comment.to_string()),
                Some(*stack.last().unwrap()),
            );
            i = if input[end..].starts_with("-->") {
                end + 3
            } else {
                end
            };
            continue;
        }

        // 声明/DOCTYPE `<!...>`
        if input[i..].starts_with("<!") {
            let end = match bytes[i..].iter().position(|&c| c == b'>') {
                Some(p) => i + p + 1,
                None => bytes.len(),
            };
            let decl = &input[i..end];
            doc.push(
                NodeKind::Doctype(decl.to_string()),
                Some(*stack.last().unwrap()),
            );
            i = end;
            continue;
        }

        // 闭合标签 `</tag>`
        if input[i..].starts_with("</") {
            let after = i + 2;
            let name_end = bytes[after..]
                .iter()
                .position(|&c| c == b'>' || c.is_ascii_whitespace())
                .map(|p| after + p)
                .unwrap_or(bytes.len());
            let close_name = input[after..name_end].to_ascii_lowercase();
            let tag_end = bytes[i..]
                .iter()
                .position(|&c| c == b'>')
                .map(|p| i + p + 1)
                .unwrap_or(bytes.len());
            close_tag(&mut stack, &doc, &close_name);
            i = tag_end;
            continue;
        }

        // 打开标签 `<tag ...>`
        let after = i + 1;
        let tag_close = bytes[i..].iter().position(|&c| c == b'>').map(|p| i + p);
        let tag_content_end = tag_close.unwrap_or(bytes.len());
        let name_end = bytes[after..tag_content_end]
            .iter()
            .position(|&c| c.is_ascii_whitespace() || c == b'/')
            .map(|p| after + p)
            .unwrap_or(tag_content_end);
        let raw_name = &input[after..name_end];
        if !is_tag_start(raw_name.as_bytes().first().copied().unwrap_or(b' ')) {
            // 非法标签起始，按文本处理。
            doc.push_text(stack[stack.len() - 1], "<");
            i += 1;
            continue;
        }
        let tag_name = raw_name.to_ascii_lowercase();

        // 扫描到 '>'，提取属性。
        let close = tag_content_end;
        let attr_src = &input[name_end.min(close)..close];
        let (attrs, self_closing) = parse_attrs(attr_src);
        let classes = attrs
            .iter()
            .find(|a| a.name.eq_ignore_ascii_case("class"))
            .map(|a| {
                a.value
                    .split_whitespace()
                    .map(|s| s.to_string())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let id = attrs
            .iter()
            .find(|a| a.name.eq_ignore_ascii_case("id"))
            .map(|a| a.value.clone());

        let parent = *stack.last().unwrap();
        let node_id = doc.push(
            NodeKind::Element {
                tag: tag_name.clone(),
                attrs,
                classes,
                id,
            },
            Some(parent),
        );

        let is_void = VOID_ELEMENTS.contains(&tag_name.as_str());
        if !self_closing && !is_void {
            stack.push(node_id);
        }
        let Some(tag_close) = tag_close else {
            doc.push_text(node_id, &input[close..]);
            break;
        };
        i = tag_close + 1;
        if !self_closing && (tag_name == "script" || tag_name == "style") {
            let close_tag = format!("</{tag_name}");
            if let Some(relative) = find_raw_text_close(&input[i..], &close_tag) {
                let end = i + relative;
                doc.push_text(node_id, &input[i..end]);
                i = end;
            } else {
                doc.push_text(node_id, &input[i..]);
                break;
            }
        }
    }

    doc
}

fn find_raw_text_close(input: &str, needle: &str) -> Option<usize> {
    let bytes = input.as_bytes();
    let needle = needle.as_bytes();
    if needle.len() > bytes.len() {
        return None;
    }
    (0..=bytes.len() - needle.len()).find(|&index| {
        bytes[index..index + needle.len()].eq_ignore_ascii_case(needle)
            && bytes
                .get(index + needle.len())
                .is_some_and(|next| next.is_ascii_whitespace() || matches!(next, b'>' | b'/'))
    })
}

fn find_ascii_case_insensitive(haystack: &str, needle: &str) -> Option<usize> {
    let bytes = haystack.as_bytes();
    let needle = needle.as_bytes();
    if needle.len() > bytes.len() {
        return None;
    }
    (0..=bytes.len() - needle.len()).find(|&index| {
        bytes[index..index + needle.len()].eq_ignore_ascii_case(needle)
            && bytes
                .get(index + needle.len())
                .is_some_and(|next| next.is_ascii_whitespace() || matches!(next, b'>' | b'/'))
    })
}

fn close_tag(stack: &mut Vec<NodeId>, doc: &Document, close_name: &str) {
    if close_name.is_empty() {
        return;
    }
    // 容错：向上找最近的同名开标签；找不到则忽略该闭合标签。
    let mut idx = stack.len() - 1;
    while idx > 0 {
        let tag = doc
            .node(stack[idx])
            .and_then(|n| n.tag())
            .unwrap_or_default();
        if tag == close_name {
            stack.truncate(idx);
            return;
        }
        idx -= 1;
    }
}

fn is_tag_start(c: u8) -> bool {
    c.is_ascii_alphabetic() || c == b'_' || c == b'/'
}

fn parse_attrs(src: &str) -> (Vec<Attr>, bool) {
    let mut attrs = Vec::new();
    let bytes = src.as_bytes();
    let mut self_closing = false;
    let mut i = 0usize;

    while i < bytes.len() {
        // 跳过空白与 '/'（自闭合标记）。
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            if bytes[i] == b'/' {
                self_closing = true;
            }
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }

        // 属性名。
        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'>'
        {
            i += 1;
        }
        let name = src[name_start..i].to_ascii_lowercase();
        if name.is_empty() {
            break;
        }

        // 跳过空白，看是否有 '='。
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let value = if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let quote = bytes[i];
                i += 1;
                let v_start = i;
                while i < bytes.len() && bytes[i] != quote {
                    i += 1;
                }
                let value = src[v_start..i].to_string();
                if i < bytes.len() {
                    i += 1;
                }
                value
            } else {
                let v_start = i;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                    i += 1;
                }
                src[v_start..i].to_string()
            }
        } else {
            String::new()
        };

        attrs.push(Attr { name, value });
    }

    (attrs, self_closing)
}
