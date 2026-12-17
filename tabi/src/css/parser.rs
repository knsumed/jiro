//! Style sheets, declaration blocks and media queries (CSS Syntax 3 parsing
//! and error recovery, Media Queries 4 evaluation against tabi's fixed
//! 1024 x 768 screen).
//!
//! The sheet parser streams tokens and never recurses: nesting depth is a
//! counter or a stack in memory. A rule whose selector tabi cannot parse
//! is dropped whole, a declaration it does not know is dropped alone, as
//! in CSS.

use alloc::string::String;
use alloc::vec::Vec;

use super::selector::{parse_list, Selector};
use super::tokenizer::{block_end, tokenize, Tok, Token, Tokenizer};
use super::values::{components, parse_property, unit_lin, Comp, Declaration, VIEWPORT_HEIGHT, VIEWPORT_WIDTH};

/// A parsed style sheet: its style rules in order, with the rules of
/// `@media` blocks that apply already inlined.
#[derive(Clone, Debug, Default)]
pub struct Sheet {
    pub(crate) rules: Vec<Rule>,
}

#[derive(Clone, Debug)]
pub(crate) struct Rule {
    pub selectors: Vec<Selector>,
    pub decls: Vec<Declaration>,
}

impl Sheet {
    /// Number of style rules kept.
    pub fn len(&self) -> usize {
        self.rules.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }
}

/// `@media` / `@layer` blocks nested deeper than this are skipped.
const MAX_OPEN_BLOCKS: u32 = 32;

struct Stream<'a> {
    tz: Tokenizer<'a>,
}

impl<'a> Stream<'a> {
    fn next(&mut self) -> Tok {
        self.tz.next_tok()
    }

    /// Reads up to the `}` closing a block whose `{` was just read; returns
    /// the tokens inside. Brackets nest; an unclosed block ends at EOF.
    fn block(&mut self) -> Vec<Tok> {
        let mut out = Vec::new();
        let mut stack: Vec<u8> = Vec::new();
        loop {
            let t = self.next();
            match t.t {
                Token::Eof => return out,
                Token::RBrace if stack.is_empty() => return out,
                _ => {}
            }
            track(&mut stack, &t.t);
            out.push(t);
        }
    }

    fn skip_block(&mut self) {
        let mut stack: Vec<u8> = Vec::new();
        loop {
            let t = self.next();
            match t.t {
                Token::Eof => return,
                Token::RBrace if stack.is_empty() => return,
                _ => track(&mut stack, &t.t),
            }
        }
    }
}

/// Keeps the stack of open brackets up to date.
fn track(stack: &mut Vec<u8>, t: &Token) {
    match t {
        Token::Function(_) | Token::LParen => stack.push(b')'),
        Token::LBracket => stack.push(b']'),
        Token::LBrace => stack.push(b'}'),
        Token::RParen | Token::RBracket | Token::RBrace => {
            let c = match t {
                Token::RParen => b')',
                Token::RBracket => b']',
                _ => b'}',
            };
            if stack.last() == Some(&c) {
                stack.pop();
            }
        }
        _ => {}
    }
}

enum PreludeEnd {
    Block,
    Semi,
    /// The `}` closing the enclosing block.
    Close,
    Eof,
}

/// Reads a prelude (after its first token) up to `{`, or `;` for at-rules.
fn prelude(s: &mut Stream, first: Tok, at_rule: bool, nested: bool) -> (Vec<Tok>, PreludeEnd) {
    let mut out = Vec::new();
    let mut stack: Vec<u8> = Vec::new();
    let mut t = first;
    loop {
        if stack.is_empty() {
            match t.t {
                Token::Eof => return (out, PreludeEnd::Eof),
                Token::LBrace => return (out, PreludeEnd::Block),
                Token::Semi if at_rule => return (out, PreludeEnd::Semi),
                Token::RBrace if nested => return (out, PreludeEnd::Close),
                _ => {}
            }
        } else if t.t == Token::Eof {
            return (out, PreludeEnd::Eof);
        }
        track(&mut stack, &t.t);
        out.push(t);
        t = s.next();
    }
}

