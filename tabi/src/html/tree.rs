//! Builds the [`Dom`] from tokens, after the WHATWG tree construction
//! rules that shape what a page looks like:
//!
//! - implied `html`, `head` and `body`; head elements found later go to
//!   the head (before the body starts) or stay in place (after);
//! - void elements; `p` closed by blocks; `li`, `dd`/`dt`, `option`,
//!   headings, buttons, forms and `a` closed by their siblings;
//! - tables: implied `tbody` and `tr`, cells closed by the next cell or
//!   row, content that does not belong in a table moved before it
//!   ("foster parenting"); `form` inside a table kept empty, as browsers do;
//! - formatting elements (`b`, `i`, `a`, `font`...) re-opened after a block
//!   closed them (`<p><b>x<p>y` makes "y" bold too), a simplified form of
//!   the standard's adoption agency algorithm;
//! - end tags that match nothing open (or only something beyond a table
//!   or cell boundary) are ignored; `</p>` alone makes an empty `p`, `</br>`
//!   is a `br`;
//! - SVG and MathML elements honour `/>`.
//!
//! Whitespace-only text directly in `html`, `head`, `table`, `tbody`,
//! `thead`, `tfoot`, `tr` and `colgroup` is dropped; other text keeps its
//! whitespace for layout to collapse.
//!
//! Elements nest at most [`MAX_DEPTH`] deep: opening one more closes the
//! deepest first, so it becomes a sibling. At [`MAX_NODES`] nodes the
//! builder stops.

use super::tokenizer::{Mode as TextMode, Token, Tokenizer};
use super::{MAX_DEPTH, MAX_NODES};
use crate::dom::{Dom, Element, NodeId, NodeKind, DOCUMENT};
use alloc::string::String;
use alloc::vec::Vec;

/// The most formatting elements kept for re-opening.
const MAX_ACTIVE: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Initial,
    BeforeHead,
    InHead,
    AfterHead,
    InBody,
}

#[derive(PartialEq, Eq)]
enum Step {
    Done,
    Again,
}

type Attrs = Vec<(String, String)>;

struct Builder {
    dom: Dom,
    /// The stack of open elements; `stack[0]` is `html` once it exists.
    stack: Vec<NodeId>,
    head: Option<NodeId>,
    body: Option<NodeId>,
    form: Option<NodeId>,
    mode: Mode,
    /// Active formatting elements; `None` is a marker (cells, captions,
    /// objects stop re-opening there).
    active: Vec<Option<NodeId>>,
    /// Drop a newline right after `<pre>`, `<listing>`, `<textarea>`.
    skip_lf: bool,
    /// Insert before the current table instead of inside it.
    foster: bool,
    full: bool,
}

/// Builds a document from preprocessed text.
pub fn build(text: &str) -> Dom {
    let mut b = Builder {
        dom: Dom::new(),
        stack: Vec::new(),
        head: None,
        body: None,
        form: None,
        mode: Mode::Initial,
        active: Vec::new(),
        skip_lf: false,
        foster: false,
        full: false,
    };
    let mut tz = Tokenizer::new(text);
    while !b.full {
        tz.foreign = b.in_foreign();
        let mut tok = tz.next_token();
        if tok == Token::Eof {
            break;
        }
        if core::mem::take(&mut b.skip_lf) {
            if let Token::Text(t) = &mut tok {
                if t.starts_with('\n') {
                    t.remove(0);
                }
                if t.is_empty() {
                    continue;
                }
            }
        }
        // A token is reprocessed only after the state moved on; the cap is
        // a guard, never reached in practice.
        for _ in 0..16 {
            if b.step(&tok, &mut tz) == Step::Done {
                break;
            }
        }
    }
    b.finish();
    b.dom
}

fn is_ws_str(s: &str) -> bool {
    s.bytes().all(|c| matches!(c, b' ' | b'\t' | b'\n' | b'\x0c' | b'\r'))
}

fn trim_ws_start(s: &str) -> &str {
    s.trim_start_matches([' ', '\t', '\n', '\x0c', '\r'])
}

pub(crate) fn is_void(n: &str) -> bool {
    matches!(
        n,
        "area" | "base" | "basefont" | "bgsound" | "br" | "col" | "embed" | "frame" | "hr" | "img" | "input"
            | "keygen" | "link" | "meta" | "param" | "source" | "track" | "wbr"
    )
}

fn is_formatting(n: &str) -> bool {
    matches!(n, "a" | "b" | "big" | "code" | "em" | "font" | "i" | "nobr" | "s" | "small" | "strike" | "strong" | "tt" | "u")
}

