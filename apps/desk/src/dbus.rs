//! D-Bus messages, read and written (dbus.freedesktop.org, "Message
//! Protocol"). Nothing in one is trusted: sizes are checked, and what is
//! wrong gives None.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

/// The longest message that is read, and the longest there can be: one
/// between the two is refused by its start (`Message::start`).
pub const MAX: usize = 1 << 20;
const LONGEST: usize = 128 << 20;
/// How deep values may be in one another.
const DEEP: u32 = 16;

/// Kinds of messages.
pub const CALL: u8 = 1;
pub const RETURN: u8 = 2;
pub const ERROR: u8 = 3;
pub const SIGNAL: u8 = 4;
/// The caller wants no answer.
const NO_REPLY: u8 = 1;

#[derive(Clone, Debug, PartialEq)]
pub enum Val {
    Y(u8),
    B(bool),
    /// `n` and `q`.
    N(char, u16),
    /// `i`, `u` and `h`.
    I(char, u32),
    /// `x`, `t` and `d`.
    X(char, u64),
    /// `s`, `o` and `g`.
    S(char, String),
    /// What its values are, then them.
    A(String, Vec<Val>),
    Struct(Vec<Val>),
    Entry(Box<(Val, Val)>),
    V(String, Box<Val>),
}

impl Val {
    pub fn s(s: &str) -> Val {
        Val::S('s', s.into())
    }

    pub fn u(n: u32) -> Val {
        Val::I('u', n)
    }

    /// In a variant.
    pub fn v(self) -> Val {
        Val::V(self.signature(), Box::new(self))
    }

    /// `a{sv}`, each value in its variant.
    pub fn dict(entries: Vec<(&str, Val)>) -> Val {
        Val::A("{sv}".into(), entries.into_iter().map(|(k, v)| Val::Entry(Box::new((Val::s(k), v.v())))).collect())
    }

    pub fn str(&self) -> Option<&str> {
        match self {
            Val::S(_, s) => Some(s),
            _ => None,
        }
    }

    /// What `key` is in an `a{sv}`, out of its variant.
    pub fn get(&self, key: &str) -> Option<&Val> {
        let Val::A(_, all) = self else { return None };
        all.iter().find_map(|e| match e {
            Val::Entry(e) if e.0.str() == Some(key) => match &e.1 {
                Val::V(_, v) => Some(&**v),
                v => Some(v),
            },
            _ => None,
        })
    }

    /// An `ay` holding a path, with a 0 at its end.
    pub fn path(&self) -> Option<String> {
        let Val::A(_, all) = self else { return None };
        let bytes = all.iter().map(|v| if let Val::Y(b) = v { Some(*b) } else { None }).take_while(|b| *b != Some(0)).collect::<Option<_>>()?;
        String::from_utf8(bytes).ok()
    }

    pub fn signature(&self) -> String {
        match self {
            Val::Y(_) => "y".into(),
            Val::B(_) => "b".into(),
            Val::N(c, _) | Val::I(c, _) | Val::X(c, _) | Val::S(c, _) => String::from(*c),
            Val::A(of, _) => String::from("a") + of,
            Val::Struct(all) => String::from("(") + &signature(all) + ")",
            Val::Entry(e) => String::from("{") + &e.0.signature() + &e.1.signature() + "}",
            Val::V(..) => "v".into(),
        }
    }
}

pub fn signature(all: &[Val]) -> String {
    all.iter().map(Val::signature).collect()
}

/// The first whole type of `s`, and the rest.
fn first(s: &str) -> Option<(&str, &str)> {
    let mut at = 0;
    let (mut open, mut array) = (0, true);
    for b in s.bytes() {
        at += 1;
        match b {
            b'a' => {
                array = true;
                continue;
            }
            b'(' | b'{' => open += 1,
            b')' | b'}' => open -= 1,
            b'y' | b'b' | b'n' | b'q' | b'i' | b'u' | b'x' | b't' | b'd' | b's' | b'o' | b'g' | b'h' | b'v' => {}
            _ => return None,
        }
        array = false;
        if open <= 0 {
            break;
        }
    }
    (open == 0 && !array).then(|| s.split_at(at))
}

fn align_of(c: u8) -> usize {
    match c {
        b'n' | b'q' => 2,
        b'b' | b'i' | b'u' | b'h' | b's' | b'o' | b'a' => 4,
        b'x' | b't' | b'd' | b'(' | b'{' => 8,
        _ => 1,
    }
}

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
    big: bool,
}

