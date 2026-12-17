//! A small regular-expression engine for `/regex/` filter rules.
//!
//! It answers only "does this match somewhere in the text?", so it keeps no
//! capture positions. The pattern is compiled to a list of instructions and
//! run as a set of threads that all advance one byte at a time (Thompson's
//! construction): the time is at most (text length) x (program length),
//! whatever the pattern, so a hostile rule cannot make a check take
//! exponential time.
//!
//! Subset (JavaScript syntax, on bytes): literals, `.`, classes `[a-z]`,
//! `[^...]`, `\d \w \s \D \W \S`, `\b \B`, `^ $`, groups `( )` and `(?: )`,
//! alternation `|`, `* + ?` (and their lazy forms, which match the same
//! texts), `{n}`, `{n,}`, `{n,m}`. Anything else (look-around, back
//! references, named groups, unicode classes) is an error, and the blocker
//! then ignores the rule.

use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;

/// Most instructions a compiled pattern may have (`{n,m}` copies its operand).
const MAX_PROG: usize = 4096;
/// Deepest group nesting the parser accepts (it recurses on groups).
const MAX_DEPTH: usize = 32;
/// Largest count in `{n,m}`.
const MAX_REPEAT: u32 = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Error;

/// A set of bytes, one bit each.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Set([u64; 4]);

impl Set {
    const EMPTY: Set = Set([0; 4]);
    fn has(&self, b: u8) -> bool {
        self.0[(b >> 6) as usize] >> (b & 63) & 1 == 1
    }
    fn add(&mut self, b: u8) {
        self.0[(b >> 6) as usize] |= 1 << (b & 63);
    }
    fn add_range(&mut self, lo: u8, hi: u8) {
        for b in lo..=hi {
            self.add(b);
        }
    }
    fn union(&mut self, o: &Set) {
        for i in 0..4 {
            self.0[i] |= o.0[i];
        }
    }
    fn negate(&mut self) {
        for i in 0..4 {
            self.0[i] = !self.0[i];
        }
    }
    fn digits() -> Set {
        let mut s = Set::EMPTY;
        s.add_range(b'0', b'9');
        s
    }
    fn word() -> Set {
        let mut s = Set::digits();
        s.add_range(b'a', b'z');
        s.add_range(b'A', b'Z');
        s.add(b'_');
        s
    }
    fn space() -> Set {
        let mut s = Set::EMPTY;
        for &b in b" \t\n\r\x0b\x0c" {
            s.add(b);
        }
        s
    }
}

#[derive(Debug, Clone)]
enum Node {
    Empty,
    Byte(u8),
    Class(Set),
    Start,
    End,
    WordBoundary(bool),
    Concat(Vec<Node>),
    Alt(Vec<Node>),
    Repeat(Box<Node>, u32, Option<u32>),
}

