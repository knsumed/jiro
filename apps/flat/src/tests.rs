use std::collections::BTreeMap;
use std::process::Command;

use crate::repo::{self, Host};
use crate::{answer, pgp, run, xz, Answer};

const FLATHUB: &str = include_str!("../../../root/arcane/system/flathub.flatpakrepo");

#[derive(Debug, PartialEq)]
enum Thing {
    Folder,
    File(Vec<u8>),
    Link(String),
}

/// A repository in a folder of the host, or at an address, and a disk.
struct Fake {
    from: String,
    disk: BTreeMap<String, Thing>,
    said: Vec<String>,
    asked: Vec<String>,
    /// How many deletes the disk still takes.
    deletes: usize,
    /// Changes what is downloaded.
    spoil: fn(&str, &mut Vec<u8>),
}

impl Fake {
    fn new(from: &str) -> Fake {
        let disk = BTreeMap::from([("/arcane".into(), Thing::Folder)]);
        Fake { from: from.into(), disk, said: vec![], asked: vec![], deletes: usize::MAX, spoil: |_, _| () }
    }

    fn put(&mut self, path: &str, t: Thing) -> Result<(), i64> {
        let parent = &path[..path.rfind('/').unwrap()];
        assert_eq!(self.disk.get(parent), Some(&Thing::Folder), "{path}");
        assert!(path.len() <= 255, "{path}");
        if self.disk.contains_key(path) {
            return Err(-3);
        }
        self.disk.insert(path.into(), t);
        Ok(())
    }

    fn file(&self, end: &str) -> &Thing {
        self.disk.iter().find(|(p, _)| p.ends_with(end)).unwrap_or_else(|| panic!("no {end}")).1
    }
}

impl Host for Fake {
    fn get(&mut self, path: &str, max: usize) -> Result<Option<Vec<u8>>, String> {
        self.asked.push(path.into());
        let mut b = if self.from.starts_with("https:") {
            let out = Command::new("curl").args(["-sSf", "--retry", "5", &format!("{}{path}", self.from)]).output().unwrap();
            out.status.success().then_some(out.stdout)
        } else {
            std::fs::read(format!("{}/{path}", self.from)).ok()
        };
        if let Some(b) = &mut b {
            (self.spoil)(path, b);
            assert!(b.len() <= max);
        }
        Ok(b)
    }

    fn read(&mut self, path: &str) -> Option<Vec<u8>> {
        match self.disk.get(path)? {
            Thing::File(b) => Some(b.clone()),
            _ => None,
        }
    }

    fn list(&mut self, folder: &str) -> Option<Vec<String>> {
        let Some(Thing::Folder) = self.disk.get(folder) else { return None };
        let start = format!("{folder}/");
        let inside = self.disk.range(start.clone()..).take_while(|(p, _)| p.starts_with(&start));
        Some(
            inside
                .filter(|(p, _)| !p[start.len()..].contains('/'))
                .map(|(p, t)| p[start.len()..].to_string() + if *t == Thing::Folder { "/" } else { "" })
                .collect(),
        )
    }

    fn write(&mut self, path: &str, data: &[u8]) -> bool {
        self.disk.remove(path);
        self.put(path, Thing::File(data.to_vec())).is_ok()
    }

    fn append(&mut self, path: &str, data: &[u8]) -> Result<(), i64> {
        if let Some(Thing::File(b)) = self.disk.get_mut(path) {
            b.extend_from_slice(data);
            return Ok(());
        }
        self.put(path, Thing::File(data.to_vec()))
    }

    fn make_folder(&mut self, path: &str) -> Result<(), i64> {
        self.put(path, Thing::Folder)
    }

    fn make_link(&mut self, path: &str, to: &str) -> Result<(), i64> {
        self.put(path, Thing::Link(to.into()))
    }

    fn delete(&mut self, path: &str) -> Result<(), i64> {
        if self.deletes == 0 {
            return Err(-1);
        }
        if self.disk.contains_key(path) {
            self.deletes -= 1;
        }
        match self.list(path) {
            Some(l) if !l.is_empty() => Err(-7),
            _ => self.disk.remove(path).map(|_| ()).ok_or(-2),
        }
    }

