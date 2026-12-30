//! HTML 节点树类型。

/// 一个属性。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attr {
    pub name: String,
    pub value: String,
}

/// 节点种类。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NodeKind {
    /// 元素节点：标签名、属性、类列表、id。
    Element {
        tag: String,
        attrs: Vec<Attr>,
        classes: Vec<String>,
        id: Option<String>,
    },
    /// 文本节点。
    Text(String),
    /// 注释节点。
    Comment(String),
    /// `<!DOCTYPE ...>` 声明。
    Doctype(String),
}

/// 节点标识。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NodeId(pub usize);

/// 树中的一个节点。
#[derive(Clone, Debug)]
pub struct Node {
    pub id: NodeId,
    pub parent: Option<NodeId>,
    pub children: Vec<NodeId>,
    pub kind: NodeKind,
}

impl Node {
    pub fn parent(&self) -> Option<NodeId> {
        self.parent
    }

    pub fn tag(&self) -> Option<&str> {
        match &self.kind {
            NodeKind::Element { tag, .. } => Some(tag),
            _ => None,
        }
    }

    pub fn attr(&self, name: &str) -> Option<&str> {
        match &self.kind {
            NodeKind::Element { attrs, .. } => attrs
                .iter()
                .find(|a| a.name.eq_ignore_ascii_case(name))
                .map(|a| a.value.as_str()),
            _ => None,
        }
    }

    pub fn classes(&self) -> &[String] {
        match &self.kind {
            NodeKind::Element { classes, .. } => classes,
            _ => &[],
        }
    }

    pub fn id(&self) -> Option<&str> {
        match &self.kind {
            NodeKind::Element { id, .. } => id.as_deref(),
            _ => None,
        }
    }
}

/// 文档树（含一个隐藏根片段节点）。
#[derive(Clone, Debug)]
pub struct Document {
    nodes: Vec<Node>,
    root: NodeId,
}

impl Document {
    pub fn new() -> Self {
        let root = Node {
            id: NodeId(0),
            parent: None,
            children: Vec::new(),
            kind: NodeKind::Element {
                tag: String::new(),
                attrs: Vec::new(),
                classes: Vec::new(),
                id: None,
            },
        };
        Self {
            nodes: vec![root],
            root: NodeId(0),
        }
    }

    pub fn root(&self) -> NodeId {
        self.root
    }

    pub fn node(&self, id: NodeId) -> Option<&Node> {
        self.nodes.get(id.0)
    }

    /// 追加文本节点；若父节点最后一个子节点已是文本，则合并。
    pub fn push_text(&mut self, parent: NodeId, text: &str) {
        if text.is_empty() {
            return;
        }
        if let Some(last) = self.children(parent).last().copied() {
            if let Some(NodeKind::Text(existing)) = self.nodes.get(last.0).map(|n| &n.kind) {
                let mut merged = existing.clone();
                merged.push_str(text);
                if let Some(n) = self.nodes.get_mut(last.0) {
                    n.kind = NodeKind::Text(merged);
                }
                return;
            }
        }
        self.push(NodeKind::Text(text.to_string()), Some(parent));
    }

    pub fn push(&mut self, kind: NodeKind, parent: Option<NodeId>) -> NodeId {
        let id = NodeId(self.nodes.len());
        if let Some(p) = parent {
            if let Some(parent_node) = self.nodes.get_mut(p.0) {
                parent_node.children.push(id);
            }
        }
        self.nodes.push(Node {
            id,
            parent,
            children: Vec::new(),
            kind,
        });
        id
    }

    pub fn children(&self, id: NodeId) -> &[NodeId] {
        self.nodes
            .get(id.0)
            .map(|n| n.children.as_slice())
            .unwrap_or(&[])
    }

