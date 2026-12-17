//! The cascade: which declarations apply to each element, in which order,
//! and the computed [`Style`] that results.
//!
//! Rules are filed in an index by the most selective part of their
//! rightmost compound (id, class, attribute name, tag), so an element is
//! only tested against rules that could match it. The tree is walked in
//! document order without recursion (parents are computed before their
//! children), and a subtree under `display: none` is not matched at all.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use super::parser::{parse_declarations, parse_sheet, Rule, Sheet};
use super::selector::{AttrOp, AttrSel, Ctx, Key, Positions, Selector, MAX_INDEXED_VALUE, WINDOW};
use super::tokenizer::{block_end, tokenize, Token};
use super::ua::UA_SHEET;
use super::values::{
    parse_property, round, Col, DeclKind, Declaration, FontSize, Len, Prop, Val, MAX_CUSTOM_LEN, NPROPS,
};
use crate::dom::{Dom, Element, NodeId, NodeKind, DOCUMENT};
use crate::style::{Display, Length, Style, BOTTOM, LEFT, RIGHT, TOP};

const UA: u8 = 0;
const AUTHOR: u8 = 1;

/// Selectors keyed on one attribute, filed by what their test needs of
/// the value, so `a[href^="https://ads.example/"]` is only tried on links
/// whose href starts that way.
#[derive(Default)]
struct AttrBucket<'a> {
    exact: BTreeMap<&'a str, Vec<u32>>,
    prefix: BTreeMap<&'a [u8], Vec<u32>>,
    suffix: BTreeMap<&'a [u8], Vec<u32>>,
    /// `*=`: by the first WINDOW bytes of the searched-for value.
    window: BTreeMap<&'a [u8], Vec<u32>>,
    rest: Vec<u32>,
}

impl<'a> AttrBucket<'a> {
    fn add(&mut self, a: &'a AttrSel, i: u32) {
        let v = a.value.as_bytes();
        let ok_len = !v.is_empty() && v.len() <= MAX_INDEXED_VALUE && !a.ci;
        match a.op {
            AttrOp::Eq if !a.ci => self.exact.entry(a.value.as_str()).or_default().push(i),
            AttrOp::Prefix if ok_len => self.prefix.entry(v).or_default().push(i),
            AttrOp::Suffix if ok_len => self.suffix.entry(v).or_default().push(i),
            AttrOp::Contains if !a.ci && v.len() >= WINDOW => self.window.entry(&v[..WINDOW]).or_default().push(i),
            _ => self.rest.push(i),
        }
    }

    fn candidates(&self, value: &str, each: &mut impl FnMut(Option<&Vec<u32>>)) {
        let v = value.as_bytes();
        if !self.exact.is_empty() {
            each(self.exact.get(value));
        }
        let most = v.len().min(MAX_INDEXED_VALUE);
        if !self.prefix.is_empty() {
            for k in 1..=most {
                each(self.prefix.get(&v[..k]));
            }
        }
        if !self.suffix.is_empty() {
            for k in 1..=most {
                each(self.suffix.get(&v[v.len() - k..]));
            }
        }
        if !self.window.is_empty() && v.len() >= WINDOW {
            // A window seen earlier in the value gives the same entries.
            let mut seen: Vec<&[u8]> = Vec::new();
            for w in v.windows(WINDOW) {
                if let Some(list) = self.window.get(w) {
                    if !seen.contains(&w) {
                        seen.push(w);
                        each(Some(list));
                    }
                }
            }
        }
        each(Some(&self.rest));
    }
}

/// Selectors filed by key; `T` is what each entry carries.
struct Index<'a, T> {
    items: Vec<(&'a Selector, T)>,
    by_id: BTreeMap<&'a str, Vec<u32>>,
    by_class: BTreeMap<&'a str, Vec<u32>>,
    by_attr: BTreeMap<&'a str, AttrBucket<'a>>,
    by_tag: BTreeMap<&'a str, Vec<u32>>,
    any: Vec<u32>,
}

impl<'a, T> Index<'a, T> {
    fn new() -> Self {
        Index {
            items: Vec::new(),
            by_id: BTreeMap::new(),
            by_class: BTreeMap::new(),
            by_attr: BTreeMap::new(),
            by_tag: BTreeMap::new(),
            any: Vec::new(),
        }
    }

