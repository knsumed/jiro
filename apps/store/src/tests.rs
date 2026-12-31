//! The window over the small repository of tests/net/flat, `flat` doing its
//! work for real, on a disk in memory.

use super::*;
use jui::App;
use std::collections::BTreeMap;

const REPO: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/net/flat");
const HELLO: &str = "org.jiro.Hello";
const GREEDY: &str = "org.jiro.Greedy";

#[derive(Default)]
struct Fake {
    /// Files; a folder is None.
    disk: BTreeMap<String, Option<Vec<u8>>>,
    newer: bool,
    /// What was started, and which ended.
    started: Vec<String>,
    /// The next ones stay at work.
    slow: bool,
    said: String,
    now: u64,
}

impl Host for Fake {
    fn get(&mut self, path: &str, _: usize) -> Result<Option<Vec<u8>>, String> {
        let from = if self.newer && path.starts_with("summar") { "newer" } else { "repo" };
        Ok(std::fs::read(format!("{REPO}/{from}/{path}")).ok())
    }

    fn read(&mut self, path: &str) -> Option<Vec<u8>> {
        self.disk.get(path)?.clone()
    }

    fn list(&mut self, folder: &str) -> Option<Vec<String>> {
        self.disk.get(folder).filter(|d| d.is_none())?;
        let inside = self.disk.iter().filter_map(|(p, d)| Some((p.strip_prefix(folder)?.strip_prefix('/')?, d)));
        Some(inside.filter(|(p, _)| !p.contains('/')).map(|(p, d)| format!("{p}{}", if d.is_none() { "/" } else { "" })).collect())
    }

    fn write(&mut self, path: &str, data: &[u8]) -> bool {
        self.disk.insert(path.into(), Some(data.into()));
        true
    }

    fn append(&mut self, path: &str, data: &[u8]) -> Result<(), i64> {
        self.disk.entry(path.into()).or_insert(Some(Vec::new())).as_mut().unwrap().extend(data);
        Ok(())
    }

    fn make_folder(&mut self, path: &str) -> Result<(), i64> {
        self.disk.insert(path.into(), None);
        Ok(())
    }

    fn make_link(&mut self, path: &str, to: &str) -> Result<(), i64> {
        self.append(path, to.as_bytes())
    }

    fn delete(&mut self, path: &str) -> Result<(), i64> {
        self.disk.remove(path).map(|_| ()).ok_or(-2)
    }

    fn say(&mut self, line: &str) {
        self.said = format!("doing {line}");
    }
}

impl Os for Fake {
    fn files(&mut self) -> &mut dyn Host {
        self
    }

    fn start(&mut self, args: &str, own: bool) -> Option<u32> {
        assert!(args.len() <= ARGS);
        self.started.push(args.into());
        if self.slow {
            return Some(self.started.len() as u32);
        }
        let text = std::fs::read_to_string(format!("{REPO}/test.flatpakrepo")).unwrap();
        let (_, keys) = repo::remote(&text).unwrap();
        let words: Vec<_> = args.split(' ').collect();
        let done = match words[..] {
            ["job", "refresh"] => catalogue::refresh(self, &keys),
            ["job", "update"] => repo::update(self, &keys),
            ["job", "install", id, mark] => repo::install(self, &keys, id, Some(mark)),
            ["job", "remove", id] => repo::remove(self, id),
            ["icons", ..] => catalogue::icons(self, &words[1..]),
            ["open" | "run", _] => Ok(()),
            _ => panic!("{args}"),
        };
        if words[0] == "job" {
            assert_eq!(own, words[1] != "refresh");
            let done = done.map_or_else(|e| format!("failed {e}\n100\n"), |()| "done\n100\n".into());
            self.write(JOB, done.as_bytes());
        }
        Some(self.started.len() as u32)
    }

    fn ended(&mut self, _: u32) -> bool {
        !self.slow
    }

    fn time_ms(&mut self) -> u64 {
        self.now += 200;
        self.now
    }
}

fn window() -> Store<Fake> {
    let mut os = Fake::default();
    for f in ["/arcane", "/arcane/flat", "/arcane/flat/app", "/arcane/flat/runtime", "/arcane/menu"] {
        os.make_folder(f).unwrap();
    }
    let mut s = Store::new(os, (900, 580), 0x3a7bd5, "");
    wait(&mut s);
    s
}

fn wait(s: &mut Store<Fake>) {
    for _ in 0..6 {
        s.tick();
    }
    assert!(s.job.is_none() && s.next.is_none());
}

