//! The document tree: every node in one arena, addressed by [`NodeId`].
//! Node 0 is the document. Element and attribute names are lowercase.

use alloc::string::String;
use alloc::vec::Vec;

pub type NodeId = u32;

/// The document node.
pub const DOCUMENT: NodeId = 0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Element {
    /// Lowercase tag name: "div", "a".
    pub name: String,
    /// In source order; names lowercase, values with entities decoded.
    pub attrs: Vec<(String, String)>,
}

impl Element {
    pub fn new(name: &str) -> Element {
        Element { name: String::from(name), attrs: Vec::new() }
    }

    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }

    /// Sets (or adds) an attribute: forms keep what the user typed in "value".
    pub fn set_attr(&mut self, name: &str, value: &str) {
        match self.attrs.iter_mut().find(|(n, _)| n == name) {
            Some((_, v)) => *v = String::from(value),
            None => self.attrs.push((String::from(name), String::from(value))),
        }
    }

    pub fn id(&self) -> Option<&str> {
        self.attr("id")
    }

    /// The words of the class attribute.
    pub fn classes(&self) -> impl Iterator<Item = &str> {
        self.attr("class").unwrap_or("").split_ascii_whitespace()
    }

    pub fn has_class(&self, c: &str) -> bool {
        self.classes().any(|k| k == c)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NodeKind {
    Document,
    Element(Element),
    /// Character data with entities decoded, whitespace as in the source.
    Text(String),
    Comment(String),
}

#[derive(Clone, Debug)]
pub struct Node {
    pub kind: NodeKind,
    pub parent: Option<NodeId>,
    pub children: Vec<NodeId>,
}

/// The longest title kept.
pub const MAX_TITLE: usize = 200;

#[derive(Clone, Debug)]
pub struct Dom {
    pub nodes: Vec<Node>,
}

impl Default for Dom {
    fn default() -> Self {
        Dom::new()
    }
}

impl Dom {
    /// A document with nothing in it.
    pub fn new() -> Dom {
        Dom { nodes: alloc::vec![Node { kind: NodeKind::Document, parent: None, children: Vec::new() }] }
    }

    /// Appends a new last child of `parent`.
    pub fn append(&mut self, parent: NodeId, kind: NodeKind) -> NodeId {
        let id = self.nodes.len() as NodeId;
        self.nodes.push(Node { kind, parent: Some(parent), children: Vec::new() });
        self.nodes[parent as usize].children.push(id);
        id
    }

    /// Inserts a new child of `parent` just before its child `before` (at
    /// the end if `before` is not one of its children).
    pub fn insert_before(&mut self, parent: NodeId, before: NodeId, kind: NodeKind) -> NodeId {
        let id = self.nodes.len() as NodeId;
        self.nodes.push(Node { kind, parent: Some(parent), children: Vec::new() });
        let kids = &mut self.nodes[parent as usize].children;
        match kids.iter().rposition(|&k| k == before) {
            Some(i) => kids.insert(i, id),
            None => kids.push(id),
        }
        id
    }

    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id as usize]
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.len() <= 1
    }

    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.nodes[id as usize].parent
    }

    pub fn children(&self, id: NodeId) -> &[NodeId] {
        &self.nodes[id as usize].children
    }

    pub fn element(&self, id: NodeId) -> Option<&Element> {
        match &self.nodes[id as usize].kind {
            NodeKind::Element(e) => Some(e),
            _ => None,
        }
    }

    pub fn element_mut(&mut self, id: NodeId) -> Option<&mut Element> {
        match &mut self.nodes[id as usize].kind {
            NodeKind::Element(e) => Some(e),
            _ => None,
        }
    }

    /// The tag name of an element node.
    pub fn name(&self, id: NodeId) -> Option<&str> {
        self.element(id).map(|e| e.name.as_str())
    }

    pub fn attr(&self, id: NodeId, name: &str) -> Option<&str> {
        self.element(id).and_then(|e| e.attr(name))
    }

    /// Every node below `id` (not `id` itself), in document order.
    pub fn descendants(&self, id: NodeId) -> Vec<NodeId> {
        let mut out = Vec::new();
        let mut stack: Vec<NodeId> = self.children(id).iter().rev().copied().collect();
        while let Some(n) = stack.pop() {
            out.push(n);
            stack.extend(self.children(n).iter().rev().copied());
        }
        out
    }

    /// The elements named `name`, in document order.
    pub fn elements_named(&self, name: &str) -> Vec<NodeId> {
        self.descendants(DOCUMENT).into_iter().filter(|&n| self.name(n) == Some(name)).collect()
    }

    /// All the text below `id`, concatenated.
    pub fn text_content(&self, id: NodeId) -> String {
        let mut s = String::new();
        if let NodeKind::Text(t) = &self.nodes[id as usize].kind {
            s.push_str(t);
        }
        for n in self.descendants(id) {
            if let NodeKind::Text(t) = &self.nodes[n as usize].kind {
                s.push_str(t);
            }
        }
        s
    }

    /// The text of the first `<title>`, whitespace collapsed.
    /// The page's title: its words, at most [`MAX_TITLE`] characters, no
    /// control characters (it goes into tabs, history and recent.txt).
    pub fn title(&self) -> Option<String> {
        let t = *self.elements_named("title").first()?;
        let text = self.text_content(t);
        let words: Vec<&str> = text.split_whitespace().collect();
        Some(words.join(" ").chars().filter(|c| !c.is_control()).take(MAX_TITLE).collect())
    }

    /// The nearest element at or above `id` named `name`.
    pub fn ancestor_named(&self, mut id: NodeId, name: &str) -> Option<NodeId> {
        loop {
            if self.name(id) == Some(name) {
                return Some(id);
            }
            id = self.parent(id)?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_small_tree() {
        let mut d = Dom::new();
        let html = d.append(DOCUMENT, NodeKind::Element(Element::new("html")));
        let mut a = Element::new("a");
        a.set_attr("href", "/x");
        a.set_attr("class", "big  red");
        let a = d.append(html, NodeKind::Element(a));
        d.append(a, NodeKind::Text("hi".into()));
        assert_eq!(d.attr(a, "href"), Some("/x"));
        assert!(d.element(a).unwrap().has_class("red"));
        assert_eq!(d.text_content(html), "hi");
        assert_eq!(d.descendants(DOCUMENT).len(), 3);
        assert_eq!(d.ancestor_named(3, "a"), Some(a));
        assert_eq!(d.elements_named("a"), [a]);
    }

    #[test]
    fn insert_before_a_child() {
        let mut d = Dom::new();
        let body = d.append(DOCUMENT, NodeKind::Element(Element::new("body")));
        let table = d.append(body, NodeKind::Element(Element::new("table")));
        let p = d.insert_before(body, table, NodeKind::Element(Element::new("p")));
        assert_eq!(d.children(body), [p, table]);
        assert_eq!(d.parent(p), Some(body));
        let q = d.insert_before(body, 999, NodeKind::Text("x".into()));
        assert_eq!(d.children(body), [p, table, q]);
    }
}