    /// 递归收集某节点的全部后代（文档顺序，不含自身）。
    ///
    /// 用显式栈遍历：入栈时反转子节点顺序，弹出即得文档顺序。先前版本对**初始**
    /// 子节点忘记反转，导致无包裹容器的片段（`<a>1</a><a>2</a>`）顶层元素被逆序返回。
    pub fn descendants(&self, id: NodeId) -> Vec<NodeId> {
        let mut out = Vec::new();
        let mut stack: Vec<NodeId> = self.children(id).iter().rev().copied().collect();
        while let Some(cur) = stack.pop() {
            out.push(cur);
            let mut kids = self.children(cur).to_vec();
            kids.reverse();
            stack.append(&mut kids);
        }
        out
    }

    /// 节点及其后代的全部文本拼接。
    pub fn text(&self, id: NodeId) -> String {
        let mut out = String::new();
        collect_text(self, id, &mut out);
        out
    }

    /// 节点及其后代文本：实体解码 + 折叠连续空白为单空格 + 两端修剪。
    /// Script/style 是 raw-text 资源内容，不属于可见正文或选择器 text。
    pub fn text_normalized(&self, id: NodeId) -> String {
        let mut raw = String::new();
        collect_visible_text(self, id, &mut raw);
        let decoded = crate::html::entity::decode_entities(&raw);
        collapse_ws(&decoded)
    }

    /// 父节点的全部元素子节点（文档顺序）。
    pub fn element_children(&self, id: NodeId) -> Vec<NodeId> {
        let Some(parent) = self.node(id).and_then(|n| n.parent) else {
            return Vec::new();
        };
        self.children(parent)
            .iter()
            .copied()
            .filter(|c| {
                matches!(
                    self.node(*c).map(|n| &n.kind),
                    Some(NodeKind::Element { .. })
                )
            })
            .collect()
    }

    /// 节点在元素兄弟中的序号（0 起）；无父节点返回 0。
    pub fn element_sibling_index(&self, id: NodeId) -> usize {
        self.element_children(id)
            .iter()
            .position(|c| *c == id)
            .unwrap_or(0)
    }

    /// 元素兄弟总数（不含自身以外的非元素节点）。
    pub fn element_sibling_count(&self, id: NodeId) -> usize {
        self.element_children(id).len()
    }

    /// 遍历所有元素节点（文档顺序）。
    pub fn element_ids(&self) -> Vec<NodeId> {
        self.descendants(self.root)
            .into_iter()
            .filter(|id| {
                matches!(
                    self.node(*id).map(|n| &n.kind),
                    Some(NodeKind::Element { .. })
                )
            })
            .collect()
    }
}

impl Default for Document {
    fn default() -> Self {
        Self::new()
    }
}

fn collect_text(doc: &Document, id: NodeId, out: &mut String) {
    if let Some(node) = doc.node(id) {
        match &node.kind {
            NodeKind::Text(t) => out.push_str(t),
            NodeKind::Element { .. } | NodeKind::Comment(_) | NodeKind::Doctype(_) => {
                for &child in &node.children {
                    collect_text(doc, child, out);
                }
            }
        }
    }
}

fn collect_visible_text(doc: &Document, id: NodeId, out: &mut String) {
    let Some(node) = doc.node(id) else { return };
    if matches!(node.tag(), Some("script" | "style")) {
        return;
    }
    match &node.kind {
        NodeKind::Text(text) => out.push_str(text),
        NodeKind::Element { .. } | NodeKind::Comment(_) | NodeKind::Doctype(_) => {
            for &child in &node.children {
                collect_visible_text(doc, child, out);
            }
        }
    }
}

/// 折叠连续空白（空格/制表/换行/回车）为单个空格，并两端修剪。
fn collapse_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_ws = true;
    for c in s.chars() {
        if c.is_whitespace() {
            if !prev_ws {
                out.push(' ');
            }
            prev_ws = true;
        } else {
            out.push(c);
            prev_ws = false;
        }
    }
    out.trim_end_matches(' ').to_string()
}