    fn add(&mut self, s: &'a Selector, t: T) {
        if s.never {
            return; // pseudo-elements: nothing to style
        }
        let i = self.items.len() as u32;
        self.items.push((s, t));
        match s.key() {
            Key::Id(k) => self.by_id.entry(k).or_default().push(i),
            Key::Class(k) => self.by_class.entry(k).or_default().push(i),
            Key::Attr(a) => self.by_attr.entry(a.name.as_str()).or_default().add(a, i),
            Key::Tag(k) => self.by_tag.entry(k).or_default().push(i),
            Key::Any => self.any.push(i),
        }
    }

    /// Calls `f` with every entry that could match `e`.
    fn candidates(&self, e: &Element, mut f: impl FnMut(u32)) {
        let mut each = |v: Option<&Vec<u32>>| {
            if let Some(v) = v {
                for &i in v {
                    f(i);
                }
            }
        };
        if !self.by_id.is_empty() {
            if let Some(id) = e.id() {
                each(self.by_id.get(id));
            }
        }
        if !self.by_class.is_empty() {
            let mut seen: Vec<&str> = Vec::new();
            for c in e.classes() {
                if !seen.contains(&c) {
                    seen.push(c);
                    each(self.by_class.get(c));
                }
            }
        }
        if !self.by_attr.is_empty() {
            for (n, v) in &e.attrs {
                if let Some(b) = self.by_attr.get(n.as_str()) {
                    b.candidates(v, &mut each);
                }
            }
        }
        each(self.by_tag.get(e.name.as_str()));
        each(Some(&self.any));
    }

    fn any_match(&self, cx: &Ctx, n: NodeId, e: &Element) -> bool {
        let mut hit = false;
        self.candidates(e, |i| {
            if !hit && self.items[i as usize].0.matches_in(cx, n) {
                hit = true;
            }
        });
        hit
    }
}

/// What a rule index entry carries: the rule and its cascade key
/// (origin, specificity, order) packed for sorting.
type RuleRef<'a> = (&'a Rule, u64);

fn sort_key(origin: u8, spec: (u32, u32, u32), order: u32) -> u64 {
    let c = |x: u32| x.min(255) as u64;
    ((origin as u64) << 56) | (c(spec.0) << 48) | (c(spec.1) << 40) | (c(spec.2) << 32) | order as u64
}

/// Custom properties in scope, shared: each element that sets some adds a
/// layer holding only those (None: removed) over its parent's layer, so
/// no element copies what it inherits.
struct Envs {
    layers: Vec<(u32, BTreeMap<String, Option<String>>)>,
    /// Bytes of names and values in all layers.
    bytes: usize,
}

impl Envs {
    fn new() -> Envs {
        Envs { layers: alloc::vec![(0, BTreeMap::new())], bytes: 0 }
    }

    /// The value of `name` seen from layer `at`.
    fn get(&self, mut at: u32, name: &str) -> Option<String> {
        loop {
            let (parent, vars) = &self.layers[at as usize];
            if let Some(v) = vars.get(name) {
                return v.clone();
            }
            if at == 0 {
                return None;
            }
            at = *parent;
        }
    }
}

/// A layer as `Vars` reads it.
#[derive(Clone, Copy)]
struct Env<'a> {
    envs: &'a Envs,
    at: u32,
}

impl Env<'_> {
    fn get(&self, name: &str) -> Option<String> {
        self.envs.get(self.at, name)
    }
}

/// Selector matching steps for a page's own rules, and for the blocker's
/// element hiding (see `selector::Ctx::budget`).
const PAGE_STEPS: u64 = 30_000_000;
const HIDE_STEPS: u64 = 10_000_000;

const MAX_VAR_DEPTH: u32 = 16;
/// Custom properties one element sets that are kept.
const MAX_ENV_ENTRIES: usize = 4096;
/// All custom properties of a page together: past this, new ones are
/// dropped (as invalid), so a page cannot fill tabi's memory with them.
const MAX_ENV_BYTES: usize = 4 << 20;

/// Resolves `var()` in text against a scope: the parent's resolved
/// custom properties plus the element's own (raw, resolved on demand).
struct Vars<'a> {
    parent: Env<'a>,
    own: BTreeMap<&'a str, &'a str>,
    done: BTreeMap<String, Option<String>>,
    busy: Vec<String>,
}

