//! Cuts HTML text into tokens, after the WHATWG tokenizer states that
//! matter to a browser without scripts: data, tag open and tag name,
//! attributes (double-quoted, single-quoted, unquoted), comments (with the
//! `<!-->`, `--!>` and end-of-file cases), DOCTYPE, bogus comments, CDATA
//! in SVG and MathML, character references, and the text-only contents of
//! `script` (with its `<!--` escape), `style`, `textarea`, `title` and
//! friends.
//!
//! The tree builder tells the tokenizer when to switch to one of those
//! text-only modes ([`Tokenizer::set_mode`]). Every loop moves forward
//! through the input, so time is linear in the input's length.

use crate::entities;
use alloc::string::String;
use alloc::vec::Vec;

/// At most this many attributes are kept on one tag.
pub const MAX_ATTRS: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Token {
    Doctype,
    StartTag { name: String, attrs: Vec<(String, String)>, self_closing: bool },
    EndTag { name: String },
    Comment(String),
    /// A run of characters, references decoded.
    Text(String),
    Eof,
}

/// How the text that follows a start tag is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Markup and character references.
    Data,
    /// Text with character references, up to the end tag (`title`, `textarea`).
    RcData,
    /// Raw text up to the end tag (`style`, `xmp`, `iframe`, `noembed`, `noframes`).
    RawText,
    /// Raw text up to `</script>`, minding `<!--` escapes.
    Script,
    /// Raw text to the end of the input.
    PlainText,
}

pub struct Tokenizer<'a> {
    s: &'a str,
    b: &'a [u8],
    pos: usize,
    mode: Mode,
    /// The end tag name that ends the current text-only mode.
    end_name: String,
    /// In SVG or MathML: `<![CDATA[...]]>` is text, not a bogus comment.
    pub foreign: bool,
}

fn is_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\x0c' | b'\r')
}