/// Parses a style sheet. Never fails: what cannot be understood is
/// skipped following the CSS error-recovery rules.
pub fn parse_sheet(src: &str) -> Sheet {
    let mut s = Stream { tz: Tokenizer::new(src) };
    let mut rules = Vec::new();
    // How many @media / @layer blocks the cursor is inside.
    let mut open: u32 = 0;
    loop {
        let t = s.next();
        match &t.t {
            Token::Eof => break,
            Token::Ws | Token::Cdo | Token::Cdc => {}
            Token::RBrace if open > 0 => open -= 1,
            Token::AtKeyword(name) => {
                let name = name.to_ascii_lowercase();
                let first = s.next();
                let (pre, end) = prelude(&mut s, first, true, open > 0);
                match end {
                    PreludeEnd::Block => {
                        let enter = match name.as_str() {
                            "media" => media_list_matches(&pre),
                            // Layers are applied in source order (layer
                            // ordering itself is not modelled).
                            "layer" => true,
                            _ => false,
                        };
                        if enter && open < MAX_OPEN_BLOCKS {
                            open += 1;
                        } else {
                            s.skip_block();
                        }
                    }
                    PreludeEnd::Close => open -= 1,
                    PreludeEnd::Semi | PreludeEnd::Eof => {}
                }
            }
            _ => {
                let (pre, end) = prelude(&mut s, t, false, open > 0);
                match end {
                    PreludeEnd::Block => {
                        let body = s.block();
                        if let Some(selectors) = parse_list(&pre, 0) {
                            let mut decls = Vec::new();
                            parse_decl_list(&body, src, &mut decls);
                            if !decls.is_empty() {
                                rules.push(Rule { selectors, decls });
                            }
                        }
                    }
                    PreludeEnd::Close => open -= 1,
                    PreludeEnd::Semi | PreludeEnd::Eof => {}
                }
            }
        }
    }
    Sheet { rules }
}

/// Parses the declarations of a `style` attribute.
pub fn parse_declarations(src: &str) -> Vec<Declaration> {
    let toks = tokenize(src);
    let mut out = Vec::new();
    parse_decl_list(&toks, src, &mut out);
    out
}

/// From `i`, the index just past the end of the current item: past the
/// next top-level `;`, or past the first top-level `{}` block.
fn skip_item(toks: &[Tok], mut i: usize) -> usize {
    while i < toks.len() {
        match toks[i].t {
            Token::Semi => return i + 1,
            Token::LBrace => return block_end(toks, i) + 1,
            Token::Function(_) | Token::LParen | Token::LBracket => i = block_end(toks, i),
            _ => {}
        }
        i += 1;
    }
    toks.len()
}

/// Parses a list of declarations (the inside of a `{}` block). Nested
/// rules (CSS Nesting) and at-rules inside are skipped.
pub(crate) fn parse_decl_list(toks: &[Tok], src: &str, out: &mut Vec<Declaration>) {
    let mut i = 0;
    while i < toks.len() {
        match &toks[i].t {
            Token::Ws | Token::Semi => i += 1,
            Token::Ident(name) => {
                let mut j = i + 1;
                while j < toks.len() && toks[j].t == Token::Ws {
                    j += 1;
                }
                if j >= toks.len() || toks[j].t != Token::Colon {
                    i = skip_item(toks, i);
                    continue;
                }
                let start = j + 1;
                let mut k = start;
                let mut brace = false;
                while k < toks.len() {
                    match toks[k].t {
                        Token::Semi => break,
                        Token::LBrace => {
                            brace = true;
                            k = block_end(toks, k);
                        }
                        Token::Function(_) | Token::LParen | Token::LBracket => k = block_end(toks, k),
                        _ => {}
                    }
                    k += 1;
                }
                let end = k.min(toks.len());
                let custom = name.starts_with("--");
                if brace && !custom {
                    // `a:hover { ... }`: a nested rule, not a declaration.
                    i = skip_item(toks, i);
                    continue;
                }
                declaration(name, &toks[start..end], src, out);
                i = end + 1;
            }
            _ => i = skip_item(toks, i),
        }
    }
}

