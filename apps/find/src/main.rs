//! find: type a few letters and open a program, a file of the user's or a
//! page of the settings, or read what a sum gives. Super+Space opens it.
//!
//! Tests run on the host:
//! `cd apps && cargo test -p find --target x86_64-unknown-linux-gnu`
#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use jinxed::desktop::{APPS, MORE};
use jinxed::settings::SECTIONS;
use jinxed::taskbar::file_name;
use jui::ui::{self, mac, Picture};
use jui::{key, look, Canvas, Event, Field, List, Next, Rect, CELL_H};
use lang::{t, tr};

// What a file is and what opens it, as in `files`; sums, as in `calc`.
#[allow(dead_code)]
#[path = "../../files/src/kinds.rs"]
mod kinds;
#[allow(dead_code)]
#[path = "../../calc/src/num.rs"]
mod num;
#[path = "../../calc/src/sum.rs"]
mod sum;

use kinds::{Kind, HOME};

#[cfg(not(test))]
jrt::entry!(main);

const FIELD_H: i32 = 40;
const PAD: i32 = 10;
const ROW_H: i32 = 32;
const ICON: usize = 22;
const MENU: &str = "/arcane/menu";
/// The most rows shown for what is typed.
const MOST: usize = 50;
/// shortcut: the names of the first 20000 files are looked at, on each
/// opening again; keep an index if a home has more.
const FILES: usize = 20_000;
/// Folders read in one tick, so that typing goes on meanwhile.
const FOLDERS: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
enum What {
    /// For `jrt::sys::open_item`.
    Show(String),
    File(String, bool),
    Sum,
}

#[derive(Clone, Debug)]
struct Thing {
    what: What,
    name: String,
    /// `name` in small letters, and the English one if it is another.
    low: String,
    other: String,
}

impl Thing {
    fn new(what: What, name: &str, other: &str) -> Thing {
        Thing { what, name: String::from(name), low: name.to_lowercase(), other: other.to_lowercase() }
    }

    /// How well `typed` fits: 0 the best, at the start of the name.
    fn fits(&self, typed: &str) -> Option<usize> {
        let one = |name: &str| {
            let at = name.find(typed)?;
            Some(if at == 0 { 0 } else if name[..at].ends_with(|c: char| !c.is_alphanumeric()) { 1 } else { 2 })
        };
        one(&self.low).into_iter().chain(one(&self.other)).min()
    }

    fn kind(&self) -> &'static str {
        match &self.what {
            What::Show(s) if s.starts_with("settings/") => t!("settings"),
            What::Show(_) => t!("program"),
            What::File(p, folder) => Kind::of(p, *folder).name(),
            What::Sum => t!("enter copies it"),
        }
    }

    fn icon(&self) -> &'static str {
        match &self.what {
            What::Show(s) if s.starts_with("settings/") => "settings",
            What::Show(s) => {
                let own = APPS.iter().map(|a| a.0).chain(MORE.map(|m| m.0)).map(file_name);
                own.into_iter().find(|n| n == s).unwrap_or("app")
            }
            What::File(p, folder) => {
                let kind = Kind::of(p, *folder);
                kinds::ICONS.iter().find(|i| i.0 == kind).map_or("other", |i| i.1)
            }
            What::Sum => "calc",
        }
    }
}

/// arcane, as the tests stand in for it.
trait Os {
    /// The names in a folder, a `/` after a folder's.
    fn list(&mut self, folder: &str) -> Vec<String>;
    /// The start of a file.
    fn start(&mut self, path: &str) -> Vec<u8>;
    fn show(&mut self, what: &str) -> bool;
    fn launch(&mut self, program: &str, args: &str) -> bool;
    fn copy(&mut self, text: &str) -> bool;
}

#[cfg_attr(test, allow(dead_code))]
struct Jinxed;