    fn say(&mut self, line: &str) {
        self.said.push(line.into());
    }
}

/// Flathub's own summary, as it was one day.
#[test]
fn flathubs_signature_is_good() {
    let (url, keys) = repo::remote(FLATHUB).unwrap();
    assert_eq!((url, keys.len()), ("https://dl.flathub.org/repo/", 2));
    let index = include_bytes!("testdata/summary.idx");
    let sigs = include_bytes!("testdata/summary.idx.sig");
    let sigs = crate::gv::Value::new("a{sv}", sigs).get("ostree.gpgsigs", "aay").unwrap();
    let sig = sigs.at(0).unwrap().bytes;
    assert!(pgp::signed(index, sig, &keys));
    assert!(!pgp::signed(&index[1..], sig, &keys));
    assert!(!pgp::signed(index, sig, &keys[..1]), "the other key signed");
    assert!(!pgp::signed(index, sig, &[]));
    for i in 0..sig.len() {
        let mut bad = sig.to_vec();
        bad[i] ^= 1;
        pgp::signed(index, &bad, &keys);
        assert!(!pgp::signed(index, &sig[..i], &keys));
    }
}

/// Random bytes, then text that repeats, packed by xz.
#[test]
fn xz_unpacks() {
    let mut x = 1u32;
    let mut want: Vec<u8> = (0..200_000)
        .map(|_| {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            (x >> 24) as u8
        })
        .collect();
    for i in 0..60_000 {
        want.extend_from_slice(format!("line {} of {}\n", i * 7, i / 3).as_bytes());
    }
    for level in ["-0", "-9e", "--lzma2=lc=0,lp=2,pb=1"] {
        let dir = std::env::temp_dir().join(format!("flat-xz-{}{level}", std::process::id()));
        std::fs::write(&dir, &want).unwrap();
        let out = Command::new("xz").args(["-c", "-T1", level]).arg(&dir).output().unwrap();
        std::fs::remove_file(&dir).unwrap();
        assert!(out.status.success());
        let packed = out.stdout;
        assert!(xz::unxz(&packed, 0, want.len()).unwrap() == want, "{level}");
        assert!(xz::unxz(&packed, want.len(), want.len() - 1).is_none());
        for cut in (0..packed.len() - 64).step_by(5003) {
            assert!(xz::unxz(&packed[..cut], 0, want.len()).is_none());
        }
        for i in (0..packed.len()).step_by(4999) {
            let mut bad = packed.clone();
            bad[i] ^= 0x55;
            let _ = xz::unxz(&bad, 0, want.len());
        }
    }
}

#[test]
fn answers_are_read() {
    let a = |t: &str| answer(t.replace('\n', "\r\n").as_bytes());
    assert_eq!(a("HTTP/1.1 200 OK\nContent-Length: 12"), Some(Answer { status: 200, size: 12, keep: true }));
    assert_eq!(a("HTTP/1.1 404 No\ncontent-length:0\nConnection: Close"), Some(Answer { status: 404, size: 0, keep: false }));
    assert_eq!(a("HTTP/1.0 200 OK\ncontent-length: 1").unwrap().keep, false);
    assert_eq!(a("HTTP/1.1 200 OK\nTransfer-Encoding: chunked"), None);
    assert_eq!(a("HTTP/1.1 200 OK\ncontent-length: -1"), None);
    assert_eq!(a("hello"), None);
}

const REPO: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/net/flat");

fn mini() -> (Fake, Vec<pgp::Key>) {
    let text = std::fs::read_to_string(format!("{REPO}/test.flatpakrepo")).unwrap();
    (Fake::new(&format!("{REPO}/repo")), repo::remote(&text).unwrap().1)
}