fn press(s: &mut Store<Fake>, a: Action) -> Next {
    let r = s.actions().iter().find(|x| x.0 == a).unwrap_or_else(|| panic!("no {a:?}")).1;
    s.event(Event::Click { x: r.x + 5, y: r.y + 5 })
}

fn says(s: &Store<Fake>, what: &str) -> bool {
    s.page.as_ref().unwrap().lines.iter().any(|l| l.text.contains(what))
}

fn type_in(s: &mut Store<Fake>, text: &str) {
    text.chars().for_each(|c| assert_eq!(s.event(Event::Key(c as u32)), Next::Redraw));
}

fn ids(s: &Store<Fake>) -> Vec<&'static str> {
    s.rows.iter().map(|o| o.id).collect()
}

#[test]
fn finds_shows_and_installs() {
    let mut s = window();
    assert_eq!(ids(&s), [GREEDY, HELLO]);
    assert_eq!(s.os.started, ["job refresh", "icons org.jiro.Hello"]);
    assert_eq!(s.icons[HELLO][24 * 48 + 24], 0xff2a6fb0);
    // Words anywhere in it; those in the name first.
    type_in(&mut s, "says hel");
    assert_eq!(ids(&s), [HELLO]);
    type_in(&mut s, "zz");
    assert!(ids(&s).is_empty() && s.event(Event::Key(key::ENTER)) == Next::Same);
    s.event(Event::Key(key::ESCAPE));
    type_in(&mut s, "HELLO");

    assert_eq!(s.event(Event::Key(key::ENTER)), Next::Redraw);
    for line in ["Once installed, it can:", "- use the network and the internet", "- read your files in documents", "does not give: PulseAudio (it may be silent)", "- <blue>"] {
        assert!(says(&s, line), "{line}");
    }
    // The application and its runtime, whose size was made small.
    assert!(s.page.as_ref().unwrap().size > 5_000);
    press(&mut s, Action::Install);
    assert!(s.job.is_some() && press(&mut s, Action::Install) == Next::Same, "once");
    wait(&mut s);
    assert_eq!((&*s.note, s.page.as_ref().unwrap().size), ("", 0));
    assert!(says(&s, "It can:") && s.os.disk.contains_key("/arcane/menu/org.jiro.Hello"));
    press(&mut s, Action::Open);
    assert_eq!(s.os.started.last().unwrap(), "open org.jiro.Hello");

    // Only what is installed; then removed, asked twice.
    assert_eq!(s.event(Event::Key(key::ESCAPE)), Next::Redraw);
    s.event(Event::Key(key::ESCAPE));
    let mine = s.bar()[1];
    s.click(mine.x + 1, mine.y + 1);
    assert_eq!(ids(&s), [HELLO]);
    let row = s.area();
    s.click(row.x + 20, row.y + 20);
    press(&mut s, Action::Remove);
    assert!(s.job.is_none() && s.mine.len() == 1);
    press(&mut s, Action::Remove);
    wait(&mut s);
    assert!(s.mine.is_empty() && s.rows.is_empty() && !s.os.disk.contains_key("/arcane/menu/org.jiro.Hello"));
    s.event(Event::Key(key::ESCAPE));
    assert_eq!(s.event(Event::Key(key::ESCAPE)), Next::Quit);
}

#[test]
fn updates_all_but_what_asks_for_more() {
    let mut s = window();
    for o in s.offers.clone() {
        s.open(o);
        press(&mut s, Action::Install);
        wait(&mut s);
    }
    assert_eq!((s.mine.len(), s.updates()), (2, 0));
    s.os.newer = true;
    s.start("refresh".into());
    wait(&mut s);
    assert_eq!(s.updates(), 2);
    let all = s.bar()[2];
    s.click(all.x + 1, all.y + 1);
    wait(&mut s);
    assert_eq!((s.updates(), s.note.contains("not updated")), (1, true));
    // Its page says why; to update it there is to agree.
    s.open(s.offers[0]);
    assert!(says(&s, "new version also wants to:") && says(&s, "- read, change and delete all your files"));
    press(&mut s, Action::Update);
    wait(&mut s);
    assert_eq!(s.updates(), 0);
}