impl Os for Jinxed {
    fn list(&mut self, folder: &str) -> Vec<String> {
        jrt::sys::list(folder).unwrap_or_default()
    }
    fn start(&mut self, path: &str) -> Vec<u8> {
        jrt::sys::read_at(path, 0, 2048).unwrap_or_default()
    }
    fn show(&mut self, what: &str) -> bool {
        jrt::sys::open_item(what)
    }
    fn launch(&mut self, program: &str, args: &str) -> bool {
        jrt::sys::launch(program, args).is_some()
    }
    fn copy(&mut self, text: &str) -> bool {
        jrt::sys::clip_set(text)
    }
}

struct Find<O> {
    os: O,
    w: i32,
    h: i32,
    accent: u32,
    field: Field,
    /// Programs and pages first, then the files found so far.
    all: Vec<Thing>,
    /// Folders still to read.
    folders: Vec<String>,
    files: usize,
    found: Vec<Thing>,
    list: List,
    icons: Vec<(&'static str, Option<Picture>)>,
    /// What was chosen could not be opened.
    failed: bool,
}

impl<O: Os> Find<O> {
    fn new(mut os: O, w: i32, h: i32, accent: u32) -> Find<O> {
        let mut all = Vec::new();
        for (item, name) in APPS.iter().map(|a| (a.0, a.1)).chain(MORE) {
            all.push(Thing::new(What::Show(String::from(file_name(item))), tr(name), name));
        }
        for entry in os.list(MENU) {
            let text = os.start(&format!("{MENU}/{entry}"));
            let text = String::from_utf8_lossy(&text);
            if let Some(name) = text.lines().find_map(|l| l.strip_prefix("name ")) {
                all.push(Thing::new(What::Show(entry.clone()), name, &entry));
            }
        }
        for (i, (_, name, _)) in SECTIONS.iter().enumerate() {
            all.push(Thing::new(What::Show(format!("settings/{i}")), tr(name), name));
        }
        let folders = Vec::from([String::from(HOME)]);
        let (field, found, icons) = (Field::new(""), Vec::new(), Vec::new());
        Find { os, w, h, accent, field, all, folders, files: 0, found, list: List::new(ROW_H), icons, failed: false }
    }

    fn area(&self) -> Rect {
        Rect::new(PAD, PAD + FIELD_H + 8, self.w - 2 * PAD, self.h - 2 * PAD - FIELD_H - 8)
    }

    fn look(&mut self) {
        let typed = self.field.text.trim().to_lowercase();
        self.found.clear();
        self.failed = false;
        if typed.is_empty() {
            return;
        }
        let nice: String = typed.chars().map(sum::nice).collect();
        if let Some(Ok(v)) = sum::value(&nice, num::ZERO, true) {
            let v = v.show(lang::point());
            // A number alone is no sum, nor is a word that has a value (e).
            if v != typed && typed.contains(|c: char| c.is_ascii_digit()) {
                self.found.push(Thing::new(What::Sum, &v, ""));
            }
        }
        let mut fit: Vec<(usize, usize)> = self.all.iter().enumerate().filter_map(|(i, t)| Some((t.fits(&typed)?, i))).collect();
        fit.sort();
        self.found.extend(fit.iter().take(MOST).map(|f| self.all[f.1].clone()));
        self.list.choose(self.list.at.min(self.found.len().saturating_sub(1)), self.found.len(), Rect::new(PAD, 0, self.w, self.area().h));
        for t in &self.found {
            let name = t.icon();
            if ui::glass() && !self.icons.iter().any(|i| i.0 == name) {
                self.icons.push((name, Picture::load(name, &[ICON]).and_then(|mut v| v.pop())));
            }
        }
    }