impl<'a> Vars<'a> {
    fn get(&mut self, name: &str, depth: u32) -> Option<String> {
        let Some(&raw) = self.own.get(name) else {
            return self.parent.get(name);
        };
        if let Some(v) = self.done.get(name) {
            return v.clone();
        }
        if self.busy.iter().any(|b| b == name) || depth > MAX_VAR_DEPTH {
            return None; // a cycle: invalid
        }
        let kw = raw.trim();
        let r = if kw.eq_ignore_ascii_case("initial") {
            None
        } else if kw.eq_ignore_ascii_case("inherit") || kw.eq_ignore_ascii_case("unset") {
            self.parent.get(name)
        } else {
            self.busy.push(String::from(name));
            let r = self.substitute(raw, depth + 1);
            self.busy.pop();
            r
        };
        self.done.insert(String::from(name), r.clone());
        r
    }

    /// `text` with every `var()` / `env()` replaced; None when one has no
    /// value and no fallback, or the result grows too large.
    fn substitute(&mut self, text: &str, depth: u32) -> Option<String> {
        if depth > MAX_VAR_DEPTH {
            return None;
        }
        if !text.contains('(') {
            return Some(String::from(text));
        }
        let toks = tokenize(text);
        let mut out = String::new();
        let mut i = 0;
        while i < toks.len() {
            let t = &toks[i];
            let is_var = matches!(&t.t, Token::Function(f) if f.eq_ignore_ascii_case("var") || f.eq_ignore_ascii_case("env"));
            if !is_var {
                out.push_str(&text[t.start..t.end]);
                i += 1;
            } else {
                let e = block_end(&toks, i);
                let args = &toks[i + 1..e.min(toks.len())];
                let mut k = 0;
                while k < args.len() && args[k].t == Token::Ws {
                    k += 1;
                }
                let name = match args.get(k).map(|a| &a.t) {
                    Some(Token::Ident(n)) => n.clone(),
                    _ => return None,
                };
                k += 1;
                while k < args.len() && args[k].t == Token::Ws {
                    k += 1;
                }
                let fallback = match args.get(k).map(|a| &a.t) {
                    None => None,
                    Some(Token::Comma) => {
                        let from = args.get(k + 1).map(|a| a.start).unwrap_or(args[k].end);
                        let to = args.last().map(|a| a.end).unwrap_or(from).max(from);
                        Some(&text[from..to])
                    }
                    Some(_) => return None,
                };
                let is_env = matches!(&t.t, Token::Function(f) if f.eq_ignore_ascii_case("env"));
                let v = if is_env || !name.starts_with("--") { None } else { self.get(&name, depth) };
                let v = match v {
                    Some(v) => v,
                    None => self.substitute(fallback?, depth + 1)?,
                };
                out.push_str(&v);
                i = e + 1;
            }
            if out.len() > MAX_CUSTOM_LEN {
                return None;
            }
        }
        Some(out)
    }
}