/// The repository of tests/net/flat (tools/make-flat-repo.sh).
#[test]
fn installs_and_removes() {
    let (mut h, keys) = mini();
    repo::find(&mut h, &keys, "HELLO").unwrap();
    assert_eq!(h.said, ["org.jiro.Hello"]);
    repo::install(&mut h, &keys, "org.jiro.Hello").unwrap();
    assert_eq!(*h.file("/files/bin/hello"), Thing::File(b"#!/bin/sh\necho hello from a flatpak\n".to_vec()));
    assert_eq!(*h.file("/files/bin/hi"), Thing::Link("hello".into()));
    assert_eq!(h.file("/files/share/one"), h.file("/files/share/two"));
    assert_eq!(*h.file("/files/share/empty"), Thing::File(vec![]));
    // The large file is not in the delta.
    let Thing::File(big) = h.file("/files/lib/big") else { panic!() };
    assert_eq!(big.len(), 5 << 20);
    assert!(h.asked.iter().any(|a| a.ends_with(".filez")));
    // Again: nothing to do.
    let n = h.disk.len();
    h.said.clear();
    repo::install(&mut h, &keys, "org.jiro.Hello").unwrap();
    assert!(h.said.iter().all(|s| s.ends_with("up to date")) && h.disk.len() == n);
    h.said.clear();
    repo::list(&mut h);
    assert_eq!(h.said, ["org.jiro.Hello  (runtime/org.jiro.Platform/x86_64/25.08)"]);
    // An older version goes, and what a cut try left.
    h.write("/arcane/flat/app/org.jiro.Hello/active", format!("{:064} 1", 7).as_bytes());
    h.make_folder("/arcane/flat/app/org.jiro.Hello/000000000000").unwrap();
    h.write("/arcane/flat/app/org.jiro.Hello/000000000000/old", b"");
    repo::install(&mut h, &keys, "org.jiro.Hello").unwrap();
    assert_eq!(h.disk.len(), n);
    assert!(repo::remove(&mut h, "../app").is_err());
    assert!(repo::remove(&mut h, "org.jiro.Other").is_err());
    repo::remove(&mut h, "org.jiro.Hello").unwrap();
    assert!(h.disk.values().all(|t| *t == Thing::Folder), "{:?}", h.disk.keys());
    assert!(repo::install(&mut h, &keys, "org.jiro.Other").unwrap_err().contains("no application"));
}

/// Cut anywhere, a removal never leaves something that passes for whole.
#[test]
fn a_cut_removal_is_not_an_install() {
    let (mut good, keys) = mini();
    repo::install(&mut good, &keys, "org.jiro.Hello").unwrap();
    for cut in 0..good.disk.len() {
        let (mut h, _) = mini();
        repo::install(&mut h, &keys, "org.jiro.Hello").unwrap();
        h.deletes = cut;
        let done = repo::remove(&mut h, "org.jiro.Hello").is_ok();
        h.deletes = usize::MAX;
        repo::install(&mut h, &keys, "org.jiro.Hello").unwrap();
        assert!(h.disk == good.disk, "{cut}");
        if done {
            return assert!(cut > 10);
        }
    }
}

/// An old summary with a good signature does not bring an old version back;
/// a version left by a cut goes the next time.
#[test]
fn no_older_version_comes_back() {
    let (mut h, keys) = mini();
    repo::install(&mut h, &keys, "org.jiro.Hello").unwrap();
    let whole = h.disk.len();
    let old = "/arcane/flat/app/org.jiro.Hello/ffffffffffff";
    h.make_folder(old).unwrap();
    repo::install(&mut h, &keys, "org.jiro.Hello").unwrap();
    assert_eq!(h.disk.len(), whole);
    h.make_folder(old).unwrap();
    h.write("/arcane/flat/app/org.jiro.Hello/active", format!("{} 99999999999", "f".repeat(64)).as_bytes());
    assert!(repo::install(&mut h, &keys, "org.jiro.Hello").unwrap_err().contains("older"));
    assert!(h.disk.contains_key(old));
}

/// With no delta, every object is a download.
#[test]
fn installs_with_no_delta() {
    let (mut with, keys) = mini();
    repo::install(&mut with, &keys, "org.jiro.Hello").unwrap();
    let (mut h, _) = mini();
    h.spoil = |path, b| {
        if path.starts_with("deltas/") {
            b.clear();
        }
    };
    repo::install(&mut h, &keys, "org.jiro.Hello").unwrap();
    assert!(h.disk == with.disk);
}