impl<'a> Reader<'a> {
    fn align(&mut self, n: usize) -> Option<()> {
        self.at = self.at.next_multiple_of(n);
        (self.at <= self.b.len()).then_some(())
    }

    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let b = self.b.get(self.at..self.at.checked_add(n)?)?;
        self.at += n;
        Some(b)
    }

    fn number(&mut self, n: usize) -> Option<u64> {
        self.align(n)?;
        let add = |v, b: &u8| v << 8 | *b as u64;
        let b = self.take(n)?;
        Some(if self.big { b.iter().fold(0, add) } else { b.iter().rev().fold(0, add) })
    }

    fn text(&mut self, n: usize) -> Option<String> {
        let s = core::str::from_utf8(self.take(n)?).ok()?;
        (self.take(1)? == [0] && !s.contains('\0')).then(|| s.into())
    }

    /// The value of type `t` (one whole type).
    fn value(&mut self, t: &str, deep: u32) -> Option<Val> {
        if deep > DEEP {
            return None;
        }
        let c = *t.as_bytes().first()?;
        self.align(align_of(c))?;
        let inside = || t.get(1..t.len() - 1);
        Some(match c {
            b'y' => Val::Y(self.take(1)?[0]),
            b'b' => Val::B(self.number(4)? != 0),
            b'n' | b'q' => Val::N(c as char, self.number(2)? as u16),
            b'i' | b'u' | b'h' => Val::I(c as char, self.number(4)? as u32),
            b'x' | b't' | b'd' => Val::X(c as char, self.number(8)?),
            b's' | b'o' => {
                let n = self.number(4)? as usize;
                Val::S(c as char, self.text(n)?)
            }
            b'g' => {
                let n = self.take(1)?[0] as usize;
                Val::S('g', self.text(n)?)
            }
            b'v' => {
                let n = self.take(1)?[0] as usize;
                let t = self.text(n)?;
                let v = self.value(first(&t).filter(|(_, rest)| rest.is_empty())?.0, deep + 1)?;
                Val::V(t, Box::new(v))
            }
            b'a' => {
                let n = self.number(4)? as usize;
                let of = &t[1..];
                self.align(align_of(of.as_bytes()[0]))?;
                let end = self.at.checked_add(n).filter(|e| *e <= self.b.len())?;
                let mut all = Vec::new();
                while self.at < end {
                    all.push(self.value(of, deep + 1)?);
                }
                if self.at != end {
                    return None;
                }
                Val::A(of.into(), all)
            }
            // An empty one takes no room: an array of them would never end.
            b'(' => Val::Struct(self.values(inside().filter(|t| !t.is_empty())?, deep + 1)?),
            b'{' => {
                let mut two = self.values(inside()?, deep + 1)?.into_iter();
                let (k, v) = (two.next()?, two.next()?);
                if two.next().is_some() {
                    return None;
                }
                Val::Entry(Box::new((k, v)))
            }
            _ => return None,
        })
    }

    fn values(&mut self, mut types: &str, deep: u32) -> Option<Vec<Val>> {
        let mut all = Vec::new();
        while !types.is_empty() {
            let (t, rest) = first(types)?;
            all.push(self.value(t, deep)?);
            types = rest;
        }
        Some(all)
    }
}

fn pad(out: &mut Vec<u8>, n: usize) {
    out.resize(out.len().next_multiple_of(n), 0);
}

fn write(out: &mut Vec<u8>, v: &Val) {
    match v {
        Val::Y(b) => out.push(*b),
        Val::B(b) => write(out, &Val::u(*b as u32)),
        Val::N(_, n) => {
            pad(out, 2);
            out.extend(n.to_le_bytes());
        }
        Val::I(_, n) => {
            pad(out, 4);
            out.extend(n.to_le_bytes());
        }
        Val::X(_, n) => {
            pad(out, 8);
            out.extend(n.to_le_bytes());
        }
        Val::S(c, s) => {
            if *c == 'g' {
                out.push(s.len() as u8);
            } else {
                write(out, &Val::u(s.len() as u32));
            }
            out.extend(s.as_bytes());
            out.push(0);
        }
        Val::A(of, all) => {
            write(out, &Val::u(0));
            let size = out.len() - 4;
            pad(out, align_of(of.as_bytes()[0]));
            let start = out.len();
            all.iter().for_each(|v| write(out, v));
            let n = (out.len() - start) as u32;
            out[size..size + 4].copy_from_slice(&n.to_le_bytes());
        }
        Val::Struct(all) => {
            pad(out, 8);
            all.iter().for_each(|v| write(out, v));
        }
        Val::Entry(e) => {
            pad(out, 8);
            write(out, &e.0);
            write(out, &e.1);
        }
        Val::V(t, v) => {
            write(out, &Val::S('g', t.clone()));
            write(out, v);
        }
    }
}

