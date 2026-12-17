//! The CSS tokenizer, after CSS Syntax Level 3, section 4.
//!
//! It reads the source once, front to back; every step consumes at least
//! one byte, so it always ends. Tokens carry their byte span in the source
//! so a value can be cut out again as text (custom properties and `var()`).

use alloc::string::String;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Token {
    Ident(String),
    /// `name(`: the arguments follow up to the matching `)`.
    Function(String),
    AtKeyword(String),
    /// `#name`; true when the name would start an identifier (an id).
    Hash(String, bool),
    Str(String),
    BadStr,
    Url(String),
    BadUrl,
    Delim(char),
    /// The value and whether it was written as an integer.
    Number(f64, bool),
    Percent(f64),
    Dim(f64, String),
    Ws,
    Cdo,
    Cdc,
    Colon,
    Semi,
    Comma,
    LBracket,
    RBracket,
    LParen,
    RParen,
    LBrace,
    RBrace,
    Eof,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Tok {
    pub t: Token,
    pub start: usize,
    pub end: usize,
}

/// Bytes past the end read as this, which never occurs in UTF-8.
const EOF: u8 = 0xff;

pub(crate) struct Tokenizer<'a> {
    src: &'a str,
    b: &'a [u8],
    i: usize,
}

fn is_ws(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 0x0c)
}

fn is_newline(c: u8) -> bool {
    matches!(c, b'\n' | b'\r' | 0x0c)
}

fn is_name_start(c: u8) -> bool {
    c.is_ascii_alphabetic() || c == b'_' || (c >= 0x80 && c != EOF) || c == 0
}

fn is_name(c: u8) -> bool {
    is_name_start(c) || c.is_ascii_digit() || c == b'-'
}

fn valid_escape(a: u8, b: u8) -> bool {
    a == b'\\' && !is_newline(b) && b != EOF
}

fn starts_ident(a: u8, b: u8, c: u8) -> bool {
    if a == b'-' {
        is_name_start(b) || b == b'-' || valid_escape(b, c)
    } else if is_name_start(a) {
        true
    } else {
        valid_escape(a, b)
    }
}

fn starts_number(a: u8, b: u8, c: u8) -> bool {
    match a {
        b'+' | b'-' => b.is_ascii_digit() || (b == b'.' && c.is_ascii_digit()),
        b'.' => b.is_ascii_digit(),
        _ => a.is_ascii_digit(),
    }
}

fn hex_val(c: u8) -> Option<u32> {
    match c {
        b'0'..=b'9' => Some((c - b'0') as u32),
        b'a'..=b'f' => Some((c - b'a' + 10) as u32),
        b'A'..=b'F' => Some((c - b'A' + 10) as u32),
        _ => None,
    }
}