fn is_heading(n: &str) -> bool {
    matches!(n, "h1" | "h2" | "h3" | "h4" | "h5" | "h6")
}

/// Start tags that close an open `p`.
fn closes_p(n: &str) -> bool {
    matches!(
        n,
        "address" | "article" | "aside" | "blockquote" | "center" | "details" | "dialog" | "dir" | "div" | "dl"
            | "fieldset" | "figcaption" | "figure" | "footer" | "header" | "hgroup" | "main" | "menu" | "nav"
            | "ol" | "p" | "search" | "section" | "summary" | "ul"
    )
}

/// The standard's "special" elements: an end tag search stops at them.
fn is_special(n: &str) -> bool {
    matches!(
        n,
        "address" | "applet" | "area" | "article" | "aside" | "base" | "basefont" | "bgsound" | "blockquote"
            | "body" | "br" | "button" | "caption" | "center" | "col" | "colgroup" | "dd" | "details" | "dir"
            | "div" | "dl" | "dt" | "embed" | "fieldset" | "figcaption" | "figure" | "footer" | "form" | "frame"
            | "frameset" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "head" | "header" | "hgroup" | "hr"
            | "html" | "iframe" | "img" | "input" | "keygen" | "li" | "link" | "listing" | "main" | "marquee"
            | "menu" | "meta" | "nav" | "noembed" | "noframes" | "noscript" | "object" | "ol" | "p" | "param"
            | "plaintext" | "pre" | "script" | "search" | "section" | "select" | "source" | "style" | "summary"
            | "table" | "tbody" | "td" | "template" | "textarea" | "tfoot" | "th" | "thead" | "title" | "tr"
            | "track" | "ul" | "wbr" | "xmp" | "foreignobject" | "mi" | "mo" | "mn" | "ms" | "mtext"
            | "annotation-xml"
    )
}

fn default_barrier(n: &str) -> bool {
    matches!(
        n,
        "applet" | "caption" | "html" | "table" | "td" | "th" | "marquee" | "object" | "template" | "foreignobject"
            | "mi" | "mo" | "mn" | "ms" | "mtext" | "annotation-xml"
    )
}
fn list_barrier(n: &str) -> bool {
    default_barrier(n) || n == "ol" || n == "ul"
}
fn button_barrier(n: &str) -> bool {
    default_barrier(n) || n == "button"
}
fn table_barrier(n: &str) -> bool {
    matches!(n, "html" | "table" | "template")
}
fn select_barrier(n: &str) -> bool {
    !matches!(n, "optgroup" | "option")
}

/// Elements whose end pushes a marker off the formatting list.
fn has_marker(n: &str) -> bool {
    matches!(n, "td" | "th" | "caption" | "applet" | "marquee" | "object")
}

fn is_table_section(n: &str) -> bool {
    matches!(n, "tbody" | "thead" | "tfoot")
}

impl Builder {
    fn name(&self, id: NodeId) -> &str {
        self.dom.name(id).unwrap_or("")
    }

    fn current(&self) -> NodeId {
        self.stack.last().copied().unwrap_or(DOCUMENT)
    }

    fn cur_name(&self) -> &str {
        match self.stack.last() {
            Some(&id) => self.name(id),
            None => "",
        }
    }

    fn on_stack(&self, id: NodeId) -> bool {
        self.stack.contains(&id)
    }

    /// The index in the stack of the topmost element satisfying `target`,
    /// if no `barrier` element is above it.
    fn in_scope(&self, target: impl Fn(&str) -> bool, barrier: fn(&str) -> bool) -> Option<usize> {
        for i in (0..self.stack.len()).rev() {
            let n = self.name(self.stack[i]);
            if target(n) {
                return Some(i);
            }
            if barrier(n) {
                return None;
            }
        }
        None
    }

    fn scope_of(&self, name: &str, barrier: fn(&str) -> bool) -> Option<usize> {
        self.in_scope(|n| n == name, barrier)
    }

    /// Closes the current element (never `html`).
    fn pop(&mut self) {
        if self.stack.len() > 1 {
            if let Some(id) = self.stack.pop() {
                if has_marker(self.name(id)) {
                    self.clear_to_marker();
                }
            }
        }
    }

    /// Closes the elements from stack index `i` up.
    fn pop_to(&mut self, i: usize) {
        while self.stack.len() > i.max(1) {
            self.pop();
        }
    }

