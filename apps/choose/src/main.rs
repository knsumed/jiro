//! choose: the window where the user chooses a file for another program
//! (`flat` starts it for the applications it runs).
//!
//! `run choose FILE`: FILE says what is wanted, a line for each: `open`,
//! `save`, `folder` or `link`; who asks; what for, in its own words; the
//! folder to start in, or the link; a new file's name. The path chosen takes
//! its place; FILE is empty if the user did not want to choose. A link is
//! opened in tabi if they say so.
//!
//! Only the user's own files are offered: jinxed gives no others.
//!
//! Tests run on the host:
//! `cd apps && cargo test -p choose --target x86_64-unknown-linux-gnu`
#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use jui::{button, key, look, ui, Button, Canvas, Event, Field, List, Next, Rect, CELL_H, CELL_W};

#[cfg(not(test))]
jrt::entry!(main);

const HOME: &str = "/arcane/home";
const STICKS: &str = "/arcane/usb";
/// The two are in it; nothing else in it is shown.
const TOP: &str = "/arcane";
#[cfg_attr(test, allow(dead_code))]
const TABI: &str = "/arcane/system/programs/tabi.jx";
const ROW: i32 = CELL_H + 8;
const PAD: i32 = 10;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Want {
    Open,
    Save,
    Folder,
    Link,
}

/// arcane as the window sees it (the tests have their own).
trait Os {
    /// The names in a folder, a `/` after a folder's.
    fn list(&mut self, folder: &str) -> Option<Vec<String>>;
    fn answer(&mut self, path: &str);
    /// Is the question still there?
    fn asked(&mut self) -> bool;
    /// Opens a link; false if it could not.
    fn open_link(&mut self, link: &str) -> bool;
    fn time_ms(&mut self) -> u64;
}

struct Choose<O: Os> {
    os: O,
    want: Want,
    /// Who asks, and what for.
    who: String,
    /// The folder shown; the link.
    folder: String,
    names: Vec<String>,
    /// Those not shown too: a new file must not fall on one.
    all: Vec<String>,
    list: List,
    /// The name to save under.
    name: Field,
    /// Shown under the list.
    note: String,
    /// The path the user was told is there already.
    warned: String,
    /// Looks for the question now and then.
    ticks: u32,
    w: i32,
    h: i32,
    accent: u32,
}

fn joined(folder: &str, name: &str) -> String {
    format!("{}/{}", folder.trim_end_matches('/'), name.trim_end_matches('/'))
}

impl<O: Os> Choose<O> {
    fn new(os: O, Asked { want, who, title, at, name }: Asked, (w, h): (i32, i32), accent: u32) -> Self {
        let (list, name) = (List::new(ROW), Field::renaming(name, false));
        let who = if title.is_empty() { who.into() } else { format!("{who}: {title}") };
        let mut c = Choose { os, ticks: 0, want, who, folder: at.into(), names: Vec::new(), all: Vec::new(), list, name, note: String::new(), warned: String::new(), w, h, accent };
        // A program cannot lead the user to what is hidden.
        if want != Want::Link && (at.contains("/.") || !c.go(at)) {
            c.go(HOME);
        }
        c
    }

    /// Shows `folder`; false if it is none.
    fn go(&mut self, folder: &str) -> bool {
        let folder = if folder == "/" { TOP } else { folder.trim_end_matches('/') };
        let inside = |top: &str| folder.strip_prefix(top).is_some_and(|r| r.is_empty() || r.starts_with('/'));
        if folder != TOP && !inside(HOME) && !inside(STICKS) {
            return false;
        }
        let Some(all) = self.os.list(folder) else { return false };
        let mut names = all.clone();
        names.retain(|n| !n.starts_with('.') && (n.ends_with('/') || self.want != Want::Folder));
        if folder == TOP {
            names.retain(|n| n == "home/" || n == "usb/");
        }
        names.sort_by_key(|n| (!n.ends_with('/'), n.to_lowercase()));
        if folder != TOP {
            names.insert(0, "../".into());
        }
        (self.folder, self.names, self.all, self.list) = (folder.into(), names, all, List::new(ROW));
        self.note.clear();
        true
    }