/// The declarations of one element in cascade order (later wins):
/// user-agent, presentational hints, author, inline; then the important
/// ones: author, inline, user-agent.
fn for_each_decl<'b>(
    matched: &[(u64, &'b Rule)],
    hints: &'b [Declaration],
    inline: &'b [Declaration],
    mut f: impl FnMut(&'b Declaration),
) {
    let ua_end = matched.iter().position(|(k, _)| (k >> 56) as u8 != UA).unwrap_or(matched.len());
    let (ua, author) = matched.split_at(ua_end);
    for imp in [false, true] {
        let rules = |rs: &[(u64, &'b Rule)], f: &mut dyn FnMut(&'b Declaration)| {
            for (_, r) in rs {
                for d in &r.decls {
                    if d.important == imp {
                        f(d);
                    }
                }
            }
        };
        if !imp {
            rules(ua, &mut f);
            hints.iter().for_each(&mut f);
            rules(author, &mut f);
            inline.iter().filter(|d| !d.important).for_each(&mut f);
        } else {
            rules(author, &mut f);
            inline.iter().filter(|d| d.important).for_each(&mut f);
            rules(ua, &mut f);
        }
    }
}

/// Computes the style of every node of `dom`, indexed by [`NodeId`].
///
/// The user-agent sheet ([`super::UA_SHEET`]) is applied first, then
/// `sheets` (page sheets, in document order) as the author origin, the
/// `style` attributes, and `!important`. Elements matching any of
/// `extra_hidden` (the ad blocker's element hiding) get `display: none`.
/// Text nodes get their parent's inherited style with `display: inline`;
/// comments and nodes under `display: none` get `display: none`.
pub fn compute(dom: &Dom, sheets: &[Sheet], extra_hidden: &[Selector]) -> Vec<Style> {
    let ua = parse_sheet(UA_SHEET);
    let mut rules: Index<RuleRef> = Index::new();
    let mut order = 0u32;
    for (origin, sheet) in core::iter::once((UA, &ua)).chain(sheets.iter().map(|s| (AUTHOR, s))) {
        for r in &sheet.rules {
            for s in &r.selectors {
                rules.add(s, (r, sort_key(origin, s.specificity(), order)));
            }
            order = order.saturating_add(1);
        }
    }
    let mut hidden: Index<()> = Index::new();
    for s in extra_hidden {
        hidden.add(s, ());
    }
    let pos = Positions::new(dom);
    // The page's rules and the blocker's hiding each get their own steps:
    // enough for any real page many times over.
    let cx = Ctx::new(dom, Some(&pos), PAGE_STEPS);
    let hide_cx = Ctx::new(dom, Some(&pos), HIDE_STEPS);

    let n = dom.len();
    let mut out = alloc::vec![Style::INITIAL; n];
    out[DOCUMENT as usize].display = Display::Block;
    // Background colour showing behind each node (for alpha blending).
    let mut behind = alloc::vec![0xffffffu32; n];
    let mut envs = Envs::new();
    let mut env_of = alloc::vec![0u32; n];
    let mut root_fs = 16.0f32;
    let mut matched: Vec<(u64, &Rule)> = Vec::new();

    for id in dom.descendants(DOCUMENT) {
        let i = id as usize;
        let parent = dom.parent(id).unwrap_or(DOCUMENT);
        let ps = out[parent as usize];
        let pbg = behind[parent as usize];
        behind[i] = pbg;
        env_of[i] = env_of[parent as usize];
        let e = match &dom.node(id).kind {
            NodeKind::Element(e) => e,
            NodeKind::Text(_) => {
                let mut s = ps.inherit();
                s.display = if ps.display == Display::None { Display::None } else { Display::Inline };
                s.underline = ps.underline;
                s.strike = ps.strike;
                out[i] = s;
                continue;
            }
            _ => {
                out[i] = Style { display: Display::None, ..ps.inherit() };
                continue;
            }
        };
        if ps.display == Display::None && parent != DOCUMENT {
            out[i] = Style { display: Display::None, ..ps.inherit() };
            continue;
        }

        matched.clear();
        rules.candidates(e, |k| {
            let (sel, (rule, key)) = &rules.items[k as usize];
            if sel.matches_in(&cx, id) {
                matched.push((*key, *rule));
            }
        });
        matched.sort_unstable_by_key(|m| m.0);
        let hints = hints(dom, id, e);
        let inline = e.attr("style").map(parse_declarations).unwrap_or_default();

        // Custom properties first: `var()` in other values needs them.
        let mut own: BTreeMap<&str, &str> = BTreeMap::new();
        for_each_decl(&matched, &hints, &inline, |d| {
            if let DeclKind::Custom(name, raw) = &d.kind {
                own.insert(name.as_str(), raw.as_str());
            }
        });
        let parent_env = Env { envs: &envs, at: env_of[i] };
        let mut vars = Vars { parent: parent_env, own, done: BTreeMap::new(), busy: Vec::new() };
        let mut new_env: Option<BTreeMap<String, Option<String>>> = None;
        let mut new_bytes = 0usize;
        if !vars.own.is_empty() {
            let mut layer = BTreeMap::new();
            let names: Vec<&str> = vars.own.keys().copied().collect();
            for name in names.into_iter().take(MAX_ENV_ENTRIES) {
                let v = vars.get(name, 0);
                let size = name.len() + v.as_ref().map_or(0, |v| v.len());
                if envs.bytes + new_bytes + size > MAX_ENV_BYTES {
                    break;
                }
                new_bytes += size;
                layer.insert(String::from(name), v);
            }
            new_env = Some(layer);
        }

        let mut slots: [Option<Val>; NPROPS] = [const { None }; NPROPS];
        let mut tmp: Vec<Declaration> = Vec::new();
        {
            // The element's own values, then what it inherits.
            let own: BTreeMap<&str, &str> = BTreeMap::new();
            let mut lookup = Vars { parent: parent_env, own, done: BTreeMap::new(), busy: Vec::new() };
            if let Some(layer) = &new_env {
                for (k, v) in layer {
                    lookup.done.insert(k.clone(), v.clone());
                    if let Some(name) = vars.own.keys().find(|n| **n == k.as_str()) {
                        lookup.own.insert(name, "");
                    }
                }
            }
            for_each_decl(&matched, &hints, &inline, |d| match &d.kind {
                DeclKind::Long(p, v) => slots[*p as usize] = Some(v.clone()),
                DeclKind::Pending(name, raw) => {
                    if let Some(text) = lookup.substitute(raw, 0) {
                        tmp.clear();
                        let toks = tokenize(&text);
                        parse_property(name, &toks, &text, d.important, &mut tmp);
                        for t in &tmp {
                            if let DeclKind::Long(p, v) = &t.kind {
                                slots[*p as usize] = Some(v.clone());
                            }
                        }
                    }
                }
                DeclKind::Custom(..) => {}
            });
        }
        if let Some(layer) = new_env {
            envs.layers.push((env_of[i], layer));
            envs.bytes += new_bytes;
            env_of[i] = (envs.layers.len() - 1) as u32;
        }

        let is_root = parent == DOCUMENT;
        let (mut s, bg) = build(&slots, &ps, pbg, if is_root { 16.0 } else { root_fs }, is_root);
        behind[i] = bg;
        if is_root {
            root_fs = s.font_size as f32;
        }
        if s.display != Display::None && hidden.any_match(&hide_cx, id, e) {
            s.display = Display::None;
        }
        // Text decorations reach the in-flow content of a decorated box.
        if s.display != Display::InlineBlock {
            s.underline |= ps.underline;
            s.strike |= ps.strike;
        }
        out[i] = s;
    }
    out
}

// ---------------------------------------------------------------- values

fn blend(fg: u32, a: u8, bg: u32) -> u32 {
    let a = a as u32;
    let mut out = 0;
    for shift in [16, 8, 0] {
        let f = (fg >> shift) & 0xff;
        let b = (bg >> shift) & 0xff;
        out |= ((f * a + b * (255 - a) + 127) / 255) << shift;
    }
    out
}

fn to_length(l: &Len, em: f32, rem: f32, fallback: Length) -> Length {
    if *l == Len::Auto {
        return Length::Auto;
    }
    match l.resolve(em, rem) {
        Some(lin) if lin.pct != 0.0 && lin.abs_px(em, rem) == 0.0 => Length::Percent(round(lin.pct * 100.0)),
        Some(lin) => Length::Px(round(lin.abs_px(em, rem))),
        None => fallback,
    }
}

fn to_px(l: &Len, em: f32, rem: f32) -> Option<f32> {
    l.resolve(em, rem).map(|lin| lin.abs_px(em, rem))
}

/// Builds the computed style from the winning value of each longhand.
/// Returns it with the colour now showing behind the element.
fn build(slots: &[Option<Val>; NPROPS], ps: &Style, pbg: u32, root_fs: f32, is_root: bool) -> (Style, u32) {
    let mut s = if is_root { Style::INITIAL } else { ps.inherit() };
    let get = |p: Prop| slots[p as usize].as_ref();
    let pfs = if is_root { 16.0 } else { ps.font_size as f32 };

    // font-size: everything in em depends on it.
    match get(Prop::FontSize) {
        Some(Val::Inherit | Val::Unset) => s.font_size = ps.font_size,
        Some(Val::Initial) => s.font_size = 16,
        Some(Val::FontSize(fsz)) => {
            let px = match fsz {
                FontSize::Smaller => Some(pfs / 1.2),
                FontSize::Larger => Some(pfs * 1.2),
                FontSize::Len(l) => l.resolve(pfs, root_fs).map(|lin| lin.abs_px(pfs, root_fs) + lin.pct / 100.0 * pfs),
            };
            if let Some(px) = px {
                s.font_size = round(px.clamp(0.0, 1000.0));
            }
        }
        _ => {}
    }
    let fs = s.font_size as f32;

    // Colour before alpha blending.
    let mut color = (ps.color, 255u8);
    if is_root {
        color = (0, 255);
    }
    match get(Prop::Color) {
        Some(Val::Inherit | Val::Unset) => color = (ps.color, 255),
        Some(Val::Initial) => color = (0, 255),
        Some(Val::Color(Col::Rgba(c, a))) => color = (*c, *a),
        Some(Val::Color(Col::Current)) => color = (ps.color, 255),
        _ => {}
    }
    match get(Prop::Background) {
        Some(Val::Inherit) => s.background = ps.background,
        Some(Val::Color(c)) => {
            let (rgb, a) = match c {
                Col::Rgba(c, a) => (*c, *a),
                Col::Current => color,
            };
            s.background = if a == 255 {
                Some(rgb)
            } else if a < 128 {
                None
            } else {
                Some(blend(rgb, a, pbg))
            };
        }
        _ => {}
    }
    let bg = s.background.unwrap_or(pbg);
    s.color = blend(color.0, color.1, bg);

    let flag = |p: Prop, inherited: bool, parent: bool, cur: bool| -> bool {
        match get(p) {
            Some(Val::Bool(b)) => *b,
            Some(Val::Inherit) => parent,
            Some(Val::Unset) => if inherited { parent } else { false },
            Some(Val::Initial) => false,
            _ => cur,
        }
    };
    s.bold = flag(Prop::FontWeight, true, ps.bold, s.bold);
    s.italic = flag(Prop::FontStyle, true, ps.italic, s.italic);
    s.hidden = flag(Prop::Visibility, true, ps.hidden, s.hidden);
    match get(Prop::TextDecoration) {
        Some(Val::Deco(u, k)) => {
            s.underline = *u;
            s.strike = *k;
        }
        Some(Val::Inherit) => {
            s.underline = ps.underline;
            s.strike = ps.strike;
        }
        _ => {}
    }
    match get(Prop::TextAlign) {
        Some(Val::Align(a)) => s.text_align = *a,
        Some(Val::Inherit | Val::Unset) => s.text_align = ps.text_align,
        Some(Val::Initial) => s.text_align = Style::INITIAL.text_align,
        _ => {}
    }
    match get(Prop::WhiteSpace) {
        Some(Val::Ws(w)) => s.white_space = *w,
        Some(Val::Inherit | Val::Unset) => s.white_space = ps.white_space,
        Some(Val::Initial) => s.white_space = Style::INITIAL.white_space,
        _ => {}
    }
    match get(Prop::ListStyleType) {
        Some(Val::List(l)) => s.list_style = *l,
        Some(Val::Inherit | Val::Unset) => s.list_style = ps.list_style,
        Some(Val::Initial) => s.list_style = Style::INITIAL.list_style,
        _ => {}
    }
    match get(Prop::Display) {
        Some(Val::Display(d)) => s.display = *d,
        Some(Val::Inherit) => s.display = ps.display,
        _ => {}
    }

    for side in [TOP, RIGHT, BOTTOM, LEFT] {
        let p = |base: Prop| get(prop_side(base, side));
        match p(Prop::MarginTop) {
            Some(Val::Len(l)) => s.margin[side] = to_length(l, fs, root_fs, Length::Px(0)),
            Some(Val::Inherit) => s.margin[side] = ps.margin[side],
            _ => {}
        }
        match p(Prop::PaddingTop) {
            Some(Val::Len(l)) => s.padding[side] = round(to_px(l, fs, root_fs).unwrap_or(0.0).max(0.0)),
            Some(Val::Inherit) => s.padding[side] = ps.padding[side],
            _ => {}
        }
        // Borders: a width only counts with a visible style.
        let visible = match p(Prop::BorderTopStyle) {
            Some(Val::Bool(b)) => *b,
            Some(Val::Inherit) => ps.border_width[side] > 0,
            _ => false,
        };
        let width = match p(Prop::BorderTopWidth) {
            Some(Val::Len(l)) => {
                let w = to_px(l, fs, root_fs).unwrap_or(3.0).max(0.0);
                if w > 0.0 && w < 1.0 { 1 } else { round(w) }
            }
            Some(Val::Inherit) => ps.border_width[side],
            _ => 3,
        };
        s.border_width[side] = if visible { width } else { 0 };
        s.border_color[side] = match p(Prop::BorderTopColor) {
            Some(Val::Color(Col::Rgba(c, a))) => blend(*c, *a, bg),
            Some(Val::Inherit) => ps.border_color[side],
            _ => s.color,
        };
    }

    let size = |p: Prop, parent: Length, cur: Length| match get(p) {
        Some(Val::Len(l)) => to_length(l, fs, root_fs, Length::Auto),
        Some(Val::Inherit) => parent,
        Some(Val::Initial | Val::Unset) => Length::Auto,
        _ => cur,
    };
    s.width = size(Prop::Width, ps.width, s.width);
    s.max_width = size(Prop::MaxWidth, ps.max_width, s.max_width);
    s.min_width = size(Prop::MinWidth, ps.min_width, s.min_width);
    s.height = size(Prop::Height, ps.height, s.height);
    // Negative sizes are invalid; calc() results clamp at zero.
    for l in [&mut s.width, &mut s.max_width, &mut s.min_width, &mut s.height] {
        if let Length::Px(v) | Length::Percent(v) = l {
            if *v < 0 {
                *v = 0;
            }
        }
    }

    // Content moved off screen or clipped to nothing for screen readers
    // ("visually hidden") would show in tabi, which has no positioning.
    let positioned = matches!(get(Prop::Position), Some(Val::Pos(2 | 3)));
    if positioned {
        let off = |p: Prop| match get(p) {
            Some(Val::Len(l)) => match l.resolve(fs, root_fs) {
                Some(lin) => lin.abs_px(fs, root_fs) <= -1000.0 || lin.pct <= -100.0,
                None => false,
            },
            _ => false,
        };
        let clipped = matches!(get(Prop::Clip), Some(Val::Bool(true)));
        let tiny = |l: Length| matches!(l, Length::Px(0 | 1));
        // A hidden box taken out of the flow (a closed drop-down menu, a
        // tooltip) would leave an empty gap in tabi's flow layout.
        if off(Prop::Left) || off(Prop::Top) || clipped || (tiny(s.width) && tiny(s.height)) || s.hidden {
            s.display = Display::None;
        }
    }
    (s, bg)
}

fn prop_side(base: Prop, side: usize) -> Prop {
    use Prop::*;
    let all = match base {
        MarginTop => [MarginTop, MarginRight, MarginBottom, MarginLeft],
        PaddingTop => [PaddingTop, PaddingRight, PaddingBottom, PaddingLeft],
        BorderTopWidth => [BorderTopWidth, BorderRightWidth, BorderBottomWidth, BorderLeftWidth],
        BorderTopStyle => [BorderTopStyle, BorderRightStyle, BorderBottomStyle, BorderLeftStyle],
        _ => [BorderTopColor, BorderRightColor, BorderBottomColor, BorderLeftColor],
    };
    all[side]
}

// ---------------------------------------------------------------- hints

/// A legacy colour attribute (`bgcolor="ff0000"` works without `#`).
fn legacy_color(v: &str) -> Option<String> {
    let v = v.trim();
    if v.is_empty() || v.len() > 32 || !v.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'#') {
        return None;
    }
    let hex = v.trim_start_matches('#');
    if !v.starts_with('#') && (hex.len() == 3 || hex.len() == 6) && hex.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Some(alloc::format!("#{}", hex));
    }
    Some(String::from(v))
}

/// A legacy length attribute: `200` or `50%`.
fn legacy_length(v: &str) -> Option<String> {
    let v = v.trim();
    let (num, pct) = match v.strip_suffix('%') {
        Some(n) => (n, true),
        None => (v.strip_suffix("px").unwrap_or(v), false),
    };
    if num.is_empty() || num.len() > 6 || !num.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(alloc::format!("{}{}", num, if pct { "%" } else { "px" }))
}

/// Presentational attributes (`bgcolor`, `align`, `<font color>`...),
/// applied as author-level declarations of specificity zero.
fn hints(dom: &Dom, id: NodeId, e: &Element) -> Vec<Declaration> {
    if e.attrs.is_empty() {
        // Cells still look at their table's border and cellpadding.
        if !matches!(e.name.as_str(), "td" | "th") {
            return Vec::new();
        }
    }
    let mut css = String::new();
    let mut add = |k: &str, v: &str| {
        css.push_str(k);
        css.push(':');
        css.push_str(v);
        css.push(';');
    };
    let name = e.name.as_str();
    let attr = |k: &str| e.attr(k);
    if matches!(name, "body" | "table" | "tr" | "td" | "th" | "thead" | "tbody" | "tfoot") {
        if let Some(c) = attr("bgcolor").and_then(legacy_color) {
            add("background-color", &c);
        }
    }
    if name == "body" {
        if let Some(c) = attr("text").and_then(legacy_color) {
            add("color", &c);
        }
    }
    if name == "font" {
        if let Some(c) = attr("color").and_then(legacy_color) {
            add("color", &c);
        }
        if let Some(sz) = attr("size") {
            let sz = sz.trim();
            let n: Option<i32> = match sz.as_bytes().first() {
                Some(b'+') => sz[1..].parse::<i32>().ok().map(|v| v.saturating_add(3)),
                Some(b'-') => sz[1..].parse::<i32>().ok().map(|v| 3i32.saturating_sub(v)),
                _ => sz.parse::<i32>().ok(),
            };
            if let Some(n) = n {
                let k = ["x-small", "small", "medium", "large", "x-large", "xx-large", "xxx-large"];
                add("font-size", k[(n.clamp(1, 7) - 1) as usize]);
            }
        }
    }
    if matches!(name, "table" | "td" | "th" | "col" | "hr" | "pre") {
        if let Some(w) = attr("width").and_then(legacy_length) {
            add("width", &w);
        }
    }
    if matches!(name, "td" | "th") {
        if attr("nowrap").is_some() {
            add("white-space", "nowrap");
        }
        // The enclosing table's border and cellpadding.
        let mut t = dom.parent(id);
        for _ in 0..3 {
            match t {
                Some(x) if dom.name(x) == Some("table") => break,
                Some(x) => t = dom.parent(x),
                None => break,
            }
        }
        if let Some(table) = t.filter(|&x| dom.name(x) == Some("table")) {
            if dom.attr(table, "border").is_some_and(|b| b.trim().parse::<u32>().map_or(true, |v| v > 0)) {
                add("border", "1px inset gray");
            }
            if let Some(p) = dom.attr(table, "cellpadding").and_then(legacy_length) {
                if !p.ends_with('%') {
                    add("padding", &p);
                }
            }
        }
    }
    if name == "table" {
        if let Some(b) = attr("border") {
            let n = b.trim().parse::<u32>().unwrap_or(1).min(100);
            if n > 0 {
                add("border", &alloc::format!("{}px outset gray", n));
            }
        }
        if attr("align").is_some_and(|a| a.trim().eq_ignore_ascii_case("center")) {
            add("margin-left", "auto");
            add("margin-right", "auto");
        }
    }
    if matches!(name, "div" | "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "td" | "th" | "tr" | "thead" | "tbody" | "tfoot" | "caption" | "legend") {
        if let Some(a) = attr("align") {
            let v = match a.trim().to_ascii_lowercase().as_str() {
                "left" => "left",
                "right" => "right",
                "center" | "middle" => "center",
                "justify" => "justify",
                _ => "",
            };
            if !v.is_empty() {
                add("text-align", v);
            }
        }
    }
    if matches!(name, "ol" | "ul" | "li") {
        if let Some(t) = attr("type") {
            let v = match t.trim() {
                "1" => "decimal",
                "a" | "A" | "i" | "I" => "lower-alpha",
                x if x.eq_ignore_ascii_case("disc") => "disc",
                x if x.eq_ignore_ascii_case("circle") => "circle",
                x if x.eq_ignore_ascii_case("square") => "square",
                x if x.eq_ignore_ascii_case("none") => "none",
                _ => "",
            };
            if !v.is_empty() {
                add("list-style-type", v);
            }
        }
    }
    if css.is_empty() {
        return Vec::new();
    }
    parse_declarations(&css)
}
