//! choose: the window where the user chooses a file for another program
//! (`flat` starts it for the applications it runs).
//!
//! `run choose FILE`: FILE says what is wanted, a line for each: `open`,
//! `save` or `folder`; the window's title; the folder to start in; a new
//! file's name. The path chosen takes its place; FILE is empty if the user
//! did not want to choose.
//!
//! Tests run on the host:
//! `cd apps && cargo test -p choose --target x86_64-unknown-linux-gnu`
#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use jui::{button, fit, fit_left, key, look, Button, Canvas, Event, Field, List, Next, Rect, CELL_H};

#[cfg(not(test))]
jrt::entry!(main);

const HOME: &str = "/jiro/home";
/// What the user has is in it.
const TOP: &str = "/jiro";
const ROW: i32 = CELL_H + 8;
const PAD: i32 = 10;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Want {
    Open,
    Save,
    Folder,
}

/// jiro as the window sees it (the tests have their own).
trait Os {
    /// The names in a folder, a `/` after a folder's.
    fn list(&mut self, folder: &str) -> Option<Vec<String>>;
    fn answer(&mut self, path: &str);
    fn time_ms(&mut self) -> u64;
}

struct Choose<O: Os> {
    os: O,
    want: Want,
    folder: String,
    names: Vec<String>,
    list: List,
    /// The name to save under.
    name: Field,
    /// Shown under the list.
    note: String,
    /// The path the user was told is there already.
    warned: String,
    w: i32,
    h: i32,
    accent: u32,
}

fn joined(folder: &str, name: &str) -> String {
    format!("{}/{}", folder.trim_end_matches('/'), name.trim_end_matches('/'))
}

impl<O: Os> Choose<O> {
    fn new(os: O, want: Want, at: &str, name: &str, (w, h): (i32, i32), accent: u32) -> Self {
        let (list, name) = (List::new(ROW), Field::renaming(name, false));
        let mut c = Choose { os, want, folder: HOME.into(), names: Vec::new(), list, name, note: String::new(), warned: String::new(), w, h, accent };
        if !c.go(at) {
            c.go(HOME);
        }
        c
    }

    /// Shows `folder`; false if it is none.
    fn go(&mut self, folder: &str) -> bool {
        let folder = if folder == "/" { TOP } else { folder.trim_end_matches('/') };
        let Some(mut names) = self.os.list(folder) else { return false };
        names.retain(|n| !n.starts_with('.') && (n.ends_with('/') || self.want != Want::Folder));
        names.sort_by_key(|n| (!n.ends_with('/'), n.to_lowercase()));
        if folder != TOP {
            names.insert(0, "../".into());
        }
        (self.folder, self.names, self.list) = (folder.into(), names, List::new(ROW));
        self.note.clear();
        true
    }