#[test]
fn says_how_it_goes() {
    let mut s = window();
    s.open(s.offers[1]);
    s.os.slow = true;
    press(&mut s, Action::Install);
    // The file is of the job before.
    s.tick();
    assert_eq!(s.job.as_ref().unwrap().doing, "");
    s.os.write(JOB, b"doing app/org.jiro.Hello/x86_64/stable: 3 MB to download\n40\n");
    assert_eq!(s.tick(), Next::Redraw);
    let j = s.job.as_ref().unwrap();
    assert_eq!((&*j.doing, j.part), ("org.jiro.Hello: 3 MB to download", 40));
    // Whatever is in it: no panic, and the bar stays in the window.
    for bad in ["", "doing", "doing x\n-7\n", "doing y\n99999999999\n", "\n\n", "doing z\n500"] {
        s.os.write(JOB, bad.as_bytes());
        s.tick();
        assert!((0..=100).contains(&s.job.as_ref().unwrap().part));
    }
    // It was stopped half way.
    s.os.slow = false;
    s.tick();
    assert!(s.note.contains("try again"));
    s.os.slow = true;
    press(&mut s, Action::Install);
    s.os.write(JOB, b"failed app/a.B/x86_64/stable: the disk is full\n100\n");
    s.os.slow = false;
    s.tick();
    assert_eq!(s.note, "a.B: the disk is full");
}

/// The kinds at the left, the popular ones first, and one asked for.
#[test]
fn groups_what_is_offered() {
    let mut s = window();
    let line = |id: &str, kinds: &str| format!("{id}\t{id}\t\t\t\t{kinds}\n");
    let list = ["catalogue 2 x en\n".into(), line("a.b.Chess", "g"), line("org.gimp.GIMP", "iu"), line("app.zen_browser.zen", "n")].concat();
    s.os.write(catalogue::FILE, list.as_bytes());
    s.read_offers();
    assert_eq!(ids(&s), ["app.zen_browser.zen", "org.gimp.GIMP"], "popular, in their order");
    let side = s.side().unwrap();
    let pick = |s: &mut Store<Fake>, i: i32| {
        s.click(side.x + 5, side.y + i * SIDE_ROW + 5);
        ids(s)
    };
    assert_eq!(pick(&mut s, 1).len(), 3);
    assert_eq!(pick(&mut s, 2), ["app.zen_browser.zen"]);
    assert_eq!(pick(&mut s, 4), ["a.b.Chess"]);
    assert_eq!(pick(&mut s, 5), ["org.gimp.GIMP"]);
    assert_eq!(pick(&mut s, 11), ["org.gimp.GIMP"]);
    assert_eq!(pick(&mut s, 0).len(), 2);
    type_in(&mut s, "ches");
    assert_eq!(ids(&s), ["a.b.Chess"], "words are looked for in all");
    assert_eq!(s.click(side.x + 5, side.bottom() - 1), Next::Same);
    s.find.text.clear();
    pick(&mut s, 4);
    let (w, h) = (s.w, s.h);
    s.resize(300, 300);
    assert!(s.side().is_none());
    assert_eq!(s.rows.len(), 3, "all, as no kind shows");
    s.resize(w, h);
    assert_eq!(ids(&s), ["a.b.Chess"]);
    s.resize(300, 300);
    // Started for one: its page, once.
    s.wanted = "app.zen_browser.zen".into();
    s.read_offers();
    assert_eq!(s.page.as_ref().unwrap().offer.id, "app.zen_browser.zen");
    s.page = None;
    s.read_offers();
    assert!(s.page.is_none() && s.wanted.is_empty());
}

/// Every size, with a page or not, and with nothing at all.
#[test]
fn draws_at_any_size() {
    let mut s = window();
    for (w, h) in [(760, 520), (1200, 700), (320, 200), (1, 1), (0, 0), (200, 90)] {
        for page in [false, true] {
            s.page = None;
            if page {
                s.open(s.offers[1]);
            }
            s.resize(w, h);
            let mut px = std::vec![0; (w * h) as usize];
            s.draw(&mut Canvas::new(&mut px, w, h));
            s.event(Event::Wheel(3));
            s.event(Event::Key(key::PAGE_DOWN));
            s.draw(&mut Canvas::new(&mut px, w, h));
        }
    }
    let mut s = Store::new(Fake { slow: true, ..Fake::default() }, (300, 200), 0, "");
    s.draw(&mut Canvas::new(&mut [0; 60000], 300, 200));
    assert!(s.rows.is_empty() && s.event(Event::Key(key::ENTER)) == Next::Same);
}

#[test]
fn text_is_cut_between_words() {
    assert_eq!(wrap("one two three", 7), ["one two", "three"]);
    assert_eq!(wrap("aaaaaaaaa b", 4), ["aaaa", "aaaa", "a b"]);
    assert_eq!(wrap("", 4), [""]);
    assert_eq!(wrap("\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}", 2), ["\u{e9}\u{e9}", "\u{e9}\u{e9}", "\u{e9}"]);
}