/// Anything changed on the way is refused, and leaves nothing.
#[test]
fn nothing_changed_gets_in() {
    fn flip(path: &str, b: &mut [u8], what: &str) {
        if path.starts_with(what) || path.ends_with(what) {
            let n = b.len();
            // A file's owner; elsewhere the middle.
            b[if what == ".filez" { 20 } else { n / 2 }] ^= 1;
        }
    }
    let spoils: [fn(&str, &mut Vec<u8>); 5] = [
        |p, b| flip(p, b, "summary.idx"),
        |p, b| flip(p, b, "summary.idx.sig"),
        |p, b| flip(p, b, "summaries/"),
        |p, b| flip(p, b, "/0"),
        |p, b| flip(p, b, ".filez"),
    ];
    let (mut good, keys) = mini();
    repo::install(&mut good, &keys, "org.jiro.Hello").unwrap();
    for (i, spoil) in spoils.into_iter().enumerate() {
        let (mut h, keys) = mini();
        h.spoil = spoil;
        match repo::install(&mut h, &keys, "org.jiro.Hello") {
            // A folder damaged in a delta is downloaded by itself.
            Ok(()) => assert!(i == 3 && h.disk == good.disk, "{i}"),
            Err(e) => {
                assert!(e.contains(if i < 2 { "signature" } else { "damaged" }), "{i}: {e}");
                let partial = h.disk.iter().find(|(p, t)| **t != Thing::Folder && !p.starts_with("/arcane/flat/runtime/"));
                assert!(partial.is_none(), "{i}: {partial:?}");
            }
        }
    }
    // Another repository's keys.
    let (mut h, _) = mini();
    let keys = repo::remote(FLATHUB).unwrap().1;
    assert!(repo::install(&mut h, &keys, "org.jiro.Hello").unwrap_err().contains("signature"));
}

/// A real application and its runtime, from Flathub: `FLAT_APP=... cargo
/// test --release -p flat --target x86_64-unknown-linux-gnu -- --ignored --nocapture`
#[test]
#[ignore]
fn installs_from_flathub() {
    let (url, keys) = repo::remote(FLATHUB).unwrap();
    let mut h = Fake::new(url);
    let id = std::env::var("FLAT_APP").unwrap_or("org.gnome.Calculator".into());
    let start = std::time::Instant::now();
    let done = repo::install(&mut h, &keys, &id);
    println!("{}\n{done:?} in {:?}", h.said.join("\n"), start.elapsed());
    let count = |f: fn(&Thing) -> bool| h.disk.values().filter(|t| f(t)).count();
    println!(
        "{} files, {} links, {} folders, {} MB, longest path {}, {} downloads",
        count(|t| matches!(t, Thing::File(_))),
        count(|t| matches!(t, Thing::Link(_))),
        count(|t| *t == Thing::Folder),
        h.disk.values().map(|t| if let Thing::File(b) = t { b.len() } else { 0 }).sum::<usize>() / 1_000_000,
        h.disk.keys().map(|p| p.len()).max().unwrap(),
        h.asked.len(),
    );
    done.unwrap();
    // To make a disk of it (mkjfs --links).
    if let Ok(out) = std::env::var("FLAT_OUT") {
        for (path, t) in &h.disk {
            let to = format!("{out}{path}");
            match t {
                Thing::Folder => std::fs::create_dir_all(&to).unwrap(),
                Thing::File(b) => std::fs::write(&to, b).unwrap(),
                Thing::Link(l) => std::os::unix::fs::symlink(l, &to).unwrap(),
            }
        }
    }
}

