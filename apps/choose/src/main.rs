//! choose: the window where the user chooses a file for another program, or
//! says yes to what it asks (`flat` and `desk` start it for Linux programs).
//!
//! `run choose FILE`: FILE says what is wanted, a line for each: `open`,
//! `several` (files), `save`, `folder`, `link`, `file` (to open), `where`
//! (its folder, to show) or `picture` (of the screen); who asks; what for,
//! in its own words; the folder to start in, the link or the file; a new
//! file's name. Then a line for each kind of files offered: its name and its
//! patterns, tabs between them. The path chosen takes its place, or a line
//! for each; FILE is empty if the user did not want to. A link or a file is
//! opened in what opens it if they say so.
//!
//! It comes up by itself, maybe under the user's hands: where nothing but a
//! yes is wanted, Enter is Cancel until Tab goes to the other button (and
//! jinxed keeps Enter and clicks from it for a moment: `desktop::Front`).
//!
//! Only the user's own files are offered: jinxed gives no others.
//!
//! Tests run on the host:
//! `cd apps && cargo test -p choose --target x86_64-unknown-linux-gnu`
#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

extern crate alloc;

// What opens a file is the same everywhere.
#[path = "../../files/src/kinds.rs"]
#[allow(dead_code)]
mod kinds;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use lang::{t, text};

use jinxed::jsh::text::fits;

use jui::{button, key, look, ui, Button, Canvas, Event, Field, List, Next, Rect, CELL_H, CELL_W};

#[cfg(not(test))]
jrt::entry!(main);

const HOME: &str = "/arcane/home";
const STICKS: &str = "/arcane/usb";
/// The two are in it; nothing else in it is shown.
const TOP: &str = "/arcane";
const ROW: i32 = CELL_H + 8;
/// Where names start after the box that marks them.
const BOX: i32 = 30;
const PAD: i32 = 10;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Want {
    Open,
    Several,
    Save,
    Folder,
    Link,
    File,
    Where,
    Picture,
}

impl Want {
    /// Only a yes is wanted.
    fn asks(self) -> bool {
        matches!(self, Want::Link | Want::File | Want::Where | Want::Picture)
    }
}

/// arcane as the window sees it (the tests have their own).
trait Os {
    /// The names in a folder, a `/` after a folder's.
    fn list(&mut self, folder: &str) -> Option<Vec<String>>;
    fn answer(&mut self, path: &str);
    /// Yes to a picture: said by how choose ends, not in the file, which
    /// the program that asks may write.
    fn agree(&mut self);
    /// Is the question still there?
    fn asked(&mut self) -> bool;
    /// Starts one of arcane's programs; false if it could not.
    fn open(&mut self, program: &str, with: &str) -> bool;
    fn time_ms(&mut self) -> u64;
}

struct Choose<O: Os> {
    os: O,
    want: Want,
    /// Who asks, and what for.
    who: String,
    /// The folder shown; the link, or the file.
    folder: String,
    /// The paths marked, to be opened together.
    marked: Vec<String>,
    /// Kinds of files, and the one shown.
    filters: Vec<(String, Vec<String>)>,
    filter: usize,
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
    /// Enter is for the main button, and not for Cancel.
    main: bool,
    /// The glass look's: a row's icon by its kind.
    icons: Vec<(kinds::Kind, ui::Picture)>,
    w: i32,
    h: i32,
    accent: u32,
}

fn joined(folder: &str, name: &str) -> String {
    format!("{}/{}", folder.trim_end_matches('/'), name.trim_end_matches('/'))
}