    fn pop_while(&mut self, f: impl Fn(&str) -> bool) {
        while self.stack.len() > 1 && f(self.cur_name()) {
            self.pop();
        }
    }

    fn in_table_context(&self) -> bool {
        matches!(self.cur_name(), "table" | "tbody" | "thead" | "tfoot" | "tr")
    }

    /// In SVG or MathML (and not back in HTML through foreignObject).
    fn in_foreign(&self) -> bool {
        for &id in self.stack.iter().rev() {
            match self.name(id) {
                "svg" | "math" => return true,
                "foreignobject" | "annotation-xml" | "mi" | "mo" | "mn" | "ms" | "mtext" => return false,
                _ => {}
            }
        }
        false
    }

    /// Where a new node goes: (parent, insert before this child).
    fn place(&self) -> (NodeId, Option<NodeId>) {
        if self.foster && self.in_table_context() {
            if let Some(ti) = self.stack.iter().rposition(|&id| self.name(id) == "table") {
                let table = self.stack[ti];
                return match self.dom.parent(table) {
                    Some(p) => (p, Some(table)),
                    None => (self.stack[ti.saturating_sub(1)], None),
                };
            }
        }
        (self.current(), None)
    }

    fn new_node(&mut self, kind: NodeKind) -> Option<NodeId> {
        if self.dom.len() >= MAX_NODES {
            self.full = true;
            return None;
        }
        let (parent, before) = self.place();
        Some(match before {
            Some(b) => self.dom.insert_before(parent, b, kind),
            None => self.dom.append(parent, kind),
        })
    }

    fn text(&mut self, t: &str) {
        if t.is_empty() {
            return;
        }
        let (parent, before) = self.place();
        let prev = match before {
            Some(b) => {
                let kids = self.dom.children(parent);
                kids.iter().rposition(|&k| k == b).and_then(|i| i.checked_sub(1)).map(|i| kids[i])
            }
            None => self.dom.children(parent).last().copied(),
        };
        if let Some(p) = prev {
            if let NodeKind::Text(s) = &mut self.dom.nodes[p as usize].kind {
                s.push_str(t);
                return;
            }
        }
        self.new_node(NodeKind::Text(String::from(t)));
    }

    fn element(name: &str, attrs: &Attrs) -> NodeKind {
        NodeKind::Element(Element { name: String::from(name), attrs: attrs.clone() })
    }

    /// Inserts an element and opens it.
    fn open(&mut self, name: &str, attrs: &Attrs) -> Option<NodeId> {
        if self.stack.len() >= MAX_DEPTH {
            self.pop();
        }
        let id = self.new_node(Self::element(name, attrs))?;
        self.stack.push(id);
        Some(id)
    }

    /// Inserts an element that is not opened (void, or closed at once).
    fn leaf(&mut self, name: &str, attrs: &Attrs) -> Option<NodeId> {
        self.new_node(Self::element(name, attrs))
    }

    fn open_raw(&mut self, name: &str, attrs: &Attrs, tz: &mut Tokenizer, mode: TextMode) {
        if self.open(name, attrs).is_some() {
            tz.set_mode(mode, name);
        }
    }

    /// Adds attributes the element does not have yet (a second `<html>`
    /// or `<body>` tag).
    fn merge_attrs(&mut self, id: Option<NodeId>, attrs: &Attrs) {
        if let Some(e) = id.and_then(|id| self.dom.element_mut(id)) {
            for (n, v) in attrs {
                if e.attr(n).is_none() {
                    e.attrs.push((n.clone(), v.clone()));
                }
            }
        }
    }

    fn ensure_html(&mut self, attrs: &Attrs) {
        if self.stack.is_empty() {
            if self.dom.len() >= MAX_NODES {
                self.full = true;
                return;
            }
            let id = self.dom.append(DOCUMENT, Self::element("html", attrs));
            self.stack.push(id);
        }
    }

    fn ensure_head(&mut self) {
        self.ensure_html(&Vec::new());
        if self.head.is_none() && !self.stack.is_empty() {
            self.stack.truncate(1);
            self.head = self.open("head", &Vec::new());
        }
    }

    /// Ends the head part and opens the body (with `attrs` if it is new).
    fn ensure_body(&mut self, attrs: &Attrs) {
        self.ensure_head();
        if self.stack.is_empty() {
            return;
        }
        self.stack.truncate(1);
        match self.body {
            Some(b) => self.stack.push(b),
            None => self.body = self.open("body", attrs),
        }
        self.mode = Mode::InBody;
    }

