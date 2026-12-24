//! Builds jinxed's Wayland tables from the protocol files in `protocols/`.
//!
//! Every `protocols/*.xml` is read (wayland.xml first, then the others by
//! file name) and turned into `$OUT_DIR/wl_proto.rs`, which
//! `src/wl/proto.rs` includes. The output only holds data: the `Ty`,
//! `Message` and `Interface` types live in `proto.rs`.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

#[path = "src/big/numbers.rs"]
mod big;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=protocols");

    let dir = Path::new("protocols");
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("wl: cannot read {}: {e}", dir.display()))
        .map(|e| e.expect("wl: bad directory entry").path())
        .filter(|p| p.extension().is_some_and(|x| x == "xml"))
        .collect();
    files.sort_by_key(|p| {
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        (name != "wayland.xml", name)
    });

    let mut ifaces = Vec::new();
    for f in &files {
        println!("cargo:rerun-if-changed={}", f.display());
        let text = fs::read_to_string(f).unwrap_or_else(|e| panic!("wl: cannot read {}: {e}", f.display()));
        let tags = Reader::new(&text, f).tags();
        read_protocol(&tags, f, &mut ifaces);
    }

    let out = generate(&ifaces);
    let path = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR")).join("wl_proto.rs");
    fs::write(&path, out).unwrap_or_else(|e| panic!("wl: cannot write {}: {e}", path.display()));

    // What src/big.rs checks: numbers that do not compress.
    if std::env::var_os("CARGO_FEATURE_BIG_JINXED").is_some() {
        let big: Vec<u8> = big::numbers().flat_map(u64::to_le_bytes).collect();
        fs::write(path.with_file_name("big.bin"), big).expect("cannot write big.bin");
    }
}

// ---- a small XML reader -------------------------------------------------

#[derive(Debug)]
enum Tag {
    /// `<name a="b">`, or `<name a="b"/>` when `empty`.
    Start { name: String, attrs: Vec<(String, String)>, empty: bool, line: usize },
    End { name: String, line: usize },
}

struct Reader<'a> {
    s: &'a [u8],
    at: usize,
    file: &'a Path,
}

impl<'a> Reader<'a> {
    fn new(text: &'a str, file: &'a Path) -> Self {
        Reader { s: text.as_bytes(), at: 0, file }
    }

    fn line(&self) -> usize {
        1 + self.s[..self.at.min(self.s.len())].iter().filter(|c| **c == b'\n').count()
    }

    fn fail(&self, what: &str) -> ! {
        panic!("wl: {}:{}: {what}", self.file.display(), self.line())
    }

    fn starts(&self, p: &str) -> bool {
        self.s[self.at..].starts_with(p.as_bytes())
    }

    /// Moves past the next `end`, or fails.
    fn skip_past(&mut self, end: &str, what: &str) {
        match find(&self.s[self.at..], end.as_bytes()) {
            Some(i) => self.at += i + end.len(),
            None => self.fail(&format!("unterminated {what}")),
        }
    }

    fn skip_space(&mut self) {
        while self.at < self.s.len() && self.s[self.at].is_ascii_whitespace() {
            self.at += 1;
        }
    }

