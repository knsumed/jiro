//! Selectors (Selectors Level 4 subset): parsing, specificity, matching.
//!
//! The same matcher serves style rules and the ad blocker's element
//! hiding, so it accepts the forms filter lists use (attribute operators
//! with quoted values and the ` i` flag, `:not()`, `:is()`, `:nth-*()`,
//! all combinators) and answers `None` for anything it cannot evaluate
//! (`:has()`, `:-abp-*`, unknown pseudo-classes): the caller drops that
//! rule instead of guessing.
//!
//! Matching goes right to left. Nested selectors (`:not`, `:is`) are
//! limited to [`MAX_NESTING`] levels and a selector to [`MAX_COMPOUNDS`]
//! compounds, so recursion depth is bounded whatever the input.

use alloc::string::String;
use alloc::vec::Vec;

use super::tokenizer::{block_end, tokenize, Tok, Token};
use crate::dom::{Dom, NodeId, NodeKind, DOCUMENT};

pub(crate) const MAX_NESTING: u32 = 8;
pub(crate) const MAX_COMPOUNDS: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Comb {
    /// Whitespace.
    Descendant,
    /// `>`
    Child,
    /// `+`
    Next,
    /// `~`
    Later,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AttrOp {
    Exists,
    /// `=`
    Eq,
    /// `~=`
    Word,
    /// `|=`
    Dash,
    /// `^=`
    Prefix,
    /// `$=`
    Suffix,
    /// `*=`
    Contains,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AttrSel {
    pub name: String,
    pub op: AttrOp,
    pub value: String,
    /// The ` i` flag: ASCII case-insensitive value.
    pub ci: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Pseudo {
    /// `:not(list)`
    Not(Vec<Selector>),
    /// `:is(list)`, `:where(list)`
    Is(Vec<Selector>),
    /// `:nth-child(an+b [of S])` and friends; first/last/only-child too.
    Nth { a: i32, b: i32, last: bool, of_type: bool, of: Vec<Selector> },
    Empty,
    Root,
    /// `:link`, `:any-link`
    Link,
    Checked,
    Disabled,
    Enabled,
    Required,
    Optional,
    ReadWrite,
    ReadOnly,
    Lang(String),
    /// User-action and state pseudo-classes tabi never has: `:hover`,
    /// `:focus`, `:visited`...
    Never,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub(crate) struct Compound {
    /// Lowercase; None for `*` or no type.
    pub tag: Option<String>,
    pub id: Option<String>,
    pub classes: Vec<String>,
    pub attrs: Vec<AttrSel>,
    pub pseudos: Vec<Pseudo>,
}

/// A complex selector such as `ul > li.item:not(.ad) a[href^="http"]`.
#[derive(Clone, Debug, PartialEq)]
pub struct Selector {
    /// Rightmost compound first; `combs[i]` joins `parts[i]` to `parts[i+1]`.
    pub(crate) parts: Vec<Compound>,
    pub(crate) combs: Vec<Comb>,
    spec: (u32, u32, u32),
    /// Has a pseudo-element: valid, but no element of the tree matches.
    pub(crate) never: bool,
}

/// How a rule index files a selector: by the most selective part of its
/// rightmost compound.
pub(crate) enum Key<'a> {
    Id(&'a str),
    Class(&'a str),
    Attr(&'a AttrSel),
    Tag(&'a str),
    Any,
}

fn add(a: (u32, u32, u32), b: (u32, u32, u32)) -> (u32, u32, u32) {
    (a.0.saturating_add(b.0), a.1.saturating_add(b.1), a.2.saturating_add(b.2))
}

fn max_spec(list: &[Selector]) -> (u32, u32, u32) {
    list.iter().map(|s| s.spec).max().unwrap_or((0, 0, 0))
}

impl Selector {
    /// (ids, classes + attributes + pseudo-classes, types + pseudo-elements).
    pub fn specificity(&self) -> (u32, u32, u32) {
        self.spec
    }

    /// Whether element `n` of `dom` matches.
    pub fn matches(&self, dom: &Dom, n: NodeId) -> bool {
        let cx = Ctx::new(dom, None, ONE_CHECK);
        self.matches_in(&cx, n)
    }

    pub(crate) fn matches_in(&self, cx: &Ctx, n: NodeId) -> bool {
        if self.never || cx.spent() || cx.dom.element(n).is_none() {
            return false;
        }
        matches!(self.match_from(cx, 0, n), R::Yes) && !cx.spent()
    }

    pub(crate) fn key(&self) -> Key<'_> {
        if self.never {
            return Key::Any;
        }
        let c = &self.parts[0];
        if let Some(id) = &c.id {
            Key::Id(id)
        } else if let Some(cl) = c.classes.first() {
            Key::Class(cl)
        } else if let Some(a) = c.attrs.iter().max_by_key(|a| a.index_rank()) {
            Key::Attr(a)
        } else if let Some(t) = &c.tag {
            Key::Tag(t)
        } else {
            Key::Any
        }
    }

    fn match_from(&self, cx: &Ctx, i: usize, el: NodeId) -> R {
        if !cx.spend(1) {
            return R::Global;
        }
        if !self.parts[i].matches(cx, el) {
            return R::Retry;
        }
        if i + 1 == self.parts.len() {
            return R::Yes;
        }
        match self.combs[i] {
            Comb::Child => match parent_element(cx.dom, el) {
                None => R::Global,
                Some(p) => match self.match_from(cx, i + 1, p) {
                    R::Yes => R::Yes,
                    R::Global => R::Global,
                    _ => R::Retry,
                },
            },
            Comb::Descendant => {
                let mut a = parent_element(cx.dom, el);
                while let Some(p) = a {
                    match self.match_from(cx, i + 1, p) {
                        R::Yes => return R::Yes,
                        R::Global => return R::Global,
                        _ => {}
                    }
                    a = parent_element(cx.dom, p);
                }
                // No ancestor fits: no element higher up can do better.
                R::Global
            }
            Comb::Next => match prev_element(cx, el) {
                None => R::NoSibling,
                Some(s) => match self.match_from(cx, i + 1, s) {
                    R::Yes => R::Yes,
                    R::Global => R::Global,
                    _ => R::Retry,
                },
            },
            Comb::Later => {
                let mut s = prev_element(cx, el);
                while let Some(x) = s {
                    match self.match_from(cx, i + 1, x) {
                        R::Yes => return R::Yes,
                        R::Global => return R::Global,
                        R::NoSibling => return R::NoSibling,
                        R::Retry => {}
                    }
                    s = prev_element(cx, x);
                }
                R::NoSibling
            }
        }
    }
}

/// Result of matching from one element. `Retry`: try the next candidate.
/// `NoSibling`: earlier siblings cannot match either (a sibling loop
/// stops, an ancestor loop goes on). `Global`: nothing higher in the tree
/// can match, stop everything. These cut-offs keep chains of descendant
/// combinators linear in the tree depth.
#[derive(Clone, Copy, PartialEq, Eq)]
enum R {
    Yes,
    Retry,
    NoSibling,
    Global,
}

/// Per-node sibling positions, computed once for a whole tree so that
/// `:first-child`, `+` and `~` cost O(1) per step.
pub(crate) struct Positions {
    /// Index in the parent's children.
    child: Vec<u32>,
    /// Index among the parent's element children.
    elem: Vec<u32>,
    /// Number of element children of the parent.
    elems: Vec<u32>,
}

impl Positions {
    pub fn new(dom: &Dom) -> Positions {
        let n = dom.len();
        let mut p = Positions { child: alloc::vec![0; n], elem: alloc::vec![0; n], elems: alloc::vec![0; n] };
        for parent in 0..n {
            let kids = dom.children(parent as NodeId);
            let mut e = 0u32;
            for (i, &k) in kids.iter().enumerate() {
                if (k as usize) < n {
                    p.child[k as usize] = i as u32;
                    if dom.element(k).is_some() {
                        p.elem[k as usize] = e;
                        e += 1;
                    }
                }
            }
            for &k in kids {
                if (k as usize) < n {
                    p.elems[k as usize] = e;
                }
            }
        }
        p
    }
}

pub(crate) struct Ctx<'a> {
    pub dom: &'a Dom,
    pub pos: Option<&'a Positions>,
    /// Matching steps left. A page's selectors can be made to cost a lot
    /// (`:is()` in `:is()`, `~` over thousands of siblings): once this is
    /// spent, nothing more matches, and the page shows with fewer styles
    /// instead of holding tabi for minutes.
    pub budget: core::cell::Cell<u64>,
}

impl<'a> Ctx<'a> {
    pub fn new(dom: &'a Dom, pos: Option<&'a Positions>, budget: u64) -> Ctx<'a> {
        Ctx { dom, pos, budget: core::cell::Cell::new(budget) }
    }

    /// Takes `n` steps; false (and nothing taken) when not enough are left.
    fn spend(&self, n: u64) -> bool {
        let left = self.budget.get();
        if left < n {
            self.budget.set(0);
            return false;
        }
        self.budget.set(left - n);
        true
    }

    /// True once the budget is spent.
    pub fn spent(&self) -> bool {
        self.budget.get() == 0
    }
}

/// Steps for one selector check outside a whole-page cascade.
const ONE_CHECK: u64 = 1 << 20;

fn parent_element(dom: &Dom, el: NodeId) -> Option<NodeId> {
    let p = dom.parent(el)?;
    if p == DOCUMENT || dom.element(p).is_none() {
        return None;
    }
    Some(p)
}

fn raw_index(cx: &Ctx, el: NodeId) -> Option<usize> {
    match cx.pos {
        Some(p) => Some(p.child[el as usize] as usize),
        None => {
            let parent = cx.dom.parent(el)?;
            cx.dom.children(parent).iter().position(|&k| k == el)
        }
    }
}

fn prev_element(cx: &Ctx, el: NodeId) -> Option<NodeId> {
    let parent = cx.dom.parent(el)?;
    let kids = cx.dom.children(parent);
    let mut i = raw_index(cx, el)?;
    while i > 0 {
        i -= 1;
        if !cx.spend(1) {
            return None;
        }
        if cx.dom.element(kids[i]).is_some() {
            return Some(kids[i]);
        }
    }
    None
}

/// 1-based position among the element siblings matching `pred`, counted
/// from the start or the end.
fn position(cx: &Ctx, el: NodeId, last: bool, pred: &dyn Fn(NodeId) -> bool) -> Option<i64> {
    let parent = cx.dom.parent(el)?;
    let kids = cx.dom.children(parent);
    if !cx.spend(kids.len() as u64) {
        return None;
    }
    let mut n = 0i64;
    let mut found = None;
    for &k in kids {
        if cx.dom.element(k).is_some() && pred(k) {
            n += 1;
            if k == el {
                found = Some(n);
            }
        }
    }
    let f = found?;
    Some(if last { n - f + 1 } else { f })
}

fn nth_ok(a: i32, b: i32, p: i64) -> bool {
    let (a, b) = (a as i64, b as i64);
    if a == 0 {
        return p == b;
    }
    let d = p - b;
    d % a == 0 && d / a >= 0
}

fn eq_ci(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

fn starts_ci(h: &str, n: &str) -> bool {
    h.len() >= n.len() && h.as_bytes()[..n.len()].eq_ignore_ascii_case(n.as_bytes())
}

fn ends_ci(h: &str, n: &str) -> bool {
    h.len() >= n.len() && h.as_bytes()[h.len() - n.len()..].eq_ignore_ascii_case(n.as_bytes())
}

fn contains_ci(h: &str, n: &str) -> bool {
    let (h, n) = (h.as_bytes(), n.as_bytes());
    if n.len() > h.len() {
        return false;
    }
    (0..=h.len() - n.len()).any(|i| h[i..i + n.len()].eq_ignore_ascii_case(n))
}

/// Attribute values longer than this are not indexed by prefix/suffix.
pub(crate) const MAX_INDEXED_VALUE: usize = 256;
/// `*=` selectors are indexed by this many leading bytes of their value.
pub(crate) const WINDOW: usize = 4;

impl AttrSel {
    /// How well an index can narrow this test down (higher is better).
    fn index_rank(&self) -> u8 {
        let n = self.value.len();
        match self.op {
            _ if self.ci => 0,
            AttrOp::Eq => 4,
            AttrOp::Prefix | AttrOp::Suffix if n > 0 && n <= MAX_INDEXED_VALUE => 3,
            AttrOp::Contains if n >= WINDOW => 2,
            _ => 0,
        }
    }

    fn matches(&self, v: Option<&str>) -> bool {
        let Some(v) = v else { return false };
        let w = self.value.as_str();
        let ci = self.ci;
        match self.op {
            AttrOp::Exists => true,
            AttrOp::Eq => if ci { eq_ci(v, w) } else { v == w },
            AttrOp::Word => {
                !w.is_empty()
                    && !w.contains(|c: char| c.is_ascii_whitespace())
                    && v.split_ascii_whitespace().any(|x| if ci { eq_ci(x, w) } else { x == w })
            }
            AttrOp::Dash => {
                let head = if ci { starts_ci(v, w) } else { v.starts_with(w) };
                head && (v.len() == w.len() || v.as_bytes()[w.len()] == b'-')
            }
            AttrOp::Prefix => !w.is_empty() && if ci { starts_ci(v, w) } else { v.starts_with(w) },
            AttrOp::Suffix => !w.is_empty() && if ci { ends_ci(v, w) } else { v.ends_with(w) },
            AttrOp::Contains => !w.is_empty() && if ci { contains_ci(v, w) } else { v.contains(w) },
        }
    }
}

const FORM: [&str; 7] = ["button", "input", "select", "textarea", "optgroup", "option", "fieldset"];

impl Compound {
    fn matches(&self, cx: &Ctx, el: NodeId) -> bool {
        let Some(e) = cx.dom.element(el) else { return false };
        if let Some(t) = &self.tag {
            if *t != e.name {
                return false;
            }
        }
        if let Some(id) = &self.id {
            if e.id() != Some(id.as_str()) {
                return false;
            }
        }
        for c in &self.classes {
            if !e.has_class(c) {
                return false;
            }
        }
        for a in &self.attrs {
            if !a.matches(e.attr(&a.name)) {
                return false;
            }
        }
        for p in &self.pseudos {
            if !pseudo_matches(p, cx, el) {
                return false;
            }
        }
        true
    }
}

fn pseudo_matches(p: &Pseudo, cx: &Ctx, el: NodeId) -> bool {
    let dom = cx.dom;
    let Some(e) = dom.element(el) else { return false };
    let name = e.name.as_str();
    match p {
        // Once the steps are spent nothing matches, `:not()` included (or
        // a hiding rule with `:not()` would hide the whole page).
        Pseudo::Not(list) => !list.iter().any(|s| s.matches_in(cx, el)) && !cx.spent(),
        Pseudo::Is(list) => list.iter().any(|s| s.matches_in(cx, el)),
        Pseudo::Nth { a, b, last, of_type, of } => {
            let pos = if !*of_type && of.is_empty() {
                match cx.pos {
                    Some(ps) => {
                        let i = ps.elem[el as usize] as i64;
                        let n = ps.elems[el as usize] as i64;
                        Some(if *last { n - i } else { i + 1 })
                    }
                    None => position(cx, el, *last, &|_| true),
                }
            } else if *of_type {
                position(cx, el, *last, &|k| dom.name(k) == Some(name))
            } else {
                if !of.iter().any(|s| s.matches_in(cx, el)) {
                    return false;
                }
                position(cx, el, *last, &|k| of.iter().any(|s| s.matches_in(cx, k)))
            };
            pos.is_some_and(|p| nth_ok(*a, *b, p))
        }
        Pseudo::Empty => dom.children(el).iter().all(|&k| match &dom.node(k).kind {
            NodeKind::Comment(_) => true,
            NodeKind::Text(t) => t.is_empty(),
            _ => false,
        }),
        Pseudo::Root => dom.parent(el) == Some(DOCUMENT),
        Pseudo::Link => matches!(name, "a" | "area") && e.attr("href").is_some(),
        Pseudo::Checked => {
            (name == "input" && e.attr("checked").is_some()) || (name == "option" && e.attr("selected").is_some())
        }
        Pseudo::Disabled => FORM.contains(&name) && e.attr("disabled").is_some(),
        Pseudo::Enabled => FORM.contains(&name) && e.attr("disabled").is_none(),
        Pseudo::Required => matches!(name, "input" | "select" | "textarea") && e.attr("required").is_some(),
        Pseudo::Optional => matches!(name, "input" | "select" | "textarea") && e.attr("required").is_none(),
        Pseudo::ReadWrite => {
            matches!(name, "input" | "textarea") && e.attr("readonly").is_none() && e.attr("disabled").is_none()
        }
        Pseudo::ReadOnly => {
            !(matches!(name, "input" | "textarea") && e.attr("readonly").is_none() && e.attr("disabled").is_none())
        }
        Pseudo::Lang(l) => {
            let mut n = Some(el);
            while let Some(x) = n {
                if let Some(v) = dom.attr(x, "lang").or_else(|| dom.attr(x, "xml:lang")) {
                    return eq_ci(v, l) || (starts_ci(v, l) && v.as_bytes().get(l.len()) == Some(&b'-'));
                }
                n = dom.parent(x);
            }
            false
        }
        Pseudo::Never => false,
    }
}

// ---------------------------------------------------------------- parsing

/// Parses a comma-separated selector list. `None` when any selector in it
/// is invalid or uses something tabi cannot match (the whole rule is then
/// dropped, as CSS does for an invalid selector).
pub fn parse_selector_list(s: &str) -> Option<Vec<Selector>> {
    let toks = tokenize(s);
    parse_list(&toks, 0)
}

/// Splits `toks` at top-level commas.
fn split_list(toks: &[Tok]) -> Vec<&[Tok]> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < toks.len() {
        match toks[i].t {
            Token::Comma => {
                out.push(&toks[start..i]);
                start = i + 1;
            }
            Token::Function(_) | Token::LParen | Token::LBracket | Token::LBrace => i = block_end(toks, i),
            _ => {}
        }
        i += 1;
    }
    out.push(&toks[start.min(toks.len())..]);
    out
}

pub(crate) fn parse_list(toks: &[Tok], depth: u32) -> Option<Vec<Selector>> {
    if depth > MAX_NESTING {
        return None;
    }
    let mut out = Vec::new();
    for part in split_list(toks) {
        out.push(parse_complex(part, depth)?);
    }
    Some(out)
}

/// `:is()` / `:where()` take a forgiving list: invalid entries are
/// dropped instead of invalidating everything.
fn parse_forgiving(toks: &[Tok], depth: u32) -> Option<Vec<Selector>> {
    if depth > MAX_NESTING {
        return None;
    }
    Some(split_list(toks).into_iter().filter_map(|p| parse_complex(p, depth)).collect())
}

struct Cur<'a> {
    t: &'a [Tok],
    i: usize,
}

impl<'a> Cur<'a> {
    fn peek(&self) -> Option<&'a Token> {
        self.t.get(self.i).map(|t| &t.t)
    }

    fn ws(&mut self) -> bool {
        let s = self.i;
        while self.peek() == Some(&Token::Ws) {
            self.i += 1;
        }
        self.i > s
    }

    /// The tokens inside the block opened at the cursor; moves past it.
    fn block(&mut self) -> &'a [Tok] {
        let e = block_end(self.t, self.i);
        let inner = &self.t[self.i + 1..e.min(self.t.len())];
        self.i = e + 1;
        inner
    }
}

fn parse_complex(toks: &[Tok], depth: u32) -> Option<Selector> {
    let mut c = Cur { t: toks, i: 0 };
    let mut parts = Vec::new();
    let mut combs = Vec::new();
    let mut spec = (0, 0, 0);
    let mut never = false;
    c.ws();
    loop {
        let (comp, s, nv) = parse_compound(&mut c, depth)?;
        parts.push(comp);
        spec = add(spec, s);
        never |= nv;
        if parts.len() > MAX_COMPOUNDS {
            return None;
        }
        let ws = c.ws();
        let comb = match c.peek() {
            None => break,
            Some(Token::Delim('>')) => Comb::Child,
            Some(Token::Delim('+')) => Comb::Next,
            Some(Token::Delim('~')) => Comb::Later,
            Some(_) if ws => Comb::Descendant,
            Some(_) => return None,
        };
        if comb != Comb::Descendant {
            c.i += 1;
            c.ws();
        }
        // A pseudo-element must be the last compound.
        if nv {
            return None;
        }
        combs.push(comb);
    }
    parts.reverse();
    combs.reverse();
    Some(Selector { parts, combs, spec, never })
}

fn ident_lower(t: Option<&Token>) -> Option<String> {
    match t {
        Some(Token::Ident(s)) => Some(s.to_ascii_lowercase()),
        _ => None,
    }
}

/// One compound: returns it, its specificity, and whether it holds a
/// pseudo-element.
fn parse_compound(c: &mut Cur, depth: u32) -> Option<(Compound, (u32, u32, u32), bool)> {
    let mut comp = Compound::default();
    let mut spec = (0u32, 0u32, 0u32);
    let mut never = false;
    let start = c.i;
    // Type selector, possibly with a namespace prefix (ignored).
    match c.peek() {
        Some(Token::Ident(_)) | Some(Token::Delim('*')) | Some(Token::Delim('|')) => {
            let mut name = match c.peek() {
                Some(Token::Ident(s)) => Some(s.to_ascii_lowercase()),
                Some(Token::Delim('*')) => None,
                _ => Some(String::new()),
            };
            if c.peek() != Some(&Token::Delim('|')) {
                c.i += 1;
            }
            if c.peek() == Some(&Token::Delim('|')) {
                c.i += 1;
                name = match c.peek() {
                    Some(Token::Ident(s)) => Some(s.to_ascii_lowercase()),
                    Some(Token::Delim('*')) => None,
                    _ => return None,
                };
                c.i += 1;
            }
            if let Some(n) = name {
                if n.is_empty() {
                    return None;
                }
                spec.2 += 1;
                comp.tag = Some(n);
            }
        }
        _ => {}
    }
    loop {
        match c.peek() {
            Some(Token::Hash(h, true)) => {
                if never {
                    return None;
                }
                if comp.id.is_some() && comp.id.as_deref() != Some(h.as_str()) {
                    // #a#b never matches, but is valid.
                    comp.pseudos.push(Pseudo::Never);
                }
                comp.id = Some(h.clone());
                spec.0 += 1;
                c.i += 1;
            }
            Some(Token::Hash(_, false)) => return None,
            Some(Token::Delim('.')) => {
                if never {
                    return None;
                }
                c.i += 1;
                match c.peek() {
                    Some(Token::Ident(s)) => comp.classes.push(s.clone()),
                    _ => return None,
                }
                c.i += 1;
                spec.1 += 1;
            }
            Some(Token::LBracket) => {
                if never {
                    return None;
                }
                let inner = c.block();
                comp.attrs.push(parse_attr(inner)?);
                spec.1 += 1;
            }
            Some(Token::Colon) => {
                c.i += 1;
                if c.peek() == Some(&Token::Colon) {
                    // A pseudo-element: valid, never matches an element.
                    c.i += 1;
                    match c.peek() {
                        Some(Token::Ident(_)) => c.i += 1,
                        Some(Token::Function(_)) => {
                            c.block();
                        }
                        _ => return None,
                    }
                    never = true;
                    spec.2 += 1;
                    continue;
                }
                match c.peek() {
                    Some(Token::Ident(s)) => {
                        let n = s.to_ascii_lowercase();
                        c.i += 1;
                        if matches!(n.as_str(), "before" | "after" | "first-line" | "first-letter") {
                            never = true;
                            spec.2 += 1;
                            continue;
                        }
                        comp.pseudos.extend(simple_pseudo(&n)?);
                        spec.1 += 1;
                    }
                    Some(Token::Function(f)) => {
                        let n = f.to_ascii_lowercase();
                        let args = c.block();
                        let (p, s) = functional_pseudo(&n, args, depth)?;
                        comp.pseudos.push(p);
                        spec = add(spec, s);
                    }
                    _ => return None,
                }
            }
            _ => break,
        }
    }
    if c.i == start {
        return None;
    }
    Some((comp, spec, never))
}

fn simple_pseudo(n: &str) -> Option<Vec<Pseudo>> {
    let nth = |last: bool, of_type: bool| Pseudo::Nth { a: 0, b: 1, last, of_type, of: Vec::new() };
    Some(match n {
        "first-child" => alloc::vec![nth(false, false)],
        "last-child" => alloc::vec![nth(true, false)],
        "only-child" => alloc::vec![nth(false, false), nth(true, false)],
        "first-of-type" => alloc::vec![nth(false, true)],
        "last-of-type" => alloc::vec![nth(true, true)],
        "only-of-type" => alloc::vec![nth(false, true), nth(true, true)],
        "root" | "scope" => alloc::vec![Pseudo::Root],
        "empty" => alloc::vec![Pseudo::Empty],
        "link" | "any-link" | "-webkit-any-link" | "-moz-any-link" => alloc::vec![Pseudo::Link],
        "checked" => alloc::vec![Pseudo::Checked],
        "disabled" => alloc::vec![Pseudo::Disabled],
        "enabled" => alloc::vec![Pseudo::Enabled],
        "required" => alloc::vec![Pseudo::Required],
        "optional" => alloc::vec![Pseudo::Optional],
        "read-write" => alloc::vec![Pseudo::ReadWrite],
        "read-only" => alloc::vec![Pseudo::ReadOnly],
        "defined" => Vec::new(),
        "visited" | "hover" | "active" | "focus" | "focus-within" | "focus-visible" | "target" | "target-within"
        | "placeholder-shown" | "indeterminate" | "default" | "valid" | "invalid" | "user-valid" | "user-invalid"
        | "in-range" | "out-of-range" | "fullscreen" | "modal" | "popover-open" | "open" | "closed"
        | "picture-in-picture" | "playing" | "paused" | "autofill" | "-webkit-autofill" | "host" | "blank"
        | "local-link" | "current" | "past" | "future" => alloc::vec![Pseudo::Never],
        _ => return None,
    })
}

/// Parses `an+b` from the text of its tokens.
fn parse_anb(toks: &[Tok]) -> Option<(i32, i32)> {
    let mut s = String::new();
    for t in toks {
        match &t.t {
            Token::Ws => {}
            Token::Ident(x) => s.push_str(x),
            Token::Number(v, true) => {
                if *v > 1e9 || *v < -1e9 {
                    return None;
                }
                let v = *v as i64;
                if v >= 0 && s.ends_with(|c: char| c.is_ascii_alphanumeric()) {
                    // "n" followed by "+3" was tokenized as a signed number.
                    s.push('+');
                }
                s.push_str(&alloc::format!("{}", v));
            }
            Token::Dim(v, u) => {
                if *v > 1e9 || *v < -1e9 || *v != (*v as i64) as f64 {
                    return None;
                }
                s.push_str(&alloc::format!("{}{}", *v as i64, u));
            }
            Token::Delim(c @ ('+' | '-')) => s.push(*c),
            _ => return None,
        }
    }
    let s = s.to_ascii_lowercase();
    match s.as_str() {
        "odd" => return Some((2, 1)),
        "even" => return Some((2, 0)),
        _ => {}
    }
    let num = |t: &str| -> Option<i32> {
        if t.is_empty() || t.len() > 10 {
            return None;
        }
        let (neg, d) = match t.as_bytes()[0] {
            b'-' => (true, &t[1..]),
            b'+' => (false, &t[1..]),
            _ => (false, t),
        };
        if d.is_empty() || !d.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        let v: i64 = d.bytes().fold(0i64, |a, c| a * 10 + (c - b'0') as i64);
        let v = if neg { -v } else { v };
        i32::try_from(v).ok()
    };
    match s.find('n') {
        None => Some((0, num(&s)?)),
        Some(k) => {
            let a = match &s[..k] {
                "" | "+" => 1,
                "-" => -1,
                x => num(x)?,
            };
            let rest = &s[k + 1..];
            let b = if rest.is_empty() { 0 } else { num(rest)? };
            if !rest.is_empty() && !rest.starts_with(['+', '-']) {
                return None;
            }
            Some((a, b))
        }
    }
}

fn functional_pseudo(n: &str, args: &[Tok], depth: u32) -> Option<(Pseudo, (u32, u32, u32))> {
    match n {
        "not" => {
            let list = parse_list(args, depth + 1)?;
            if list.is_empty() {
                return None;
            }
            let s = max_spec(&list);
            Some((Pseudo::Not(list), s))
        }
        "is" | "matches" | "any" | "-webkit-any" | "-moz-any" | "where" => {
            let list = parse_forgiving(args, depth + 1)?;
            let s = if n == "where" { (0, 0, 0) } else { max_spec(&list) };
            Some((Pseudo::Is(list), s))
        }
        "nth-child" | "nth-last-child" | "nth-of-type" | "nth-last-of-type" => {
            let last = n.contains("last");
            let of_type = n.ends_with("of-type");
            // "an+b of S" for nth-child / nth-last-child.
            let mut cut = args.len();
            let mut of = Vec::new();
            if !of_type {
                if let Some(k) = args.iter().position(|t| matches!(&t.t, Token::Ident(s) if s.eq_ignore_ascii_case("of"))) {
                    cut = k;
                    of = parse_list(&args[k + 1..], depth + 1)?;
                }
            }
            let (a, b) = parse_anb(&args[..cut])?;
            let s = add((0, 1, 0), max_spec(&of));
            Some((Pseudo::Nth { a, b, last, of_type, of }, s))
        }
        "lang" => {
            let mut c = Cur { t: args, i: 0 };
            c.ws();
            let l = match c.peek() {
                Some(Token::Ident(s)) | Some(Token::Str(s)) => s.clone(),
                _ => return None,
            };
            c.i += 1;
            c.ws();
            if c.peek().is_some() {
                return None;
            }
            Some((Pseudo::Lang(l), (0, 1, 0)))
        }
        "dir" => {
            let mut c = Cur { t: args, i: 0 };
            c.ws();
            let d = ident_lower(c.peek())?;
            // tabi lays every page out left to right. `:not()` of an empty
            // list always matches.
            let p = match d.as_str() {
                "ltr" => Pseudo::Not(Vec::new()),
                "rtl" => Pseudo::Never,
                _ => return None,
            };
            Some((p, (0, 1, 0)))
        }
        "host" | "host-context" => Some((Pseudo::Never, (0, 1, 0))),
        _ => None,
    }
}

fn parse_attr(toks: &[Tok]) -> Option<AttrSel> {
    let mut c = Cur { t: toks, i: 0 };
    c.ws();
    // [ns|name], [*|name], [|name]: the namespace is ignored.
    let mut name = match c.peek() {
        Some(Token::Ident(s)) => {
            c.i += 1;
            Some(s.to_ascii_lowercase())
        }
        Some(Token::Delim('*')) => {
            c.i += 1;
            None
        }
        Some(Token::Delim('|')) => None,
        _ => return None,
    };
    if c.peek() == Some(&Token::Delim('|')) && c.t.get(c.i + 1).map(|t| &t.t) != Some(&Token::Delim('=')) {
        c.i += 1;
        name = Some(ident_lower(c.peek())?);
        c.i += 1;
    }
    let name = name?;
    c.ws();
    let op = match c.peek() {
        None => return Some(AttrSel { name, op: AttrOp::Exists, value: String::new(), ci: false }),
        Some(Token::Delim('=')) => {
            c.i += 1;
            AttrOp::Eq
        }
        Some(Token::Delim(d @ ('~' | '|' | '^' | '$' | '*'))) => {
            let op = match d {
                '~' => AttrOp::Word,
                '|' => AttrOp::Dash,
                '^' => AttrOp::Prefix,
                '$' => AttrOp::Suffix,
                _ => AttrOp::Contains,
            };
            c.i += 1;
            if c.peek() != Some(&Token::Delim('=')) {
                return None;
            }
            c.i += 1;
            op
        }
        _ => return None,
    };
    c.ws();
    let value = match c.peek() {
        Some(Token::Ident(s)) | Some(Token::Str(s)) => s.clone(),
        _ => return None,
    };
    c.i += 1;
    c.ws();
    let mut ci = false;
    if let Some(f) = ident_lower(c.peek()) {
        match f.as_str() {
            "i" => ci = true,
            "s" => {}
            _ => return None,
        }
        c.i += 1;
        c.ws();
    }
    if c.peek().is_some() {
        return None;
    }
    Some(AttrSel { name, op, value, ci })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::Element;

    fn el(d: &mut Dom, parent: NodeId, name: &str, attrs: &[(&str, &str)]) -> NodeId {
        let mut e = Element::new(name);
        for (k, v) in attrs {
            e.set_attr(k, v);
        }
        d.append(parent, NodeKind::Element(e))
    }

    fn sel(s: &str) -> Selector {
        let mut v = parse_selector_list(s).unwrap_or_else(|| panic!("parse {s}"));
        assert_eq!(v.len(), 1);
        v.pop().unwrap()
    }

    fn m(s: &str, d: &Dom, n: NodeId) -> bool {
        let a = sel(s).matches(d, n);
        // The indexed path must agree with the plain one.
        let pos = Positions::new(d);
        let b = sel(s).matches_in(&Ctx::new(d, Some(&pos), ONE_CHECK), n);
        assert_eq!(a, b, "{s}");
        a
    }

    /// html > body > (div#main.box.wide > (p.first, p[lang=fr-CA], span, a[href]), ul > li*3)
    fn tree() -> (Dom, Vec<NodeId>) {
        let mut d = Dom::new();
        let html = el(&mut d, DOCUMENT, "html", &[]);
        let body = el(&mut d, html, "body", &[]);
        let div = el(&mut d, body, "div", &[("id", "main"), ("class", "box wide"), ("data-x", "ad-Banner top")]);
        d.append(div, NodeKind::Text("  ".into()));
        let p1 = el(&mut d, div, "p", &[("class", "first")]);
        let p2 = el(&mut d, div, "p", &[("lang", "fr-CA")]);
        let span = el(&mut d, div, "span", &[]);
        let a = el(&mut d, div, "a", &[("href", "https://ads.example.com/x.gif"), ("class", "ad-link")]);
        let ul = el(&mut d, body, "ul", &[]);
        let l1 = el(&mut d, ul, "li", &[]);
        let l2 = el(&mut d, ul, "li", &[]);
        let l3 = el(&mut d, ul, "li", &[]);
        d.append(l3, NodeKind::Text("x".into()));
        (d, alloc::vec![html, body, div, p1, p2, span, a, ul, l1, l2, l3])
    }

    #[test]
    fn simple_selectors() {
        let (d, n) = tree();
        let (html, div, p2, span, a) = (n[0], n[2], n[4], n[5], n[6]);
        assert!(m("div", &d, div));
        assert!(m("DIV", &d, div));
        assert!(!m("p", &d, div));
        assert!(m("*", &d, div));
        assert!(m("#main", &d, div));
        assert!(!m("#Main", &d, div));
        assert!(m(".box", &d, div));
        assert!(m(".box.wide", &d, div));
        assert!(!m(".box.narrow", &d, div));
        assert!(m("div#main.box", &d, div));
        assert!(m("*|div", &d, div));
        assert!(m(":root", &d, html));
        assert!(!m(":root", &d, div));
        assert!(m("a:link", &d, a));
        assert!(m("a:any-link", &d, a));
        assert!(!m("a:visited", &d, a));
        assert!(!m("a:hover", &d, a));
        assert!(!m("a:focus", &d, a));
        assert!(m("p:lang(fr)", &d, p2));
        assert!(!m("p:lang(en)", &d, p2));
        assert!(m(":empty", &d, span));
        assert!(!m(":empty", &d, n[10]));
    }

    #[test]
    fn attribute_selectors() {
        let (d, n) = tree();
        let (div, a) = (n[2], n[6]);
        assert!(m("[data-x]", &d, div));
        assert!(m("[DATA-X]", &d, div));
        assert!(m("[data-x='ad-Banner top']", &d, div));
        assert!(m("[data-x~=top]", &d, div));
        assert!(!m("[data-x~=to]", &d, div));
        assert!(m("[data-x|=ad]", &d, div));
        assert!(m("[data-x^=\"ad-\"]", &d, div));
        assert!(m("[data-x$=\"top\"]", &d, div));
        assert!(m("div[data-x*=\"Banner\"]", &d, div));
        assert!(!m("div[data-x*=\"banner\"]", &d, div));
        assert!(m("div[data-x*=\"banner\" i]", &d, div));
        assert!(m("div[data-x*=\"banner\"i]", &d, div));
        assert!(!m("div[data-x*=\"banner\" s]", &d, div));
        assert!(m("[class^=\"ad-\"]", &d, a));
        assert!(m("a[href*=\"ads.\"]", &d, a));
        assert!(m("a[href$=\".gif\"]", &d, a));
        assert!(!m("[data-x^=\"\"]", &d, div));
        assert!(!m("[data-x*=\"\"]", &d, div));
        assert!(m("[id=main]", &d, div));
        assert!(!m("[nope]", &d, div));
        assert!(parse_selector_list("[a=1]").is_none());
        assert!(parse_selector_list("[a=b c]").is_none());
        assert!(parse_selector_list("[a=b x]").is_none());
        assert!(parse_selector_list("[=b]").is_none());
        assert!(parse_selector_list("[a").is_some(), "an unclosed bracket closes at the end");
    }

    #[test]
    fn combinators() {
        let (d, n) = tree();
        let (p1, p2, span, a, l1, l2, l3) = (n[3], n[4], n[5], n[6], n[8], n[9], n[10]);
        assert!(m("body p", &d, p1));
        assert!(m("html p", &d, p1));
        assert!(m("div > p", &d, p1));
        assert!(!m("body > p", &d, p1));
        assert!(m("p + p", &d, p2));
        assert!(!m("p + p", &d, p1));
        assert!(m("p ~ a", &d, a));
        assert!(m(".first ~ span", &d, span));
        assert!(!m("span ~ p", &d, p1));
        assert!(m("li + li + li", &d, l3));
        assert!(!m("li + li + li", &d, l2));
        assert!(m("body > ul > li ~ li", &d, l2));
        assert!(m("html body div#main > p.first ~ a.ad-link", &d, a));
        assert!(!m("ul li", &d, p1));
        assert!(!m("li li", &d, l1));
        assert!(m("div>p", &d, p1));
        assert!(m("div  >  p", &d, p1));
        assert!(parse_selector_list("div >").is_none());
        assert!(parse_selector_list("> div").is_none());
        assert!(parse_selector_list("div >> p").is_none());
    }

    #[test]
    fn structural_pseudo_classes() {
        let (d, n) = tree();
        let (p1, p2, a, l1, l2, l3) = (n[3], n[4], n[6], n[8], n[9], n[10]);
        assert!(m("p:first-child", &d, p1));
        assert!(!m("p:first-child", &d, p2));
        assert!(m("a:last-child", &d, a));
        assert!(m("p:first-of-type", &d, p1));
        assert!(m("p:last-of-type", &d, p2));
        assert!(m("a:only-of-type", &d, a));
        assert!(!m("li:only-child", &d, l1));
        assert!(m("li:nth-child(2)", &d, l2));
        assert!(m("li:nth-child(odd)", &d, l1));
        assert!(m("li:nth-child(odd)", &d, l3));
        assert!(!m("li:nth-child(even)", &d, l3));
        assert!(m("li:nth-child(2n+1)", &d, l3));
        assert!(m("li:nth-child(2n + 1)", &d, l3));
        assert!(m("li:nth-child(-n+2)", &d, l2));
        assert!(!m("li:nth-child(-n+2)", &d, l3));
        assert!(m("li:nth-child(n+3)", &d, l3));
        assert!(m("li:nth-child(n)", &d, l1));
        assert!(m("li:nth-last-child(1)", &d, l3));
        assert!(m("li:nth-child(3n-1)", &d, l2));
        assert!(m("p:nth-of-type(2)", &d, p2));
        assert!(m("p:nth-last-of-type(2)", &d, p1));
        assert!(m(":nth-child(2 of p)", &d, p2));
        assert!(parse_selector_list(":nth-child(foo)").is_none());
        assert!(parse_selector_list(":nth-child(2n+)").is_none());
    }

    #[test]
    fn not_is_where() {
        let (d, n) = tree();
        let (div, p1, p2, a) = (n[2], n[3], n[4], n[6]);
        assert!(m("p:not(.first)", &d, p2));
        assert!(!m("p:not(.first)", &d, p1));
        assert!(m("div:not([class*=\"ad\"])", &d, div));
        assert!(m(":not(p):not(span)", &d, a));
        assert!(m("p:not(.x, .first)", &d, p2));
        assert!(!m("p:not(.x, .first)", &d, p1));
        assert!(m("p:not(:first-child)", &d, p2));
        assert!(m(":not(:not(p))", &d, p1));
        assert!(!m("div :not(body) > p", &d, p1));
        assert!(m(":is(span, p).first", &d, p1));
        assert!(m(":where(p, .nope)", &d, p2));
        assert!(m(":is(p, :unknown-thing)", &d, p2));
        assert!(parse_selector_list(":not(:unknown-thing)").is_none());
        let deep = ":not(".repeat(20) + "p" + &")".repeat(20);
        assert!(parse_selector_list(&deep).is_none());
    }

    #[test]
    fn unsupported_and_pseudo_elements() {
        for s in [":has(p)", "div:has(> a)", "div:-abp-has(.x)", "div:-abp-contains(Ad)", "p:contains(x)", "p:foo", "#1a",
            "a..b", "", " ", ",p", "p,", "p!", "[x", "p:nth-child()"] {
            if s == "[x" {
                continue;
            }
            assert!(parse_selector_list(s).is_none(), "{s:?}");
        }
        let (d, n) = tree();
        let s = sel("p::before");
        assert!(!s.matches(&d, n[3]));
        assert_eq!(s.specificity(), (0, 0, 2));
        assert!(!sel("p:after").matches(&d, n[3]));
        assert!(parse_selector_list("p::before span").is_none());
        let both = parse_selector_list("p, p::marker").unwrap();
        assert!(both[0].matches(&d, n[3]) && !both[1].matches(&d, n[3]));
    }

    #[test]
    fn specificity_values() {
        assert_eq!(sel("*").specificity(), (0, 0, 0));
        assert_eq!(sel("li").specificity(), (0, 0, 1));
        assert_eq!(sel("ul li").specificity(), (0, 0, 2));
        assert_eq!(sel("ul ol+li").specificity(), (0, 0, 3));
        assert_eq!(sel("h1 + *[rel=up]").specificity(), (0, 1, 1));
        assert_eq!(sel("ul ol li.red").specificity(), (0, 1, 3));
        assert_eq!(sel("li.red.level").specificity(), (0, 2, 1));
        assert_eq!(sel("#x34y").specificity(), (1, 0, 0));
        assert_eq!(sel("#s12:not(foo)").specificity(), (1, 0, 1));
        assert_eq!(sel(".foo :is(.bar, #baz)").specificity(), (1, 1, 0));
        assert_eq!(sel(":where(#a, .b) p").specificity(), (0, 0, 1));
        assert_eq!(sel("li:nth-child(2 of .x)").specificity(), (0, 2, 1));
        assert_eq!(sel("a:hover").specificity(), (0, 1, 1));
    }

    #[test]
    fn selector_lists_and_escapes() {
        let v = parse_selector_list("h1, h2 ,h3").unwrap();
        assert_eq!(v.len(), 3);
        let mut d = Dom::new();
        let x = el(&mut d, DOCUMENT, "div", &[("class", "a:b 1x")]);
        assert!(sel(".a\\:b").matches(&d, x));
        assert!(sel(".\\31 x").matches(&d, x));
        assert!(!sel("div").matches(&d, DOCUMENT));
    }

    #[test]
    fn deep_trees_and_long_chains_stay_fast() {
        let mut d = Dom::new();
        let mut p = DOCUMENT;
        for _ in 0..5000 {
            p = el(&mut d, p, "div", &[]);
        }
        let leaf = el(&mut d, p, "span", &[]);
        let s = sel("div div div div div div div div div div p span");
        assert!(!s.matches(&d, leaf));
        let s = sel("div div div div div div div div div div span");
        assert!(s.matches(&d, leaf));
        let s = sel("p div div div div div div div div span");
        assert!(!s.matches(&d, leaf));
        let mut d = Dom::new();
        let root = el(&mut d, DOCUMENT, "ul", &[]);
        let mut last = root;
        for _ in 0..3000 {
            last = el(&mut d, root, "li", &[]);
        }
        let pos = Positions::new(&d);
        let cx = Ctx::new(&d, Some(&pos), ONE_CHECK);
        assert!(!sel("p ~ li ~ li ~ li").matches_in(&cx, last));
        assert!(sel("li:nth-child(3000)").matches_in(&cx, last));
    }
}