struct Parser<'a> {
    s: &'a [u8],
    i: usize,
    icase: bool,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.s.get(self.i).copied()
    }

    fn alt(&mut self, depth: usize) -> Result<Node, Error> {
        if depth > MAX_DEPTH {
            return Err(Error);
        }
        let mut arms = vec![self.concat(depth)?];
        while self.peek() == Some(b'|') {
            self.i += 1;
            arms.push(self.concat(depth)?);
        }
        Ok(if arms.len() == 1 { arms.pop().unwrap() } else { Node::Alt(arms) })
    }

    fn concat(&mut self, depth: usize) -> Result<Node, Error> {
        let mut items = Vec::new();
        while let Some(c) = self.peek() {
            if c == b'|' || c == b')' {
                break;
            }
            let atom = self.atom(depth)?;
            let atom = self.quantifiers(atom)?;
            items.push(atom);
        }
        Ok(match items.len() {
            0 => Node::Empty,
            1 => items.pop().unwrap(),
            _ => Node::Concat(items),
        })
    }

    /// One quantifier after an atom, if any. A second one ("a**", "a{2}+")
    /// is an error, as in JavaScript.
    fn quantifiers(&mut self, atom: Node) -> Result<Node, Error> {
        let Some((min, max)) = self.quantifier() else {
            return Ok(atom);
        };
        if matches!(atom, Node::Start | Node::End | Node::WordBoundary(_) | Node::Empty) {
            return Err(Error);
        }
        // A quantifier would apply to the last byte of a multi-byte
        // character only: not what the rule means.
        if matches!(atom, Node::Byte(b) if b >= 0x80) {
            return Err(Error);
        }
        // Lazy forms match the same texts.
        if self.peek() == Some(b'?') {
            self.i += 1;
        }
        if max.is_some_and(|m| m < min) || min > MAX_REPEAT || max.is_some_and(|m| m > MAX_REPEAT) {
            return Err(Error);
        }
        let save = self.i;
        if self.quantifier().is_some() {
            return Err(Error);
        }
        self.i = save;
        Ok(Node::Repeat(Box::new(atom), min, max))
    }

    /// Reads `*`, `+`, `?`, `{n}`, `{n,}` or `{n,m}`.
    fn quantifier(&mut self) -> Option<(u32, Option<u32>)> {
        let q = match self.peek()? {
            b'*' => (0, None),
            b'+' => (1, None),
            b'?' => (0, Some(1)),
            // A '{' that is not a count is a literal in JavaScript.
            b'{' => self.counts()?,
            _ => return None,
        };
        self.i += 1;
        Some(q)
    }

    /// Parses `{n}`, `{n,}`, `{n,m}` at '{', leaving `i` on the '}'.
    fn counts(&mut self) -> Option<(u32, Option<u32>)> {
        let mut j = self.i + 1;
        let num = |j: &mut usize| -> Option<u32> {
            let start = *j;
            let mut v: u32 = 0;
            while let Some(d) = self.s.get(*j).filter(|d| d.is_ascii_digit()) {
                v = v.checked_mul(10)?.checked_add((d - b'0') as u32)?;
                *j += 1;
            }
            if *j == start {
                None
            } else {
                Some(v)
            }
        };
        let min = num(&mut j)?;
        let max = if self.s.get(j) == Some(&b',') {
            j += 1;
            if self.s.get(j) == Some(&b'}') {
                None
            } else {
                Some(num(&mut j)?)
            }
        } else {
            Some(min)
        };
        if self.s.get(j) != Some(&b'}') {
            return None;
        }
        self.i = j;
        Some((min, max.map(|m| m.min(u32::MAX - 1))))
    }

    fn atom(&mut self, depth: usize) -> Result<Node, Error> {
        let c = self.peek().ok_or(Error)?;
        self.i += 1;
        Ok(match c {
            b'(' => {
                if self.peek() == Some(b'?') {
                    if self.s.get(self.i + 1) == Some(&b':') {
                        self.i += 2;
                    } else {
                        return Err(Error); // look-around, named groups
                    }
                }
                let inner = self.alt(depth + 1)?;
                if self.peek() != Some(b')') {
                    return Err(Error);
                }
                self.i += 1;
                inner
            }
            b'[' => self.class()?,
            b'.' => {
                let mut s = Set::EMPTY;
                s.negate();
                for &b in b"\n\r" {
                    s.0[(b >> 6) as usize] &= !(1 << (b & 63));
                }
                Node::Class(s)
            }
            b'^' => Node::Start,
            b'$' => Node::End,
            b'\\' => self.escape(false)?,
            b'*' | b'+' | b'?' | b')' => return Err(Error),
            _ => self.literal(c),
        })
    }

    fn literal(&self, c: u8) -> Node {
        if self.icase && c.is_ascii_alphabetic() {
            Node::Byte(c.to_ascii_lowercase())
        } else {
            Node::Byte(c)
        }
    }

    /// After a backslash. In a class, `\b` is a backspace and there are no
    /// assertions.
    fn escape(&mut self, in_class: bool) -> Result<Node, Error> {
        let c = self.peek().ok_or(Error)?;
        self.i += 1;
        let mut set = match c {
            b'd' => Set::digits(),
            b'w' => Set::word(),
            b's' => Set::space(),
            b'D' | b'W' | b'S' => {
                let mut s = match c {
                    b'D' => Set::digits(),
                    b'W' => Set::word(),
                    _ => Set::space(),
                };
                s.negate();
                s
            }
            b'b' if !in_class => return Ok(Node::WordBoundary(true)),
            b'B' if !in_class => return Ok(Node::WordBoundary(false)),
            b'b' => return Ok(Node::Byte(8)),
            b'n' => return Ok(Node::Byte(b'\n')),
            b't' => return Ok(Node::Byte(b'\t')),
            b'r' => return Ok(Node::Byte(b'\r')),
            b'f' => return Ok(Node::Byte(0x0c)),
            b'v' => return Ok(Node::Byte(0x0b)),
            b'x' => {
                let h = self.s.get(self.i..self.i + 2).ok_or(Error)?;
                let v = core::str::from_utf8(h).ok().and_then(|h| u8::from_str_radix(h, 16).ok()).ok_or(Error)?;
                self.i += 2;
                if v >= 0x80 {
                    return Err(Error);
                }
                return Ok(self.literal(v));
            }
            // Escaped punctuation is itself; letters and digits we do not
            // know (back references, \p{..}, \u, \c) are errors.
            c if c.is_ascii_alphanumeric() || c >= 0x80 => return Err(Error),
            c => return Ok(Node::Byte(c)),
        };
        if self.icase {
            set = fold(set);
        }
        Ok(Node::Class(set))
    }

    fn class(&mut self) -> Result<Node, Error> {
        let mut set = Set::EMPTY;
        let neg = self.peek() == Some(b'^');
        if neg {
            self.i += 1;
        }
        loop {
            let c = self.peek().ok_or(Error)?;
            self.i += 1;
            if c == b']' {
                break;
            }
            if c >= 0x80 {
                return Err(Error); // multi-byte characters in a class
            }
            let lo = if c == b'\\' {
                match self.escape(true)? {
                    Node::Byte(b) => b,
                    Node::Class(s) => {
                        set.union(&s);
                        continue;
                    }
                    _ => return Err(Error),
                }
            } else {
                c
            };
            // A range "a-z", unless '-' is last.
            if self.peek() == Some(b'-') && self.s.get(self.i + 1).is_some_and(|&n| n != b']') {
                self.i += 1;
                let h = self.peek().ok_or(Error)?;
                self.i += 1;
                let hi = if h == b'\\' {
                    match self.escape(true)? {
                        Node::Byte(b) => b,
                        _ => return Err(Error),
                    }
                } else {
                    h
                };
                if hi >= 0x80 || hi < lo {
                    return Err(Error);
                }
                set.add_range(lo, hi);
            } else {
                set.add(lo);
            }
        }
        if self.icase {
            set = fold(set);
        }
        if neg {
            set.negate();
        }
        Ok(Node::Class(set))
    }
}