    fn name(&mut self) -> String {
        let start = self.at;
        while self.at < self.s.len() {
            let c = self.s[self.at];
            if c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.' | b':') {
                self.at += 1;
            } else {
                break;
            }
        }
        if start == self.at {
            self.fail("expected a name");
        }
        String::from_utf8(self.s[start..self.at].to_vec()).unwrap()
    }

    /// All start and end tags; text, comments, CDATA, `<?..?>` and
    /// `<!DOCTYPE>` are skipped.
    fn tags(mut self) -> Vec<Tag> {
        let mut out = Vec::new();
        while self.at < self.s.len() {
            if self.s[self.at] != b'<' {
                self.at += 1;
                continue;
            }
            if self.starts("<?") {
                self.skip_past("?>", "processing instruction");
            } else if self.starts("<!--") {
                self.skip_past("-->", "comment");
            } else if self.starts("<![CDATA[") {
                self.skip_past("]]>", "CDATA section");
            } else if self.starts("<!") {
                self.skip_past(">", "declaration");
            } else if self.starts("</") {
                let line = self.line();
                self.at += 2;
                let name = self.name();
                self.skip_space();
                if !self.starts(">") {
                    self.fail("expected '>' after end tag name");
                }
                self.at += 1;
                out.push(Tag::End { name, line });
            } else {
                let line = self.line();
                self.at += 1;
                let name = self.name();
                let mut attrs = Vec::new();
                let empty = loop {
                    self.skip_space();
                    if self.starts("/>") {
                        self.at += 2;
                        break true;
                    }
                    if self.starts(">") {
                        self.at += 1;
                        break false;
                    }
                    if self.at >= self.s.len() {
                        self.fail("unterminated tag");
                    }
                    let key = self.name();
                    self.skip_space();
                    if !self.starts("=") {
                        self.fail(&format!("expected '=' after attribute {key}"));
                    }
                    self.at += 1;
                    self.skip_space();
                    let q = *self.s.get(self.at).unwrap_or(&0);
                    if q != b'"' && q != b'\'' {
                        self.fail(&format!("attribute {key} is not quoted"));
                    }
                    self.at += 1;
                    let start = self.at;
                    match self.s[start..].iter().position(|c| *c == q) {
                        Some(i) => self.at = start + i + 1,
                        None => self.fail(&format!("unterminated value of attribute {key}")),
                    }
                    let raw = std::str::from_utf8(&self.s[start..self.at - 1]).unwrap();
                    let value = self.unescape(raw);
                    if attrs.iter().any(|(k, _)| *k == key) {
                        self.fail(&format!("attribute {key} given twice"));
                    }
                    attrs.push((key, value));
                };
                out.push(Tag::Start { name, attrs, empty, line });
            }
        }
        out
    }

    fn unescape(&self, raw: &str) -> String {
        let mut out = String::new();
        let mut rest = raw;
        while let Some(i) = rest.find('&') {
            out.push_str(&rest[..i]);
            rest = &rest[i..];
            let end = rest.find(';').unwrap_or_else(|| self.fail("'&' without ';' in attribute"));
            out.push(match &rest[..=end] {
                "&lt;" => '<',
                "&gt;" => '>',
                "&amp;" => '&',
                "&quot;" => '"',
                "&apos;" => '\'',
                e => self.fail(&format!("unknown entity {e}")),
            });
            rest = &rest[end + 1..];
        }
        out.push_str(rest);
        out
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

// ---- the protocol model -------------------------------------------------

struct Arg {
    ty: String,
    iface: Option<String>,
    null: bool,
}

struct Msg {
    name: String,
    since: u32,
    destructor: bool,
    args: Vec<Arg>,
}

struct Enum {
    name: String,
    /// Name, value, and whether the file wrote it in hex.
    entries: Vec<(String, u32, bool)>,
}

struct Iface {
    name: String,
    version: u32,
    requests: Vec<Msg>,
    events: Vec<Msg>,
    enums: Vec<Enum>,
}

fn attr<'t>(attrs: &'t [(String, String)], key: &str) -> Option<&'t str> {
    attrs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

fn need<'t>(attrs: &'t [(String, String)], key: &str, file: &Path, line: usize, tag: &str) -> &'t str {
    attr(attrs, key).unwrap_or_else(|| panic!("wl: {}:{line}: <{tag}> without {key}", file.display()))
}

fn number(v: &str, file: &Path, line: usize) -> u32 {
    let n = match v.strip_prefix("0x").or_else(|| v.strip_prefix("0X")) {
        Some(h) => u32::from_str_radix(h, 16),
        None => v.parse(),
    };
    n.unwrap_or_else(|_| panic!("wl: {}:{line}: bad number {v:?}", file.display()))
}

fn check_ident(s: &str, file: &Path, line: usize) {
    let ok = !s.is_empty() && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_');
    if !ok {
        panic!("wl: {}:{line}: {s:?} is not a usable name", file.display());
    }
}