    /// Every document gets `html`, `head` and `body`, even one that hit the
    /// node cap (three nodes over it at most).
    fn finish(&mut self) {
        if self.stack.is_empty() {
            let id = self.dom.append(DOCUMENT, Self::element("html", &Vec::new()));
            self.stack.push(id);
        }
        let html = self.stack[0];
        if self.head.is_none() {
            self.head = Some(self.dom.append(html, Self::element("head", &Vec::new())));
        }
        if self.body.is_none() {
            self.body = Some(self.dom.append(html, Self::element("body", &Vec::new())));
        }
    }

    // ---- active formatting elements

    fn clear_to_marker(&mut self) {
        while let Some(e) = self.active.pop() {
            if e.is_none() {
                break;
            }
        }
    }

    fn push_marker(&mut self) {
        self.active.push(None);
        self.trim_active();
    }

    fn push_active(&mut self, id: NodeId) {
        // At most three identical entries since the last marker.
        let start = self.active.iter().rposition(|e| e.is_none()).map(|i| i + 1).unwrap_or(0);
        let same: Vec<usize> = (start..self.active.len())
            .filter(|&i| match self.active[i] {
                Some(o) => self.dom.element(o) == self.dom.element(id),
                None => false,
            })
            .collect();
        if same.len() >= 3 {
            self.active.remove(same[0]);
        }
        self.active.push(Some(id));
        self.trim_active();
    }

    fn trim_active(&mut self) {
        while self.active.len() > MAX_ACTIVE {
            self.active.remove(0);
        }
    }

    /// Re-opens formatting elements that a block closed.
    fn reconstruct(&mut self) {
        let len = self.active.len();
        match self.active.last() {
            None | Some(None) => return,
            Some(Some(id)) if self.on_stack(*id) => return,
            _ => {}
        }
        let mut i = len - 1;
        while i > 0 {
            match self.active[i - 1] {
                None => break,
                Some(id) if self.on_stack(id) => break,
                _ => i -= 1,
            }
        }
        for k in i..len {
            if self.stack.len() >= MAX_DEPTH || self.full {
                self.active.truncate(k);
                return;
            }
            let Some(old) = self.active[k] else { continue };
            let el = match self.dom.element(old) {
                Some(e) => e.clone(),
                None => continue,
            };
            match self.open(&el.name, &el.attrs) {
                Some(new) => self.active[k] = Some(new),
                None => {
                    self.active.truncate(k);
                    return;
                }
            }
        }
    }

    /// An end tag for a formatting element (simplified adoption agency).
    fn end_formatting(&mut self, name: &str) {
        let start = self.active.iter().rposition(|e| e.is_none()).map(|i| i + 1).unwrap_or(0);
        let found = (start..self.active.len()).rev().find(|&k| match self.active[k] {
            Some(id) => self.name(id) == name,
            None => false,
        });
        let Some(k) = found else {
            self.end_other(name);
            return;
        };
        let id = self.active[k].unwrap_or(DOCUMENT);
        match self.stack.iter().rposition(|&s| s == id) {
            None => {
                self.active.remove(k);
            }
            Some(si) => {
                let blocked = self.stack[si + 1..].iter().any(|&s| default_barrier(self.name(s)));
                if !blocked {
                    self.active.remove(k);
                    self.pop_to(si);
                }
            }
        }
    }

    /// "Any other end tag": close up to a matching element unless a
    /// special element comes first.
    fn end_other(&mut self, name: &str) {
        for i in (1..self.stack.len()).rev() {
            let n = self.name(self.stack[i]);
            if n == name {
                self.pop_to(i);
                return;
            }
            if is_special(n) {
                return;
            }
        }
    }

    fn close_p(&mut self) {
        if let Some(i) = self.scope_of("p", button_barrier) {
            self.pop_to(i);
        }
    }

    // ---- token dispatch

    fn step(&mut self, tok: &Token, tz: &mut Tokenizer) -> Step {
        match tok {
            Token::Doctype | Token::Eof => Step::Done,
            Token::Comment(c) => {
                if self.stack.is_empty() {
                    if self.dom.len() < MAX_NODES {
                        self.dom.append(DOCUMENT, NodeKind::Comment(c.clone()));
                    }
                } else {
                    self.new_node(NodeKind::Comment(c.clone()));
                }
                Step::Done
            }
            Token::Text(t) => {
                self.text_token(t);
                Step::Done
            }
            Token::StartTag { name, attrs, self_closing } => {
                let name = if name == "image" { "img" } else { name.as_str() };
                if self.mode == Mode::InBody {
                    self.start_in_body(name, attrs, *self_closing, tz)
                } else {
                    self.start_before_body(name, attrs, tz)
                }
            }
            Token::EndTag { name } => {
                if self.mode == Mode::InBody {
                    self.end_in_body(name)
                } else {
                    self.end_before_body(name)
                }
            }
        }
    }