    /// Opens the chosen one; the window goes then.
    fn open(&mut self) -> Next {
        let Some(t) = self.found.get(self.list.at) else { return Next::Same };
        let done = match &t.what {
            What::Show(what) => self.os.show(what),
            What::Sum => self.os.copy(&t.name),
            What::File(path, folder) => {
                let mut kind = Kind::of(path, *folder);
                if kind == Kind::Other && kinds::is_text(&self.os.start(path)) {
                    kind = Kind::Text;
                }
                match kind.opener() {
                    Some(program) => {
                        let (program, args) = kinds::started(program, path);
                        self.os.launch(&program, &args)
                    }
                    // The folder it is in: files knows what else to do.
                    None => {
                        let folder = if *folder { path } else { path.rsplit_once('/').map_or(HOME, |p| p.0) };
                        self.os.launch(&kinds::program_path("files"), folder)
                    }
                }
            }
        };
        if done {
            return Next::Quit;
        }
        self.failed = true;
        Next::Redraw
    }
}

impl<O: Os> jui::App for Find<O> {
    fn event(&mut self, e: Event) -> Next {
        let (n, area) = (self.found.len(), self.area());
        match e {
            Event::Key(key::ESCAPE) => return Next::Quit,
            Event::Key(key::ENTER) => return self.open(),
            Event::Key(k @ (key::UP | key::DOWN)) if self.list.key(k, n, area) => {}
            Event::Key(k) if self.field.key(k) => {
                self.list.at = 0;
                self.look();
            }
            Event::Click { x, y } if area.contains(x, y) => {
                if let Some((at, _)) = self.list.click(x, y, 0, n, area) {
                    self.list.at = at;
                    return self.open();
                }
            }
            Event::Click { x, .. } => self.field.click(x, Rect::new(PAD, PAD, self.w - 2 * PAD, FIELD_H)),
            Event::Wheel(by) => self.list.wheel(by as i32, n, area),
            _ => return Next::Same,
        }
        Next::Redraw
    }

    fn tick(&mut self) -> Next {
        for _ in 0..FOLDERS {
            let Some(folder) = self.folders.pop() else { return Next::Same };
            for name in self.os.list(&folder) {
                // Hidden ones are programs' own.
                if name.starts_with('.') || self.files == FILES {
                    continue;
                }
                let bare = name.trim_end_matches('/');
                let path = format!("{folder}/{bare}");
                self.files += 1;
                self.all.push(Thing::new(What::File(path.clone(), bare != name), bare, ""));
                if bare != name {
                    self.folders.push(path);
                }
            }
        }
        // What came fits what is typed perhaps.
        self.look();
        Next::Redraw
    }

    fn resize(&mut self, w: i32, h: i32) {
        (self.w, self.h) = (w, h);
    }

    fn draw(&mut self, c: &mut Canvas) {
        let glass = ui::glass();
        let (text, dim) = if glass { (mac::TEXT, mac::DIM) } else { (look::TEXT, look::DIM) };
        c.fill(c.bounds(), if glass { ui::CLEAR } else { look::PANEL });
        self.field.draw(c, Rect::new(PAD, PAD, self.w - 2 * PAD, FIELD_H), true, self.accent);
        let area = self.area();
        let says = match (self.field.text.trim().is_empty(), self.failed) {
            (_, true) => t!("this cannot be opened"),
            (true, _) => t!("programs, files, settings, or a sum"),
            _ if self.found.is_empty() && self.folders.is_empty() => t!("nothing has that name"),
            _ => "",
        };
        if !says.is_empty() {
            ui::words(c, area.x + 6, area.y + 6, says, dim);
            return;
        }
        for (i, r) in self.list.rows(self.found.len(), area) {
            let t = &self.found[i];
            let chosen = i == self.list.at;
            let (mut name, mut kind) = (text, dim);
            if chosen && glass {
                c.fill(r, self.accent);
                (name, kind) = (mac::on(self.accent), mac::on(self.accent));
            } else if chosen {
                c.fill(r, self.accent);
                (name, kind) = (look::PANEL, look::PANEL);
            }
            let mut x = r.x + 10;
            if let Some(p) = self.icons.iter().find(|p| p.0 == t.icon()).and_then(|p| p.1.as_ref()) {
                p.draw(c, x, r.y + (ROW_H - ICON as i32) / 2);
                x += ICON as i32 + 10;
            }
            let y = r.y + (ROW_H - CELL_H) / 2;
            // Where a file is, if not at home itself.
            let place = match &t.what {
                What::File(p, _) => p[HOME.len()..].trim_start_matches('/').rsplit_once('/').map_or("", |p| p.0),
                _ => "",
            };
            let right = r.right() - 10;
            let label = t.kind();
            ui::words(c, right - ui::width(label), y, label, kind);
            let shown = if t.what == What::Sum { format!("= {}", t.name) } else { t.name.clone() };
            let shown = ui::fit(&shown, right - ui::width(label) - 20 - x);
            // Names of programs and pages are words of arcane's own.
            if matches!(t.what, What::Show(_)) {
                ui::words(c, x, y, &shown, name);
            } else {
                ui::text(c, x, y, &shown, name);
            }
            let after = x + ui::width(&shown) + 14;
            let room = right - ui::width(label) - 20 - after;
            if room > 60 {
                ui::text(c, after, y, &ui::fit(place, room), kind);
            }
        }
    }
}

#[cfg_attr(test, allow(dead_code))]
fn main(_: &str) -> i64 {
    jui::run("find", 600, 420, |w, h, accent| Find::new(Jinxed, w, h, accent))
}

#[cfg(test)]
mod tests {
    use super::*;
    use jui::App;