    fn area(&self) -> Rect {
        let top = PAD + 2 * ROW;
        Rect::new(PAD, top, self.w - 2 * PAD, self.h - top - 3 * PAD - 2 * (ROW + 6))
    }

    fn field(&self) -> Rect {
        Rect::new(PAD, self.area().bottom() + PAD, self.w - 2 * PAD, ROW + 6)
    }

    /// The one that chooses, then Cancel.
    fn buttons(&self) -> [Rect; 2] {
        let y = self.field().bottom() + PAD;
        [Rect::new(self.w - PAD - 110, y, 110, ROW + 6), Rect::new(self.w - 2 * PAD - 220, y, 110, ROW + 6)]
    }

    fn enter(&mut self, name: &str) -> Next {
        let to = if name == "../" {
            self.folder.rsplit_once('/').map_or(TOP, |(up, _)| if up.is_empty() { TOP } else { up }).into()
        } else {
            joined(&self.folder, name)
        };
        if !self.go(&to) {
            self.note = "this folder cannot be opened".into();
        }
        Next::Redraw
    }

    /// The row chosen was opened: a double click, or Enter.
    fn open_row(&mut self) -> Next {
        match self.names.get(self.list.at).cloned() {
            Some(n) if n.ends_with('/') => self.enter(&n),
            Some(_) => self.done(),
            None => Next::Same,
        }
    }

    /// The main button.
    fn done(&mut self) -> Next {
        let row = self.names.get(self.list.at).cloned().unwrap_or_default();
        let path = match self.want {
            Want::Folder => match row.as_str() {
                "" | "../" => self.folder.clone(),
                r => joined(&self.folder, r),
            },
            Want::Open if row.is_empty() || row.ends_with('/') => return if row.is_empty() { Next::Same } else { self.enter(&row) },
            Want::Open => joined(&self.folder, &row),
            Want::Link => {
                let ok = self.os.open_link(&self.folder);
                self.os.answer(if ok { &self.folder } else { "" });
                return Next::Quit;
            }
            Want::Save if self.folder == TOP => {
                self.note = "open a folder first".into();
                return Next::Redraw;
            }
            Want::Save => {
                let name = self.name.text.trim();
                if name.is_empty() || name == "." || name == ".." || name.contains('/') {
                    self.note = "give the file a name, without /".into();
                    return Next::Redraw;
                }
                let path = joined(&self.folder, name);
                // On a stick, "A" and "a" are the same file.
                let same = |n: &str| n == name || (path.starts_with(STICKS) && n.to_lowercase() == name.to_lowercase());
                if self.all.iter().any(|n| n.strip_suffix('/').is_some_and(same)) {
                    self.note = format!("{name} is a folder");
                    return Next::Redraw;
                }
                if self.all.iter().any(|n| same(n)) && self.warned != path {
                    self.note = format!("{name} is there already: Save again to replace it");
                    self.warned = path;
                    return Next::Redraw;
                }
                path
            }
        };
        self.os.answer(&path);
        Next::Quit
    }

    fn cancel(&mut self) -> Next {
        self.os.answer("");
        Next::Quit
    }

    fn chosen(&mut self) {
        if let (Want::Save, Some(n)) = (self.want, self.names.get(self.list.at).filter(|n| !n.ends_with('/'))) {
            self.name = Field::new(n);
        }
    }
}