impl<O: Os> Choose<O> {
    fn new(os: O, Asked { want, who, title, at, name, filters }: Asked, (w, h): (i32, i32), accent: u32) -> Self {
        let (list, name) = (List::new(ROW), Field::renaming(name, false));
        let who = if title.is_empty() { who.into() } else { text!("{}: {}", who, title) };
        let mut c = Choose { os, ticks: 0, main: !want.asks(), want, who, folder: at.into(), marked: Vec::new(), filters, filter: 0, names: Vec::new(), all: Vec::new(), list, name, note: String::new(), warned: String::new(), icons: Vec::new(), w, h, accent };
        // A program cannot lead the user to what is hidden.
        if !want.asks() && (at.contains("/.") || !c.go(at)) {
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
        names.retain(|n| !n.starts_with('.') && (n.ends_with('/') || self.want != Want::Folder && self.shows(n)));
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

    /// Is file `name` of the kind chosen?
    fn shows(&self, name: &str) -> bool {
        // Where a new file goes, all is shown: it could take the place of one.
        self.want == Want::Save || self.filters.get(self.filter).is_none_or(|(_, p)| p.iter().any(|p| fits(p, name, true)))
    }

    /// Marks the row chosen, or no more.
    fn mark(&mut self) -> Next {
        let Some(n) = self.names.get(self.list.at).filter(|n| !n.ends_with('/')) else { return Next::Same };
        let path = joined(&self.folder, n);
        match self.marked.iter().position(|m| *m == path) {
            Some(at) => drop(self.marked.remove(at)),
            None => self.marked.push(path),
        }
        self.note = if self.marked.is_empty() { String::new() } else { format!("{} chosen", self.marked.len()) };
        Next::Redraw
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
            self.note = t!("this folder cannot be opened").into();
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
            Want::Several if !self.marked.is_empty() => self.marked.join("\n"),
            Want::Open | Want::Several if row.is_empty() || row.ends_with('/') => return if row.is_empty() { Next::Same } else { self.enter(&row) },
            Want::Open | Want::Several => joined(&self.folder, &row),
            Want::Picture => {
                self.os.agree();
                return Next::Quit;
            }
            Want::Link | Want::File | Want::Where => {
                let (program, with) = match self.want {
                    Want::Link => ("zen", self.folder.clone()),
                    // A program is not started because another says so.
                    Want::File if self.kind().opener().is_some() => (self.kind().opener().unwrap_or(""), self.folder.clone()),
                    _ => ("files", self.folder.rsplit_once('/').map_or("", |(up, _)| up).into()),
                };
                let (program, with) = kinds::started(program, &with);
                let ok = self.os.open(&program, &with);
                self.os.answer(if ok { &self.folder } else { "" });
                return Next::Quit;
            }
            Want::Save if self.folder == TOP => {
                self.note = t!("open a folder first").into();
                return Next::Redraw;
            }
            Want::Save => {
                let name = self.name.text.trim();
                if name.is_empty() || name == "." || name == ".." || name.contains('/') {
                    self.note = t!("give the file a name, without /").into();
                    return Next::Redraw;
                }
                let path = joined(&self.folder, name);
                // On a stick, "A" and "a" are the same file.
                let same = |n: &str| n == name || (path.starts_with(STICKS) && n.to_lowercase() == name.to_lowercase());
                if self.all.iter().any(|n| n.strip_suffix('/').is_some_and(same)) {
                    self.note = text!("{} is a folder", name);
                    return Next::Redraw;
                }
                if self.all.iter().any(|n| same(n)) && self.warned != path {
                    self.note = text!("{} is there already: Save again to replace it", name);
                    self.warned = path;
                    return Next::Redraw;
                }
                path
            }
        };
        self.os.answer(&path);
        Next::Quit
    }

    /// What the file asked about is.
    fn kind(&self) -> kinds::Kind {
        kinds::Kind::of(&self.folder, false)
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
            Event::Close | Event::Key(key::ESCAPE) => self.cancel(),
            // Nothing to choose in: only the buttons.
            Event::Key(key::TAB | key::LEFT | key::RIGHT) if self.want.asks() => {
                self.main = !self.main;
                Next::Redraw
            }
            Event::Key(key::ENTER) if !self.main => self.cancel(),
            Event::Key(k) if self.want.asks() && k != key::ENTER => Next::Same,
            // Where a name is typed, Enter is for it.
            Event::Key(key::ENTER) if self.want == Want::Save || self.want.asks() || !self.marked.is_empty() => self.done(),
            Event::Key(key::ENTER) => self.open_row(),
            Event::Key(key::BACKSPACE) if self.want != Want::Save => self.enter("../"),
            Event::Key(k @ (key::UP | key::DOWN | key::PAGE_UP | key::PAGE_DOWN)) => {
                self.list.key(k, count, area);
                self.chosen();
                Next::Redraw
            }
            Event::Key(k) if self.want == Want::Several && k == ' ' as u32 => self.mark(),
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
                if self.want.asks() {
                    return Next::Same;
                }
                if self.want != Want::Save && !self.filters.is_empty() && self.field().contains(x, y) {
                    self.filter = (self.filter + 1) % self.filters.len();
                    let folder = self.folder.clone();
                    self.go(&folder);
                    return Next::Redraw;
                }
                let now = self.os.time_ms();
                match self.list.click(x, y, now, count, area) {
                    // The box before the name.
                    Some(_) if self.want == Want::Several && x < area.x + BOX => self.mark(),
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
            c.fill_alpha(area, ui::mac::FIELD, 150);
        } else {
            c.fill(area, look::BG);
        }
        if self.want.asks() {
            // All of it: its end may matter.
            let wide = ((area.w - 2 * PAD) / CELL_W).max(1) as usize;
            let what: Vec<char> = if self.want == Want::Picture { t!("a picture of the whole screen, as it is now").chars().collect() } else { self.folder.chars().collect() };
            for (i, line) in what.chunks(wide).enumerate() {
                let line: String = line.iter().collect();
                c.text(area.x + PAD, area.y + PAD + i as i32 * ROW, &line, look::TEXT, 1, false);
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
                c.fill(Rect::new(r.x + 4, r.y, r.w - 8, r.h), self.accent);
            } else if on {
                c.fill(r, look::BUTTON);
                c.fill(Rect::new(r.x, r.y, 3, r.h), self.accent);
            }
            let name = &self.names[i];
            let colour = if on && glass { ui::mac::on(self.accent) } else if name.ends_with('/') { self.accent } else { look::TEXT };
            let mut x = r.x + PAD;
            if self.want == Want::Several {
                let b = Rect::new(x, r.y + 7, 10, 10);
                c.frame(b, look::LINE);
                if !name.ends_with('/') && self.marked.contains(&joined(&self.folder, name)) {
                    c.fill(b, if on && glass { ui::mac::on(self.accent) } else { self.accent });
                }
                x = r.x + BOX;
            }
            let kind = kinds::Kind::of(name.trim_end_matches('/'), name.ends_with('/'));
            if let Some((_, p)) = self.icons.iter().find(|i| i.0 == kind) {
                p.draw(c, x, r.y + 2);
                // As in files: the icon says that it is a folder.
                let name = if name == "../" { name } else { name.trim_end_matches('/') };
                ui::text(c, x + 28, r.y + 4, &ui::fit(name, r.right() - PAD - x - 28), look::TEXT);
                continue;
            }
            ui::text(c, x, r.y + 4, &ui::fit(name, r.right() - PAD - x), colour);
        }
        self.list.scrollbar(c, self.names.len(), area);
        if !glass {
            c.frame(area, look::DARK_LINE);
        }
        let field = self.field();
        if self.want == Want::Save {
            self.name.draw(c, field, true, self.accent);
        } else if let Some((name, _)) = self.filters.get(self.filter).filter(|_| !self.want.asks()) {
            let more = if self.filters.len() > 1 { t!(" (click for others)") } else { "" };
            button(c, field, &ui::fit(&text!("only: {}{}", name, more), field.w - 2 * PAD), Button::Plain, self.accent);
        }
        let [main, cancel] = self.buttons();
        let label = match self.want {
            Want::Open | Want::Several | Want::Link | Want::File => t!("Open"),
            Want::Where => t!("Show"),
            Want::Picture => t!("Take it"),
            Want::Save => t!("Save"),
            Want::Folder => t!("Choose"),
        };
        let (yes, no) = if self.main { (Button::Main, Button::Plain) } else { (Button::Plain, Button::Main) };
        button(c, main, label, yes, self.accent);
        button(c, cancel, t!("Cancel"), no, self.accent);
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

    fn agree(&mut self) {
        jrt::sys::exit(2)
    }

    fn asked(&mut self) -> bool {
        jrt::sys::file_size(&self.file).is_some()
    }

    fn open(&mut self, program: &str, with: &str) -> bool {
        jrt::sys::launch(program, with).is_some()
    }

    fn time_ms(&mut self) -> u64 {
        jrt::sys::time_ms()
    }
}

/// What the file asks for.
struct Asked<'a> {
    want: Want,
    who: &'a str,
    title: &'a str,
    at: &'a str,
    name: &'a str,
    filters: Vec<(String, Vec<String>)>,
}

fn asked(text: &str) -> Option<Asked<'_>> {
    let mut l = text.lines();
    let want = match l.next()? {
        "open" => Want::Open,
        "several" => Want::Several,
        "file" => Want::File,
        "where" => Want::Where,
        "picture" => Want::Picture,
        "save" => Want::Save,
        "folder" => Want::Folder,
        "link" => Want::Link,
        _ => return None,
    };
    let (who, title, at, name) = (l.next()?, l.next()?, l.next()?, l.next().unwrap_or(""));
    let filters = l.filter_map(|l| l.split_once('\t')).map(|(name, p)| (name.into(), p.split('\t').map(String::from).collect())).collect();
    Some(Asked { want, who, title, at, name, filters })
}