/// Reads one file's tags into `out`. Checks that tags nest properly.
fn read_protocol(tags: &[Tag], file: &Path, out: &mut Vec<Iface>) {
    let mut stack: Vec<&str> = Vec::new();
    let mut seen_protocol = false;
    for t in tags {
        match t {
            Tag::End { name, line } => match stack.pop() {
                Some(open) if open == name => {}
                Some(open) => panic!("wl: {}:{line}: </{name}> closes <{open}>", file.display()),
                None => panic!("wl: {}:{line}: </{name}> without a start tag", file.display()),
            },
            Tag::Start { name, attrs, empty, line } => {
                let line = *line;
                let parent = stack.last().copied();
                match (parent, name.as_str()) {
                    (None, "protocol") => {
                        if seen_protocol {
                            panic!("wl: {}:{line}: second <protocol>", file.display());
                        }
                        seen_protocol = true;
                    }
                    (None, other) => panic!("wl: {}:{line}: <{other}> outside <protocol>", file.display()),
                    (Some("protocol"), "interface") => {
                        let n = need(attrs, "name", file, line, name).to_string();
                        check_ident(&n, file, line);
                        let version = number(need(attrs, "version", file, line, name), file, line);
                        out.push(Iface { name: n, version, requests: vec![], events: vec![], enums: vec![] });
                    }
                    (Some("interface"), "request" | "event") => {
                        let n = need(attrs, "name", file, line, name).to_string();
                        check_ident(&n, file, line);
                        let since = attr(attrs, "since").map_or(1, |v| number(v, file, line));
                        let destructor = match attr(attrs, "type") {
                            None => false,
                            Some("destructor") => true,
                            Some(t) => panic!("wl: {}:{line}: unknown message type {t:?}", file.display()),
                        };
                        let m = Msg { name: n, since, destructor, args: vec![] };
                        let i = out.last_mut().unwrap();
                        if name == "request" { i.requests.push(m) } else { i.events.push(m) }
                    }
                    (Some("interface"), "enum") => {
                        let n = need(attrs, "name", file, line, name).to_string();
                        check_ident(&n, file, line);
                        out.last_mut().unwrap().enums.push(Enum { name: n, entries: vec![] });
                    }
                    (Some("request" | "event"), "arg") => {
                        let ty = need(attrs, "type", file, line, name).to_string();
                        let null = match attr(attrs, "allow-null") {
                            None | Some("false") => false,
                            Some("true") => true,
                            Some(v) => panic!("wl: {}:{line}: bad allow-null {v:?}", file.display()),
                        };
                        if !matches!(ty.as_str(), "int" | "uint" | "fixed" | "string" | "object" | "new_id" | "array" | "fd") {
                            panic!("wl: {}:{line}: unknown arg type {ty:?}", file.display());
                        }
                        if null && !matches!(ty.as_str(), "string" | "object") {
                            panic!("wl: {}:{line}: allow-null on a {ty} arg", file.display());
                        }
                        let iface = attr(attrs, "interface").map(str::to_string);
                        let i = out.last_mut().unwrap();
                        let m = if parent == Some("request") { i.requests.last_mut() } else { i.events.last_mut() };
                        m.unwrap().args.push(Arg { ty, iface, null });
                    }
                    (Some("enum"), "entry") => {
                        let n = need(attrs, "name", file, line, name).to_string();
                        check_ident(&n, file, line);
                        let raw = need(attrs, "value", file, line, name);
                        let v = number(raw, file, line);
                        let hex = raw.starts_with("0x") || raw.starts_with("0X");
                        out.last_mut().unwrap().enums.last_mut().unwrap().entries.push((n, v, hex));
                    }
                    // Text only: descriptions and copyright.
                    (Some("protocol" | "interface" | "request" | "event" | "enum" | "entry"), "description")
                    | (Some("protocol"), "copyright") => {}
                    (Some(p), other) => panic!("wl: {}:{line}: unexpected <{other}> inside <{p}>", file.display()),
                }
                if !empty {
                    stack.push(name.as_str());
                }
            }
        }
    }
    if let Some(open) = stack.last() {
        panic!("wl: {}: <{open}> is never closed", file.display());
    }
    if !seen_protocol {
        panic!("wl: {}: no <protocol>", file.display());
    }
}