/// A message. The texts it lacks are empty.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Message {
    pub kind: u8,
    pub flags: u8,
    pub serial: u32,
    /// The message this one answers (0: none).
    pub answers: u32,
    pub path: String,
    pub interface: String,
    pub member: String,
    pub error: String,
    pub to: String,
    pub from: String,
    /// How many files came with it.
    pub files: u32,
    pub body: Vec<Val>,
}

/// The size of the message at the start of `b`: None if there is too
/// little to tell, Err if it is no message.
pub fn size(b: &[u8]) -> Result<Option<usize>, ()> {
    if b.len() < 16 {
        return Ok(None);
    }
    let mut r = Reader { b, at: 4, big: match b[0] { b'l' => false, b'B' => true, _ => return Err(()) } };
    let body = r.number(4).ok_or(())? as usize;
    r.at = 12;
    let fields = r.number(4).ok_or(())? as usize;
    let n = (16 + fields).next_multiple_of(8) + body;
    if fields > MAX || n > LONGEST { Err(()) } else { Ok(Some(n)) }
}

impl Message {
    /// Reads one whole message (`size` says where it ends).
    pub fn read(b: &[u8]) -> Option<Message> {
        let (mut m, types, at, big) = Self::head(b)?;
        // What is in the body counts from its start.
        m.body = Reader { b: b.get(at..)?, at: 0, big }.values(&types, 0)?;
        Some(m)
    }

    /// A message by its start, without its body, and how long that start is.
    /// None: there is too little of it in `b`, or it is none.
    pub fn start(b: &[u8]) -> Option<(Message, usize)> {
        Self::head(b).map(|(m, _, at, _)| (m, at))
    }

    /// The types of the body too, where it starts, and how its numbers are
    /// written.
    fn head(b: &[u8]) -> Option<(Message, String, usize, bool)> {
        let mut r = Reader { b, at: 8, big: b.first()? == &b'B' };
        let mut m = Message { kind: *b.get(1)?, flags: *b.get(2)?, serial: r.number(4)? as u32, ..Message::default() };
        let Val::A(_, fields) = r.value("a(yv)", 0)? else { return None };
        let mut types = String::new();
        for f in fields {
            let Val::Struct(f) = f else { return None };
            let [Val::Y(code), Val::V(_, v)] = &f[..] else { return None };
            match (code, &**v) {
                (5, Val::I(_, n)) => m.answers = *n,
                (9, Val::I(_, n)) => m.files = *n,
                (1, Val::S('o', s)) | (2..=7, Val::S('s', s)) | (8, Val::S('g', s)) => {
                    let place = match code {
                        1 => &mut m.path,
                        2 => &mut m.interface,
                        3 => &mut m.member,
                        4 => &mut m.error,
                        6 => &mut m.to,
                        7 => &mut m.from,
                        _ => &mut types,
                    };
                    *place = s.clone();
                }
                (1..=9, _) => return None,
                _ => {}
            }
        }
        r.align(8)?;
        (m.serial != 0 && (CALL..=SIGNAL).contains(&m.kind)).then_some((m, types, r.at, r.big))
    }

    pub fn write(&self) -> Vec<u8> {
        let mut body = Vec::new();
        self.body.iter().for_each(|v| write(&mut body, v));
        let mut out = alloc::vec![b'l', self.kind, self.flags, 1];
        write(&mut out, &Val::u(body.len() as u32));
        write(&mut out, &Val::u(self.serial));
        let texts = [(1, 'o', &self.path), (2, 's', &self.interface), (3, 's', &self.member), (4, 's', &self.error), (6, 's', &self.to), (7, 's', &self.from)];
        let mut fields: Vec<_> = texts.iter().filter(|(_, _, s)| !s.is_empty()).map(|(n, c, s)| (*n, Val::S(*c, (*s).clone()))).collect();
        if self.answers != 0 {
            fields.push((5, Val::u(self.answers)));
        }
        if !self.body.is_empty() {
            fields.push((8, Val::S('g', signature(&self.body))));
        }
        let fields = fields.into_iter().map(|(n, v)| Val::Struct(alloc::vec![Val::Y(n), v.v()])).collect();
        write(&mut out, &Val::A("(yv)".into(), fields));
        pad(&mut out, 8);
        out.extend(body);
        out
    }

