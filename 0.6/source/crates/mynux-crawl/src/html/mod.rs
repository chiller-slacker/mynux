//! HTML 解析、选择器与内容提取子系统。

mod entity;
mod extract;
mod node;
mod parser;
mod selector;

pub use entity::decode_entities;
pub use extract::{canonical, description, links, meta, title, ExtractedLink, LinkKind, MetaInfo};
pub use node::{Attr, Document, Node, NodeId, NodeKind};
pub use parser::parse;
pub use selector::Selector;