impl<O: Os> jui::App for Choose<O> {
    fn event(&mut self, e: Event) -> Next {
        let (area, count) = (self.area(), self.names.len());
        match e {
            // Nothing to choose in: only the buttons.
            Event::Key(k) if self.want == Want::Link && ![key::ENTER, key::ESCAPE].contains(&k) => Next::Same,
            Event::Close | Event::Key(key::ESCAPE) => self.cancel(),
            // Where a name is typed, Enter is for it.
            Event::Key(key::ENTER) if matches!(self.want, Want::Save | Want::Link) => self.done(),
            Event::Key(key::ENTER) => self.open_row(),
            Event::Key(key::BACKSPACE) if self.want != Want::Save => self.enter("../"),
            Event::Key(k @ (key::UP | key::DOWN | key::PAGE_UP | key::PAGE_DOWN)) => {
                self.list.key(k, count, area);
                self.chosen();
                Next::Redraw
            }
            Event::Key(k) if self.want == Want::Save && self.name.key(k) => Next::Redraw,
            Event::Wheel(n) => {
                self.list.wheel(n, count, area);
                Next::Redraw
            }
            Event::Click { x, y } => {
                let [main, cancel] = self.buttons();
                if main.contains(x, y) {
                    return self.done();
                }
                if cancel.contains(x, y) {
                    return self.cancel();
                }
                let now = self.os.time_ms();
                match self.list.click(x, y, now, count, area) {
                    Some((_, true)) => self.open_row(),
                    Some(_) => {
                        self.chosen();
                        Next::Redraw
                    }
                    None => Next::Same,
                }
            }
            _ => Next::Same,
        }
    }

    /// Nobody asks any more (the application ended, or changed its mind).
    fn tick(&mut self) -> Next {
        self.ticks = (self.ticks + 1) % 50;
        if self.ticks == 0 && !self.os.asked() { Next::Quit } else { Next::Same }
    }

    fn resize(&mut self, w: i32, h: i32) {
        (self.w, self.h) = (w, h);
    }

    fn draw(&mut self, c: &mut Canvas) {
        let glass = ui::glass();
        c.fill(c.bounds(), if glass { ui::CLEAR } else { look::PANEL });
        ui::text(c, PAD, PAD, &ui::fit(&self.who, self.w - 2 * PAD), look::TEXT);
        let area = self.area();
        if glass {
            ui::round(c, area, 9, ui::mac::FIELD, 150);
        } else {
            c.fill(area, look::BG);
        }
        if self.want == Want::Link {
            // All of it: its end may matter.
            let wide = ((area.w - 2 * PAD) / CELL_W).max(1) as usize;
            for (i, line) in self.folder.as_bytes().chunks(wide).enumerate() {
                let line = core::str::from_utf8(line).unwrap_or("?");
                c.text(area.x + PAD, area.y + PAD + i as i32 * ROW, line, look::TEXT, 1, false);
            }
        } else {
            ui::text(c, PAD, PAD + ROW, &ui::fit_left(&self.folder, self.w - 2 * PAD), look::DIM);
        }
        for (i, r) in self.list.rows(self.names.len(), area) {
            if r.bottom() > area.bottom() {
                break;
            }
            let on = i == self.list.at;
            if on && glass {
                ui::round(c, Rect::new(r.x + 4, r.y, r.w - 8, r.h), 6, ui::mac::deep(self.accent), 255);
            } else if on {
                c.fill(r, look::BUTTON);
                c.fill(Rect::new(r.x, r.y, 3, r.h), self.accent);
            }
            let name = &self.names[i];
            let colour = if name.ends_with('/') && !(on && glass) { self.accent } else { look::TEXT };
            ui::text(c, r.x + PAD, r.y + 4, &ui::fit(name, r.w - 2 * PAD), colour);
        }
        self.list.scrollbar(c, self.names.len(), area);
        if !glass {
            c.frame(area, look::DARK_LINE);
        }
        let field = self.field();
        if self.want == Want::Save {
            self.name.draw(c, field, true, self.accent);
        }
        let [main, cancel] = self.buttons();
        let label = match self.want {
            Want::Open | Want::Link => "Open",
            Want::Save => "Save",
            Want::Folder => "Choose",
        };
        button(c, main, label, Button::Main, self.accent);
        button(c, cancel, "Cancel", Button::Plain, self.accent);
        ui::words(c, PAD, main.y + 7, &ui::fit(&self.note, cancel.x - 2 * PAD), look::DIM);
    }
}

