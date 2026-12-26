//! The printers the user chose, as they are in `/arcane/system/printers.txt`:
//! "printers 1", then one a line, its address, a tab and its name; the first
//! is the one that prints. The kernel's settings write it, `print` reads it.

use core::fmt::{self, Write};

use crate::settings::draw::Buf;

pub const PATH: &str = "/arcane/system/printers.txt";
pub const PRINT: &str = "/arcane/system/programs/print.jx";
pub const MAX: usize = 8;
pub const URI_MAX: usize = 160;
/// As long as DNS lets a name be.
pub const NAME_MAX: usize = 64;
pub const FILE_MAX: usize = FIRST.len() + 1 + MAX * (URI_MAX + NAME_MAX + 2);
const FIRST: &str = "printers 1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Printer {
    uri: [u8; URI_MAX],
    uri_len: u8,
    name: [u8; NAME_MAX],
    name_len: u8,
}

/// Where a printer's address leads: a host, a port and a path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place<'a> {
    pub host: &'a str,
    pub port: u16,
    pub path: &'a str,
}

/// `ipp://HOST:PORT/PATH`, its parts; the port is 631 if there is none.
pub fn place(uri: &str) -> Option<Place<'_>> {
    let rest = uri.strip_prefix("ipp://")?;
    let cut = rest.find('/').unwrap_or(rest.len());
    let (at, path) = rest.split_at(cut);
    let (host, port) = match at.strip_prefix('[') {
        Some(six) => six.split_once(']').map(|(h, p)| (h, p.strip_prefix(':')))?,
        None => at.split_once(':').map_or((at, None), |(h, p)| (h, Some(p))),
    };
    let port = port.map_or(Some(631), |p| p.parse().ok()).filter(|p| *p != 0)?;
    let good = |b: u8| b.is_ascii_alphanumeric() || b".-_:".contains(&b);
    let fine = !host.is_empty() && host.bytes().all(good) && path.bytes().all(|b| b.is_ascii_graphic());
    fine.then_some(Place { host, port, path: if path.is_empty() { "/" } else { path } })
}

impl Printer {
    pub const EMPTY: Printer = Printer { uri: [0; URI_MAX], uri_len: 0, name: [0; NAME_MAX], name_len: 0 };

    /// None if `uri` is not a printer's address.
    pub fn new(uri: &str, name: &str) -> Option<Printer> {
        let mut p = Printer::EMPTY;
        place(uri)?;
        p.uri.get_mut(..uri.len())?.copy_from_slice(uri.as_bytes());
        p.uri_len = uri.len() as u8;
        // Neither a tab, a line's end nor what a terminal obeys.
        let clean = name.chars().map(|c| if c.is_control() { '?' } else { c });
        for c in clean {
            let n = p.name_len as usize;
            let Some(to) = p.name.get_mut(n..n + c.len_utf8()) else { break };
            c.encode_utf8(to);
            p.name_len += c.len_utf8() as u8;
        }
        Some(p)
    }

    /// What someone typed: a machine's name or address, with a port and a
    /// path or without.
    pub fn typed(text: &str) -> Option<Printer> {
        let text = text.trim();
        let mut uri = Buf::<{ URI_MAX + 1 }>::new();
        let bare = text.strip_prefix("ipp://").unwrap_or(text);
        // Written too long, it is cut, and refused.
        let _ = write!(uri, "ipp://{bare}{}", if bare.contains('/') { "" } else { "/ipp/print" });
        Printer::new(uri.as_str(), place(uri.as_str())?.host)
    }

    pub fn uri(&self) -> &str {
        core::str::from_utf8(&self.uri[..self.uri_len as usize]).unwrap_or("")
    }

    /// Its name, or its address if it has none.
    pub fn name(&self) -> &str {
        match core::str::from_utf8(&self.name[..self.name_len as usize]) {
            Ok(n) if !n.is_empty() => n,
            _ => self.uri(),
        }
    }
}

#[derive(Clone, Copy)]
pub struct Printers {
    list: [Printer; MAX],
    n: usize,
}

