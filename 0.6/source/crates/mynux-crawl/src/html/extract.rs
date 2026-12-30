//! 从文档树提取标题、链接与 meta 信息（相对 URL 依据 base 解析）。

use crate::html::entity::decode_entities;
use crate::html::node::Document;
use crate::url::Url;

/// 链接来源类型。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkKind {
    /// `<a href>` 站内/外链接。
    Anchor,
    /// `<img>/<script>/<link>/<source>` 资源引用。
    Resource,
}

/// 一条提取出的链接。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtractedLink {
    /// 页面上的原始值（实体解码后）。
    pub raw: String,
    /// 依据 base 解析后的绝对 URL（丢弃 fragment）。
    pub resolved: String,
    pub kind: LinkKind,
}

/// 页面 meta 摘要。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MetaInfo {
    pub title: Option<String>,
    pub description: Option<String>,
    pub canonical: Option<String>,
}

/// 提取文档中的全部链接并解析为绝对 URL。
pub fn links(doc: &Document, base: &Url) -> Vec<ExtractedLink> {
    let mut out: Vec<ExtractedLink> = Vec::new();
    let mut seen = std::collections::HashSet::new();

    for id in doc.element_ids() {
        let Some(node) = doc.node(id) else { continue };
        let (raw, kind) = match node.tag() {
            Some("a") => (node.attr("href"), LinkKind::Anchor),
            Some("link") => {
                // canonical 链接是导航提示，不作为普通抓取目标入列。
                let rel = node.attr("rel").unwrap_or_default();
                if rel
                    .split_whitespace()
                    .any(|r| r.eq_ignore_ascii_case("canonical"))
                {
                    continue;
                }
                (node.attr("href"), LinkKind::Resource)
            }
            Some("img") | Some("script") | Some("source") => (
                node.attr("src").or_else(|| node.attr("href")),
                LinkKind::Resource,
            ),
            _ => (None, LinkKind::Anchor),
        };

        let Some(raw) = raw else { continue };
        let raw = decode_entities(raw.trim());
        let lower = raw.to_ascii_lowercase();
        if raw.is_empty()
            || raw.starts_with("#")
            || lower.starts_with("javascript:")
            || lower.starts_with("mailto:")
            || lower.starts_with("tel:")
            || lower.starts_with("data:")
        {
            continue;
        }

        let Ok(resolved) = Url::resolve(base, &raw) else {
            continue;
        };
        let key = resolved.as_str();
        if seen.insert(key.to_string()) {
            out.push(ExtractedLink {
                raw,
                resolved: key.to_string(),
                kind,
            });
        }
    }

    out
}

/// 提取 `<title>` 文本（实体解码 + 空白归一化）。
pub fn title(doc: &Document) -> Option<String> {
    for id in doc.element_ids() {
        let node = doc.node(id)?;
        if node.tag() == Some("title") {
            let text = doc.text_normalized(id);
            if !text.is_empty() {
                return Some(text);
            }
        }
    }
    None
}

/// 提取 `<meta name="description" content="...">` 内容。
pub fn description(doc: &Document) -> Option<String> {
    for id in doc.element_ids() {
        let node = doc.node(id)?;
        if node.tag() != Some("meta") {
            continue;
        }
        let name = node.attr("name").unwrap_or_default().to_ascii_lowercase();
        if name == "description" {
            let content = node.attr("content")?;
            let text = decode_entities(content.trim());
            if !text.is_empty() {
                return Some(text);
            }
        }
    }
    None
}

/// 提取 `<link rel="canonical" href="...">` 的 href。
pub fn canonical(doc: &Document) -> Option<String> {
    for id in doc.element_ids() {
        let node = doc.node(id)?;
        if node.tag() != Some("link") {
            continue;
        }
        let rel = node.attr("rel").unwrap_or_default().to_ascii_lowercase();
        if rel.split_whitespace().any(|r| r == "canonical") {
            let href = node.attr("href")?;
            let text = decode_entities(href.trim());
            if !text.is_empty() {
                return Some(text);
            }
        }
    }
    None
}

/// 一次性提取标题、描述、规范链接。
pub fn meta(doc: &Document) -> MetaInfo {
    MetaInfo {
        title: title(doc),
        description: description(doc),
        canonical: canonical(doc),
    }
}