#[cfg_attr(test, allow(dead_code))]
struct Jinxed {
    file: String,
}

impl Os for Jinxed {
    fn list(&mut self, folder: &str) -> Option<Vec<String>> {
        jrt::sys::list(folder)
    }

    fn answer(&mut self, path: &str) {
        if self.asked() {
            jrt::sys::write_file(&self.file, path.as_bytes());
        }
    }

    fn asked(&mut self) -> bool {
        jrt::sys::file_size(&self.file).is_some()
    }

    fn open_link(&mut self, link: &str) -> bool {
        jrt::sys::launch(TABI, link).is_some()
    }

    fn time_ms(&mut self) -> u64 {
        jrt::sys::time_ms()
    }
}

/// What the file asks for.
#[derive(Clone, Copy)]
struct Asked<'a> {
    want: Want,
    who: &'a str,
    title: &'a str,
    at: &'a str,
    name: &'a str,
}

fn asked(text: &str) -> Option<Asked<'_>> {
    let mut l = text.lines();
    let want = match l.next()? {
        "open" => Want::Open,
        "save" => Want::Save,
        "folder" => Want::Folder,
        "link" => Want::Link,
        _ => return None,
    };
    Some(Asked { want, who: l.next()?, title: l.next()?, at: l.next()?, name: l.next().unwrap_or("") })
}

#[cfg_attr(test, allow(dead_code))]
fn main(file: &str) -> i64 {
    let file = String::from(file.trim());
    let mut b = Vec::new();
    jrt::sys::read_file(&file, &mut b);
    let text = String::from_utf8(b).unwrap_or_default();
    let Some(asked) = asked(&text) else {
        jrt::println!("choose: other programs start it, to ask for a file");
        return 1;
    };
    // arcane's words: the program's are inside, after its name.
    let title = match asked.want {
        Want::Open => "open a file",
        Want::Save => "save a file",
        Want::Folder => "choose a folder",
        Want::Link => "open a link",
    };
    jui::run(title, 640, 440, |w, h, accent| Choose::new(Jinxed { file }, asked, (w, h), accent))
}

#[cfg(test)]
mod tests {
    use super::*;
    use jui::App;

    #[derive(Default)]
    struct Fake {
        said: Option<String>,
        opened: Option<String>,
        gone: bool,
    }

    impl Os for Fake {
        fn list(&mut self, folder: &str) -> Option<Vec<String>> {
            let names: &[&str] = match folder {
                "/arcane" => &["flat/", "home/", "system/", "usb/"],
                "/arcane/home" => &["b.txt", ".x", "A.txt", "docs/"],
                "/arcane/usb" | "/arcane/usb/usb0" => &["NOTES.TXT", "usb0/"],
                "/arcane/flat" | "/arcane/home/.tabi" => &["app/"],
                "/arcane/home/docs" => &[],
                _ => return None,
            };
            Some(names.iter().map(|n| String::from(*n)).collect())
        }

        fn answer(&mut self, path: &str) {
            self.said = Some(path.into());
        }

        fn open_link(&mut self, link: &str) -> bool {
            self.opened = Some(link.into());
            true
        }

        fn asked(&mut self) -> bool {
            !self.gone
        }

        fn time_ms(&mut self) -> u64 {
            0
        }
    }

    fn window(want: Want, at: &str, name: &str) -> Choose<Fake> {
        Choose::new(Fake::default(), Asked { want, who: "org.x", title: "Pick", at, name }, (640, 440), 0)
    }

    fn keys(c: &mut Choose<Fake>, keys: &[u32]) -> Next {
        keys.iter().map(|k| c.event(Event::Key(*k))).last().unwrap()
    }

