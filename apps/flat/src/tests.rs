use std::collections::BTreeMap;
use std::process::Command;

use crate::repo::{self, Host};
use crate::{answer, catalogue, menu, pgp, run, wants, xz, Answer};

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
    /// The repository is that of a later day (`newer`).
    newer: bool,
    /// A folder an application that runs uses.
    used: String,
    /// What cannot be downloaded: the connection is lost there.
    lost: String,
    /// Changes what is downloaded.
    spoil: fn(&str, &mut Vec<u8>),
}

impl Fake {
    fn new(from: &str) -> Fake {
        let disk = BTreeMap::from([("/arcane".into(), Thing::Folder)]);
        Fake { from: from.into(), disk, said: vec![], asked: vec![], deletes: usize::MAX, newer: false, used: "-".into(), lost: "-".into(), spoil: |_, _| () }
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
        if path == self.lost {
            return Err("the connection was lost".into());
        }
        let mut b = if self.from.starts_with("https:") {
            let out = Command::new("curl").args(["-sSf", "--retry", "5", &format!("{}{path}", self.from)]).output().unwrap();
            out.status.success().then_some(out.stdout)
        } else {
            let newer = if self.newer && path.starts_with("summar") { "/../newer" } else { "" };
            std::fs::read(format!("{}{newer}/{path}", self.from)).ok()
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

    fn unused(&mut self, folder: &str) -> bool {
        !self.used.starts_with(folder)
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
    repo::install(&mut h, &keys, "org.jiro.Hello", None).unwrap();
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
    repo::install(&mut h, &keys, "org.jiro.Hello", None).unwrap();
    assert!(h.said.iter().all(|s| s.ends_with("up to date")) && h.disk.len() == n);
    h.said.clear();
    repo::list(&mut h);
    assert_eq!(h.said, ["org.jiro.Hello  (runtime/org.jiro.Platform/x86_64/25.08)"]);
    // An older version goes, and what a cut try left.
    h.write("/arcane/flat/app/org.jiro.Hello/active", format!("{:064} 1", 7).as_bytes());
    h.make_folder("/arcane/flat/app/org.jiro.Hello/000000000000").unwrap();
    h.write("/arcane/flat/app/org.jiro.Hello/000000000000/old", b"");
    repo::install(&mut h, &keys, "org.jiro.Hello", None).unwrap();
    assert_eq!(h.disk.len(), n);
    assert!(repo::remove(&mut h, "../app").is_err());
    assert!(repo::remove(&mut h, "org.jiro.Other").is_err());
    repo::remove(&mut h, "org.jiro.Hello").unwrap();
    assert!(h.disk.values().all(|t| *t == Thing::Folder), "{:?}", h.disk.keys());
    assert!(repo::install(&mut h, &keys, "org.jiro.Other", None).unwrap_err().contains("no application"));
}

/// Cut anywhere, a removal never leaves something that passes for whole.
#[test]
fn a_cut_removal_is_not_an_install() {
    let (mut good, keys) = mini();
    repo::install(&mut good, &keys, "org.jiro.Hello", None).unwrap();
    for cut in 0..good.disk.len() {
        let (mut h, _) = mini();
        repo::install(&mut h, &keys, "org.jiro.Hello", None).unwrap();
        h.deletes = cut;
        let done = repo::remove(&mut h, "org.jiro.Hello").is_ok();
        h.deletes = usize::MAX;
        repo::install(&mut h, &keys, "org.jiro.Hello", None).unwrap();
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
    repo::install(&mut h, &keys, "org.jiro.Hello", None).unwrap();
    let whole = h.disk.len();
    let old = "/arcane/flat/app/org.jiro.Hello/ffffffffffff";
    h.make_folder(old).unwrap();
    repo::install(&mut h, &keys, "org.jiro.Hello", None).unwrap();
    assert_eq!(h.disk.len(), whole);
    h.make_folder(old).unwrap();
    h.write("/arcane/flat/app/org.jiro.Hello/active", format!("{} 99999999999", "f".repeat(64)).as_bytes());
    assert!(repo::install(&mut h, &keys, "org.jiro.Hello", None).unwrap_err().contains("older"));
    assert!(h.disk.contains_key(old));
}

/// With no delta, every object is a download.
#[test]
fn installs_with_no_delta() {
    let (mut with, keys) = mini();
    repo::install(&mut with, &keys, "org.jiro.Hello", None).unwrap();
    let (mut h, _) = mini();
    h.spoil = |path, b| {
        if path.starts_with("deltas/") {
            b.clear();
        }
    };
    repo::install(&mut h, &keys, "org.jiro.Hello", None).unwrap();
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
    repo::install(&mut good, &keys, "org.jiro.Hello", None).unwrap();
    for (i, spoil) in spoils.into_iter().enumerate() {
        let (mut h, keys) = mini();
        h.spoil = spoil;
        match repo::install(&mut h, &keys, "org.jiro.Hello", None) {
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
    assert!(repo::install(&mut h, &keys, "org.jiro.Hello", None).unwrap_err().contains("signature"));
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
    let done = repo::install(&mut h, &keys, &id, None);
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
    repo::install(&mut h, &keys, "org.jiro.Hello", None).unwrap();
    let full = |a: &str| a.ends_with(".txt").then(|| format!("/arcane/home/{a}"));
    // At first one that asks for nothing.
    let at = h.disk.keys().find(|k| k.contains("/app/org.jiro.Hello/") && k.ends_with("/metadata")).unwrap().clone();
    let base = String::from_utf8(h.read(&at).unwrap()).unwrap();
    let base = base.split("\n[").next().unwrap().to_string();
    h.write(&at, base.as_bytes());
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
    for f in ["/arcane/home", "/arcane/home/documents", "/arcane/home/downloads"] {
        let _ = h.make_folder(f);
    }
    let mut with = |context: &str| {
        h.write(&at, format!("{base}\n[Context]\n{context}\n\n[Environment]\nLANG=fr\n").as_bytes());
        run::plan(&mut h, "org.jiro.Hello", &["a.txt"], &full)
    };
    let plan = with("shared=network;ipc;\nsockets=x11;wayland;\ndevices=dri;input;\nfilesystems=xdg-documents;xdg-download:ro;xdg-run/x;/etc;xdg-documents/../..;").unwrap();
    for l in ["net", "see\t/dev/input\t/arcane/linux/dev/input", "see\t/run/user/1000/wayland-0\t/arcane/run/wayland-0", "open\t/arcane/home/documents\t/arcane/home/documents", "see\t/arcane/home/downloads\t/arcane/home/downloads", "env\tLANG=fr"] {
        assert!(has(&plan, l), "{l}");
    }
    assert!(!has(&plan, "sound") && has(&with("sockets=wayland;pulseaudio;").unwrap(), "sound"));
    let plan = with("shared=network;ipc;\nsockets=x11;wayland;\nfilesystems=xdg-documents;xdg-download:ro;xdg-run/x;/etc;xdg-documents/../..;").unwrap();
    assert_eq!(plan.lines().filter(|l| l.starts_with("open\t")).count(), 1);
    assert_eq!(plan.matches("env\tLANG=").count(), 1);
    // Its folder already has the file named.
    assert!(!with("filesystems=home;\ndevices=dri;").unwrap().contains("file\t"));
    assert!(with("sockets=x11;").unwrap_err().contains("X11"));
    assert!(run::plan(&mut h, "org.jiro.None", &[], &full).is_err());
}

const HELLO: &str = "org.jiro.Hello";
const FRENCH: &[u8] = b"region 1\nlanguage french\nkeyboard fr\ntimezone Europe/Paris\n";

impl Fake {
    fn text(&self, path: &str) -> String {
        match &self.disk[path] {
            Thing::File(b) => String::from_utf8(b.clone()).unwrap(),
            _ => panic!("{path}"),
        }
    }

    fn french(mut self) -> Fake {
        self.make_folder("/arcane/system").unwrap();
        self.write(jinxed::region::PATH, FRENCH);
        self
    }
}

/// What it installs is in the arcane menu, with its picture, and starts as its
/// `.desktop` file says.
#[test]
fn installed_applications_are_in_the_menu() {
    let (mut h, keys) = mini();
    h.make_folder("/arcane/menu").unwrap();
    h.write("/arcane/menu/com.other.App", b"menu 1\napp com.other.App\nrun x\n");
    repo::install(&mut h, &keys, HELLO, None).unwrap();
    assert_eq!(h.list("/arcane/menu").unwrap(), ["com.other.App", "org.jiro.Hello", "org.jiro.Hello.quick"], "not the hidden one");
    let entry = h.text("/arcane/menu/org.jiro.Hello");
    let lines: Vec<_> = entry.lines().collect();
    assert_eq!(lines[..5], ["menu 1", "app org.jiro.Hello", "name Hello", "run flat open org.jiro.Hello", "icon"]);
    assert_eq!(lines[5 + jinxed::launchers::ICON..], ["opens text/plain application/pdf"]);
    // Clear at the edge, its colour in the middle.
    assert!(lines[5].starts_with("00000000") && lines[5 + jinxed::launchers::ICON / 2].contains("ff2a6fb0"));
    // jinxed reads it.
    jinxed::launchers::reload(|_| false, |each| each(HELLO), |_, b| {
        b[..entry.len()].copy_from_slice(entry.as_bytes());
        Some(entry.len())
    });
    let i = jinxed::launchers::find(HELLO).unwrap();
    assert_eq!(jinxed::launchers::run(i), Some(("/arcane/system/programs/flat.jx", "open org.jiro.Hello")));
    assert_eq!(jinxed::launchers::icon(i).unwrap()[12 * 24 + 12], 0xff2a6fb0);

    let how = |h: &mut Fake, e, f| menu::how(h, e, f).unwrap();
    let (id, command, args) = how(&mut h, HELLO, Some("/arcane/home/a b.txt"));
    assert_eq!((&*id, command.as_deref(), &args[..]), (HELLO, Some("window"), &["--menu".into(), "two words".into(), "/arcane/home/a b.txt".into()][..]));
    assert_eq!(how(&mut h, "org.jiro.Hello.quick", None).2, ["quick"]);
    // Every word names a file of the user's: only the one they chose is shown
    // to it, and the others stay as its author wrote them.
    let full = |a: &str| Some(if a.starts_with('/') { a.into() } else { format!("/arcane/home/{a}") });
    let plan = run::plan_open(&mut h, HELLO, Some("/arcane/home/a b.txt"), &full).unwrap();
    assert!(plan.contains("run\t/app/bin/window\n") && plan.contains("env\tLANG=C.UTF-8\n"));
    assert!(plan.contains("arg\t--menu\narg\ttwo words\nfile\t/arcane/home/a b.txt\t/arcane/home/a b.txt\narg\t/arcane/home/a b.txt\n"));
    assert_eq!(plan.matches("file\t").count(), 1);
    let plan = run::plan_open(&mut h, "org.jiro.Hello.quick", None, &full).unwrap();
    assert!(plan.contains("\narg\tquick\n") && !plan.contains("file\t"));
    assert!(menu::how(&mut h, "../x", None).is_none() && menu::how(&mut h, "org.jiro.None", None).is_none());

    // Its new version no longer has the second one; removed, nothing.
    h.newer = true;
    repo::update(&mut h, &keys).unwrap();
    assert_eq!(h.list("/arcane/menu").unwrap(), ["com.other.App", "org.jiro.Hello"]);
    repo::remove(&mut h, HELLO).unwrap();
    assert_eq!(h.list("/arcane/menu").unwrap(), ["com.other.App"]);
}

#[test]
fn exec_lines_are_read() {
    let read = |line, file| menu::exec(line, "a.B", file);
    let words = |w: &[&str]| w.iter().map(|w| w.to_string()).collect::<Vec<_>>();
    assert_eq!(read("/usr/bin/flatpak run --branch=stable --command=b a.B", None), (Some("b".into()), vec![]));
    assert_eq!(read("flatpak run --command=x --command=y a.B @@u %U @@ 100%% %i", Some("/f")), (Some("y".into()), words(&["/f", "100%"])));
    // No place for the file: at the end; no application: nothing of it.
    assert_eq!(read("flatpak run a.B --new", Some("/f")).1, words(&["--new", "/f"]));
    assert_eq!(read("sh -c evil", None), (None, vec![]));
    assert_eq!(read("flatpak run --command=x a.C", None), (Some("x".into()), vec![]));
    assert_eq!(read(r#"flatpak run a.B "a \"b\" c" d\ e "" "open"#, None).1, words(&["a \"b\" c", "d e", "", "open"]));
}

/// Only the user's language comes, where programs look for it.
#[test]
fn translations_come_with_it() {
    let (h, keys) = mini();
    let mut h = h.french();
    repo::install(&mut h, &keys, HELLO, None).unwrap();
    assert!(h.text("/arcane/menu/org.jiro.Hello").contains("\nname Bonjour\n"));
    assert_eq!(*h.file("/files/fr/hello.txt"), Thing::File(b"bonjour\n".to_vec()));
    assert!(!h.disk.keys().any(|p| p.contains("/files/de")));
    let plan = run::plan(&mut h, "hello", &[], &|_| None).unwrap();
    for (place, what) in [("/usr", "org.jiro.Platform.Locale/25.08"), ("/app", "org.jiro.Hello.Locale/stable")] {
        let line = plan.lines().find(|l| l.starts_with(&format!("see\t{place}/share/runtime/locale/fr\t"))).unwrap();
        assert!(line.contains(what) && line.ends_with("/files/fr"), "{line}");
    }
    assert!(plan.contains("env\tLANG=fr_FR.UTF-8\n") && plan.contains("env\tLANGUAGE=fr\n"));
    // Again: up to date. In German since: that one instead.
    let asked = h.asked.len();
    repo::install(&mut h, &keys, HELLO, None).unwrap();
    assert_eq!(h.asked.len(), asked + 3, "the summary only");
    h.write(jinxed::region::PATH, b"region 1\nlanguage german\n");
    assert!(run::plan(&mut h, "hello", &[], &|_| None).unwrap().contains("env\tLANG=C.UTF-8\n"));
    repo::update(&mut h, &keys).unwrap();
    assert_eq!(*h.file("/files/de/hello.txt"), Thing::File(b"hallo\n".to_vec()));
    // A language it does not have is not looked for each time.
    h.write(jinxed::region::PATH, b"region 1\nlanguage spanish\n");
    repo::update(&mut h, &keys).unwrap();
    let asked = h.asked.len();
    repo::update(&mut h, &keys).unwrap();
    assert_eq!(h.asked.len(), asked + 3);
    // Another application keeps the runtime's; the last one takes all away.
    repo::install(&mut h, &keys, "org.jiro.Greedy", None).unwrap();
    repo::remove(&mut h, HELLO).unwrap();
    let left = h.list("/arcane/flat/runtime").unwrap();
    assert_eq!(left, ["org.jiro.Platform/", "org.jiro.Platform.Locale/"]);
    repo::remove(&mut h, "org.jiro.Greedy").unwrap();
    assert!(h.list("/arcane/flat/runtime").unwrap().is_empty());
    // A folder it may not name.
    let bad = |d: &str| format!("[Extension x.Locale]\ndirectory={d}\n");
    for d in ["../x", "a/../../x", "/etc", "a//b", "", "a\tb"] {
        assert!(run::locales("app/x/x86_64/stable", &bad(d)).is_empty(), "{d}");
    }
    assert_eq!(run::locales("app/x/x86_64/stable", "[Extension x.Locale]\nversion = 3\ndirectory = s/l\n"), [("runtime/x.Locale/x86_64/3".into(), "s/l")]);
}

/// All goes to its newest version, but for what asks for more; one that runs
/// keeps its files, and stays.
#[test]
fn updates() {
    let (mut h, keys) = mini();
    repo::install(&mut h, &keys, HELLO, None).unwrap();
    repo::install(&mut h, &keys, "org.jiro.Greedy", None).unwrap();
    let version = |h: &mut Fake, id: &str| run::version(h, &format!("/arcane/flat/app/{id}")).unwrap().0;
    let (hello, greedy) = (version(&mut h, HELLO), version(&mut h, "org.jiro.Greedy"));
    h.newer = true;
    h.used = format!("{hello}/files");
    h.said.clear();
    assert_eq!(repo::update(&mut h, &keys).unwrap_err(), "one application was not updated");
    assert!(h.said.iter().any(|s| s.contains("org.jiro.Greedy: its new version also wants to read, change and delete all your files")), "{:?}", h.said);
    assert_eq!(version(&mut h, "org.jiro.Greedy"), greedy);
    assert_ne!(version(&mut h, HELLO), hello);
    assert_eq!(*h.file("/files/share/news"), Thing::File(b"greets better\n".to_vec()));
    assert!(h.disk.contains_key(&hello), "it runs");
    assert!(repo::remove(&mut h, HELLO).unwrap_err().contains("running"));
    h.used = "-".into();
    // The user agrees to what the store shows, no more.
    let s = repo::summary(&mut h, &keys).unwrap();
    let e = repo::entry(&s, "app/org.jiro.Greedy/x86_64/stable").unwrap();
    assert!(repo::install(&mut h, &keys, "org.jiro.Greedy", Some("0011223344556677")).unwrap_err().contains("look at it again"));
    repo::install(&mut h, &keys, "org.jiro.Greedy", Some(&wants::mark(e.metadata))).unwrap();
    repo::update(&mut h, &keys).unwrap();
    assert!(!h.disk.contains_key(&hello) && !h.disk.contains_key(&greedy));
}

const RUNTIME: &str = "/arcane/flat/runtime";

/// What it gets is what the store shows, or nothing.
#[test]
fn a_commit_that_asks_for_more_than_the_summary_says_is_refused() {
    let (mut h, keys) = mini();
    let mut s = repo::summary(&mut h, &keys).unwrap();
    let (says, at) = (b"filesystems=xdg-documents:ro;", |s: &[u8], what: &[u8]| s.windows(what.len()).position(|w| w == what).unwrap());
    let i = at(&s, says);
    s[i..i + says.len()].copy_from_slice(b"filesystems=xdg-nothing-:ro;;");
    assert!(repo::put(&mut h, &s, HELLO).unwrap_err().contains("asks for something else"));
    assert!(h.list("/arcane/flat/app/org.jiro.Hello").unwrap().is_empty() && h.list("/arcane/menu").is_none());
    // The runtime came first, and is of no use: the next command deletes it.
    assert!(!h.list(RUNTIME).unwrap().is_empty());
    repo::update(&mut h, &keys).unwrap();
    assert!(h.list(RUNTIME).unwrap().is_empty());
}

/// The connection ends for good while the application itself comes: its
/// runtime does not stay for nothing. While its translations do: it is
/// installed, in the menu, and the next update gets them.
#[test]
fn a_lost_connection() {
    let (h, keys) = mini();
    let mut h = h.french();
    repo::install(&mut h, &keys, HELLO, None).unwrap();
    let whole = h.disk;
    let app = h.asked.iter().filter(|a| a.ends_with("/superblock")).nth(1).unwrap().clone();
    let (h, _) = mini();
    let mut h = h.french();
    h.lost = app;
    assert!(repo::install(&mut h, &keys, HELLO, None).unwrap_err().contains("lost"));
    assert!(h.list(RUNTIME).unwrap().is_empty());

    let s = repo::summary(&mut h, &keys).unwrap();
    let c = repo::hex(&repo::commit(&s, "runtime/org.jiro.Hello.Locale/x86_64/stable").unwrap());
    h.lost = format!("objects/{}/{}.commit", &c[..2], &c[2..]);
    repo::install(&mut h, &keys, HELLO, None).unwrap();
    assert!(h.said.iter().any(|s| s == "runtime/org.jiro.Hello.Locale/x86_64/stable: the connection was lost"), "{:?}", h.said);
    assert!(h.text("/arcane/menu/org.jiro.Hello").contains("\nname Bonjour\n"));
    h.lost = "-".into();
    repo::update(&mut h, &keys).unwrap();
    assert!(h.disk == whole);
}

/// A runtime no application in use needs, but one that runs still does (its
/// new version has another), stays until it ends; so do its translations.
#[test]
fn what_runs_keeps_its_runtime() {
    let (h, keys) = mini();
    let mut h = h.french();
    repo::install(&mut h, &keys, HELLO, None).unwrap();
    repo::install(&mut h, &keys, "org.jiro.Greedy", None).unwrap();
    let old = format!("{RUNTIME}/org.jiro.Platform/24.08");
    for f in ["", "/0123456789ab", "/0123456789ab/files"] {
        h.make_folder(&format!("{old}{f}")).unwrap();
    }
    h.used = format!("{old}/0123456789ab/files");
    repo::remove(&mut h, "org.jiro.Greedy").unwrap();
    repo::update(&mut h, &keys).unwrap();
    assert!(h.disk.contains_key(&h.used));
    h.used = "-".into();
    repo::update(&mut h, &keys).unwrap();
    assert!(!h.disk.contains_key(&old));
    assert_eq!(h.list(RUNTIME).unwrap(), ["org.jiro.Hello.Locale/", "org.jiro.Platform/", "org.jiro.Platform.Locale/"]);

    let french = h.disk.keys().find(|p| p.contains("Platform.Locale") && p.ends_with("/files/fr")).unwrap().clone();
    h.used = french.clone();
    h.write(jinxed::region::PATH, b"region 1\nlanguage german\n");
    repo::update(&mut h, &keys).unwrap();
    assert!(h.disk.contains_key(&format!("{french}/hello.txt")));
    h.used = "-".into();
    repo::update(&mut h, &keys).unwrap();
    assert!(!h.disk.contains_key(&french) && h.disk.contains_key(&french.replace("/files/fr", "/files/de")));
}

#[test]
fn the_catalogue() {
    let (h, keys) = mini();
    let mut h = h.french();
    h.make_folder("/arcane/flat").unwrap();
    catalogue::refresh(&mut h, &keys).unwrap();
    let text = h.text(catalogue::FILE);
    let all: Vec<_> = catalogue::offers(&text).collect();
    assert_eq!(all.iter().map(|o| (o.id, o.name, o.summary)).collect::<Vec<_>>(), [("org.jiro.Greedy", "Greedy", "Asks for more, later"), (HELLO, "Hello", "Dit bonjour")]);
    assert_eq!(all[1].text, "Shows a window & what it was given.\r- small\r- <blue>");
    assert_eq!((all[0].icon, all[1].icon.len()), ("", 64));
    // Nothing new: only the summary comes. Another language: made again.
    let asked = h.asked.len();
    catalogue::refresh(&mut h, &keys).unwrap();
    assert_eq!(h.asked.len(), asked + 3);
    h.write(jinxed::region::PATH, b"");
    catalogue::refresh(&mut h, &keys).unwrap();
    assert!(h.text(catalogue::FILE).contains("\tSays hello\t"));
    catalogue::icons(&mut h, &[HELLO, "org.jiro.Greedy", "none"]).unwrap();
    assert_eq!(h.list(catalogue::ICONS).unwrap(), [HELLO]);
    assert_eq!(menu::scaled(&h.read("/arcane/flat/icons/org.jiro.Hello").unwrap(), 48).unwrap()[24 * 48 + 24], 0xff2a6fb0);
    // Greedy comes with no picture: the menu has the list's, if it is there.
    repo::install(&mut h, &keys, "org.jiro.Greedy", None).unwrap();
    assert!(!h.text("/arcane/menu/org.jiro.Greedy").contains("icon\n"));
    let png = h.read("/arcane/flat/icons/org.jiro.Hello").unwrap();
    h.write("/arcane/flat/icons/org.jiro.Greedy", &png);
    repo::install(&mut h, &keys, "org.jiro.Greedy", None).unwrap();
    assert!(h.text("/arcane/menu/org.jiro.Greedy").contains("icon\n"));
    // Changed on the way.
    h.spoil = |p, b| if p.ends_with(".filez") { let n = b.len(); b[n / 2] ^= 1 };
    assert!(catalogue::icons(&mut h, &[HELLO]).unwrap_err().contains("damaged"));
    h.write(catalogue::FILE, b"");
    assert!(catalogue::refresh(&mut h, &keys).unwrap_err().contains("damaged"));
}

/// A catalogue cut or spoiled anywhere gives less, never a panic.
#[test]
fn a_damaged_list_is_read_as_far_as_it_goes() {
    let xml = "<components><component><bundle type=\"flatpak\">app/a.B/x86_64/stable</bundle><name>N&#x41;&bad;&amp</name><summary xml:lang=\"fr\"/><description><p>\u{e9}<em>x</em></p><ul><li>1</li></ul></description></component><component/></components>";
    let has = std::collections::BTreeSet::from(["a.B"]);
    let read = |xml: &str| catalogue::read(xml, "en", &has, &BTreeMap::new());
    assert_eq!(read(xml), ["a.B\tNA?&amp\t\t\t\u{e9}x\r- 1\t\n"]);
    for i in 0..xml.len() {
        if let (Some(a), Some(b)) = (xml.get(..i), xml.get(i..)) {
            read(a);
            for c in ["<", ">", "</", "&", "<!--", "/"] {
                read(&format!("{a}{c}{b}"));
            }
        }
    }
}

#[test]
fn what_it_asks_for_in_plain_words() {
    let m = "[Context]\nshared=network;ipc;\nsockets=x11;wayland;pulseaudio;\ndevices=dri;\nfilesystems=xdg-download;xdg-documents/x:ro;host;/etc;\n";
    assert_eq!(
        wants::given(m),
        ["use the network and the internet", "play sounds and listen to the microphone", "read, change and delete your files in downloads", "read your files in documents/x", "read, change and delete the files on USB sticks", "read, change and delete all your files"]
    );
    assert_eq!(wants::missing(m), ["PulseAudio (it may be silent)", "the graphics card"]);
    assert!(wants::given("").is_empty() && wants::cannot_run(m).is_none());
    assert!(wants::cannot_run("[Context]\nsockets=x11;\n").is_some());
    // More than before: in a folder it had, or only to read, is not.
    let of = |f: &str| format!("[Context]\nfilesystems={f};\n");
    assert!(wants::more(&of("home"), &of("xdg-documents;home:ro")).is_empty());
    assert_eq!(wants::more(&of("home:ro"), &of("xdg-documents")).len(), 1);
    assert_eq!(wants::more(&of("xdg-documents"), &of("home:ro")), ["read all your files"]);
    assert_eq!(wants::more("", "[Context]\nshared=network;\n").len(), 1);
}

#[test]
fn a_link_is_no_file() {
    assert!(["https://a.org/../../notes.html", "http://a", "HTTPS://a"].iter().all(|a| crate::is_link(a)));
    assert!(["", "http", "https:/a", "notes.html", "é"].iter().all(|a| !crate::is_link(a)));
}