fn declaration(name: &str, value: &[Tok], src: &str, out: &mut Vec<Declaration>) {
    let mut end = value.len();
    while end > 0 && value[end - 1].t == Token::Ws {
        end -= 1;
    }
    let mut important = false;
    if end > 0 {
        if let Token::Ident(w) = &value[end - 1].t {
            if w.eq_ignore_ascii_case("important") {
                let mut k = end - 1;
                while k > 0 && value[k - 1].t == Token::Ws {
                    k -= 1;
                }
                if k > 0 && value[k - 1].t == Token::Delim('!') {
                    important = true;
                    end = k - 1;
                }
            }
        }
    }
    let value = &value[..end];
    if name.starts_with("--") {
        parse_property(name, value, src, important, out);
    } else {
        let lower = name.to_ascii_lowercase();
        parse_property(&lower, value, src, important, out);
    }
}

// ---------------------------------------------------------------- media

/// Whether a media query list (`media` attribute or `@media` prelude)
/// applies to tabi's screen: 1024 x 768 CSS px, 1 dppx, light colour
/// scheme, a mouse, no scripting. An empty list applies.
pub fn media_matches(media: &str) -> bool {
    media_list_matches(&tokenize(media))
}

fn split_commas_toks(toks: &[Tok]) -> Vec<&[Tok]> {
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

pub(crate) fn media_list_matches(toks: &[Tok]) -> bool {
    if toks.iter().all(|t| t.t == Token::Ws) {
        return true;
    }
    split_commas_toks(toks).into_iter().any(media_query)
}

const MAX_MEDIA_DEPTH: u32 = 8;

fn media_query(toks: &[Tok]) -> bool {
    let comps = components(toks);
    if comps.is_empty() {
        return false;
    }
    let mut i = 0;
    let mut negate = false;
    let ident = |c: &Comp| c.ident().map(|s| s.to_ascii_lowercase());
    match ident(&comps[0]).as_deref() {
        Some("not") if comps.len() > 1 && comps[1].ident().is_some() => {
            negate = true;
            i = 1;
        }
        Some("only") => i = 1,
        _ => {}
    }
    if i == 0 && comps[0].is_ident("not") {
        return condition(&comps, 0).unwrap_or(false);
    }
    if let Some(t) = comps.get(i).and_then(ident) {
        let mut r = matches!(t.as_str(), "all" | "screen");
        if matches!(t.as_str(), "not" | "and" | "or" | "only" | "layer") {
            return false;
        }
        i += 1;
        while i < comps.len() {
            if !comps[i].is_ident("and") || i + 1 >= comps.len() {
                return false;
            }
            match in_parens(&comps[i + 1], 0) {
                Some(v) => r &= v,
                None => return false,
            }
            i += 2;
        }
        return r != negate;
    }
    if negate {
        return false;
    }
    condition(&comps[i..], 0).unwrap_or(false)
}

fn condition(comps: &[Comp], depth: u32) -> Option<bool> {
    if depth > MAX_MEDIA_DEPTH || comps.is_empty() {
        return None;
    }
    if comps[0].is_ident("not") {
        if comps.len() != 2 {
            return None;
        }
        return in_parens(&comps[1], depth).map(|v| !v);
    }
    let mut r = in_parens(&comps[0], depth)?;
    let mut joiner: Option<bool> = None; // Some(true): and, Some(false): or
    let mut i = 1;
    while i < comps.len() {
        let and = if comps[i].is_ident("and") {
            true
        } else if comps[i].is_ident("or") {
            false
        } else {
            return None;
        };
        if joiner.is_some_and(|j| j != and) {
            return None; // "and" and "or" mixed without brackets
        }
        joiner = Some(and);
        let v = in_parens(comps.get(i + 1)?, depth)?;
        r = if and { r && v } else { r || v };
        i += 2;
    }
    Some(r)
}

fn in_parens(c: &Comp, depth: u32) -> Option<bool> {
    match c.tok.t {
        Token::LParen => {
            let inner = components(c.args);
            let first = inner.first()?;
            if first.tok.t == Token::LParen || first.is_ident("not") {
                condition(&inner, depth + 1)
            } else {
                Some(feature(&inner))
            }
        }
        // <general-enclosed>: unknown, so false.
        Token::Function(_) => Some(false),
        _ => None,
    }
}

/// A media feature value: a number (px for lengths, dppx for
/// resolutions, width/height for ratios), or a keyword.
#[derive(Clone, PartialEq)]
enum MVal {
    Num(f64),
    Word(String),
}

fn media_value(c: &[Comp]) -> Option<MVal> {
    match c {
        [x] => match &x.tok.t {
            Token::Number(v, _) => Some(MVal::Num(*v)),
            Token::Dim(v, u) => {
                let u = u.to_ascii_lowercase();
                match u.as_str() {
                    "dppx" | "x" => Some(MVal::Num(*v)),
                    "dpi" => Some(MVal::Num(v / 96.0)),
                    "dpcm" => Some(MVal::Num(v * 2.54 / 96.0)),
                    _ => {
                        let l = unit_lin(*v as f32, &u)?;
                        Some(MVal::Num(l.abs_px(16.0, 16.0) as f64))
                    }
                }
            }
            Token::Ident(s) => Some(MVal::Word(s.to_ascii_lowercase())),
            _ => None,
        },
        [a, slash, b] if slash.is_delim('/') => match (&a.tok.t, &b.tok.t) {
            (Token::Number(x, _), Token::Number(y, _)) if *y != 0.0 => Some(MVal::Num(x / y)),
            _ => None,
        },
        _ => None,
    }
}

/// tabi's value for a media feature.
fn actual(name: &str) -> Option<MVal> {
    let w = |s: &str| Some(MVal::Word(String::from(s)));
    match name {
        "width" | "device-width" => Some(MVal::Num(VIEWPORT_WIDTH as f64)),
        "height" | "device-height" => Some(MVal::Num(VIEWPORT_HEIGHT as f64)),
        "aspect-ratio" | "device-aspect-ratio" => Some(MVal::Num(VIEWPORT_WIDTH as f64 / VIEWPORT_HEIGHT as f64)),
        "resolution" | "device-pixel-ratio" => Some(MVal::Num(1.0)),
        "color" => Some(MVal::Num(8.0)),
        "color-index" | "monochrome" | "grid" => Some(MVal::Num(0.0)),
        "orientation" => w("landscape"),
        "prefers-color-scheme" => w("light"),
        "prefers-reduced-motion" | "prefers-contrast" | "prefers-reduced-transparency" | "prefers-reduced-data" => {
            w("no-preference")
        }
        "forced-colors" | "inverted-colors" | "scripting" => w("none"),
        "hover" | "any-hover" => w("hover"),
        "pointer" | "any-pointer" => w("fine"),
        "display-mode" => w("browser"),
        "update" => w("fast"),
        "overflow-block" | "overflow-inline" => w("scroll"),
        "color-gamut" => w("srgb"),
        "dynamic-range" | "video-dynamic-range" => w("standard"),
        _ => None,
    }
}

fn truthy(v: &MVal) -> bool {
    match v {
        MVal::Num(n) => *n != 0.0,
        MVal::Word(w) => w != "none" && w != "no-preference",
    }
}

fn compare(a: f64, op: &str, b: f64) -> Option<bool> {
    let eps = 1e-6;
    Some(match op {
        "<" => a < b,
        "<=" => a <= b + eps,
        ">" => a > b,
        ">=" => a + eps >= b,
        "=" => a > b - eps && a < b + eps,
        _ => return None,
    })
}

fn feature(comps: &[Comp]) -> bool {
    feature_opt(comps).unwrap_or(false)
}

fn feature_name(raw: &str) -> (String, i8) {
    let mut n = raw.to_ascii_lowercase();
    for p in ["-webkit-", "-moz-", "-o-"] {
        if let Some(rest) = n.strip_prefix(p) {
            n = String::from(rest);
        }
    }
    if n == "min--moz-device-pixel-ratio" {
        return (String::from("device-pixel-ratio"), -1);
    }
    if let Some(rest) = n.strip_prefix("min-") {
        return (String::from(rest), -1);
    }
    if let Some(rest) = n.strip_prefix("max-") {
        return (String::from(rest), 1);
    }
    (n, 0)
}

fn feature_opt(comps: &[Comp]) -> Option<bool> {
    // (name)
    if comps.len() == 1 {
        let (n, mm) = feature_name(comps[0].ident()?);
        if mm != 0 {
            return None;
        }
        return Some(actual(&n).is_some_and(|v| truthy(&v)));
    }
    // (name: value)
    if comps.len() >= 3 && comps[1].tok.t == Token::Colon {
        let (n, mm) = feature_name(comps[0].ident()?);
        let want = media_value(&comps[2..])?;
        let have = actual(&n)?;
        return match (have, want) {
            (MVal::Num(h), MVal::Num(w)) => match mm {
                -1 => compare(h, ">=", w),
                1 => compare(h, "<=", w),
                _ => compare(h, "=", w),
            },
            (MVal::Word(h), MVal::Word(w)) if mm == 0 => Some(h == w),
            _ => Some(false),
        };
    }
    // Range syntax: (width >= 600px), (400px <= width < 700px).
    let mut items: Vec<&[Comp]> = Vec::new();
    let mut ops: Vec<String> = Vec::new();
    let mut i = 0;
    let mut start = 0;
    while i < comps.len() {
        if let Token::Delim(c @ ('<' | '>' | '=')) = comps[i].tok.t {
            items.push(&comps[start..i]);
            let mut op = String::new();
            op.push(c);
            if c != '=' && comps.get(i + 1).is_some_and(|x| x.is_delim('=')) {
                op.push('=');
                i += 1;
            }
            ops.push(op);
            start = i + 1;
        }
        i += 1;
    }
    items.push(&comps[start.min(comps.len())..]);
    if ops.is_empty() || ops.len() > 2 || items.len() != ops.len() + 1 {
        return None;
    }
    let is_name = |c: &[Comp]| c.len() == 1 && c[0].ident().is_some_and(|s| actual(&feature_name(s).0).is_some());
    let num = |v: MVal| match v {
        MVal::Num(n) => Some(n),
        _ => None,
    };
    if ops.len() == 1 {
        if is_name(items[0]) {
            let h = num(actual(&feature_name(items[0][0].ident()?).0)?)?;
            let w = num(media_value(items[1])?)?;
            compare(h, &ops[0], w)
        } else {
            let h = num(actual(&feature_name(items[1].first()?.ident()?).0)?)?;
            let w = num(media_value(items[0])?)?;
            compare(w, &ops[0], h)
        }
    } else {
        if !is_name(items[1]) {
            return None;
        }
        let h = num(actual(&feature_name(items[1][0].ident()?).0)?)?;
        let a = num(media_value(items[0])?)?;
        let b = num(media_value(items[2])?)?;
        Some(compare(a, &ops[0], h)? && compare(h, &ops[1], b)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::values::{DeclKind, Prop, Val};

    #[test]
    fn rules_and_selectors() {
        let s = parse_sheet("p { color: red } h1, h2 { margin: 0 } ");
        assert_eq!(s.len(), 2);
        assert_eq!(s.rules[1].selectors.len(), 2);
        assert_eq!(s.rules[1].decls.len(), 4);
    }

    #[test]
    fn error_recovery() {
        // Bad selector: the rule is dropped, the next one kept.
        let s = parse_sheet("p:has(a) { color: red } q { color: blue }");
        assert_eq!(s.len(), 1);
        // A bad declaration is dropped alone.
        let s = parse_sheet("p { color: ; colour: red; color red; background: blue; margin: 1px }");
        assert_eq!(s.rules[0].decls.len(), 5, "{:?}", s.rules[0].decls);
        // Unknown at-rules are skipped, with or without a block.
        let s = parse_sheet("@import 'x.css'; @font-face { font-family: x; } @keyframes k { from { color: red } } p { color: red }");
        assert_eq!(s.len(), 1);
        // A stray } at top level starts a prelude that ends up invalid.
        let s = parse_sheet("} p { color: red } q { color: blue }");
        assert_eq!(s.len(), 1);
        // Unclosed block: rules up to the end are kept.
        let s = parse_sheet("p { color: red");
        assert_eq!(s.len(), 1);
        // Brackets in a value nest; `}` inside a function does not close.
        let s = parse_sheet("p { color: rgb(1,2,3} q { color: red } ) } a { color: red }");
        assert_eq!(s.len(), 1);
        assert_eq!(s.rules[0].selectors[0], crate::css::parse_selector_list("a").unwrap()[0]);
        // HTML comment markers are ignored at top level.
        let s = parse_sheet("<!-- p { color: red } -->");
        assert_eq!(s.len(), 1);
        // A nested rule inside a declaration block is skipped.
        let s = parse_sheet("p { color: red; a:hover { color: blue } margin: 0; & .x { y: z } }");
        assert_eq!(s.rules[0].decls.len(), 5);
        // Garbage.
        assert_eq!(parse_sheet("}}}{{{;;;@@@").len(), 0);
        assert_eq!(parse_sheet("").len(), 0);
    }

    #[test]
    fn important_flag() {
        let d = parse_declarations("color: red !important; margin-top: 1px ! IMPORTANT ; color: blue");
        assert!(d[0].important);
        assert!(d[1].important);
        assert!(!d[2].important);
        assert!(parse_declarations("color: red !importan").is_empty());
        assert!(parse_declarations("color: !important").is_empty());
    }

    #[test]
    fn inline_style_declarations() {
        let d = parse_declarations("  display:none ;;color : #fff");
        assert_eq!(d.len(), 2);
        assert_eq!(d[0].kind, DeclKind::Long(Prop::Display, Val::Display(crate::style::Display::None)));
        assert!(parse_declarations("{}").is_empty());
        assert!(parse_declarations("color").is_empty());
    }

    #[test]
    fn media_blocks() {
        let s = parse_sheet(
            "@media print { p { color: red } }
             @media screen { p { color: blue } }
             @media (max-width: 600px) { p { color: green } }
             @media (min-width: 600px) { p { color: navy } }
             @media screen and (min-width: 1200px) { p { color: olive } }
             @media all { @media (min-width: 1px) { p { color: teal } } }
             @supports (display: grid) { p { color: gray } }
             @layer base { p { color: black } }
             q { color: red }",
        );
        let colors: Vec<_> = s
            .rules
            .iter()
            .map(|r| match &r.decls[0].kind {
                DeclKind::Long(_, Val::Color(c)) => *c,
                _ => panic!(),
            })
            .collect();
        use crate::css::values::Col::Rgba;
        assert_eq!(colors, [Rgba(0x0000ff, 255), Rgba(0x000080, 255), Rgba(0x008080, 255), Rgba(0, 255), Rgba(0xff0000, 255)]);
    }

    #[test]
    fn media_query_forms() {
        assert!(media_matches(""));
        assert!(media_matches("screen"));
        assert!(media_matches("all"));
        assert!(media_matches("SCREEN, print"));
        assert!(!media_matches("print"));
        assert!(media_matches("not print"));
        assert!(!media_matches("not screen"));
        assert!(media_matches("only screen and (min-width: 768px)"));
        assert!(!media_matches("only screen and (max-width: 767px)"));
        assert!(media_matches("(min-width: 64em)"));
        assert!(!media_matches("(min-width: 64.1em)"));
        assert!(media_matches("(max-width: 1024px)"));
        assert!(media_matches("(width >= 600px)"));
        assert!(!media_matches("(width < 600px)"));
        assert!(media_matches("(600px <= width <= 1200px)"));
        assert!(!media_matches("(1100px <= width <= 1200px)"));
        assert!(media_matches("(orientation: landscape)"));
        assert!(!media_matches("(prefers-color-scheme: dark)"));
        assert!(media_matches("(prefers-color-scheme: light)"));
        assert!(!media_matches("(prefers-reduced-motion: reduce)"));
        assert!(media_matches("(hover: hover) and (pointer: fine)"));
        assert!(!media_matches("(-webkit-min-device-pixel-ratio: 2), (min-resolution: 192dpi)"));
        assert!(media_matches("(min-resolution: 1dppx)"));
        assert!(media_matches("not all and (monochrome)"));
        assert!(media_matches("(max-width: 600px) or (min-width: 900px)"));
        assert!(!media_matches("(max-width: 600px) and (min-width: 900px) or (color)"));
        assert!(media_matches("not (max-width: 600px)"));
        assert!(media_matches("((min-width: 600px) and (color))"));
        assert!(!media_matches("(unknown-feature)"));
        assert!(!media_matches("screen and"));
        assert!(!media_matches("garbage here"));
        assert!(media_matches("(min-aspect-ratio: 4/3)"));
        assert!(!media_matches("(min-aspect-ratio: 16/9)"));
        assert!(!media_matches("(scripting: enabled)"));
        let deep = "(".repeat(5000) + "color" + &")".repeat(5000);
        assert!(!media_matches(&deep));
    }
}