    fn area(&self) -> Rect {
        let top = PAD + ROW;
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
            Want::Save => {
                let name = self.name.text.trim();
                if name.is_empty() || name == "." || name == ".." || name.contains('/') {
                    self.note = "give the file a name, without /".into();
                    return Next::Redraw;
                }
                let path = joined(&self.folder, name);
                if self.names.iter().any(|n| n.strip_suffix('/') == Some(name)) {
                    self.note = format!("{name} is a folder");
                    return Next::Redraw;
                }
                if self.names.iter().any(|n| n == name) && self.warned != path {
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
            Event::Close | Event::Key(key::ESCAPE) => self.cancel(),
            // Where a name is typed, Enter is for it.
            Event::Key(key::ENTER) if self.want == Want::Save => self.done(),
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

    fn resize(&mut self, w: i32, h: i32) {
        (self.w, self.h) = (w, h);
    }

    fn draw(&mut self, c: &mut Canvas) {
        c.fill(c.bounds(), look::PANEL);
        c.text(PAD, PAD, &fit_left(&self.folder, self.w - 2 * PAD), look::DIM, 1, false);
        let area = self.area();
        c.fill(area, look::BG);
        for (i, r) in self.list.rows(self.names.len(), area) {
            if r.bottom() > area.bottom() {
                break;
            }
            let on = i == self.list.at;
            if on {
                c.fill(r, look::BUTTON);
                c.fill(Rect::new(r.x, r.y, 3, r.h), self.accent);
            }
            let name = &self.names[i];
            let colour = if name.ends_with('/') { self.accent } else { look::TEXT };
            c.text(r.x + PAD, r.y + 4, &fit(name, r.w - 2 * PAD), colour, 1, false);
        }
        self.list.scrollbar(c, self.names.len(), area);
        c.frame(area, look::DARK_LINE);
        let field = self.field();
        if self.want == Want::Save {
            self.name.draw(c, field, true, self.accent);
        }
        let [main, cancel] = self.buttons();
        let label = match self.want {
            Want::Open => "Open",
            Want::Save => "Save",
            Want::Folder => "Choose",
        };
        button(c, main, label, Button::Main, self.accent);
        button(c, cancel, "Cancel", Button::Plain, self.accent);
        c.text(PAD, main.y + 7, &fit(&self.note, cancel.x - 2 * PAD), look::DIM, 1, false);
    }
}

#[cfg_attr(test, allow(dead_code))]
struct Kiro {
    file: String,
}

impl Os for Kiro {
    fn list(&mut self, folder: &str) -> Option<Vec<String>> {
        jrt::sys::list(folder)
    }

    fn answer(&mut self, path: &str) {
        jrt::sys::write_file(&self.file, path.as_bytes());
    }

    fn time_ms(&mut self) -> u64 {
        jrt::sys::time_ms()
    }
}

/// What the file asks for: the kind, title, folder and name.
fn asked(text: &str) -> Option<(Want, &str, &str, &str)> {
    let mut l = text.lines();
    let want = match l.next()? {
        "open" => Want::Open,
        "save" => Want::Save,
        "folder" => Want::Folder,
        _ => return None,
    };
    Some((want, l.next()?, l.next()?, l.next().unwrap_or("")))
}

#[cfg_attr(test, allow(dead_code))]
fn main(file: &str) -> i64 {
    let file = String::from(file.trim());
    let mut b = Vec::new();
    jrt::sys::read_file(&file, &mut b);
    let text = String::from_utf8(b).unwrap_or_default();
    let Some((want, title, at, name)) = asked(&text) else {
        jrt::println!("choose: other programs start it, to ask for a file");
        return 1;
    };
    let title = if title.is_empty() { "choose a file" } else { title };
    jui::run(title, 640, 440, |w, h, accent| Choose::new(Kiro { file }, want, at, name, (w, h), accent))
}

#[cfg(test)]
mod tests {
    use super::*;
    use jui::App;

    #[derive(Default)]
    struct Fake {
        said: Option<String>,
    }

    impl Os for Fake {
        fn list(&mut self, folder: &str) -> Option<Vec<String>> {
            let names: &[&str] = match folder {
                "/jiro" => &["home/", "usb/"],
                "/jiro/home" => &["b.txt", ".x", "A.txt", "docs/"],
                "/jiro/home/docs" => &[],
                _ => return None,
            };
            Some(names.iter().map(|n| String::from(*n)).collect())
        }

        fn answer(&mut self, path: &str) {
            self.said = Some(path.into());
        }

        fn time_ms(&mut self) -> u64 {
            0
        }
    }

    fn window(want: Want, at: &str, name: &str) -> Choose<Fake> {
        Choose::new(Fake::default(), want, at, name, (640, 440), 0)
    }

    fn keys(c: &mut Choose<Fake>, keys: &[u32]) -> Next {
        keys.iter().map(|k| c.event(Event::Key(*k))).last().unwrap()
    }

    #[test]
    fn opens_a_file_or_a_folder() {
        let mut c = window(Want::Open, "/nowhere", "");
        assert_eq!(c.names, ["../", "docs/", "A.txt", "b.txt"]);
        keys(&mut c, &[key::DOWN, key::ENTER]);
        assert_eq!((&*c.folder, c.names.len()), ("/jiro/home/docs", 1));
        keys(&mut c, &[key::BACKSPACE, key::BACKSPACE]);
        assert_eq!((&*c.folder, &c.names[..]), ("/jiro", &["home/".into(), "usb/".into()][..]));
        // usb/ cannot be read here: it says so, and stays.
        keys(&mut c, &[key::DOWN, key::ENTER]);
        assert_eq!((&*c.folder, c.note.is_empty()), ("/jiro", false));
        assert_eq!(keys(&mut c, &[key::UP, key::ENTER, key::DOWN, key::DOWN, key::ENTER]), Next::Quit);
        assert_eq!(c.os.said.as_deref(), Some("/jiro/home/A.txt"));
        let mut c = window(Want::Folder, "/jiro/home/", "");
        assert_eq!(c.names, ["../", "docs/"]);
        c.event(Event::Key(key::DOWN));
        assert_eq!(c.done(), Next::Quit);
        assert_eq!(c.os.said.as_deref(), Some("/jiro/home/docs"));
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
        assert_eq!(c.os.said.as_deref(), Some("/jiro/home/c.txt"));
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
