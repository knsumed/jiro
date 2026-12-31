//! What the repository offers, for the window of `store`: its applications
//! with their names and descriptions in the user's language, made from the
//! repository's AppStream file (signed as the rest is), in
//! `/arcane/flat/catalogue`:
//!
//! ```text
//! catalogue 2 COMMIT fr
//! ID <tab> NAME <tab> SUMMARY <tab> ICON <tab> DESCRIPTION <tab> KINDS
//! ```
//!
//! ICON is the hash of its picture, kept in `/arcane/flat/icons/ID` once it
//! was wanted. A new line in DESCRIPTION is `\r`. KINDS has a letter for each
//! of `KINDS` it is of. Beside it,
//! `/arcane/flat/summary` is the repository's summary, for the sizes, what
//! applications ask for, and what has a newer version.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use lang::t;

use crate::menu;
use crate::pgp::Key;
use crate::repo::{self, hex, Bring, Host, DAMAGED, FLAT};

type Done<T> = Result<T, String>;

pub const FILE: &str = "/arcane/flat/catalogue";
pub const SUMMARY: &str = "/arcane/flat/summary";
pub const ICONS: &str = "/arcane/flat/icons";
/// The kinds of applications (the main categories of the freedesktop menu),
/// and the letter of each.
pub const KINDS: [(char, &str); 10] = [
    ('n', "Network"),
    ('a', "AudioVideo"),
    ('g', "Game"),
    ('i', "Graphics"),
    ('o', "Office"),
    ('e', "Education"),
    ('s', "Science"),
    ('d', "Development"),
    ('y', "System"),
    ('u', "Utility"),
];
/// The most a description keeps, in bytes.
const TEXT: usize = 1500;

/// An application the repository offers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Offer<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub summary: &'a str,
    pub icon: &'a str,
    pub text: &'a str,
    /// The letters of its `KINDS`.
    pub kinds: &'a str,
}

/// The applications in a catalogue.
pub fn offers(catalogue: &str) -> impl Iterator<Item = Offer<'_>> {
    catalogue.lines().skip(1).filter_map(|l| {
        let mut parts = l.split('\t');
        let mut next = || parts.next();
        Some(Offer { id: next()?, name: next()?, summary: next()?, icon: next()?, text: next()?, kinds: next()? })
    })
}

/// Brings the catalogue and the summary up to date.
pub fn refresh(host: &mut dyn Host, keys: &[Key]) -> Done<()> {
    host.say(t!("looking for what is new"));
    let s = repo::summary(host, keys)?;
    let full = || String::from("the disk is full");
    let _ = host.make_folder(FLAT);
    if !host.write(SUMMARY, &s) {
        return Err(full());
    }
    let language = menu::language(host).0;
    let commit = repo::commit(&s, "appstream2/x86_64").ok_or("the repository has no list of its applications")?;
    let first = format!("catalogue 2 {} {language}\n", hex(&commit));
    if host.read(FILE).is_some_and(|c| c.starts_with(first.as_bytes())) {
        return Ok(());
    }
    host.say(t!("downloading the list of applications"));
    let mut b = Bring::new(host, "", 0);
    let root = b.root(&commit)?;
    let list = b.child(&root, 0, "appstream.xml")?.ok_or(DAMAGED)?;
    let icons = match b.child(&root, 1, "icons")? {
        Some(i) => b.child(&i, 1, "64x64")?,
        None => None,
    };
    let icons = icons.map_or(Ok(BTreeMap::new()), |i| b.names(&i, 0))?;
    let xml = String::from_utf8(b.loose(&list)?.content).map_err(|_| DAMAGED)?;
    host.say(t!("reading it"));
    let has: BTreeSet<_> = repo::applications(&s).collect();
    let lines = read(&xml, language, &has, &icons);
    drop(xml);
    let mut out = first;
    lines.iter().for_each(|l| out.push_str(l));
    if host.write(FILE, out.as_bytes()) { Ok(()) } else { Err(full()) }
}

/// Downloads the pictures of `ids`, those the catalogue has.
pub fn icons(host: &mut dyn Host, ids: &[&str]) -> Done<()> {
    let catalogue = String::from_utf8(host.read(FILE).unwrap_or_default()).map_err(|_| DAMAGED)?;
    let _ = host.make_folder(ICONS);
    for o in offers(&catalogue).filter(|o| ids.contains(&o.id) && repo::valid(o.id)) {
        let Some(hash) = repo::unhex(o.icon) else { continue };
        let png = Bring::new(host, "", 0).loose(&hash)?.content;
        host.write(&format!("{ICONS}/{}", o.id), &png);
    }
    Ok(())
}

/// The lines of an AppStream file's applications, those of `has`, by name.
pub fn read(xml: &str, language: &str, has: &BTreeSet<&str>, icons: &BTreeMap<String, [u8; 32]>) -> Vec<String> {
    let components = children(xml).filter(|e| e.name == "components").flat_map(|e| children(e.inner)).filter(|e| e.name == "component");
    let mut lines: Vec<_> = components.filter_map(|c| offer(c.inner, language, has, icons)).collect();
    lines.sort();
    lines.into_iter().map(|l| l.1).collect()
}