impl Printers {
    pub const NONE: Printers = Printers { list: [Printer::EMPTY; MAX], n: 0 };

    pub fn parse(file: &[u8]) -> Printers {
        let mut p = Printers::NONE;
        let mut lines = core::str::from_utf8(file).unwrap_or("").lines();
        if lines.next() != Some(FIRST) {
            return p;
        }
        for l in lines {
            let (uri, name) = l.split_once('\t').unwrap_or((l, ""));
            Printer::new(uri, name).map(|x| p.add(x));
        }
        p
    }

    pub fn write(&self, out: &mut impl Write) -> fmt::Result {
        writeln!(out, "{FIRST}")?;
        self.list().iter().try_for_each(|p| writeln!(out, "{}\t{}", p.uri(), p.name()))
    }

    pub fn list(&self) -> &[Printer] {
        &self.list[..self.n]
    }

    pub fn has(&self, p: &Printer) -> bool {
        self.list().iter().any(|q| q.uri() == p.uri())
    }

    /// Adds it at the end; false if there is no room.
    pub fn add(&mut self, p: Printer) -> bool {
        if self.has(&p) {
            return true;
        }
        let Some(to) = self.list.get_mut(self.n) else { return false };
        *to = p;
        self.n += 1;
        true
    }

    /// Printer `i` is the one that prints.
    pub fn first(&mut self, i: usize) {
        if i < self.n {
            self.list[..=i].rotate_right(1);
        }
    }

    pub fn remove(&mut self, i: usize) {
        if i < self.n {
            self.list[i..self.n].rotate_left(1);
            self.n -= 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::string::String;

    #[test]
    fn addresses() {
        let at = |s| place(s).map(|p| (p.host, p.port, p.path));
        assert_eq!(at("ipp://10.0.2.2:8631/ipp/print"), Some(("10.0.2.2", 8631, "/ipp/print")));
        assert_eq!(at("ipp://printer"), Some(("printer", 631, "/")));
        assert_eq!(at("ipp://[fe80::1]:80/x"), Some(("fe80::1", 80, "/x")));
        for bad in ["", "ipp://", "http://a/", "ipps://a/", "ipp://a:0/", "ipp://a:99999/", "ipp://a:b/", "ipp://a b/", "ipp://a/b c", "ipp://a/\r\nX: y", "ipp://[a/", "ipp://a@b/", "ipp://é/"] {
            assert_eq!(at(bad), None, "{bad}");
        }
        assert_eq!(Printer::typed(" 192.168.1.9 ").unwrap().uri(), "ipp://192.168.1.9/ipp/print");
        assert_eq!(Printer::typed("box:80/q").unwrap().uri(), "ipp://box:80/q");
        assert_eq!(Printer::typed(&"a".repeat(URI_MAX)), None);
        assert_eq!(Printer::new("ipp://a/", "a\tb\nc\x1b").unwrap().name(), "a?b?c?");
        assert!(Printer::new("ipp://a/", &"é".repeat(99)).unwrap().name().chars().all(|c| c == 'é'));
    }

    #[test]
    fn the_list_is_kept() {
        let mut p = Printers::NONE;
        for i in 0..MAX {
            assert!(p.add(Printer::new(&std::format!("ipp://p{i}/"), "x").unwrap()));
        }
        assert!(!p.add(Printer::new("ipp://q/", "").unwrap()));
        p.first(3);
        p.remove(1);
        let mut s = String::new();
        p.write(&mut s).unwrap();
        assert!(s.starts_with("printers 1\nipp://p3/\tx\nipp://p1/\tx\nipp://p2/\tx\nipp://p4/\tx\n") && s.len() <= FILE_MAX);
        assert_eq!(Printers::parse(s.as_bytes()).list(), p.list());
        for bad in ["", "printers 2\nipp://a/\tb\n", "printers 1\nx\n\n\t\n"] {
            assert!(Printers::parse(bad.as_bytes()).list().is_empty());
        }
    }
}