// ---- output -------------------------------------------------------------

fn generate(ifaces: &[Iface]) -> String {
    let index = |name: &str, user: &str| -> usize {
        ifaces
            .iter()
            .position(|i| i.name == name)
            .unwrap_or_else(|| panic!("wl: {user} refers to unknown interface {name:?}"))
    };
    for (n, i) in ifaces.iter().enumerate() {
        if ifaces[..n].iter().any(|j| j.name == i.name) {
            panic!("wl: interface {} is defined twice", i.name);
        }
    }
    assert!(ifaces.len() < u16::MAX as usize, "wl: too many interfaces");

    let mut o = String::new();
    o.push_str("// Generated by jinxed/build.rs from jinxed/protocols/*.xml. Do not edit.\n\n");
    o.push_str("pub static INTERFACES: &[Interface] = &[\n");
    for i in ifaces {
        let _ = writeln!(o, "    Interface {{\n        name: {:?},\n        version: {},", i.name, i.version);
        for (field, msgs) in [("requests", &i.requests), ("events", &i.events)] {
            let _ = writeln!(o, "        {field}: &[");
            for m in msgs {
                let mut args = Vec::new();
                for a in &m.args {
                    let user = format!("{}.{}", i.name, m.name);
                    let target = a.iface.as_deref().map(|n| index(n, &user));
                    let opt = |t: Option<usize>| t.map_or("None".to_string(), |t| format!("Some({t})"));
                    args.push(match a.ty.as_str() {
                        "int" => "Ty::Int".to_string(),
                        "uint" => "Ty::Uint".to_string(),
                        "fixed" => "Ty::Fixed".to_string(),
                        "string" => format!("Ty::Str {{ null: {} }}", a.null),
                        "object" => format!("Ty::Object {{ iface: {}, null: {} }}", opt(target), a.null),
                        "new_id" => format!("Ty::NewId {{ iface: {} }}", opt(target)),
                        "array" => "Ty::Array".to_string(),
                        "fd" => "Ty::Fd".to_string(),
                        t => unreachable!("{t}"),
                    });
                }
                let _ = writeln!(
                    o,
                    "            Message {{ name: {:?}, since: {}, args: &[{}], destructor: {} }},",
                    m.name,
                    m.since,
                    args.join(", "),
                    m.destructor
                );
            }
            o.push_str("        ],\n");
        }
        o.push_str("    },\n");
    }
    o.push_str("];\n");

    for (n, i) in ifaces.iter().enumerate() {
        let _ = writeln!(o, "\n/// `{}` (from the protocol files).\npub mod {} {{", i.name, i.name);
        let mut names = BTreeSet::new();
        let mut put = |o: &mut String, name: String, ty: &str, value: String| {
            if !names.insert(name.clone()) {
                panic!("wl: two constants named {}::{name}", i.name);
            }
            let _ = writeln!(o, "    pub const {name}: {ty} = {value};");
        };
        put(&mut o, "ID".into(), "u16", n.to_string());
        put(&mut o, "VERSION".into(), "u32", i.version.to_string());
        for (k, m) in i.requests.iter().enumerate() {
            put(&mut o, format!("REQ_{}", m.name.to_ascii_uppercase()), "u16", k.to_string());
        }
        for (k, m) in i.events.iter().enumerate() {
            put(&mut o, format!("EV_{}", m.name.to_ascii_uppercase()), "u16", k.to_string());
        }
        for e in &i.enums {
            for (name, v, hex) in &e.entries {
                let c = format!("{}_{}", e.name, name).to_ascii_uppercase();
                put(&mut o, c, "u32", if *hex { format!("{v:#010x}") } else { v.to_string() });
            }
        }
        o.push_str("}\n");
    }
    o
}