    pub fn wants_answer(&self) -> bool {
        self.kind == CALL && self.flags & NO_REPLY == 0
    }

    /// The first value, if it is a text.
    pub fn text(&self, i: usize) -> Option<&str> {
        self.body.get(i)?.str()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    /// `Hello`, as libdbus sends it.
    const HELLO: &[u8] = b"l\x01\x00\x01\x00\x00\x00\x00\x01\x00\x00\x00\x6e\x00\x00\x00\
\x01\x01o\x00\x15\x00\x00\x00/org/freedesktop/DBus\x00\x00\x00\
\x06\x01s\x00\x14\x00\x00\x00org.freedesktop.DBus\x00\x00\x00\x00\
\x02\x01s\x00\x14\x00\x00\x00org.freedesktop.DBus\x00\x00\x00\x00\
\x03\x01s\x00\x05\x00\x00\x00Hello\x00\x00\x00";

    #[test]
    fn a_real_message() {
        assert_eq!(size(HELLO), Ok(Some(HELLO.len())));
        let m = Message::read(HELLO).unwrap();
        assert_eq!((m.kind, m.serial, &*m.member, &*m.path), (CALL, 1, "Hello", "/org/freedesktop/DBus"));
        assert!(m.wants_answer() && m.body.is_empty());
    }

    #[test]
    fn back_as_written() {
        let body = vec![
            Val::s("é"), Val::Y(3), Val::B(true), Val::N('n', 7), Val::X('d', 1 << 60), Val::S('o', "/a".into()),
            Val::A("s".into(), vec![Val::s("a"), Val::s("bcd")]), Val::A("(sv)".into(), vec![]), Val::A("t".into(), vec![Val::X('t', 9)]),
            Val::dict(vec![("one", Val::u(1)), ("two", Val::Struct(vec![Val::Y(1), Val::X('x', 2)]))]),
            Val::u(5).v().v(),
        ];
        let m = Message { kind: SIGNAL, serial: 9, path: "/x".into(), interface: "a.b".into(), member: "C".into(), from: ":1.0".into(), body, ..Message::default() };
        let b = m.write();
        assert_eq!(size(&b), Ok(Some(b.len())));
        assert_eq!(Message::read(&b), Some(m.clone()));
        assert_eq!(m.body[9].get("one"), Some(&Val::u(1)));
        assert_eq!(Val::A("y".into(), vec![Val::Y(b'/'), Val::Y(b'a'), Val::Y(0)]).path().as_deref(), Some("/a"));
        // Cut or changed anywhere: refused or read, never a panic.
        for i in 0..b.len() {
            assert!(i >= 16 || size(&b[..i]) == Ok(None));
            let _ = Message::read(&b[..i]);
            for x in [0, 1, 0x61, 0x7f, 0xff] {
                let mut c = b.clone();
                c[i] = x;
                let _ = size(&c);
                let _ = Message::read(&c);
            }
        }
    }

    #[test]
    fn types_are_split() {
        assert_eq!(first("a{sv}u"), Some(("a{sv}", "u")));
        assert_eq!(first("(a(ii)s)"), Some(("(a(ii)s)", "")));
        for bad in ["", "a", "(s", "s)"[1..].into(), "z", "aa"] {
            assert_eq!(first(bad), None, "{bad}");
        }
        // Values in values without end.
        let deep = Val::A("y".into(), vec![Val::Y(1)]);
        let mut v = deep;
        for _ in 0..40 {
            v = v.v();
        }
        let m = Message { kind: CALL, serial: 1, body: vec![v], ..Message::default() };
        assert_eq!(Message::read(&m.write()), None);
        let m = Message { body: vec![Val::A("()".into(), vec![Val::Y(1)]), Val::Y(1)], ..m };
        assert_eq!(Message::read(&m.write()), None);
    }
}