impl<'a> Tokenizer<'a> {
    pub fn new(s: &'a str) -> Tokenizer<'a> {
        Tokenizer { s, b: s.as_bytes(), pos: 0, mode: Mode::Data, end_name: String::new(), foreign: false }
    }

    /// Switches how the following text is read; `end` is the element whose
    /// end tag returns to [`Mode::Data`].
    pub fn set_mode(&mut self, mode: Mode, end: &str) {
        self.mode = mode;
        self.end_name.clear();
        self.end_name.push_str(end);
    }

    /// The next token; [`Token::Eof`] forever once the input is used up.
    pub fn next_token(&mut self) -> Token {
        loop {
            if self.pos >= self.b.len() {
                return Token::Eof;
            }
            match self.mode {
                Mode::Data => {}
                Mode::PlainText => {
                    let t = String::from(&self.s[self.pos..]);
                    self.pos = self.b.len();
                    return Token::Text(t);
                }
                mode => {
                    let end = if mode == Mode::Script { self.script_end() } else { self.text_end() };
                    let raw = &self.s[self.pos..end];
                    self.pos = end;
                    self.mode = Mode::Data;
                    if raw.is_empty() {
                        continue;
                    }
                    let t = if mode == Mode::RcData { self.decode_text(raw) } else { String::from(raw) };
                    return Token::Text(t);
                }
            }
            if let Some(t) = self.data() {
                return t;
            }
        }
    }

    /// Data state: a text run, or one piece of markup. `None` when markup
    /// was consumed without giving a token (`</>`).
    fn data(&mut self) -> Option<Token> {
        let b = self.b;
        if b[self.pos] == b'<' {
            if let Some(t) = self.markup() {
                return t;
            }
        }
        // A text run up to the next markup.
        let mut text = String::new();
        let mut i = self.pos;
        loop {
            let next = b[i..].iter().position(|&c| c == b'<' || c == b'&').map(|p| i + p).unwrap_or(b.len());
            text.push_str(&self.s[i..next]);
            i = next;
            if i >= b.len() {
                break;
            }
            if b[i] == b'&' {
                let (c, used) = self.char_ref(i, false);
                text.push_str(&c);
                i += used;
                continue;
            }
            // '<': markup ends the run, anything else is a literal '<'.
            if self.starts_markup(i) {
                break;
            }
            text.push('<');
            i += 1;
        }
        self.pos = i;
        Some(Token::Text(text))
    }

    /// Whether the '<' at `i` opens markup (a tag, end tag, comment,
    /// doctype or bogus comment) rather than being a literal character.
    fn starts_markup(&self, i: usize) -> bool {
        match self.b.get(i + 1) {
            Some(c) if c.is_ascii_alphabetic() => true,
            Some(b'!') | Some(b'?') => true,
            Some(b'/') => i + 2 < self.b.len(),
            _ => false,
        }
    }

    /// Markup at a '<'. `None`: it is a literal '<'. `Some(None)`: consumed,
    /// no token. `Some(Some(t))`: a token.
    fn markup(&mut self) -> Option<Option<Token>> {
        let i = self.pos;
        if !self.starts_markup(i) {
            return None;
        }
        let b = self.b;
        let c = b[i + 1];
        if c.is_ascii_alphabetic() {
            self.pos = i + 1;
            return Some(self.tag(false));
        }
        if c == b'/' {
            let d = b[i + 2];
            if d.is_ascii_alphabetic() {
                self.pos = i + 2;
                return Some(self.tag(true));
            }
            if d == b'>' {
                self.pos = i + 3;
                return Some(None);
            }
            self.pos = i + 2;
            return Some(Some(self.bogus_comment()));
        }
        if c == b'?' {
            self.pos = i + 1;
            return Some(Some(self.bogus_comment()));
        }
        // "<!"
        let rest = &b[i + 2..];
        if rest.starts_with(b"--") {
            self.pos = i + 4;
            return Some(Some(self.comment()));
        }
        if rest.len() >= 7 && rest[..7].eq_ignore_ascii_case(b"doctype") {
            let end = b[i..].iter().position(|&c| c == b'>').map(|p| i + p + 1).unwrap_or(b.len());
            self.pos = end;
            return Some(Some(Token::Doctype));
        }
        if self.foreign && rest.starts_with(b"[CDATA[") {
            let start = i + 9;
            let (end, next) = match find(&b[start..], b"]]>") {
                Some(p) => (start + p, start + p + 3),
                None => (b.len(), b.len()),
            };
            self.pos = next;
            return Some(Some(Token::Text(String::from(&self.s[start..end]))));
        }
        self.pos = i + 2;
        Some(Some(self.bogus_comment()))
    }

    /// Up to the next '>' as a comment.
    fn bogus_comment(&mut self) -> Token {
        let start = self.pos;
        let end = self.b[start..].iter().position(|&c| c == b'>').map(|p| start + p).unwrap_or(self.b.len());
        self.pos = (end + 1).min(self.b.len());
        Token::Comment(String::from(&self.s[start..end]))
    }

    /// After "<!--".
    fn comment(&mut self) -> Token {
        let b = self.b;
        let start = self.pos;
        // "<!-->" and "<!--->" are empty comments.
        if b[start..].starts_with(b">") {
            self.pos = start + 1;
            return Token::Comment(String::new());
        }
        if b[start..].starts_with(b"->") {
            self.pos = start + 2;
            return Token::Comment(String::new());
        }
        let mut i = start;
        loop {
            let p = match find(&b[i..], b"--") {
                Some(p) => i + p,
                None => {
                    self.pos = b.len();
                    return Token::Comment(String::from(&self.s[start..]));
                }
            };
            if b[p + 2..].starts_with(b">") {
                self.pos = p + 3;
                return Token::Comment(String::from(&self.s[start..p]));
            }
            if b[p + 2..].starts_with(b"!>") {
                self.pos = p + 4;
                return Token::Comment(String::from(&self.s[start..p]));
            }
            i = p + 1;
        }
    }

    /// A start or end tag; `pos` is on the first letter of the name.
    /// `None` when the input ends inside the tag (the tag is dropped).
    fn tag(&mut self, end: bool) -> Option<Token> {
        let b = self.b;
        let mut i = self.pos;
        let ns = i;
        while i < b.len() && !is_ws(b[i]) && b[i] != b'/' && b[i] != b'>' {
            i += 1;
        }
        let name = self.s[ns..i].to_ascii_lowercase();
        let mut attrs: Vec<(String, String)> = Vec::new();
        let mut self_closing = false;
        loop {
            while i < b.len() && is_ws(b[i]) {
                i += 1;
            }
            if i >= b.len() {
                self.pos = b.len();
                return None;
            }
            match b[i] {
                b'>' => {
                    i += 1;
                    break;
                }
                b'/' => {
                    i += 1;
                    if b.get(i) == Some(&b'>') {
                        self_closing = true;
                        i += 1;
                        break;
                    }
                    continue;
                }
                _ => {}
            }
            // Attribute name (a leading '=' belongs to the name).
            let an = i;
            i += 1;
            while i < b.len() && !is_ws(b[i]) && !matches!(b[i], b'/' | b'>' | b'=') {
                i += 1;
            }
            let aname = self.s[an..i].to_ascii_lowercase();
            while i < b.len() && is_ws(b[i]) {
                i += 1;
            }
            let mut value = String::new();
            if i < b.len() && b[i] == b'=' {
                i += 1;
                while i < b.len() && is_ws(b[i]) {
                    i += 1;
                }
                if i >= b.len() {
                    self.pos = b.len();
                    return None;
                }
                if b[i] == b'"' || b[i] == b'\'' {
                    let q = b[i];
                    let vs = i + 1;
                    let ve = match b[vs..].iter().position(|&c| c == q) {
                        Some(p) => vs + p,
                        None => {
                            self.pos = b.len();
                            return None;
                        }
                    };
                    value = self.decode_attr(vs, ve);
                    i = ve + 1;
                } else {
                    let vs = i;
                    while i < b.len() && !is_ws(b[i]) && b[i] != b'>' {
                        i += 1;
                    }
                    value = self.decode_attr(vs, i);
                }
            }
            if !end && attrs.len() < MAX_ATTRS && !attrs.iter().any(|(n, _)| *n == aname) {
                attrs.push((aname, value));
            }
        }
        self.pos = i;
        if end {
            Some(Token::EndTag { name })
        } else {
            Some(Token::StartTag { name, attrs, self_closing })
        }
    }

    fn decode_attr(&self, start: usize, end: usize) -> String {
        let raw = &self.s[start..end];
        if !raw.contains('&') {
            return String::from(raw);
        }
        let mut out = String::with_capacity(raw.len());
        let mut i = start;
        while i < end {
            let next = self.b[i..end].iter().position(|&c| c == b'&').map(|p| i + p).unwrap_or(end);
            out.push_str(&self.s[i..next]);
            i = next;
            if i < end {
                let (c, used) = self.char_ref_in(i, true, end);
                out.push_str(&c);
                i += used;
            }
        }
        out
    }

    /// Text of an RCDATA element with its references decoded.
    fn decode_text(&self, raw: &str) -> String {
        let sub = Tokenizer::new(raw);
        let mut out = String::with_capacity(raw.len());
        let mut i = 0;
        let b = raw.as_bytes();
        while i < b.len() {
            let next = b[i..].iter().position(|&c| c == b'&').map(|p| i + p).unwrap_or(b.len());
            out.push_str(&raw[i..next]);
            i = next;
            if i < b.len() {
                let (c, used) = sub.char_ref(i, false);
                out.push_str(&c);
                i += used;
            }
        }
        out
    }

    fn char_ref(&self, at: usize, in_attr: bool) -> (String, usize) {
        self.char_ref_in(at, in_attr, self.b.len())
    }

    /// The character reference at `at` (on '&'), read no further than
    /// `limit`: what it stands for and how many bytes it used. A lone '&'
    /// stands for itself.
    fn char_ref_in(&self, at: usize, in_attr: bool, limit: usize) -> (String, usize) {
        let b = &self.b[..limit];
        let lit = (String::from("&"), 1);
        let mut i = at + 1;
        if i >= b.len() {
            return lit;
        }
        if b[i] == b'#' {
            i += 1;
            let hex = matches!(b.get(i), Some(b'x') | Some(b'X'));
            if hex {
                i += 1;
            }
            let ds = i;
            let mut n: u32 = 0;
            while i < b.len() {
                let d = match (b[i], hex) {
                    (c @ b'0'..=b'9', _) => (c - b'0') as u32,
                    (c @ b'a'..=b'f', true) => (c - b'a' + 10) as u32,
                    (c @ b'A'..=b'F', true) => (c - b'A' + 10) as u32,
                    _ => break,
                };
                n = n.saturating_mul(if hex { 16 } else { 10 }).saturating_add(d).min(0x110000);
                i += 1;
            }
            if i == ds {
                return lit;
            }
            if b.get(i) == Some(&b';') {
                i += 1;
            }
            let mut s = String::new();
            s.push(entities::numeric(n));
            return (s, i - at);
        }
        let ns = i;
        while i < b.len() && i - ns < entities::LONGEST && b[i].is_ascii_alphanumeric() {
            i += 1;
        }
        if i == ns {
            return lit;
        }
        let name = &self.s[ns..i];
        if b.get(i) == Some(&b';') {
            if let Some(c) = entities::named(name) {
                let mut s = String::new();
                s.push(c);
                return (s, i + 1 - at);
            }
        }
        // Legacy names work without ';', longest match first.
        for l in (2..=name.len()).rev() {
            if let Some(c) = entities::legacy(&name[..l]) {
                let after = b.get(ns + l).copied();
                if in_attr && matches!(after, Some(c) if c == b'=' || c.is_ascii_alphanumeric()) {
                    return lit;
                }
                let mut s = String::new();
                s.push(c);
                return (s, 1 + l);
            }
        }
        lit
    }

    /// Where the text of an RCDATA/RAWTEXT element ends: at
    /// `</name` followed by whitespace, '/' or '>' (or the end of input).
    fn text_end(&self) -> usize {
        let b = self.b;
        let mut i = self.pos;
        loop {
            let p = match find(&b[i..], b"</") {
                Some(p) => i + p,
                None => return b.len(),
            };
            if self.is_end_tag_at(p) {
                return p;
            }
            i = p + 2;
        }
    }

    fn is_end_tag_at(&self, p: usize) -> bool {
        let b = self.b;
        let n = self.end_name.as_bytes();
        let ne = p + 2 + n.len();
        ne <= b.len() && b[p + 2..ne].eq_ignore_ascii_case(n) && (ne == b.len() || is_ws(b[ne]) || matches!(b[ne], b'/' | b'>'))
    }

    fn tag_at(&self, p: usize, name: &[u8]) -> bool {
        let b = self.b;
        let ne = p + name.len();
        ne < b.len() && b[p..ne].eq_ignore_ascii_case(name) && (is_ws(b[ne]) || matches!(b[ne], b'/' | b'>'))
    }

    /// Where a script's text ends. Inside `<!--`, a `<script` starts a
    /// "double escaped" part in which `</script>` does not end the
    /// element (only returns to the escaped part); `-->` leaves both.
    fn script_end(&self) -> usize {
        let b = self.b;
        let mut i = self.pos;
        // 0: normal, 1: escaped (after <!--), 2: double escaped.
        let mut state = 0u8;
        while i < b.len() {
            let p = match b[i..].iter().position(|&c| c == b'<' || c == b'-') {
                Some(p) => i + p,
                None => return b.len(),
            };
            if b[p] == b'-' {
                if state != 0 && b[p..].starts_with(b"-->") {
                    state = 0;
                    i = p + 3;
                } else {
                    i = p + 1;
                }
                continue;
            }
            if state == 0 && b[p..].starts_with(b"<!--") {
                state = 1;
                // "<!-->" closes at once.
                i = p + 4;
                if b[p + 2..].starts_with(b"-->") {
                    state = 0;
                }
                continue;
            }
            if b[p + 1..].starts_with(b"/") && self.is_end_tag_at(p) {
                if state == 2 {
                    state = 1;
                    i = p + 2;
                    continue;
                }
                return p;
            }
            if state == 1 && self.tag_at(p + 1, b"script") {
                state = 2;
                i = p + 7;
                continue;
            }
            i = p + 1;
        }
        b.len()
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    let first = needle[0];
    let mut i = 0;
    while i + needle.len() <= hay.len() {
        let at = i + hay[i..hay.len() - needle.len() + 1].iter().position(|&c| c == first)?;
        if &hay[at..at + needle.len()] == needle {
            return Some(at);
        }
        i = at + 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn toks(s: &str) -> Vec<Token> {
        let mut t = Tokenizer::new(s);
        let mut v = Vec::new();
        loop {
            match t.next_token() {
                Token::Eof => return v,
                tok => {
                    // Mirror the tree builder's switches for the tests.
                    if let Token::StartTag { name, .. } = &tok {
                        match name.as_str() {
                            "script" => t.set_mode(Mode::Script, "script"),
                            "style" => t.set_mode(Mode::RawText, "style"),
                            "title" | "textarea" => t.set_mode(Mode::RcData, name),
                            "plaintext" => t.set_mode(Mode::PlainText, ""),
                            _ => {}
                        }
                    }
                    v.push(tok)
                }
            }
        }
    }

    fn start(name: &str, attrs: &[(&str, &str)]) -> Token {
        Token::StartTag {
            name: name.into(),
            attrs: attrs.iter().map(|(a, b)| (String::from(*a), String::from(*b))).collect(),
            self_closing: false,
        }
    }
    fn end(name: &str) -> Token {
        Token::EndTag { name: name.into() }
    }
    fn text(s: &str) -> Token {
        Token::Text(s.into())
    }

    #[test]
    fn tags_and_text() {
        assert_eq!(toks("<P>Hi</P>"), vec![start("p", &[]), text("Hi"), end("p")]);
    }

    #[test]
    fn attributes() {
        assert_eq!(
            toks("<a HREF=\"/x?a=1&amp;b=2\" class='c d' data-x=y checked id=a id=b>"),
            vec![start("a", &[("href", "/x?a=1&b=2"), ("class", "c d"), ("data-x", "y"), ("checked", ""), ("id", "a")])]
        );
        assert_eq!(toks("<img src=a.png/>"), vec![start("img", &[("src", "a.png/")])]);
        assert_eq!(
            toks("<br/>"),
            vec![Token::StartTag { name: "br".into(), attrs: vec![], self_closing: true }]
        );
        assert_eq!(toks("<a b = \"c\" =d>"), vec![start("a", &[("b", "c"), ("=d", "")])]);
        assert_eq!(toks("<a x='1'y=2>"), vec![start("a", &[("x", "1"), ("y", "2")])]);
    }

    #[test]
    fn entities_in_attributes_follow_the_legacy_rule() {
        assert_eq!(toks("<a href='?a=1&copy=2&lt;'>"), vec![start("a", &[("href", "?a=1&copy=2<")])]);
        assert_eq!(toks("<a t='&copy 2'>"), vec![start("a", &[("t", "\u{a9} 2")])]);
    }

    #[test]
    fn text_references() {
        assert_eq!(
            toks("caf&eacute; &amp &#233;&#xE9;&#x2019 &bogus; &notit; & &#; &#x;"),
            vec![text("café & éé\u{2019} &bogus; ¬it; & &#; &#x;")]
        );
        assert_eq!(toks("&#0;&#x110000;&#x80;&#99999999999;"), vec![text("\u{FFFD}\u{FFFD}€\u{FFFD}")]);
    }

    #[test]
    fn literal_less_than() {
        assert_eq!(toks("a < b <3 <"), vec![text("a < b <3 <")]);
        assert_eq!(toks("x </"), vec![text("x </")]);
        assert_eq!(toks("a</>b"), vec![text("a"), text("b")]);
    }

    #[test]
    fn comments() {
        assert_eq!(toks("<!--x-->y"), vec![Token::Comment("x".into()), text("y")]);
        assert_eq!(toks("<!-->a"), vec![Token::Comment("".into()), text("a")]);
        assert_eq!(toks("<!--->a"), vec![Token::Comment("".into()), text("a")]);
        assert_eq!(toks("<!--a--!>b"), vec![Token::Comment("a".into()), text("b")]);
        assert_eq!(toks("<!--a -- b-->c"), vec![Token::Comment("a -- b".into()), text("c")]);
        assert_eq!(toks("<!--never closed"), vec![Token::Comment("never closed".into())]);
        assert_eq!(toks("<?xml version='1'?>a"), vec![Token::Comment("?xml version='1'?".into()), text("a")]);
        assert_eq!(toks("</ x>a"), vec![Token::Comment(" x".into()), text("a")]);
        assert_eq!(toks("<!x>a"), vec![Token::Comment("x".into()), text("a")]);
    }

    #[test]
    fn doctype() {
        assert_eq!(toks("<!DOCTYPE html>x"), vec![Token::Doctype, text("x")]);
        assert_eq!(toks("<!doctype"), vec![Token::Doctype]);
    }

    #[test]
    fn unfinished_tags_are_dropped() {
        assert_eq!(toks("a<div class=\"x"), vec![text("a")]);
        assert_eq!(toks("a<div"), vec![text("a")]);
        assert_eq!(toks("a<div x="), vec![text("a")]);
    }

    #[test]
    fn script_is_raw() {
        assert_eq!(
            toks("<script>if (a<b && c) document.write('</div>')</script>x"),
            vec![start("script", &[]), text("if (a<b && c) document.write('</div>')"), end("script"), text("x")]
        );
        assert_eq!(
            toks("<script>a</SCRIPT >b"),
            vec![start("script", &[]), text("a"), end("script"), text("b")]
        );
        assert_eq!(toks("<script></scriptx></script>"), vec![start("script", &[]), text("</scriptx>"), end("script")]);
    }

    #[test]
    fn script_escapes() {
        // Inside <!-- ... <script> ..., </script> does not end the element.
        let s = "<script><!-- document.write('<script>x</script>'); --></script>after";
        assert_eq!(
            toks(s),
            vec![
                start("script", &[]),
                text("<!-- document.write('<script>x</script>'); -->"),
                end("script"),
                text("after")
            ]
        );
        // A plain <!-- does not stop </script>.
        assert_eq!(
            toks("<script><!-- x </script>y"),
            vec![start("script", &[]), text("<!-- x "), end("script"), text("y")]
        );
        // Unclosed script: everything is text.
        assert_eq!(toks("<script>a<b"), vec![start("script", &[]), text("a<b")]);
    }

    #[test]
    fn rcdata_and_rawtext() {
        assert_eq!(
            toks("<title>a &amp; <b></title>"),
            vec![start("title", &[]), text("a & <b>"), end("title")]
        );
        assert_eq!(
            toks("<style>a > b { x: '&amp;' }</style>"),
            vec![start("style", &[]), text("a > b { x: '&amp;' }"), end("style")]
        );
        assert_eq!(toks("<textarea></textarea>"), vec![start("textarea", &[]), end("textarea")]);
        assert_eq!(toks("<plaintext>a</plaintext><b>"), vec![start("plaintext", &[]), text("a</plaintext><b>")]);
    }

    #[test]
    fn cdata_only_in_foreign_content() {
        let mut t = Tokenizer::new("<![CDATA[a<b]]>c");
        t.foreign = true;
        assert_eq!(t.next_token(), text("a<b"));
        assert_eq!(t.next_token(), text("c"));
        assert_eq!(toks("<![CDATA[x]]>"), vec![Token::Comment("[CDATA[x]]".into())]);
    }

    #[test]
    fn find_works() {
        assert_eq!(find(b"abcabd", b"abd"), Some(3));
        assert_eq!(find(b"ab", b"abc"), None);
        assert_eq!(find(b"--x", b"--"), Some(0));
    }
}