    #[test]
    fn opens_a_file_or_a_folder() {
        let mut c = window(Want::Open, "/nowhere", "");
        assert_eq!(c.names, ["../", "docs/", "A.txt", "b.txt"]);
        keys(&mut c, &[key::DOWN, key::ENTER]);
        assert_eq!((&*c.folder, c.names.len()), ("/arcane/home/docs", 1));
        keys(&mut c, &[key::BACKSPACE, key::BACKSPACE]);
        assert_eq!((&*c.folder, &c.names[..]), ("/arcane", &["home/".into(), "usb/".into()][..]));
        // A folder that cannot be read: it says so, and stays.
        c.enter("gone/");
        assert_eq!((&*c.folder, c.note.is_empty()), ("/arcane", false));
        assert_eq!(keys(&mut c, &[key::ENTER, key::DOWN, key::DOWN, key::ENTER]), Next::Quit);
        assert_eq!(c.os.said.as_deref(), Some("/arcane/home/A.txt"));
        let mut c = window(Want::Folder, "/arcane/home/", "");
        assert_eq!(c.names, ["../", "docs/"]);
        c.event(Event::Key(key::DOWN));
        assert_eq!(c.done(), Next::Quit);
        assert_eq!(c.os.said.as_deref(), Some("/arcane/home/docs"));
    }

    #[test]
    fn only_the_users_files() {
        assert_eq!(window(Want::Open, "", "").who, "org.x: Pick");
        for at in ["/arcane/flat", "/arcane/home/.tabi", "/arcane/home/../flat", "/", ""] {
            let c = window(Want::Folder, at, "");
            assert!(c.folder == HOME || c.folder == TOP, "{at}");
        }
        assert!(!window(Want::Open, "", "").go("/arcane/system"));
        // On a stick, in any case; and what is hidden.
        for (at, name) in [("/arcane/usb/usb0", "notes.txt"), (HOME, ".x")] {
            let mut c = window(Want::Save, at, name);
            assert_eq!((c.done(), c.note.contains("already")), (Next::Redraw, true));
        }
        assert_eq!(window(Want::Save, TOP, "x").done(), Next::Redraw);
    }

    #[test]
    fn a_link_opens_if_they_say_so() {
        let mut c = window(Want::Link, "https://a.b/", "");
        assert_eq!(keys(&mut c, &[key::DOWN, key::BACKSPACE, 'a' as u32]), Next::Same);
        assert_eq!(keys(&mut c, &[key::ESCAPE]), Next::Quit);
        assert_eq!((c.os.said.as_deref(), &c.os.opened), (Some(""), &None));
        let mut c = window(Want::Link, "https://a.b/", "");
        assert_eq!(keys(&mut c, &[key::ENTER]), Next::Quit);
        assert_eq!(c.os.opened.as_deref(), Some("https://a.b/"));
        // Nobody asks any more.
        let mut c = window(Want::Link, "https://a.b/", "");
        assert!((0..100).all(|_| c.tick() == Next::Same));
        c.os.gone = true;
        assert!((0..100).any(|_| c.tick() == Next::Quit));
    }

    #[test]
    fn saves_under_a_name() {
        let mut c = window(Want::Save, "", "b.txt");
        assert_eq!(c.event(Event::Key(key::ENTER)), Next::Redraw);
        assert!(c.note.contains("already") && c.os.said.is_none());
        // Another name has to be told of again.
        keys(&mut c, &['c' as u32]);
        assert_eq!(c.name.text, "c.txt");
        assert_eq!(c.event(Event::Key(key::ENTER)), Next::Quit);
        assert_eq!(c.os.said.as_deref(), Some("/arcane/home/c.txt"));
        for bad in ["", "a/b", "..", "docs"] {
            let mut c = window(Want::Save, "", bad);
            assert_eq!(c.done(), Next::Redraw, "{bad}");
            assert!(c.os.said.is_none());
        }
        let mut c = window(Want::Save, "", "x");
        assert_eq!(c.event(Event::Key(key::ESCAPE)), Next::Quit);
        assert_eq!(c.os.said.as_deref(), Some(""));
    }
}