/// Adds the other case of every ASCII letter in the set.
fn fold(mut s: Set) -> Set {
    for b in b'a'..=b'z' {
        let u = b.to_ascii_uppercase();
        if s.has(b) || s.has(u) {
            s.add(b);
            s.add(u);
        }
    }
    s
}

#[derive(Debug, Clone, Copy)]
enum Inst {
    Byte(u8),
    Class(u16),
    Split(u32, u32),
    Jmp(u32),
    Start,
    End,
    WordBoundary(bool),
    Match,
}

/// A compiled pattern.
#[derive(Debug, Clone)]
pub struct Regex {
    prog: Vec<Inst>,
    sets: Vec<Set>,
    /// Starts with `^` (outside any alternation): only try position 0.
    anchored: bool,
    /// The longest run of literal bytes every match contains; checked first.
    literal: Vec<u8>,
    icase: bool,
}

struct Compiler {
    prog: Vec<Inst>,
    sets: Vec<Set>,
}

impl Compiler {
    fn push(&mut self, i: Inst) -> Result<u32, Error> {
        if self.prog.len() >= MAX_PROG {
            return Err(Error);
        }
        self.prog.push(i);
        Ok(self.prog.len() as u32 - 1)
    }

    fn node(&mut self, n: &Node) -> Result<(), Error> {
        match n {
            Node::Empty => {}
            Node::Byte(b) => {
                self.push(Inst::Byte(*b))?;
            }
            Node::Class(s) => {
                let idx = match self.sets.iter().position(|x| x == s) {
                    Some(i) => i,
                    None => {
                        self.sets.push(*s);
                        self.sets.len() - 1
                    }
                };
                self.push(Inst::Class(idx as u16))?;
            }
            Node::Start => {
                self.push(Inst::Start)?;
            }
            Node::End => {
                self.push(Inst::End)?;
            }
            Node::WordBoundary(b) => {
                self.push(Inst::WordBoundary(*b))?;
            }
            Node::Concat(items) => {
                for it in items {
                    self.node(it)?;
                }
            }
            Node::Alt(arms) => {
                // split L1, next; L1: arm0; jmp end; next: split ...
                let mut jumps = Vec::new();
                for (k, arm) in arms.iter().enumerate() {
                    if k + 1 < arms.len() {
                        let split = self.push(Inst::Split(0, 0))?;
                        self.node(arm)?;
                        jumps.push(self.push(Inst::Jmp(0))?);
                        let next = self.prog.len() as u32;
                        self.prog[split as usize] = Inst::Split(split + 1, next);
                    } else {
                        self.node(arm)?;
                    }
                }
                let end = self.prog.len() as u32;
                for j in jumps {
                    self.prog[j as usize] = Inst::Jmp(end);
                }
            }
            Node::Repeat(inner, min, max) => {
                for _ in 0..*min {
                    self.node(inner)?;
                }
                match max {
                    None => {
                        // L: split body, out; body; jmp L
                        let split = self.push(Inst::Split(0, 0))?;
                        self.node(inner)?;
                        self.push(Inst::Jmp(split))?;
                        let out = self.prog.len() as u32;
                        self.prog[split as usize] = Inst::Split(split + 1, out);
                    }
                    Some(m) => {
                        // (x(x(x)?)?)? for the optional copies
                        let mut splits = Vec::new();
                        for _ in *min..*m {
                            splits.push(self.push(Inst::Split(0, 0))?);
                            self.node(inner)?;
                        }
                        let out = self.prog.len() as u32;
                        for s in splits {
                            self.prog[s as usize] = Inst::Split(s + 1, out);
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

/// The literal runs a match must contain, from a top-level sequence.
fn longest_literal(n: &Node) -> Vec<u8> {
    let items: &[Node] = match n {
        Node::Concat(items) => items,
        Node::Byte(_) => core::slice::from_ref(n),
        _ => &[],
    };
    let mut best = Vec::new();
    let mut cur = Vec::new();
    for it in items {
        match it {
            Node::Byte(b) => cur.push(*b),
            // Zero-width items do not break a run of required bytes.
            Node::Start | Node::End | Node::WordBoundary(_) => {}
            Node::Repeat(inner, min, _) if *min >= 1 => {
                if let Node::Byte(b) = **inner {
                    cur.push(b);
                }
                if cur.len() > best.len() {
                    best = core::mem::take(&mut cur);
                }
                cur.clear();
            }
            _ => {
                if cur.len() > best.len() {
                    best = core::mem::take(&mut cur);
                }
                cur.clear();
            }
        }
    }
    if cur.len() > best.len() {
        best = cur;
    }
    best
}

impl Regex {
    /// Compiles `pattern` (without the surrounding slashes). With `icase`,
    /// matching ignores ASCII case, and [`Regex::is_match`] must be given
    /// lowercase text.
    pub fn new(pattern: &str, icase: bool) -> Result<Regex, Error> {
        let mut p = Parser { s: pattern.as_bytes(), i: 0, icase };
        let ast = p.alt(0)?;
        if p.i != p.s.len() {
            return Err(Error); // an unmatched ')'
        }
        let anchored = match &ast {
            Node::Start => true,
            Node::Concat(items) => matches!(items.first(), Some(Node::Start)),
            _ => false,
        };
        let literal = longest_literal(&ast);
        let mut c = Compiler { prog: Vec::new(), sets: Vec::new() };
        c.node(&ast)?;
        c.push(Inst::Match)?;
        Ok(Regex { prog: c.prog, sets: c.sets, anchored, literal, icase })
    }

    /// Heap bytes held by the compiled pattern.
    pub fn bytes(&self) -> usize {
        self.prog.capacity() * core::mem::size_of::<Inst>()
            + self.sets.capacity() * core::mem::size_of::<Set>()
            + self.literal.capacity()
    }

    pub fn icase(&self) -> bool {
        self.icase
    }

    /// True if the pattern matches somewhere in `text` (lowercase text when
    /// the regex ignores case).
    pub fn is_match(&self, text: &[u8]) -> bool {
        if !self.literal.is_empty() && !text.windows(self.literal.len()).any(|w| w == self.literal.as_slice()) {
            return false;
        }
        let n = self.prog.len();
        let mut cur = Threads::new(n);
        let mut next = Threads::new(n);
        let mut stack: Vec<u32> = Vec::new();
        for pos in 0..=text.len() {
            if (pos == 0 || !self.anchored) && self.add(&mut cur, &mut stack, 0, text, pos) {
                return true;
            }
            if cur.list.is_empty() {
                if self.anchored {
                    return false;
                }
                // Nothing alive: start the next position afresh.
                cur.clear();
                continue;
            }
            if pos == text.len() {
                break;
            }
            let c = text[pos];
            next.clear();
            for k in 0..cur.list.len() {
                let pc = cur.list[k];
                let ok = match self.prog[pc as usize] {
                    Inst::Byte(b) => b == c,
                    Inst::Class(s) => self.sets[s as usize].has(c),
                    _ => false,
                };
                if ok && self.add(&mut next, &mut stack, pc + 1, text, pos + 1) {
                    return true;
                }
            }
            core::mem::swap(&mut cur, &mut next);
        }
        false
    }

    /// Adds thread `pc` and everything it reaches without reading a byte.
    /// Returns true when that reaches `Match`.
    fn add(&self, t: &mut Threads, stack: &mut Vec<u32>, pc: u32, text: &[u8], pos: usize) -> bool {
        stack.clear();
        stack.push(pc);
        while let Some(pc) = stack.pop() {
            if !t.insert(pc) {
                continue;
            }
            match self.prog[pc as usize] {
                Inst::Match => return true,
                Inst::Jmp(a) => stack.push(a),
                Inst::Split(a, b) => {
                    stack.push(b);
                    stack.push(a);
                }
                Inst::Start => {
                    if pos == 0 {
                        stack.push(pc + 1);
                    }
                }
                Inst::End => {
                    if pos == text.len() {
                        stack.push(pc + 1);
                    }
                }
                Inst::WordBoundary(want) => {
                    let w = |i: usize| text.get(i).is_some_and(|&b| b.is_ascii_alphanumeric() || b == b'_');
                    let before = pos > 0 && w(pos - 1);
                    if (before != w(pos)) == want {
                        stack.push(pc + 1);
                    }
                }
                Inst::Byte(_) | Inst::Class(_) => t.list.push(pc),
            }
        }
        false
    }
}

/// A sparse set of instruction indexes, cleared in constant time.
struct Threads {
    list: Vec<u32>,
    seen: Vec<u32>,
    generation: u32,
}

impl Threads {
    fn new(n: usize) -> Threads {
        Threads { list: Vec::with_capacity(n), seen: vec![0; n], generation: 1 }
    }
    fn clear(&mut self) {
        self.list.clear();
        self.generation += 1;
    }
    /// Marks `pc` seen at this step; false if it already was.
    fn insert(&mut self, pc: u32) -> bool {
        let s = &mut self.seen[pc as usize];
        if *s == self.generation {
            false
        } else {
            *s = self.generation;
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(p: &str, t: &str) -> bool {
        Regex::new(p, true).unwrap().is_match(t.as_bytes())
    }

    #[test]
    fn basics() {
        assert!(m("abc", "xxabcxx"));
        assert!(!m("abd", "xxabcxx"));
        assert!(m("^abc", "abcxx"));
        assert!(!m("^abc", "xabc"));
        assert!(m("abc$", "xxabc"));
        assert!(!m("abc$", "abcx"));
        assert!(m("a.c", "abc"));
        assert!(m("ab*c", "ac"));
        assert!(m("ab+c", "abbbc"));
        assert!(!m("ab+c", "ac"));
        assert!(m("ab?c", "ac"));
        assert!(m("(foo|bar)baz", "xbarbaz"));
        assert!(m("(?:foo|bar)baz", "xfoobaz"));
        assert!(!m("(foo|bar)baz", "xquxbaz"));
        assert!(m("[a-c]+x", "cabx"));
        assert!(m("[^a-c]x", "dx"));
        assert!(!m("[^a-c]x", "cx"));
        assert!(m("\\d{3}-\\d{2,}", "tel 123-45"));
        assert!(!m("\\d{3}-\\d{2,}", "tel 123-4"));
        assert!(m("^a{2,3}$", "aaa"));
        assert!(!m("^a{2,3}$", "aaaa"));
        assert!(m("\\bad\\b", "/ad/"));
        assert!(!m("\\bad\\b", "/bad/"));
        assert!(m("a\\/b\\.c", "a/b.c"));
        assert!(m("x{", "x{")); // not a count: literal
        assert!(m("", "anything"));
    }

    #[test]
    fn case() {
        assert!(m("[A-Z]{3}", "abc"));
        assert!(m("ABC", "abc"));
        let r = Regex::new("[A-Z]{3}", false).unwrap();
        assert!(!r.is_match(b"abc"));
        assert!(r.is_match(b"ABC"));
    }

    #[test]
    fn real_rules() {
        let r = Regex::new(r"^https?:\/\/(35|104)\.(\d){1,3}\.(\d){1,3}\.(\d){1,3}\/", true).unwrap();
        assert!(r.is_match(b"https://104.12.1.200/x"));
        assert!(!r.is_match(b"https://105.12.1.200/x"));
        let r = Regex::new(r"(https?:\/\/)104\.154\..{100,}", true).unwrap();
        let mut long = alloc::string::String::from("https://104.154.");
        assert!(!r.is_match(long.as_bytes()));
        for _ in 0..100 {
            long.push('x');
        }
        assert!(r.is_match(long.as_bytes()));
        let r = Regex::new(r"\/[0-9a-f]{32}\/invoke\.js", true).unwrap();
        assert!(r.is_match(b"https://x.com/0123456789abcdef0123456789abcdef/invoke.js"));
        assert!(!r.is_match(b"https://x.com/0123456789abcdef/invoke.js"));
    }

    #[test]
    fn unsupported() {
        for p in
            ["(?=a)", "(?!a)", "(a)\\1", "\\p{L}", "(?<n>a)", "a**", "(", "a)", "[a", "a{3,1}", "a{5000}", "\\u00e9"]
        {
            assert!(Regex::new(p, true).is_err(), "{p}");
        }
    }

    #[test]
    fn no_blowup() {
        // Catastrophic for a backtracking engine; linear here.
        let r = Regex::new("(a*)*(a|aa)*b", true).unwrap();
        let t = [b'a'; 5000];
        assert!(!r.is_match(&t));
        let r = Regex::new("(x+x+)+y", true).unwrap();
        assert!(!r.is_match(&[b'x'; 5000]));
    }
}