    fn text_token(&mut self, t: &str) {
        if self.mode != Mode::InBody {
            // Text inside title, style, script... in the head.
            if !matches!(self.cur_name(), "" | "html" | "head" | "noscript") {
                self.text(t);
                return;
            }
            let rest = trim_ws_start(t);
            if rest.is_empty() {
                return;
            }
            self.ensure_body(&Vec::new());
            self.reconstruct();
            self.text(rest);
            return;
        }
        if self.stack.len() < 2 {
            // Body closed by something odd: open it again.
            self.ensure_body(&Vec::new());
        }
        if self.cur_name() == "colgroup" {
            let rest = trim_ws_start(t);
            if rest.is_empty() {
                return;
            }
            self.pop();
            return self.text_token(rest);
        }
        if self.in_table_context() {
            if is_ws_str(t) {
                return;
            }
            self.foster = true;
            self.reconstruct();
            self.text(t);
            self.foster = false;
            return;
        }
        if self.cur_name() == "html" && is_ws_str(t) {
            return;
        }
        if !self.in_select() {
            self.reconstruct();
        }
        self.text(t);
    }

    fn in_select(&self) -> bool {
        for &id in self.stack.iter().rev() {
            match self.name(id) {
                "option" | "optgroup" => continue,
                "select" => return true,
                _ => return false,
            }
        }
        false
    }

    // ---- before the body

    fn start_before_body(&mut self, name: &str, attrs: &Attrs, tz: &mut Tokenizer) -> Step {
        match self.mode {
            Mode::Initial => {
                if name == "html" {
                    self.ensure_html(attrs);
                    self.mode = Mode::BeforeHead;
                    return Step::Done;
                }
                self.ensure_html(&Vec::new());
                self.mode = Mode::BeforeHead;
                Step::Again
            }
            Mode::BeforeHead => match name {
                "html" => {
                    self.merge_attrs(self.stack.first().copied(), attrs);
                    Step::Done
                }
                "head" => {
                    self.ensure_html(&Vec::new());
                    self.head = self.open("head", attrs);
                    self.mode = Mode::InHead;
                    Step::Done
                }
                _ => {
                    self.ensure_head();
                    self.mode = Mode::InHead;
                    Step::Again
                }
            },
            Mode::InHead => self.start_in_head(name, attrs, tz),
            Mode::AfterHead => match name {
                "html" => {
                    self.merge_attrs(self.stack.first().copied(), attrs);
                    Step::Done
                }
                "body" => {
                    self.ensure_body(attrs);
                    Step::Done
                }
                "base" | "basefont" | "bgsound" | "link" | "meta" | "noframes" | "script" | "style" | "template"
                | "title" => {
                    // Back into the head for this element only.
                    if let Some(h) = self.head {
                        self.stack.push(h);
                        self.start_in_head(name, attrs, tz);
                        self.stack.retain(|&n| n != h);
                    }
                    Step::Done
                }
                "head" => Step::Done,
                _ => {
                    self.ensure_body(&Vec::new());
                    Step::Again
                }
            },
            Mode::InBody => Step::Again,
        }
    }

    fn start_in_head(&mut self, name: &str, attrs: &Attrs, tz: &mut Tokenizer) -> Step {
        if self.cur_name() == "noscript" && !matches!(name, "link" | "meta" | "style" | "basefont" | "bgsound" | "noframes") {
            self.pop();
            return Step::Again;
        }
        match name {
            "html" => self.merge_attrs(self.stack.first().copied(), attrs),
            "base" | "basefont" | "bgsound" | "link" | "meta" => {
                self.leaf(name, attrs);
            }
            "title" => self.open_raw(name, attrs, tz, TextMode::RcData),
            "style" | "noframes" => self.open_raw(name, attrs, tz, TextMode::RawText),
            "script" => self.open_raw(name, attrs, tz, TextMode::Script),
            "noscript" | "template" => {
                self.open(name, attrs);
            }
            "head" => {}
            _ => {
                // Anything else ends the head.
                if let Some(h) = self.head {
                    if let Some(i) = self.stack.iter().position(|&n| n == h) {
                        self.pop_to(i);
                    }
                }
                self.mode = Mode::AfterHead;
                return Step::Again;
            }
        }
        Step::Done
    }