    #[derive(Default)]
    struct Fake(Vec<String>);

    impl Os for Fake {
        fn list(&mut self, folder: &str) -> Vec<String> {
            let names: &[&str] = match folder {
                HOME => &["documents/", ".games/", "notes.txt", "README"],
                "/arcane/home/documents" => &["Budget notes.ods", "song.wav"],
                "/arcane/home/.games" => &["notes-of-games"],
                MENU => &["org.gimp.GIMP"],
                _ => &[],
            };
            names.iter().map(|n| String::from(*n)).collect()
        }
        fn start(&mut self, path: &str) -> Vec<u8> {
            Vec::from(if path.starts_with(MENU) { &b"run flat\nname Gimp\n"[..] } else { b"words" })
        }
        fn show(&mut self, what: &str) -> bool {
            self.0.push(format!("show {what}"));
            true
        }
        fn launch(&mut self, program: &str, args: &str) -> bool {
            self.0.push(format!("{program} {args}"));
            true
        }
        fn copy(&mut self, text: &str) -> bool {
            self.0.push(format!("copy {text}"));
            true
        }
    }

    /// What is found for `typed`, and what Enter does then.
    fn find(typed: &str) -> (Vec<String>, Option<String>) {
        let mut f = Find::new(Fake::default(), 600, 420, 0);
        for _ in 0..3 {
            f.tick();
        }
        for c in typed.chars() {
            f.event(Event::Key(c as u32));
        }
        f.event(Event::Key(key::ENTER));
        (f.found.iter().map(|t| t.name.clone()).collect(), f.os.0.pop())
    }

    #[test]
    fn names_and_sums() {
        let did = |s: &str| Some(String::from(s));
        assert_eq!(find("NOTES"), (Vec::from(["notes.txt".into(), "Budget notes.ods".into()]), did("/arcane/system/programs/edit.jx /arcane/home/notes.txt")));
        assert_eq!(find("budget").1, did("/arcane/system/programs/edit.jx /arcane/home/documents/Budget notes.ods"), "the fake's are all text");
        assert_eq!(find("song").1, did("/arcane/system/programs/music.jx /arcane/home/documents/song.wav"));
        assert_eq!(find("documents").1, did("/arcane/system/programs/files.jx /arcane/home/documents"));
        assert_eq!(find("gim").1, did("show org.gimp.GIMP"));
        assert_eq!(find("zen").1, did("show browser"), "nothing hidden");
        assert_eq!(find("display").1, did("show settings/2"));
        assert_eq!(find("2*(3+4)"), (Vec::from(["14".into()]), did("copy 14")));
        for none in ["", "42", "e", "1/0", "zzz"] {
            assert!(!find(none).1.is_some_and(|d| d.starts_with("copy")), "{none}");
        }
        assert_eq!(find("zzz"), (Vec::new(), None));
    }

    #[test]
    fn it_draws_at_any_size() {
        for (w, h) in [(600, 420), (200, 100)] {
            let mut f = Find::new(Fake::default(), w, h, 0);
            f.tick();
            f.event(Event::Key('o' as u32));
            let mut px = std::vec![0; (w * h) as usize];
            f.draw(&mut Canvas::new(&mut px, w, h));
            assert!(px.iter().any(|&p| p == look::TEXT));
        }
    }
}