/// A component's line, after what it is sorted by.
fn offer(inner: &str, language: &str, has: &BTreeSet<&str>, icons: &BTreeMap<String, [u8; 32]>) -> Option<(String, String)> {
    let all: Vec<_> = children(inner).collect();
    let id = all.iter().find_map(|e| e.inner.trim().strip_prefix("app/")?.strip_suffix("/x86_64/stable").filter(|_| e.name == "bundle"))?;
    if !has.contains(id) {
        return None;
    }
    // In the user's language, if it can be shown, or as it is.
    let text = |name: &str, read: &dyn Fn(&str) -> String| {
        let its = || all.iter().filter(|e| e.name == name);
        let ours = its().find(|e| e.language() == Some(language)).map(|e| read(e.inner)).filter(|t| t.lines().all(menu::shows));
        ours.or_else(|| its().find(|e| e.language().is_none()).map(|e| read(e.inner))).unwrap_or_default()
    };
    let mut name = text("name", &plain);
    if name.is_empty() {
        name = id.into();
    }
    let icon = icons.get(&format!("{id}.png")).map_or(String::new(), |h| hex(h));
    let categories: Vec<_> = all.iter().filter(|e| e.name == "categories").flat_map(|e| children(e.inner)).map(|c| c.inner.trim()).collect();
    let kinds: String = KINDS.iter().filter(|k| categories.contains(&k.1)).map(|k| k.0).collect();
    let line = format!("{id}\t{name}\t{}\t{icon}\t{}\t{kinds}\n", text("summary", &plain), text("description", &paragraphs).trim_end().replace('\n', "\r"));
    Some((name.to_lowercase(), line))
}

/// A description's paragraphs and lists, a line for each.
fn paragraphs(inner: &str) -> String {
    let mut out = String::new();
    for e in children(inner) {
        if e.name == "p" {
            out.push_str(&plain(e.inner));
            out.push('\n');
        }
        for i in children(e.inner).filter(|i| i.name == "li") {
            out.push_str(&format!("- {}\n", plain(i.inner)));
        }
        if out.len() > TEXT {
            out.truncate(out.floor_char_boundary(TEXT));
            out.push('…');
            break;
        }
    }
    out
}

/// Text on one line, with no tags: `&amp;` and the like are what they mean.
fn plain(xml: &str) -> String {
    let mut out = String::new();
    let mut add = |c: char| {
        if !c.is_whitespace() && !c.is_control() {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with(' ') {
            out.push(' ');
        }
    };
    let mut rest = xml;
    while let Some(c) = rest.chars().next() {
        let end = match c {
            '<' => rest.find('>'),
            '&' => rest.find(';').filter(|e| *e < 12),
            _ => None,
        };
        let Some(end) = end else {
            add(c);
            rest = &rest[c.len_utf8()..];
            continue;
        };
        if c == '&' {
            let name = &rest[1..end];
            let number = name.strip_prefix('#').and_then(|n| n.strip_prefix('x').map_or(n.parse().ok(), |h| u32::from_str_radix(h, 16).ok()));
            add(match name {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                _ => number.and_then(char::from_u32).unwrap_or('?'),
            });
        }
        rest = &rest[end + 1..];
    }
    out.truncate(out.trim_end().len());
    out
}

/// An element of an XML file.
struct Element<'a> {
    name: &'a str,
    attributes: &'a str,
    inner: &'a str,
}

impl<'a> Element<'a> {
    fn language(&self) -> Option<&'a str> {
        self.attributes.split_once("xml:lang=\"")?.1.split('"').next()
    }
}

enum Tag<'a> {
    /// Its name and attributes; whether it has nothing in it.
    Open(&'a str, &'a str, bool),
    Close,
    Other,
}

/// The tag at or after `at`, where it starts and where it ends.
fn tag(xml: &str, at: usize) -> Option<(Tag<'_>, usize, usize)> {
    let start = at + xml[at..].find('<')?;
    let rest = &xml[start..];
    let end = |mark: &str| Some(start + rest.find(mark)? + mark.len());
    if rest.starts_with("<!--") {
        return Some((Tag::Other, start, end("-->")?));
    }
    let end = end(">")?;
    let body = &xml[start + 1..end - 1];
    let tag = match body.as_bytes().first() {
        Some(b'/') => Tag::Close,
        Some(b'?' | b'!') | None => Tag::Other,
        _ => {
            let (body, empty) = body.strip_suffix('/').map_or((body, false), |b| (b, true));
            let (name, attributes) = body.split_once(char::is_whitespace).unwrap_or((body, ""));
            Tag::Open(name, attributes, empty)
        }
    };
    Some((tag, start, end))
}

/// The elements of `xml` that are in no other one. Enough for the files a
/// repository makes itself: a `>` in an attribute is not looked for.
fn children(xml: &str) -> impl Iterator<Item = Element<'_>> {
    let mut at = 0;
    core::iter::from_fn(move || loop {
        let (t, _, end) = tag(xml, at)?;
        at = end;
        let Tag::Open(name, attributes, empty) = t else { continue };
        let mut depth = !empty as usize;
        let mut until = end;
        while depth > 0 {
            let (t, before, after) = tag(xml, at)?;
            (at, until) = (after, before);
            match t {
                Tag::Open(_, _, false) => depth += 1,
                Tag::Close => depth -= 1,
                _ => {}
            }
        }
        return Some(Element { name, attributes, inner: &xml[end..until] });
    })
}