impl<'a> Tokenizer<'a> {
    pub fn new(src: &'a str) -> Tokenizer<'a> {
        Tokenizer { src, b: src.as_bytes(), i: 0 }
    }

    fn at(&self, k: usize) -> u8 {
        self.b.get(self.i + k).copied().unwrap_or(EOF)
    }

    /// Pushes the character at the cursor (whole, even if not ASCII) and
    /// moves past it.
    fn push_char(&mut self, out: &mut String) {
        let c = self.at(0);
        if c == 0 {
            out.push('\u{fffd}');
            self.i += 1;
        } else if c < 0x80 {
            out.push(c as char);
            self.i += 1;
        } else {
            let ch = self.src[self.i..].chars().next().unwrap_or('\u{fffd}');
            out.push(ch);
            self.i += ch.len_utf8();
        }
    }

    /// After a backslash (already consumed).
    fn escape(&mut self, out: &mut String) {
        let c = self.at(0);
        if c == EOF {
            out.push('\u{fffd}');
            return;
        }
        if let Some(mut v) = hex_val(c) {
            self.i += 1;
            let mut n = 1;
            while n < 6 {
                match hex_val(self.at(0)) {
                    Some(h) => {
                        v = v * 16 + h;
                        self.i += 1;
                        n += 1;
                    }
                    None => break,
                }
            }
            if self.at(0) == b'\r' && self.at(1) == b'\n' {
                self.i += 2;
            } else if is_ws(self.at(0)) {
                self.i += 1;
            }
            let ch = if v == 0 { '\u{fffd}' } else { char::from_u32(v).unwrap_or('\u{fffd}') };
            out.push(ch);
        } else {
            self.push_char(out);
        }
    }

    fn name(&mut self) -> String {
        let mut s = String::new();
        loop {
            let c = self.at(0);
            if is_name(c) {
                self.push_char(&mut s);
            } else if valid_escape(c, self.at(1)) {
                self.i += 1;
                self.escape(&mut s);
            } else {
                return s;
            }
        }
    }

    fn digits(&mut self, v: &mut f64) -> usize {
        let mut n = 0;
        while self.at(0).is_ascii_digit() {
            *v = *v * 10.0 + (self.at(0) - b'0') as f64;
            self.i += 1;
            n += 1;
        }
        n
    }

    fn number(&mut self) -> (f64, bool) {
        let mut neg = false;
        if self.at(0) == b'+' || self.at(0) == b'-' {
            neg = self.at(0) == b'-';
            self.i += 1;
        }
        let mut v = 0.0;
        let mut int = true;
        self.digits(&mut v);
        if self.at(0) == b'.' && self.at(1).is_ascii_digit() {
            self.i += 1;
            int = false;
            let mut f = 0.0;
            let n = self.digits(&mut f);
            let mut d = 1.0;
            for _ in 0..n.min(400) {
                d *= 10.0;
            }
            v += f / d;
        }
        let e = self.at(0);
        if e == b'e' || e == b'E' {
            let s = self.at(1);
            let (has, skip) = if s.is_ascii_digit() {
                (true, 1)
            } else if (s == b'+' || s == b'-') && self.at(2).is_ascii_digit() {
                (true, 2)
            } else {
                (false, 0)
            };
            if has {
                let eneg = s == b'-';
                self.i += skip;
                let mut ev = 0.0;
                self.digits(&mut ev);
                int = false;
                let mut k = 0;
                while (k as f64) < ev && k < 400 {
                    if eneg {
                        v /= 10.0;
                    } else {
                        v *= 10.0;
                    }
                    k += 1;
                }
            }
        }
        (if neg { -v } else { v }, int)
    }

    fn numeric(&mut self) -> Token {
        let (v, int) = self.number();
        if starts_ident(self.at(0), self.at(1), self.at(2)) {
            let unit = self.name();
            Token::Dim(v, unit)
        } else if self.at(0) == b'%' {
            self.i += 1;
            Token::Percent(v)
        } else {
            Token::Number(v, int)
        }
    }

    fn string(&mut self, q: u8) -> Token {
        let mut s = String::new();
        loop {
            let c = self.at(0);
            if c == q {
                self.i += 1;
                return Token::Str(s);
            }
            if c == EOF {
                return Token::Str(s);
            }
            if is_newline(c) {
                return Token::BadStr;
            }
            if c == b'\\' {
                let n = self.at(1);
                if n == EOF {
                    self.i += 1;
                } else if is_newline(n) {
                    self.i += if n == b'\r' && self.at(2) == b'\n' { 3 } else { 2 };
                } else {
                    self.i += 1;
                    self.escape(&mut s);
                }
                continue;
            }
            self.push_char(&mut s);
        }
    }

    fn bad_url_rest(&mut self) {
        loop {
            let c = self.at(0);
            if c == EOF {
                return;
            }
            if c == b')' {
                self.i += 1;
                return;
            }
            if valid_escape(c, self.at(1)) {
                self.i += 1;
                let mut sink = String::new();
                self.escape(&mut sink);
            } else {
                self.i += 1;
            }
        }
    }

    fn url(&mut self) -> Token {
        let mut s = String::new();
        while is_ws(self.at(0)) {
            self.i += 1;
        }
        loop {
            let c = self.at(0);
            if c == b')' {
                self.i += 1;
                return Token::Url(s);
            }
            if c == EOF {
                return Token::Url(s);
            }
            if is_ws(c) {
                while is_ws(self.at(0)) {
                    self.i += 1;
                }
                let d = self.at(0);
                if d == b')' {
                    self.i += 1;
                    return Token::Url(s);
                }
                if d == EOF {
                    return Token::Url(s);
                }
                self.bad_url_rest();
                return Token::BadUrl;
            }
            if c == b'"' || c == b'\'' || c == b'(' || c < 0x09 || (0x0e..=0x1f).contains(&c) || c == 0x0b || c == 0x7f {
                self.bad_url_rest();
                return Token::BadUrl;
            }
            if c == b'\\' {
                if valid_escape(c, self.at(1)) {
                    self.i += 1;
                    self.escape(&mut s);
                    continue;
                }
                self.bad_url_rest();
                return Token::BadUrl;
            }
            self.push_char(&mut s);
        }
    }

    fn ident_like(&mut self) -> Token {
        let name = self.name();
        if self.at(0) == b'(' {
            self.i += 1;
            if name.eq_ignore_ascii_case("url") {
                // url( followed by a quote is an ordinary function.
                let mut k = 0;
                while is_ws(self.at(k)) {
                    k += 1;
                }
                let q = self.at(k);
                if q == b'"' || q == b'\'' {
                    return Token::Function(name);
                }
                return self.url();
            }
            return Token::Function(name);
        }
        Token::Ident(name)
    }

    fn comments(&mut self) {
        while self.at(0) == b'/' && self.at(1) == b'*' {
            self.i += 2;
            loop {
                if self.at(0) == EOF {
                    return;
                }
                if self.at(0) == b'*' && self.at(1) == b'/' {
                    self.i += 2;
                    break;
                }
                self.i += 1;
            }
        }
    }

    pub fn next_tok(&mut self) -> Tok {
        self.comments();
        let start = self.i;
        let t = self.token();
        Tok { t, start, end: self.i }
    }

    fn token(&mut self) -> Token {
        let c = self.at(0);
        if c == EOF {
            return Token::Eof;
        }
        if is_ws(c) {
            while is_ws(self.at(0)) {
                self.i += 1;
            }
            return Token::Ws;
        }
        match c {
            b'"' | b'\'' => {
                self.i += 1;
                self.string(c)
            }
            b'#' => {
                if is_name(self.at(1)) || valid_escape(self.at(1), self.at(2)) {
                    self.i += 1;
                    let id = starts_ident(self.at(0), self.at(1), self.at(2));
                    let n = self.name();
                    Token::Hash(n, id)
                } else {
                    self.i += 1;
                    Token::Delim('#')
                }
            }
            b'(' => self.single(Token::LParen),
            b')' => self.single(Token::RParen),
            b'[' => self.single(Token::LBracket),
            b']' => self.single(Token::RBracket),
            b'{' => self.single(Token::LBrace),
            b'}' => self.single(Token::RBrace),
            b',' => self.single(Token::Comma),
            b':' => self.single(Token::Colon),
            b';' => self.single(Token::Semi),
            b'+' | b'.' => {
                if starts_number(c, self.at(1), self.at(2)) {
                    self.numeric()
                } else {
                    self.single(Token::Delim(c as char))
                }
            }
            b'-' => {
                if starts_number(c, self.at(1), self.at(2)) {
                    self.numeric()
                } else if self.at(1) == b'-' && self.at(2) == b'>' {
                    self.i += 3;
                    Token::Cdc
                } else if starts_ident(c, self.at(1), self.at(2)) {
                    self.ident_like()
                } else {
                    self.single(Token::Delim('-'))
                }
            }
            b'<' => {
                if self.at(1) == b'!' && self.at(2) == b'-' && self.at(3) == b'-' {
                    self.i += 4;
                    Token::Cdo
                } else {
                    self.single(Token::Delim('<'))
                }
            }
            b'@' => {
                if starts_ident(self.at(1), self.at(2), self.at(3)) {
                    self.i += 1;
                    Token::AtKeyword(self.name())
                } else {
                    self.single(Token::Delim('@'))
                }
            }
            b'\\' => {
                if valid_escape(c, self.at(1)) {
                    self.ident_like()
                } else {
                    self.single(Token::Delim('\\'))
                }
            }
            b'0'..=b'9' => self.numeric(),
            _ if is_name_start(c) => self.ident_like(),
            _ => self.single(Token::Delim(c as char)),
        }
    }

    fn single(&mut self, t: Token) -> Token {
        self.i += 1;
        t
    }
}

/// Tokenizes a whole (small) string: attribute values, selectors, values.
pub(crate) fn tokenize(src: &str) -> alloc::vec::Vec<Tok> {
    let mut tz = Tokenizer::new(src);
    let mut v = alloc::vec::Vec::new();
    loop {
        let t = tz.next_tok();
        if t.t == Token::Eof {
            return v;
        }
        v.push(t);
    }
}

/// The index of the token closing the block opened at `open` (a function,
/// `(`, `[` or `{`), or `toks.len()` when the block is never closed.
/// Iterative: nesting depth costs memory, never stack.
pub(crate) fn block_end(toks: &[Tok], open: usize) -> usize {
    let mut stack: alloc::vec::Vec<u8> = alloc::vec::Vec::new();
    let mut i = open;
    while i < toks.len() {
        match &toks[i].t {
            Token::Function(_) | Token::LParen => stack.push(b')'),
            Token::LBracket => stack.push(b']'),
            Token::LBrace => stack.push(b'}'),
            Token::RParen | Token::RBracket | Token::RBrace => {
                let c = match toks[i].t {
                    Token::RParen => b')',
                    Token::RBracket => b']',
                    _ => b'}',
                };
                if stack.last() == Some(&c) {
                    stack.pop();
                    if stack.is_empty() {
                        return i;
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
    toks.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    fn kinds(s: &str) -> Vec<Token> {
        tokenize(s).into_iter().map(|t| t.t).collect()
    }

    #[test]
    fn basic_tokens() {
        assert_eq!(
            kinds("a{color:red}"),
            [
                Token::Ident("a".into()),
                Token::LBrace,
                Token::Ident("color".into()),
                Token::Colon,
                Token::Ident("red".into()),
                Token::RBrace
            ]
        );
        assert_eq!(kinds("12px 50% -.5em 3"), [
            Token::Dim(12.0, "px".into()),
            Token::Ws,
            Token::Percent(50.0),
            Token::Ws,
            Token::Dim(-0.5, "em".into()),
            Token::Ws,
            Token::Number(3.0, true)
        ]);
        assert_eq!(kinds("#fff #1a"), [Token::Hash("fff".into(), true), Token::Ws, Token::Hash("1a".into(), false)]);
        assert_eq!(kinds("@media"), [Token::AtKeyword("media".into())]);
        assert_eq!(kinds("rgb("), [Token::Function("rgb".into())]);
        assert_eq!(kinds("<!-- -->"), [Token::Cdo, Token::Ws, Token::Cdc]);
        assert_eq!(kinds("1e3"), [Token::Number(1000.0, false)]);
        assert_eq!(kinds("--x"), [Token::Ident("--x".into())]);
    }

    #[test]
    fn strings_urls_comments_escapes() {
        assert_eq!(kinds("'a\\'b'"), [Token::Str("a'b".into())]);
        assert_eq!(kinds("\"ab\ncd\""), [Token::BadStr, Token::Ws, Token::Ident("cd".into()), Token::Str("".into())]);
        assert_eq!(kinds("url( x.png )"), [Token::Url("x.png".into())]);
        assert_eq!(kinds("url(\"x.png\")"), [Token::Function("url".into()), Token::Str("x.png".into()), Token::RParen]);
        assert_eq!(kinds("url(a b)"), [Token::BadUrl]);
        assert_eq!(kinds("a/* c */b"), [Token::Ident("a".into()), Token::Ident("b".into())]);
        assert_eq!(kinds("/* open"), []);
        assert_eq!(kinds("\\31 0"), [Token::Ident("10".into())]);
        assert_eq!(kinds("caf\\e9"), [Token::Ident("café".into())]);
        assert_eq!(kinds("é"), [Token::Ident("é".into())]);
    }

    #[test]
    fn spans() {
        let t = tokenize("a: b c");
        assert_eq!((t[3].start, t[5].end), (3, 6));
    }

    #[test]
    fn block_end_nests() {
        let t = tokenize("f(a (b) [c]) d");
        assert_eq!(block_end(&t, 0), 10);
        let t = tokenize("((");
        assert_eq!(block_end(&t, 0), 2);
    }
}