    fn end_before_body(&mut self, name: &str) -> Step {
        // Closing title, style, script, noscript, template in the head.
        if !matches!(name, "html" | "head" | "body" | "br") && self.cur_name() == name {
            self.pop();
            return Step::Done;
        }
        match self.mode {
            Mode::Initial => {
                self.ensure_html(&Vec::new());
                self.mode = Mode::BeforeHead;
                Step::Again
            }
            Mode::BeforeHead => {
                if matches!(name, "head" | "body" | "html" | "br") {
                    self.ensure_head();
                    self.mode = Mode::InHead;
                    Step::Again
                } else {
                    Step::Done
                }
            }
            Mode::InHead => match name {
                "head" | "body" | "html" | "br" => {
                    if let Some(h) = self.head {
                        if let Some(i) = self.stack.iter().position(|&n| n == h) {
                            self.pop_to(i);
                        }
                    }
                    self.mode = Mode::AfterHead;
                    if name == "head" { Step::Done } else { Step::Again }
                }
                _ => Step::Done,
            },
            Mode::AfterHead => {
                if matches!(name, "body" | "html" | "br") {
                    self.ensure_body(&Vec::new());
                    Step::Again
                } else {
                    Step::Done
                }
            }
            Mode::InBody => Step::Again,
        }
    }

    // ---- in the body

    fn start_in_body(&mut self, name: &str, attrs: &Attrs, self_closing: bool, tz: &mut Tokenizer) -> Step {
        if self.stack.len() < 2 {
            self.ensure_body(&Vec::new());
        }
        if self.in_select() {
            return self.start_in_select(name, attrs, tz);
        }
        let cur = String::from(self.cur_name());
        if cur == "colgroup" {
            if name == "col" {
                self.leaf(name, attrs);
                return Step::Done;
            }
            self.pop();
            return Step::Again;
        }
        if self.in_table_context() {
            return self.start_in_table(&cur, name, attrs, self_closing, tz);
        }
        // Table structure inside a cell or caption closes it first.
        if matches!(name, "caption" | "col" | "colgroup" | "tbody" | "td" | "tfoot" | "th" | "thead" | "tr") {
            if let Some(i) = self.in_scope(|n| matches!(n, "td" | "th" | "caption"), table_barrier) {
                self.pop_to(i);
                return Step::Again;
            }
        }
        self.start_body_element(name, attrs, self_closing, tz)
    }

    fn start_in_select(&mut self, name: &str, attrs: &Attrs, tz: &mut Tokenizer) -> Step {
        match name {
            "option" => {
                if self.cur_name() == "option" {
                    self.pop();
                }
                self.open(name, attrs);
            }
            "optgroup" => {
                if self.cur_name() == "option" {
                    self.pop();
                }
                if self.cur_name() == "optgroup" {
                    self.pop();
                }
                self.open(name, attrs);
            }
            "hr" => {
                if self.cur_name() == "option" {
                    self.pop();
                }
                if self.cur_name() == "optgroup" {
                    self.pop();
                }
                self.leaf(name, attrs);
            }
            "select" => {
                if let Some(i) = self.scope_of("select", select_barrier) {
                    self.pop_to(i);
                }
            }
            "input" | "keygen" | "textarea" | "caption" | "table" | "tbody" | "tfoot" | "thead" | "tr" | "td"
            | "th" => {
                if let Some(i) = self.scope_of("select", select_barrier) {
                    self.pop_to(i);
                    return Step::Again;
                }
            }
            "script" => self.open_raw(name, attrs, tz, TextMode::Script),
            "template" => {
                self.open(name, attrs);
            }
            _ => {}
        }
        Step::Done
    }