#[test]
fn an_application_is_started_apart() {
    let (mut h, keys) = mini();
    repo::install(&mut h, &keys, "org.jiro.Hello").unwrap();
    let full = |a: &str| a.ends_with(".txt").then(|| format!("/arcane/home/{a}"));
    // By the last part of its name.
    let plan = run::plan(&mut h, "hello", &["-x", "a.txt"], &full).unwrap();
    let has = |plan: &str, l: &str| plan.lines().any(|p| p == l);
    let root = "/arcane/flat/data/org.jiro.Hello";
    assert_eq!(plan.lines().next(), Some(&*format!("root\t{root}")));
    assert!(plan.contains("see\t/app\t/arcane/flat/app/org.jiro.Hello/") && plan.contains("see\t/usr\t/arcane/flat/runtime/org.jiro.Platform/25.08/"));
    for l in ["bus", "run\t/app/bin/hello", "arg\t-x", "file\t/arcane/home/a.txt\t/arcane/home/a.txt", "arg\t/arcane/home/a.txt", "env\tFLATPAK_ID=org.jiro.Hello"] {
        assert!(has(&plan, l), "{l}");
    }
    // It asked for nothing else: it gets nothing else.
    assert!(!has(&plan, "net") && !plan.contains("wayland-0\t") && !plan.contains("open\t"));
    assert_eq!(h.disk[&format!("{root}/lib")], Thing::Link("usr/lib".into()));

    // Downloads go where the user sees them; Electron keeps things here.
    assert!(matches!(&h.disk[&format!("{root}/var/config/user-dirs.dirs")], Thing::File(b) if String::from_utf8_lossy(b).contains("XDG_DOWNLOAD_DIR=\"$HOME/downloads\"\n")));
    assert_eq!(h.disk[&format!("{root}/run/user/1000/app/org.jiro.Hello")], Thing::Folder);
    // Beside a file it can save.
    let deep = |a: &str| Some(format!("/arcane/home/documents/x/{a}"));
    run::plan(&mut h, "hello", &["a.txt"], &deep).unwrap();
    assert_eq!(h.disk[&format!("{root}/arcane/home/documents/x")], Thing::Folder);

    // What the metadata asks for.
    let at = h.disk.keys().find(|k| k.contains("/app/org.jiro.Hello/") && k.ends_with("/metadata")).unwrap().clone();
    let base = String::from_utf8(h.read(&at).unwrap()).unwrap();
    for f in ["/arcane/home", "/arcane/home/documents", "/arcane/home/downloads"] {
        let _ = h.make_folder(f);
    }
    let mut with = |context: &str| {
        h.write(&at, format!("{base}\n[Context]\n{context}\n\n[Environment]\nLANG=fr\n").as_bytes());
        run::plan(&mut h, "org.jiro.Hello", &["a.txt"], &full)
    };
    let plan = with("shared=network;ipc;\nsockets=x11;wayland;\nfilesystems=xdg-documents;xdg-download:ro;xdg-run/x;/etc;xdg-documents/../..;").unwrap();
    for l in ["net", "see\t/run/user/1000/wayland-0\t/arcane/run/wayland-0", "open\t/arcane/home/documents\t/arcane/home/documents", "see\t/arcane/home/downloads\t/arcane/home/downloads", "env\tLANG=fr"] {
        assert!(has(&plan, l), "{l}");
    }
    assert_eq!(plan.lines().filter(|l| l.starts_with("open\t")).count(), 1);
    assert_eq!(plan.matches("env\tLANG=").count(), 1);
    // Its folder already has the file named.
    assert!(!with("filesystems=home;").unwrap().contains("file\t"));
    assert!(with("sockets=x11;").unwrap_err().contains("X11"));
    // The user's language: its locale when the runtime has it.
    lang::set(2);
    h.write(&at, base.as_bytes());
    let speaks = |h: &mut Fake| run::plan(h, "org.jiro.Hello", &[], &full).unwrap().lines().filter(|l| l.starts_with("env\tLANG")).map(String::from).collect::<Vec<_>>();
    assert_eq!(speaks(&mut h), ["env\tLANG=C.UTF-8", "env\tLANGUAGE=es"]);
    let runtime = plan.lines().find_map(|l| l.strip_prefix("see\t/usr\t")).unwrap();
    run::make_folders(&format!("{runtime}/lib/locale/es_ES.utf8"), |p| h.make_folder(p)).unwrap();
    assert_eq!(speaks(&mut h), ["env\tLANG=es_ES.UTF-8", "env\tLANGUAGE=es"]);
    assert!(run::plan(&mut h, "org.jiro.None", &[], &full).is_err());
}