#[cfg_attr(test, allow(dead_code))]
fn main(file: &str) -> i64 {
    let file = String::from(file.trim());
    let mut b = Vec::new();
    jrt::sys::read_file(&file, &mut b);
    let text = String::from_utf8(b).unwrap_or_default();
    let Some(asked) = asked(&text) else {
        jrt::println!("{}", text!("choose: other programs start it, to ask for a file"));
        return 1;
    };
    // arcane's words: the program's are inside, after its name.
    let title = match asked.want {
        Want::Open => t!("open a file"),
        Want::Several => t!("open files"),
        Want::File => t!("open this file"),
        Want::Where => t!("show where this file is"),
        Want::Picture => t!("take a picture"),
        Want::Save => t!("save a file"),
        Want::Folder => t!("choose a folder"),
        Want::Link => t!("open a link"),
    };
    jui::run(title, 640, 440, |w, h, accent| {
        let mut c = Choose::new(Jinxed { file }, asked, (w, h), accent);
        if ui::glass() && !c.want.asks() {
            let load = |(kind, name)| Some((kind, ui::Picture::load(name, &[20])?.pop()?));
            c.icons = kinds::ICONS.into_iter().filter_map(load).collect();
        }
        c
    })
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
                "/arcane/flat" | "/arcane/home/.games" => &["app/"],
                "/arcane/home/docs" => &[],
                _ => return None,
            };
            Some(names.iter().map(|n| String::from(*n)).collect())
        }

        fn answer(&mut self, path: &str) {
            self.said = Some(path.into());
        }

        fn agree(&mut self) {
            self.said = Some("yes".into());
        }

        fn open(&mut self, program: &str, with: &str) -> bool {
            self.opened = Some(format!("{program} {with}"));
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
        Choose::new(Fake::default(), Asked { want, who: "org.x", title: "Pick", at, name, filters: Vec::new() }, (640, 440), 0)
    }

    fn keys(c: &mut Choose<Fake>, keys: &[u32]) -> Next {
        keys.iter().map(|k| c.event(Event::Key(*k))).last().unwrap()
    }

    #[test]
    fn a_yes_is_meant() {
        // Enter alone is a no; Tab goes from one button to the other.
        for (k, said) in [(&[key::ENTER][..], ""), (&[key::TAB, key::ENTER], "yes"), (&[key::RIGHT, key::LEFT, key::ENTER], "")] {
            let mut c = window(Want::Picture, "", "");
            assert_eq!((keys(&mut c, k), c.os.said.as_deref()), (Next::Quit, Some(said)));
        }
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
        for at in ["/arcane/flat", "/arcane/home/.games", "/arcane/home/../flat", "/", ""] {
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
        assert_eq!(keys(&mut c, &[key::TAB, key::ENTER]), Next::Quit);
        assert_eq!(c.os.opened.as_deref(), Some("/arcane/system/programs/flat.jx open app.zen_browser.zen https://a.b/"));
        // Nobody asks any more.
        let mut c = window(Want::Link, "https://a.b/", "");
        assert!((0..100).all(|_| c.tick() == Next::Same));
        c.os.gone = true;
        assert!((0..100).any(|_| c.tick() == Next::Quit));
    }

    #[test]
    fn several_and_only_some_kinds() {
        let q = asked("several\norg.x\nPick\n\n\nText\t*.TXT\nPictures\t*.png\t*.jpg\nbad\n").unwrap();
        assert_eq!((q.want, q.filters.len(), &q.filters[1].1[..]), (Want::Several, 2, &["*.png".into(), "*.jpg".into()][..]));
        let mut c = Choose::new(Fake::default(), q, (640, 440), 0);
        assert_eq!(c.names, ["../", "docs/", "A.txt", "b.txt"]);
        // A folder has no mark; the two files get one, one by its box.
        keys(&mut c, &[key::DOWN, ' ' as u32, key::DOWN, ' ' as u32]);
        let (area, field) = (c.area(), c.field());
        c.event(Event::Click { x: area.x + 15, y: area.y + 3 * ROW + 5 });
        assert_eq!((c.marked.len(), &*c.note), (2, "2 chosen"));
        c.event(Event::Click { x: field.x + 5, y: field.y + 5 });
        assert_eq!(c.names, ["../", "docs/"], "no pictures");
        assert_eq!(keys(&mut c, &[key::ENTER]), Next::Quit);
        assert_eq!(c.os.said.as_deref(), Some("/arcane/home/A.txt\n/arcane/home/b.txt"));
        // Marked again, no more; then the row is what opens.
        let mut c = window(Want::Several, "", "");
        keys(&mut c, &[key::DOWN, key::DOWN, ' ' as u32, ' ' as u32, key::ENTER]);
        assert_eq!(c.os.said.as_deref(), Some("/arcane/home/A.txt"));
    }

    #[test]
    fn a_file_is_opened_by_what_opens_it() {
        for (want, at, opened) in [
            (Want::File, "/arcane/home/a b.txt", "edit.jx /arcane/home/a b.txt"),
            (Want::File, "/arcane/home/a b.html", "flat.jx open app.zen_browser.zen /arcane/home/a b.html"),
            // Never started: shown.
            (Want::File, "/arcane/home/x.jx", "files.jx /arcane/home"),
            (Want::Where, "/arcane/home/docs/a.txt", "files.jx /arcane/home/docs"),
        ] {
            let mut c = window(want, at, "");
            assert_eq!(keys(&mut c, &[key::TAB, key::ENTER]), Next::Quit);
            assert_eq!(c.os.opened, Some(format!("/arcane/system/programs/{opened}")));
            assert_eq!(c.os.said.as_deref(), Some(at));
        }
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