    fn start_in_table(&mut self, cur: &str, name: &str, attrs: &Attrs, sc: bool, tz: &mut Tokenizer) -> Step {
        match name {
            "caption" | "colgroup" => {
                self.pop_while(|n| !table_barrier(n));
                self.open(name, attrs);
                if name == "caption" {
                    self.push_marker();
                }
            }
            "col" => {
                self.pop_while(|n| !table_barrier(n));
                self.open("colgroup", &Vec::new());
                return Step::Again;
            }
            "tbody" | "thead" | "tfoot" => {
                self.pop_while(|n| !table_barrier(n));
                self.open(name, attrs);
            }
            "tr" => {
                self.pop_while(|n| !table_barrier(n) && !is_table_section(n));
                if self.cur_name() == "table" {
                    self.open("tbody", &Vec::new());
                }
                self.open(name, attrs);
            }
            "td" | "th" => {
                if cur == "table" {
                    self.open("tbody", &Vec::new());
                }
                if is_table_section(self.cur_name()) {
                    self.open("tr", &Vec::new());
                }
                if self.cur_name() == "tr" {
                    self.open(name, attrs);
                    self.push_marker();
                }
            }
            "table" => {
                // A table directly in a table closes the first one.
                if let Some(i) = self.scope_of("table", table_barrier) {
                    self.pop_to(i);
                    return Step::Again;
                }
            }
            "style" => self.open_raw(name, attrs, tz, TextMode::RawText),
            "script" => self.open_raw(name, attrs, tz, TextMode::Script),
            "template" => {
                self.open(name, attrs);
            }
            "input" if attrs.iter().any(|(n, v)| n == "type" && v.eq_ignore_ascii_case("hidden")) => {
                self.leaf(name, attrs);
            }
            "form" => {
                if self.form.is_none() {
                    // Kept empty: its controls follow in the cells.
                    self.form = self.leaf(name, attrs);
                }
            }
            _ => {
                self.foster = true;
                let r = self.start_body_element(name, attrs, sc, tz);
                self.foster = false;
                return r;
            }
        }
        Step::Done
    }

    fn start_body_element(&mut self, name: &str, attrs: &Attrs, sc: bool, tz: &mut Tokenizer) -> Step {
        match name {
            "html" => self.merge_attrs(self.stack.first().copied(), attrs),
            "body" => self.merge_attrs(self.body, attrs),
            "head" | "frameset" | "frame" | "caption" | "col" | "colgroup" | "tbody" | "td" | "tfoot" | "th"
            | "thead" | "tr" => {}
            "base" | "basefont" | "bgsound" | "link" | "meta" | "param" | "source" | "track" => {
                self.leaf(name, attrs);
            }
            "title" => self.open_raw(name, attrs, tz, if self.in_foreign() { TextMode::Data } else { TextMode::RcData }),
            "style" | "noframes" | "iframe" | "noembed" => self.open_raw(name, attrs, tz, TextMode::RawText),
            "script" => self.open_raw(name, attrs, tz, TextMode::Script),
            "template" => {
                self.open(name, attrs);
            }
            _ if closes_p(name) => {
                self.close_p();
                self.open(name, attrs);
            }
            _ if is_heading(name) => {
                self.close_p();
                if is_heading(self.cur_name()) {
                    self.pop();
                }
                self.open(name, attrs);
            }
            "pre" | "listing" => {
                self.close_p();
                self.open(name, attrs);
                self.skip_lf = true;
            }
            "form" => {
                // One form at a time, until its end tag (as the standard says).
                if self.form.is_some() {
                    return Step::Done;
                }
                self.close_p();
                self.form = self.open(name, attrs);
            }
            "li" | "dd" | "dt" => {
                let same: &[&str] = if name == "li" { &["li"] } else { &["dd", "dt"] };
                for i in (1..self.stack.len()).rev() {
                    let n = self.name(self.stack[i]);
                    if same.contains(&n) {
                        self.pop_to(i);
                        break;
                    }
                    if is_special(n) && !matches!(n, "address" | "div" | "p") {
                        break;
                    }
                }
                self.close_p();
                self.open(name, attrs);
            }
            "plaintext" => {
                self.close_p();
                self.open_raw(name, attrs, tz, TextMode::PlainText);
            }
            "button" => {
                if let Some(i) = self.scope_of("button", default_barrier) {
                    self.pop_to(i);
                }
                self.reconstruct();
                self.open(name, attrs);
            }
            "a" => {
                let start = self.active.iter().rposition(|e| e.is_none()).map(|i| i + 1).unwrap_or(0);
                let open_a = (start..self.active.len()).any(|k| self.active[k].is_some_and(|id| self.name(id) == "a"));
                if open_a {
                    self.end_formatting("a");
                    // If it is still listed (it was out of scope), forget it.
                    let dom = &self.dom;
                    self.active.retain(|e| !e.is_some_and(|id| dom.name(id) == Some("a")));
                }
                self.reconstruct();
                if let Some(id) = self.open(name, attrs) {
                    self.push_active(id);
                }
            }
            "nobr" => {
                self.reconstruct();
                if self.scope_of("nobr", default_barrier).is_some() {
                    self.end_formatting("nobr");
                    self.reconstruct();
                }
                if let Some(id) = self.open(name, attrs) {
                    self.push_active(id);
                }
            }
            _ if is_formatting(name) => {
                self.reconstruct();
                if let Some(id) = self.open(name, attrs) {
                    self.push_active(id);
                }
            }
            "applet" | "marquee" | "object" => {
                self.reconstruct();
                self.open(name, attrs);
                self.push_marker();
            }
            "table" => {
                self.close_p();
                self.open(name, attrs);
            }
            "area" | "br" | "embed" | "img" | "keygen" | "wbr" | "input" => {
                self.reconstruct();
                self.leaf(name, attrs);
            }
            "hr" => {
                self.close_p();
                self.leaf(name, attrs);
            }
            "textarea" => {
                self.open_raw(name, attrs, tz, TextMode::RcData);
                self.skip_lf = true;
            }
            "xmp" => {
                self.close_p();
                self.reconstruct();
                self.open_raw(name, attrs, tz, TextMode::RawText);
            }
            "select" => {
                self.reconstruct();
                self.open(name, attrs);
            }
            "optgroup" | "option" => {
                if self.cur_name() == "option" {
                    self.pop();
                }
                self.reconstruct();
                self.open(name, attrs);
            }
            "svg" | "math" => {
                self.reconstruct();
                self.open(name, attrs);
                if sc {
                    self.pop();
                }
            }
            _ => {
                self.reconstruct();
                let foreign = self.in_foreign();
                if is_void(name) {
                    self.leaf(name, attrs);
                } else {
                    self.open(name, attrs);
                    if sc && foreign {
                        self.pop();
                    }
                }
            }
        }
        Step::Done
    }

    fn end_in_body(&mut self, name: &str) -> Step {
        let table_end = matches!(
            name,
            "table" | "tbody" | "thead" | "tfoot" | "tr" | "td" | "th" | "caption" | "colgroup" | "col"
        );
        if !table_end && self.in_table_context() {
            self.foster = true;
        }
        self.end_body_element(name);
        self.foster = false;
        Step::Done
    }

    fn end_body_element(&mut self, name: &str) {
        match name {
            "body" | "html" => {}
            "p" => match self.scope_of("p", button_barrier) {
                Some(i) => self.pop_to(i),
                None => {
                    // "</p>" with no p open makes an empty one.
                    self.leaf("p", &Vec::new());
                }
            },
            "li" => {
                if let Some(i) = self.scope_of("li", list_barrier) {
                    self.pop_to(i);
                }
            }
            "dd" | "dt" => {
                if let Some(i) = self.scope_of(name, default_barrier) {
                    self.pop_to(i);
                }
            }
            _ if is_heading(name) => {
                if let Some(i) = self.in_scope(is_heading, default_barrier) {
                    self.pop_to(i);
                }
            }
            "form" => {
                if let Some(f) = self.form.take() {
                    if let Some(i) = self.stack.iter().rposition(|&n| n == f) {
                        let blocked = self.stack[i + 1..].iter().any(|&s| default_barrier(self.name(s)));
                        if !blocked {
                            // The form leaves the stack; what it holds stays open.
                            self.stack.remove(i);
                        } else {
                            self.form = Some(f);
                        }
                    }
                }
            }
            _ if is_formatting(name) => self.end_formatting(name),
            "applet" | "marquee" | "object" => {
                if let Some(i) = self.scope_of(name, default_barrier) {
                    self.pop_to(i);
                }
            }
            "br" => {
                self.reconstruct();
                self.leaf("br", &Vec::new());
            }
            "table" | "tbody" | "thead" | "tfoot" | "tr" | "td" | "th" | "caption" => {
                if let Some(i) = self.scope_of(name, table_barrier) {
                    self.pop_to(i);
                }
            }
            "colgroup" => {
                if self.cur_name() == "colgroup" {
                    self.pop();
                }
            }
            "col" => {}
            "select" => {
                if let Some(i) = self.scope_of("select", select_barrier) {
                    self.pop_to(i);
                }
            }
            "option" => {
                if self.cur_name() == "option" {
                    self.pop();
                }
            }
            "optgroup" => {
                let n = self.stack.len();
                if self.cur_name() == "option" && n >= 2 && self.name(self.stack[n - 2]) == "optgroup" {
                    self.pop();
                }
                if self.cur_name() == "optgroup" {
                    self.pop();
                }
            }
            _ if closes_p(name) || matches!(name, "button" | "pre" | "listing" | "template") => {
                if let Some(i) = self.scope_of(name, default_barrier) {
                    self.pop_to(i);
                }
            }
            _ => self.end_other(name),
        }
    }
}
