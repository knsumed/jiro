//! What the window does: the open folder, the keys, the clicks, the
//! questions.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use lang::{t, text};

use jui::{key, look, Button, Canvas, Event, Field, List, Next, Picked, Popup, Rect, CELL_W};

use crate::draw::Icons;
use crate::kinds::{self, free_name, join, name_error, same_disk, size_text, split, Kind, BIN, BIN_LIST, HOME, STICKS};
use crate::mime::{self, App};
use crate::previews::{Previews, Small};
use crate::work::{is_in, things, Job, Verb};
use crate::{draw, Os};

/// How often the folder is read again: a program may have saved there.
const REFRESH_MS: u64 = 2000;
/// A folder of more things than this is only read again when changed here.
const REFRESH_MAX: usize = 500;
/// Letters typed closer than this find a name together.
const TYPING_MS: u64 = 1000;
/// The bytes shown of a chosen text.
const PREVIEW: usize = 2048;
/// How the folder was last shown: `view icons` or `view list`.
const VIEW_FOLDER: &str = "/arcane/home/.files";
const VIEW_FILE: &str = "/arcane/home/.files/view.txt";
/// The icon in a cell of the grid and that of the details, and a cell: the
/// icon over two lines of its name.
pub const ICON: i32 = 64;
pub const LARGE: i32 = 96;
pub const CELL: (i32, i32) = (112, 118);
pub const PREVIEW_COLS: usize = 26;
const PREVIEW_ROWS: usize = 9;
/// A move this far with the button down drags what it went down on.
const DRAG_FROM: i32 = 6;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub folder: bool,
    /// Read when the row first shows (None inside: it has none).
    pub size: Option<Option<u32>>,
    /// One of several chosen ones.
    pub marked: bool,
}

impl Entry {
    pub fn kind(&self) -> Kind {
        Kind::of(&self.name, self.folder)
    }
}

/// What the rows are in the order of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Column {
    Name,
    Size,
    Kind,
}

/// What the right side says of the chosen thing.
#[derive(Default)]
pub struct Details {
    pub path: String,
    /// The first lines of a text.
    pub lines: Vec<String>,
    /// How many things a folder holds.
    pub items: Option<usize>,
    pub kind: &'static str,
}

/// A question at the bottom of the window.
pub enum Ask {
    NewFolder(Field),
    /// Path `.1` gets another name.
    Rename(Field, String),
    /// Delete the paths `.0` (one folder if `.1`); the outlined button is yes
    /// if `.2`.
    Delete(Vec<String>, bool, bool),
    /// Delete all that is in the bin; the outlined button is yes if so.
    Empty(bool),
    Run(String, bool),
    /// Open path `.0` with one of the applications, `.2` now.
    With(String, Vec<App>, usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Back,
    Up,
    NewFolder,
    /// Rows, or icons.
    List,
    Grid,
    Open,
    OpenWith,
    Rename,
    Copy,
    Cut,
    Paste,
    Delete,
    Yes,
    No,
}

pub struct Files<O: Os> {
    pub os: O,
    pub w: i32,
    pub h: i32,
    pub accent: u32,
    pub folder: String,
    back: Vec<String>,
    /// The left side: a label and a folder; a title when the folder is "".
    pub places: Vec<(String, String)>,
    pub entries: Vec<Entry>,
    pub list: List,
    /// The other end of what Shift chooses.
    anchor: usize,
    /// Icons side by side, and not rows.
    pub grid: bool,
    /// The rows' order; true if backwards.
    order: (Column, bool),
    /// Names that start with a `.` show too.
    dots: bool,
    previews: Previews,
    pub details: Details,
    pub ask: Option<Ask>,
    pub popup: Option<Popup>,
    pub job: Option<Job>,
    /// The installed applications that open files, and the names they are of.
    apps: Vec<App>,
    menu: Vec<String>,
    /// The paths to move with the next paste, as in the clipboard.
    cut: Option<String>,
    /// What just happened; true if it went wrong.
    pub message: (String, bool),
    typed: (String, u64),
    /// Where the button went down on the chosen thing: it is dragged once the
    /// pointer goes far enough from there.
    held: Option<(i32, i32)>,
    /// The place under what is dragged, that takes it.
    under: Option<Rect>,
    read_at: u64,
    /// The glass look's.
    pub icons: Icons,
}

fn read(os: &mut impl Os, folder: &str, (by, backwards): (Column, bool), dots: bool) -> Option<Vec<Entry>> {
    let entry = |n: &String| match n.strip_suffix('/') {
        Some(n) => Entry { name: String::from(n), folder: true, size: Some(None), marked: false },
        None => Entry { name: n.clone(), folder: false, size: None, marked: false },
    };
    let mut all: Vec<Entry> = os.list(folder)?.iter().filter(|n| dots || folder == BIN || !n.starts_with('.')).map(entry).collect();
    if by == Column::Size {
        for e in all.iter_mut().filter(|e| !e.folder) {
            e.size = Some(os.size(&join(folder, &e.name)));
        }
    }
    all.sort_by_cached_key(|e| {
        let kind = if by == Column::Kind { e.kind().name() } else { "" };
        (e.size.filter(|_| by == Column::Size), kind, e.name.to_lowercase())
    });
    if backwards {
        all.reverse();
    }
    // Folders first; programs' own (`.config`) after the user's.
    all.sort_by_key(|e| (!e.folder, e.name.starts_with('.')));
    Some(all)
}

/// The start of `text`, long lines cut into rows of `cols` characters.
fn first_lines(text: &str, cols: usize, rows: usize) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines().take(rows) {
        let chars: Vec<char> = line.replace('\t', "    ").chars().collect();
        if chars.is_empty() {
            out.push(String::new());
        }
        out.extend(chars.chunks(cols).map(|c| c.iter().collect::<String>()));
    }
    out.truncate(rows);
    out
}

impl<O: Os> Files<O> {
    pub fn new(os: O, start: &str, w: i32, h: i32, accent: u32) -> Files<O> {
        let mut f = Files {
            os,
            w,
            h,
            accent,
            folder: String::from(HOME),
            back: Vec::new(),
            places: Vec::new(),
            entries: Vec::new(),
            list: List::new(26),
            anchor: 0,
            grid: false,
            order: (Column::Name, false),
            dots: false,
            previews: Previews::default(),
            details: Details::default(),
            ask: None,
            popup: None,
            job: None,
            apps: Vec::new(),
            menu: Vec::new(),
            cut: None,
            message: (String::new(), false),
            typed: (String::new(), 0),
            held: None,
            under: None,
            read_at: 0,
            icons: Icons::load(),
        };
        let view = f.os.read_at(VIEW_FILE, 0, 64).unwrap_or_default();
        f.grid = view.starts_with(b"view icons");
        f.dots = view.ends_with(b"\nhidden\n");
        let start = if start == "/" { start } else { start.trim_end_matches('/') };
        f.go(HOME, false);
        if start != HOME {
            f.go(start, false);
        }
        f
    }

    // Where things are.

    pub fn toolbar(&self) -> Rect {
        Rect::new(0, 0, self.w, 40)
    }

    pub fn status(&self) -> Rect {
        Rect::new(0, self.h - 24, self.w, 24)
    }

    /// The question's row; empty with none.
    pub fn strip(&self) -> Rect {
        let h = if self.ask.is_some() || self.job.is_some() { 44 } else { 0 };
        Rect::new(0, self.h - 24 - h, self.w, h)
    }

    pub fn places_area(&self) -> Rect {
        Rect::new(0, 40, 176, self.strip().y - 40)
    }

    /// The right side; empty in a narrow window.
    pub fn details_area(&self) -> Rect {
        let w = if self.w >= 760 { 256 } else { 0 };
        Rect::new(self.w - w, 40, w, self.strip().y - 40)
    }

    pub fn list_area(&self) -> Rect {
        // The rows are under the names of their columns.
        let y = if self.grid { 48 } else { 66 };
        Rect::new(176, y, self.w - 176 - self.details_area().w, self.strip().y - y)
    }

    /// The names of the columns and where they are; the arrow is on the one
    /// the rows are in the order of.
    pub fn columns(&self) -> [(Rect, Column, String); 3] {
        let a = self.list_area();
        let edge = a.right() - jui::SCROLLBAR;
        let part = |x: i32, end: i32| if self.grid { Rect::new(0, 0, 0, 0) } else { Rect::new(x, a.y - 26, end - x, 26) };
        let name = |c: Column, name: &str| match self.order {
            (by, _) if by != c => String::from(name),
            (_, backwards) => format!("{name} {}", if backwards { "v" } else { "^" }),
        };
        [
            (part(a.x, edge - 180), Column::Name, name(Column::Name, t!("name"))),
            (part(edge - 180, edge - 92), Column::Size, name(Column::Size, t!("size"))),
            (part(edge - 92, a.right()), Column::Kind, name(Column::Kind, t!("kind"))),
        ]
    }

    pub fn place_row(&self, i: usize) -> Rect {
        Rect::new(1, 48 + i as i32 * 30, 174, 30)
    }

    pub fn field_area(&self) -> Rect {
        let s = self.strip();
        let x = (jui::text_width(&self.strip_text(), 1) + 24).max(116);
        let end = self.buttons().iter().find(|b| b.1 == Act::Yes).map_or(s.w, |b| b.0.x);
        Rect::new(x, s.y + 9, (end - 8 - x).min(480), 26)
    }

    /// The folders of the path on the top row, each with where it goes.
    pub fn crumbs(&self) -> Vec<(Rect, String, String)> {
        let mut all: Vec<(Rect, String, String)> = Vec::new();
        let mut x = 0;
        let mut path = String::new();
        for name in core::iter::once("/").chain(self.folder.split('/').filter(|n| !n.is_empty())) {
            path = if name == "/" { String::from("/") } else { join(&path, name) };
            let name = jui::ui::fit(name, 280);
            let w = jui::ui::width(&name) + 8;
            all.push((Rect::new(x, 8, w, 24), name, path.clone()));
            x += w + CELL_W;
        }
        // The last ones, when they do not all fit.
        let bar = self.path_bar();
        let mut from = 0;
        while from + 1 < all.len() && x - all[from].0.x > bar.w - 12 {
            from += 1;
        }
        let shift = bar.x + 6 - all[from].0.x;
        all.drain(from..).map(|(r, n, p)| (r.offset(shift, 0), n, p)).collect()
    }

    pub fn path_bar(&self) -> Rect {
        Rect::new(80, 6, self.switch(0).x - 8 - 80, 28)
    }

    /// The switch between rows (0) and icons (1).
    pub fn switch(&self, i: i32) -> Rect {
        Rect::new(self.new_folder().x - 8 - 68 + i * 34, 6, 34, 28)
    }

    fn new_folder(&self) -> Rect {
        let w = jui::text_width(self.new_label(), 1) + 20;
        Rect::new(self.w - 8 - w, 6, w, 28)
    }

    /// In the bin, "new folder" empties it and "rename" puts a thing back.
    fn in_bin(&self) -> bool {
        self.folder == BIN
    }

    fn new_label(&self) -> &'static str {
        if self.in_bin() { t!("empty the bin") } else { t!("new folder") }
    }

    fn rename_label(&self) -> &'static str {
        if self.in_bin() { t!("put back") } else { t!("rename") }
    }

    /// All the buttons there are now.
    pub fn buttons(&self) -> Vec<(Rect, Act, &'static str, Button)> {
        let on = |yes: bool| if yes { Button::Plain } else { Button::Off };
        let mut b = Vec::from([
            (Rect::new(8, 6, 30, 28), Act::Back, "<", on(!self.back.is_empty())),
            (Rect::new(42, 6, 30, 28), Act::Up, "^", on(self.folder != "/")),
            (self.new_folder(), Act::NewFolder, self.new_label(), on(!self.in_bin() || !self.entries.is_empty())),
            (self.switch(0), Act::List, "", if self.grid { Button::Plain } else { Button::Main }),
            (self.switch(1), Act::Grid, "", if self.grid { Button::Main } else { Button::Plain }),
        ]);
        let d = self.details_area();
        if d.w > 0 {
            let chosen = !self.entries.is_empty();
            let at = |col: i32, row: i32| Rect::new(d.x + 16 + col * 116, d.bottom() - 108 + row * 32, 108, 26);
            b.push((at(0, 0), Act::Open, t!("open"), if chosen { Button::Main } else { Button::Off }));
            b.push((at(1, 0), Act::Rename, self.rename_label(), on(chosen)));
            b.push((at(0, 1), Act::Copy, t!("copy"), on(chosen)));
            b.push((at(1, 1), Act::Cut, t!("cut"), on(chosen)));
            b.push((at(0, 2), Act::Paste, t!("paste"), Button::Plain));
            b.push((at(1, 2), Act::Delete, t!("delete"), on(chosen)));
            if !self.with().is_empty() {
                b.push((Rect::new(d.x + 16, d.bottom() - 140, 224, 26), Act::OpenWith, t!("open with..."), Button::Plain));
            }
        }
        let s = self.strip();
        let main = |yes: bool| if yes { Button::Main } else { Button::Plain };
        if self.job.is_some() {
            b.push((jui::answers(s, "", t!("stop")).1, Act::No, t!("stop"), Button::Plain));
            return b;
        }
        let (yes, no, on_yes) = match self.ask {
            None => return b,
            Some(Ask::NewFolder(_)) => (t!("make"), t!("cancel"), true),
            Some(Ask::Rename(..)) => (t!("rename"), t!("cancel"), true),
            Some(Ask::Delete(_, _, yes) | Ask::Empty(yes)) => (t!("delete"), t!("keep"), yes),
            Some(Ask::Run(_, yes)) => (t!("run"), t!("not now"), yes),
            Some(Ask::With(_, ref apps, _)) => (t!("open"), if apps.len() > 1 { t!("another") } else { t!("cancel") }, true),
        };
        let (first, second) = jui::answers(s, yes, no);
        b.push((first, Act::Yes, yes, main(on_yes)));
        b.push((second, Act::No, no, main(!on_yes)));
        b
    }

    // The folder.

    pub fn chosen(&self) -> Option<&Entry> {
        self.entries.get(self.list.at)
    }

    /// The applications that open the chosen file.
    fn with(&self) -> Vec<App> {
        let file = self.chosen().filter(|e| !e.folder);
        file.map_or(Vec::new(), |e| self.apps.iter().filter(|a| a.opens(&e.name)).cloned().collect())
    }

    /// The chosen thing's path.
    fn path(&self) -> Option<String> {
        Some(join(&self.folder, &self.chosen()?.name))
    }

    fn many(&self) -> bool {
        self.entries.iter().any(|e| e.marked)
    }

    /// Whether row `i` is what the buttons are for, or one of them.
    pub fn is_chosen(&self, i: usize) -> bool {
        if self.many() { self.entries[i].marked } else { i == self.list.at }
    }

    /// The paths of all that is chosen.
    fn paths(&self) -> Vec<String> {
        if !self.many() {
            return self.path().into_iter().collect();
        }
        self.entries.iter().filter(|e| e.marked).map(|e| join(&self.folder, &e.name)).collect()
    }

    /// Only the row chosen last.
    fn only(&mut self) {
        self.entries.iter_mut().for_each(|e| e.marked = false);
        self.anchor = self.list.at;
    }

    /// Chooses each row for which `on` says so.
    fn mark(&mut self, on: impl Fn(usize, bool) -> bool) {
        for (i, e) in self.entries.iter_mut().enumerate() {
            e.marked = on(i, e.marked);
        }
        match self.entries.iter().filter(|e| e.marked).count() {
            0 | 1 => self.message.0.clear(),
            n => self.say(text!("{} chosen", n)),
        }
    }

    /// From where Shift went down to the row chosen last.
    fn mark_range(&mut self) {
        let (a, b) = (self.anchor.min(self.list.at), self.anchor.max(self.list.at));
        self.mark(|i, _| (a..=b).contains(&i));
    }

    fn say(&mut self, text: String) {
        self.message = (text, false);
    }

    fn fail(&mut self, text: String) {
        self.message = (text, true);
    }

    /// Opens `folder`; `back` if the back button should come back here.
    fn go(&mut self, folder: &str, back: bool) {
        let Some(entries) = read(&mut self.os, folder, self.order, self.dots) else {
            self.fail(text!("{} could not be opened", folder));
            return;
        };
        let old = core::mem::replace(&mut self.folder, String::from(folder));
        self.entries = entries;
        self.new_list();
        // Going up: the folder one comes from is chosen.
        if split(&old).0 == folder {
            self.choose(split(&old).1);
        }
        if back && old != folder {
            self.back.push(old);
        }
        self.anchor = self.list.at;
        self.read_places();
        self.typed.0.clear();
        self.read_at = self.os.time_ms();
    }

    fn new_list(&mut self) {
        self.list = if self.grid { List::grid(CELL.0, CELL.1) } else { List::new(26) };
    }

    /// Rows or icons, now and the next time.
    fn show_as(&mut self, grid: bool) {
        if grid == self.grid {
            return;
        }
        self.grid = grid;
        let at = self.list.at;
        self.new_list();
        self.list.choose(at, self.entries.len(), self.list_area());
        self.keep_view();
    }

    /// If this cannot be kept, only the next window is as before.
    fn keep_view(&mut self) {
        let view = format!("view {}\n{}", if self.grid { "icons" } else { "list" }, if self.dots { "hidden\n" } else { "" });
        let _ = self.os.make_folder(VIEW_FOLDER);
        let _ = self.os.write(VIEW_FILE, view.as_bytes());
    }

    /// The pictures that show, by path and size: `previews` makes them small.
    fn pictures(&self) -> Vec<(String, u32)> {
        let shown = self.list.rows(self.entries.len(), self.list_area()).map(|(i, _)| i).filter(|_| self.grid);
        let mut all = Vec::new();
        for e in core::iter::once(self.list.at).chain(shown).filter_map(|i| self.entries.get(i)) {
            if let (Kind::Picture, Some(Some(size))) = (e.kind(), e.size) {
                all.push((join(&self.folder, &e.name), size));
            }
        }
        all
    }

    /// `e`'s small picture for a cell, or for the details if `large`.
    pub fn preview(&self, e: &Entry, large: bool) -> Option<&Small> {
        if e.kind() != Kind::Picture {
            return None;
        }
        self.previews.get(&join(&self.folder, &e.name), e.size??)?.get(large as usize)
    }

    fn choose(&mut self, name: &str) {
        if let Some(i) = self.entries.iter().position(|e| e.name == name) {
            self.list.choose(i, self.entries.len(), self.list_area());
        }
    }

    fn read_places(&mut self) {
        let place = |name: &str, path: &str| (String::from(name), String::from(path));
        let mut p = Vec::from([place(t!(">places"), ""), place(t!("home"), HOME)]);
        for (name, shown) in [("downloads", t!("downloads")), ("documents", t!("documents")), ("pictures", t!("pictures"))] {
            let path = join(HOME, name);
            if self.os.list(&path).is_some() {
                p.push(place(shown, &path));
            }
        }
        let sticks = self.os.list(STICKS).unwrap_or_default();
        if !sticks.is_empty() {
            p.push(place(t!(">sticks"), ""));
            p.extend(sticks.iter().map(|s| s.trim_end_matches('/')).map(|s| place(s, &join(STICKS, s))));
        }
        let menu = mime::entries(&mut self.os);
        if menu != self.menu {
            self.apps = mime::read(&mut self.os, &menu);
            self.menu = menu;
        }
        p.extend([place(">arcane", ""), place(t!("system"), "/arcane/system"), place(t!("all files"), "/")]);
        if self.os.list(BIN).is_some() {
            p.push(place(t!("bin"), BIN));
        }
        self.places = p;
    }

    /// Reads the folder again. True if something changed.
    fn refresh(&mut self) -> bool {
        self.read_at = self.os.time_ms();
        let places = core::mem::take(&mut self.places);
        self.read_places();
        let Some(entries) = read(&mut self.os, &self.folder.clone(), self.order, self.dots) else {
            // A stick taken out, or a folder deleted by another program.
            let gone = text!("{} is no longer there", self.folder);
            self.back.clear();
            self.go(HOME, false);
            self.fail(gone);
            return true;
        };
        let old = core::mem::replace(&mut self.entries, entries);
        if let Some(name) = old.get(self.list.at).map(|e| e.name.clone()) {
            self.choose(&name);
        }
        let mut marked: Vec<&str> = old.iter().filter(|e| e.marked).map(|e| e.name.as_str()).collect();
        marked.sort_unstable();
        self.entries.iter_mut().for_each(|e| e.marked = marked.binary_search(&e.name.as_str()).is_ok());
        self.anchor = self.list.at;
        let (count, area) = (self.entries.len(), self.list_area());
        self.list.wheel(0, count, area);
        self.list.at = self.list.at.min(count.saturating_sub(1));
        self.read_sizes();
        let same = self.places == places
            && old.len() == count
            && old.iter().zip(&self.entries).all(|(a, b)| a.name == b.name && a.folder == b.folder && (b.size.is_none() || a.size == b.size));
        if !same {
            self.details.path.clear();
        }
        !same
    }

    /// The sizes of the rows that show.
    fn read_sizes(&mut self) {
        let rows: Vec<usize> = self.list.rows(self.entries.len(), self.list_area()).map(|(i, _)| i).chain([self.list.at]).collect();
        for i in rows {
            if let Some(e) = self.entries.get_mut(i) {
                if e.size.is_none() {
                    e.size = Some(self.os.size(&join(&self.folder, &e.name)));
                }
            }
        }
    }

    fn read_details(&mut self) {
        let Some(path) = self.path() else {
            self.details = Details::default();
            return;
        };
        if self.details.path == path {
            return;
        }
        let mut kind = self.entries[self.list.at].kind();
        let mut d = Details { path, ..Details::default() };
        match kind {
            Kind::Folder => d.items = self.os.list(&d.path).map(|l| l.len()),
            Kind::Page | Kind::Text | Kind::Other => {
                let start = self.os.read_at(&d.path, 0, PREVIEW).unwrap_or_default();
                if kinds::is_text(&start) {
                    if kind == Kind::Other && !start.is_empty() {
                        kind = Kind::Text;
                    }
                    d.lines = first_lines(&String::from_utf8_lossy(&start), PREVIEW_COLS, PREVIEW_ROWS);
                }
            }
            _ => {}
        }
        d.kind = kind.name();
        self.details = d;
    }

    // What the keys and buttons do.

    fn act(&mut self, a: Act) {
        self.message.0.clear();
        let path = self.path();
        match (a, path) {
            (Act::Back, _) => {
                if let Some(f) = self.back.pop() {
                    self.go(&f, false);
                }
            }
            (Act::Up, _) if self.folder != "/" => {
                let up = String::from(split(&self.folder).0);
                self.go(&up, true);
            }
            (Act::NewFolder, _) if self.in_bin() => self.ask = (!self.entries.is_empty()).then_some(Ask::Empty(false)),
            (Act::NewFolder, _) => self.ask = Some(Ask::NewFolder(Field::new(""))),
            (Act::List | Act::Grid, _) => self.show_as(a == Act::Grid),
            (Act::Paste, _) => self.paste(),
            (Act::Yes, _) => self.answer(),
            (Act::No, _) => match &mut self.ask {
                Some(Ask::With(_, apps, i)) if apps.len() > 1 => *i = (*i + 1) % apps.len(),
                _ => self.ask = None,
            },
            (Act::Open, Some(p)) => self.open(p),
            (Act::OpenWith, Some(p)) => {
                let apps = self.with();
                if apps.is_empty() {
                    return self.fail(text!("no installed application says it opens {}", split(&p).1));
                }
                self.ask = Some(Ask::With(p, apps, 0));
            }
            (Act::Rename, Some(_)) if self.in_bin() => self.put_back(),
            (Act::Rename, _) if self.many() => self.fail(String::from(t!("one name at a time"))),
            (Act::Rename, Some(p)) => {
                let field = Field::renaming(split(&p).1, self.entries[self.list.at].folder);
                self.ask = Some(Ask::Rename(field, p));
            }
            (Act::Copy | Act::Cut | Act::Delete, Some(_)) => {
                let all = self.paths();
                if let Some(p) = all.iter().find(|p| a != Act::Copy && kinds::is_arcanes(p)) {
                    return self.fail(text!("{}: {}", split(p).1, jrt::sys::error_text(-9)));
                }
                if a == Act::Delete {
                    return self.throw_all(all);
                }
                // A path a line.
                let clip = all.join("\n");
                if all.iter().any(|p| p.contains('\n')) || !self.os.clip_set(&clip) {
                    return self.fail(text!("{} could not be copied", things(&all)));
                }
                self.say(text!("{}: open a folder and paste", things(&all)));
                self.cut = (a == Act::Cut).then_some(clip);
            }
            _ => {}
        }
    }

    /// Puts `path` in the bin. False if it cannot go there (it is in it, on a
    /// stick, holds the bin...): it can only be deleted for good.
    fn throw(&mut self, path: &str) -> bool {
        if !same_disk(path, BIN) || is_in(path, BIN) || is_in(BIN, path) {
            return false;
        }
        let (folder, name) = split(path);
        let _ = self.os.make_folder(VIEW_FOLDER);
        let _ = self.os.make_folder(BIN);
        let Some(taken) = self.os.list(BIN) else { return false };
        let new = free_name(name, &taken);
        if self.os.rename(path, &join(BIN, &new)).is_err() {
            return false;
        }
        // If this cannot be kept, it is put back in the home folder.
        let _ = self.os.append(BIN_LIST, format!("{new}\t{folder}\n").as_bytes());
        true
    }

    /// What cannot go in the bin is asked about.
    fn throw_all(&mut self, mut all: Vec<String>) {
        let one = things(&all);
        let count = all.len();
        all.retain(|p| !self.throw(p));
        if all.len() < count {
            self.refresh();
            self.say(if count == 1 { text!("in the bin: {}", one) } else { text!("in the bin: {}", text!("{} things", count - all.len())) });
        }
        if !all.is_empty() {
            let folder = all.len() == 1 && self.os.list(&all[0]).is_some();
            self.ask = Some(Ask::Delete(all, folder, false));
        }
    }

    /// From the bin to the folders they were in, or home if that is gone.
    fn put_back(&mut self) {
        const LAST: u32 = 256 << 10;
        let all = self.paths();
        let size = self.os.size(BIN_LIST).unwrap_or(0);
        let list = self.os.read_at(BIN_LIST, size.saturating_sub(LAST), LAST as usize).unwrap_or_default();
        let list = String::from_utf8_lossy(&list);
        let mut last = HOME;
        for path in &all {
            let name = split(path).1;
            // The last line of a name is the one: it was free in the bin then.
            let was = list.lines().rev().find_map(|l| l.strip_prefix(name)?.strip_prefix('\t')).unwrap_or(HOME);
            let fits = was.starts_with('/') && !is_in(was, BIN) && same_disk(was, BIN);
            let (folder, taken) = match self.os.list(was).filter(|_| fits) {
                Some(taken) => (was, taken),
                None => (HOME, self.os.list(HOME).unwrap_or_default()),
            };
            if let Err(e) = self.os.rename(path, &join(folder, &free_name(name, &taken))) {
                return self.changed(Err(e), name, String::new());
            }
            last = folder;
        }
        self.refresh();
        self.say(if all.len() == 1 { text!("back in {}: {}", last, things(&all)) } else { text!("put back: {}", things(&all)) });
    }

    /// A text goes by its first bytes if its name says nothing.
    fn kind_of(&mut self, e: &Entry, path: &str) -> Kind {
        match e.kind() {
            Kind::Other if self.os.read_at(path, 0, PREVIEW).is_some_and(|b| kinds::is_text(&b)) => Kind::Text,
            k => k,
        }
    }

    /// For `jrt::sys::drag`: the dock's names of the programs that open the
    /// chosen thing, and what each is given.
    fn openers(&mut self, path: &str) -> String {
        let Some(e) = self.chosen().cloned() else { return String::new() };
        let kind = self.kind_of(&e, path);
        let own: &[&str] = match kind {
            Kind::Folder => &["files", "music"],
            Kind::Page => &["browser", "edit"],
            Kind::Picture => &["paint"],
            Kind::Sound => &["music"],
            Kind::Text => &["edit"],
            Kind::Program | Kind::Other => &[],
        };
        let mut all = String::new();
        for name in own {
            let given = if *name == "browser" { kinds::started("zen", path).1 } else { String::from(path) };
            all += &format!("{name}\t{given}\n");
        }
        for app in self.with() {
            all += &format!("{0}\topen {0} {path}\n", app.entry);
        }
        all
    }

    /// The pointer is at `x, y` with the button down.
    fn drag(&mut self, x: i32, y: i32) {
        let Some((fx, fy)) = self.held.filter(|h| (x - h.0).abs().max((y - h.1).abs()) > DRAG_FROM) else { return };
        self.held = None;
        // Not what is chosen by a click beside it.
        let Some((path, e)) = self.path().zip(self.chosen().cloned()).filter(|_| self.list_area().contains(fx, fy)) else { return };
        let openers = self.openers(&path);
        let mut px = alloc::vec![0xFF00_0000; (ICON * ICON) as usize];
        draw::symbol(self, &mut Canvas::new(&mut px, ICON, ICON), &e, Rect::new(0, 0, ICON, ICON), look::TEXT);
        self.os.drag(&path, &openers, &px);
    }

    /// The folder that something let go of at `x, y` goes to, and what shows it.
    fn target(&self, x: i32, y: i32) -> Option<(Rect, String)> {
        let area = self.list_area();
        if area.contains(x, y) {
            let cell = self.list.rows(self.entries.len(), area).find(|(i, r)| r.contains(x, y) && self.entries[*i].folder);
            return Some(cell.map_or((area, self.folder.clone()), |(i, r)| (r.intersect(area), join(&self.folder, &self.entries[i].name))));
        }
        let mut places = (0..self.places.len()).map(|i| (self.place_row(i), self.places[i].1.clone())).filter(|p| !p.1.is_empty());
        places.find(|(r, _)| r.contains(x, y)).or_else(|| self.crumbs().into_iter().find(|c| c.0.contains(x, y)).map(|(r, _, path)| (r, path)))
    }

    fn open(&mut self, path: String) {
        let name = String::from(split(&path).1);
        let mut kind = self.entries[self.list.at].kind();
        if kind == Kind::Folder {
            return self.go(&path, true);
        }
        if kind == Kind::Program {
            // A stick may come from anyone.
            if !same_disk(&path, "/") {
                return self.fail(String::from(t!("a program does not run from a stick: copy it to arcane first")));
            }
            self.ask = Some(Ask::Run(path, false));
            return;
        }
        if let Some(app) = self.with().first().filter(|_| kind == Kind::Other) {
            return self.open_with(&path, app);
        }
        kind = self.kind_of(&self.entries[self.list.at].clone(), &path);
        let Some(opener) = kind.opener() else {
            return self.fail(text!("arcane has nothing that opens {} yet", name));
        };
        let (program, args) = kinds::started(opener, &path);
        if self.os.size(&program).is_none() {
            self.fail(text!("{} opens this, and it is not on this arcane yet", opener));
        } else if self.os.launch(&program, &args) {
            self.say(text!("{}: opened in {}", name, opener));
        } else {
            self.fail(text!("{} could not start", opener));
        }
    }

    /// Opens a file with an installed application.
    fn open_with(&mut self, path: &str, app: &App) {
        if self.os.launch(&kinds::program_path("flat"), &["open ", &app.entry, " ", path].concat()) {
            self.say(text!("{}: opened in {}", split(path).1, app.name));
        } else {
            self.fail(text!("{} could not start", app.name));
        }
    }

    /// What the paths in the clipboard name is copied here (from this window or
    /// another), or moved if it was cut here.
    fn paste(&mut self) {
        let clip = self.os.clip_get().unwrap_or_default();
        let clip = clip.trim_end_matches('\n');
        let all: Vec<String> = clip.split('\n').map(|p| String::from(p.trim_end_matches('/'))).collect();
        if all.iter().any(|p| !p.starts_with('/') || p[1..].split('/').any(|n| ["", ".", ".."].contains(&n))) {
            return self.fail(String::from(t!("no file to paste: copy one first")));
        }
        let move_it = self.cut.as_deref() == Some(clip);
        self.bring(&all, &self.folder.clone(), move_it);
    }

    /// All of one folder is copied or moved to the folder `to`.
    fn bring(&mut self, all: &[String], to: &str, move_it: bool) {
        let name = things(all);
        if move_it && all.iter().any(|p| split(p).0 == to) {
            return self.fail(text!("{} is already here", name));
        }
        if move_it && all.iter().all(|p| same_disk(p, to)) {
            self.cut = None;
            let mut new = String::new();
            for from in all {
                let taken = self.os.list(to).unwrap_or_default();
                new = free_name(split(from).1, &taken);
                if let Err(e) = self.os.rename(from, &join(to, &new)) {
                    self.refresh();
                    return self.changed(Err(e), split(from).1, String::new());
                }
            }
            return self.changed(Ok(()), &new, text!("moved {}", name));
        }
        match Job::copy(&mut self.os, all, to, move_it) {
            Ok(job) => {
                self.cut = None;
                self.job = Some(job);
            }
            Err(e) => self.fail(text!("{}: {}", name, e)),
        }
    }

    /// After a change: `name` is chosen, or the error said.
    fn changed(&mut self, done: Result<(), i64>, name: &str, what: String) {
        match done {
            Ok(()) => {
                self.refresh();
                self.choose(name);
                self.say(what);
            }
            Err(e) => self.fail(text!("{}: {}", name, jrt::sys::error_text(e))),
        }
    }

    /// Yes to the question, or Enter in its field.
    fn answer(&mut self) {
        match self.ask.take() {
            Some(Ask::NewFolder(f)) => {
                if let Some(e) = name_error(&f.text) {
                    self.fail(String::from(e));
                    self.ask = Some(Ask::NewFolder(f));
                    return;
                }
                let done = self.os.make_folder(&join(&self.folder, &f.text));
                self.changed(done, &f.text, text!("made {}", f.text));
            }
            Some(Ask::Rename(f, path)) => {
                let (folder, old) = split(&path);
                if f.text == old {
                    return;
                }
                if let Some(e) = name_error(&f.text) {
                    self.fail(String::from(e));
                    self.ask = Some(Ask::Rename(f, path));
                    return;
                }
                let done = self.os.rename(&path, &join(folder, &f.text));
                self.changed(done, &f.text, text!("{} is now {}", old, f.text));
            }
            Some(Ask::With(path, apps, i)) => self.open_with(&path, &apps[i]),
            Some(Ask::Delete(path, ..)) => self.job = Some(Job::delete(&path)),
            Some(Ask::Empty(_)) => self.job = Some(Job::empty(&mut self.os)),
            Some(Ask::Run(path, _)) => {
                let name = String::from(split(&path).1);
                if self.os.launch(&path, "") {
                    self.say(text!("{}: started", name));
                } else {
                    self.fail(text!("{} could not start", name));
                }
            }
            None => {}
        }
    }

    fn ask_key(&mut self, k: u32) {
        match (&mut self.ask, k) {
            (_, key::ESCAPE) => self.ask = None,
            (Some(Ask::NewFolder(_) | Ask::Rename(..) | Ask::With(..)), key::ENTER) => self.act(Act::Yes),
            (Some(Ask::With(..)), key::LEFT | key::RIGHT | key::TAB) => self.act(Act::No),
            (Some(Ask::NewFolder(f) | Ask::Rename(f, _)), _) => {
                f.key(k);
            }
            (Some(Ask::Delete(_, _, yes) | Ask::Empty(yes) | Ask::Run(_, yes)), key::ENTER) => {
                let a = if *yes { Act::Yes } else { Act::No };
                self.act(a);
            }
            (Some(Ask::Delete(_, _, yes) | Ask::Empty(yes) | Ask::Run(_, yes)), key::LEFT | key::RIGHT | key::TAB) => *yes = !*yes,
            _ => {}
        }
    }

    fn key(&mut self, k: u32) {
        const NEW: u32 = key::ctrl('n');
        const RENAME: u32 = key::ctrl('r');
        const COPY: u32 = key::ctrl('c');
        const CUT: u32 = key::ctrl('x');
        const PASTE: u32 = key::ctrl('v');
        const WITH: u32 = key::ctrl('o');
        const GRID: u32 = key::ctrl('g');
        const ALL: u32 = key::ctrl('a');
        const DOTS: u32 = key::ctrl('d');
        if self.list.key(k, self.entries.len(), self.list_area()) {
            if self.os.held().0 {
                self.mark_range();
            } else {
                self.only();
            }
            return;
        }
        match k {
            key::ENTER => self.act(Act::Open),
            key::BACKSPACE => self.act(Act::Up),
            key::DELETE => self.act(Act::Delete),
            NEW => self.act(Act::NewFolder),
            RENAME | key::F2 => self.act(Act::Rename),
            COPY => self.act(Act::Copy),
            CUT => self.act(Act::Cut),
            PASTE => self.act(Act::Paste),
            WITH => self.act(Act::OpenWith),
            ALL => self.mark(|_, _| true),
            DOTS => {
                self.dots = !self.dots;
                self.keep_view();
                self.refresh();
            }
            GRID => self.act(if self.grid { Act::List } else { Act::Grid }),
            _ => {
                if let Some(c) = char::from_u32(k).filter(|c| !c.is_control()) {
                    self.find(c);
                }
            }
        }
    }

    /// A letter chooses the first name that starts with what was typed.
    fn find(&mut self, c: char) {
        self.only();
        let now = self.os.time_ms();
        if now - self.typed.1 > TYPING_MS {
            self.typed.0.clear();
        }
        self.typed.0.extend(c.to_lowercase());
        self.typed.1 = now;
        if let Some(i) = self.entries.iter().position(|e| e.name.to_lowercase().starts_with(&self.typed.0)) {
            self.list.choose(i, self.entries.len(), self.list_area());
            self.anchor = i;
        }
    }

    fn click(&mut self, x: i32, y: i32) {
        if let Some((_, a, _, look)) = self.buttons().into_iter().find(|(r, ..)| r.contains(x, y)) {
            if look != Button::Off {
                if a != Act::Yes && a != Act::No {
                    self.ask = None;
                }
                self.act(a);
            }
            return;
        }
        let r = self.field_area();
        if self.strip().contains(x, y) {
            if let Some(Ask::NewFolder(f) | Ask::Rename(f, _)) = &mut self.ask {
                f.click(x, r);
            }
            return;
        }
        // Elsewhere: the question is dropped.
        self.ask = None;
        if let Some(i) = (0..self.places.len()).find(|&i| self.place_row(i).contains(x, y)) {
            let path = self.places[i].1.clone();
            if !path.is_empty() {
                self.message.0.clear();
                self.go(&path, true);
            }
        } else if let Some((.., path)) = self.crumbs().into_iter().find(|(r, ..)| r.contains(x, y)) {
            self.message.0.clear();
            self.go(&path, true);
        } else if let Some((_, by, _)) = self.columns().into_iter().find(|(r, ..)| r.contains(x, y)) {
            self.order = (by, self.order == (by, false));
            self.refresh();
        } else if self.list_area().contains(x, y) {
            let (now, before, (shift, ctrl)) = (self.os.time_ms(), self.list.at, self.os.held());
            match self.list.click(x, y, now, self.entries.len(), self.list_area()) {
                Some(_) if shift => self.mark_range(),
                Some((at, _)) if ctrl => {
                    // The one chosen before stays.
                    let first = !self.many();
                    self.mark(|i, on| (on || first && i == before) != (i == at));
                    self.anchor = at;
                }
                Some((_, true)) => self.act(Act::Open),
                Some((at, _)) => {
                    // Several are dragged by one of them.
                    if !self.entries[at].marked {
                        self.only();
                    }
                    self.held = Some((x, y));
                }
                None => {}
            }
        }
    }

    /// The right button: what can be done with the thing under it, or here.
    fn menu(&mut self, x: i32, y: i32) {
        let area = self.list_area();
        if !area.contains(x, y) {
            return;
        }
        self.ask = None;
        let under = self.list.rows(self.entries.len(), area).find(|(_, r)| r.contains(x, y));
        let mut rows = Vec::new();
        if let Some((i, _)) = under {
            self.list.choose(i, self.entries.len(), area);
            if !self.entries[i].marked {
                self.only();
            }
            rows.push((key::ENTER, t!("open")));
            if !self.with().is_empty() {
                rows.push((key::ctrl('o'), t!("open with...")));
            }
            rows.extend([(key::F2, self.rename_label()), (key::ctrl('c'), t!("copy")), (key::ctrl('x'), t!("cut"))]);
        }
        rows.push((key::ctrl('v'), t!("paste")));
        rows.push(if under.is_some() { (key::DELETE, t!("delete")) } else { (key::ctrl('n'), self.new_label()) });
        if under.is_none() && !self.in_bin() {
            rows.push((key::ctrl('d'), if self.dots { t!("hide hidden files") } else { t!("show hidden files") }));
        }
        self.popup = Some(Popup::new(x, y, self.w, self.h, rows));
    }

    fn end_job(&mut self, done: Result<(), String>) {
        let Some(job) = self.job.take() else { return };
        self.refresh();
        if matches!(job.verb, Verb::Copy | Verb::Move) {
            self.choose(&job.name);
        }
        if self.in_bin() && self.entries.is_empty() {
            let _ = self.os.delete(BIN_LIST);
        }
        match done {
            Ok(()) if job.left => self.fail(text!("{} is copied; what changed meanwhile, or cannot go, is still in its old place too", job.name)),
            Ok(()) => self.say(match job.verb {
                Verb::Copy => text!("copied {}", job.name),
                Verb::Move => text!("moved {}", job.name),
                Verb::Delete => text!("deleted {}", job.name),
                Verb::Empty => String::from(t!("the bin is empty")),
            }),
            Err(e) => {
                job.stop(&mut self.os);
                self.refresh();
                self.fail(e);
            }
        }
    }

    /// The question or the work in the bottom row.
    pub fn strip_text(&self) -> String {
        if let Some(j) = &self.job {
            let done = size_text(j.bytes.min(u32::MAX as u64) as u32);
            return match j.verb {
                Verb::Copy => text!("copying {}: {}", j.name, done),
                Verb::Move => text!("moving {}: {}", j.name, done),
                Verb::Delete => text!("deleting {}", j.name),
                Verb::Empty => String::from(t!("emptying the bin")),
            };
        }
        match &self.ask {
            Some(Ask::NewFolder(_)) => String::from(t!("new folder")),
            Some(Ask::Rename(..)) => String::from(t!("new name")),
            Some(Ask::Delete(p, true, _)) => text!("delete the folder {} and all that is in it?", things(p)),
            Some(Ask::Delete(p, false, _)) => text!("delete {}? it does not come back", things(p)),
            Some(Ask::Empty(_)) => String::from(t!("delete all that is in the bin? it does not come back")),
            Some(Ask::Run(p, _)) => text!("run the program {}?", split(p).1),
            Some(Ask::With(p, apps, i)) => text!("open {} with {}?", split(p).1, apps[*i].name),
            None => String::new(),
        }
    }
}

impl<O: Os> jui::App for Files<O> {
    fn event(&mut self, e: Event) -> Next {
        if self.job.is_some() {
            // Only stopping it.
            let no = self.buttons().iter().find(|b| b.1 == Act::No).map(|b| b.0);
            let stop = match e {
                Event::Key(k) => k == key::ESCAPE,
                Event::Click { x, y } => no.is_some_and(|r| r.contains(x, y)),
                Event::Close => true,
                _ => false,
            };
            if stop {
                self.end_job(Err(String::from("stopped")));
                return Next::Redraw;
            }
            return Next::Same;
        }
        if let Some(p) = &mut self.popup {
            if let Picked::Gone(k) = p.event(e) {
                self.popup = None;
                if let Some(k) = k {
                    self.key(k);
                }
            }
            return Next::Redraw;
        }
        match e {
            Event::Menu { x, y } => self.menu(x, y),
            Event::Key(k) if self.ask.is_some() => self.ask_key(k),
            Event::Key(k) => self.key(k),
            Event::Click { x, y } => self.click(x, y),
            Event::Drag { x, y } if self.held.is_some() => self.drag(x, y),
            Event::Release { .. } => {
                // One of several, and not dragged: that one alone.
                if self.held.take().is_none() || !self.many() {
                    return Next::Same;
                }
                self.message.0.clear();
                self.only();
            }
            Event::Over { x, y } => {
                let under = self.target(x, y).map(|t| t.0);
                if core::mem::replace(&mut self.under, under) == under {
                    return Next::Same;
                }
            }
            Event::Wheel(n) => self.list.wheel(n, self.entries.len(), self.list_area()),
            _ => return Next::Same,
        }
        Next::Redraw
    }

    /// Moved on the same disk, copied to another, as the parts of one are.
    fn dropped(&mut self, path: String, x: i32, y: i32) -> Next {
        self.under = None;
        if let Some((_, to)) = self.target(x, y).filter(|(_, to)| self.job.is_none() && *to != path && split(&path).0 != to) {
            self.ask = None;
            // One of several of this window: all of them come.
            let mut all = self.paths();
            if !all.contains(&path) {
                all = Vec::from([path]);
            }
            all.retain(|p| *p != to);
            if to == BIN && all.iter().all(|p| same_disk(p, BIN) && !kinds::is_arcanes(p)) {
                self.throw_all(all);
            } else {
                let move_it = all.iter().all(|p| same_disk(p, &to));
                self.bring(&all, &to, move_it);
            }
        }
        Next::Redraw
    }

    fn tick(&mut self) -> Next {
        let start = self.os.time_ms();
        while let Some(job) = &mut self.job {
            match job.step(&mut self.os) {
                Ok(true) if self.os.time_ms() - start < 50 => continue,
                Ok(true) => {}
                Ok(false) => self.end_job(Ok(())),
                Err(e) => self.end_job(Err(e)),
            }
            return Next::Redraw;
        }
        if start - self.read_at > REFRESH_MS && self.entries.len() <= REFRESH_MAX && self.refresh() {
            return Next::Redraw;
        }
        let wanted = self.pictures();
        if self.previews.step(&mut self.os, &wanted, &[ICON, LARGE]) {
            return Next::Redraw;
        }
        Next::Same
    }

    fn resize(&mut self, w: i32, h: i32) {
        (self.w, self.h) = (w, h);
        self.popup = None;
        // In the language there is now.
        self.read_places();
        self.details = Details::default();
        self.read_details();
    }

    fn draw(&mut self, c: &mut Canvas) {
        // The rows' room changes with the question's row.
        self.list.wheel(0, self.entries.len(), self.list_area());
        self.read_sizes();
        self.read_details();
        draw::draw(self, c);
        if let Some(r) = self.under {
            c.frame(r, self.accent);
            c.frame(Rect::new(r.x + 1, r.y + 1, r.w - 2, r.h - 2), self.accent);
        }
        if let Some(p) = &self.popup {
            p.draw(c, self.accent);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Fake;
    use jui::App;

    const W: i32 = 960;
    const H: i32 = 600;

    fn files() -> Files<Fake> {
        let mut os = Fake::with(&[
            "/arcane/", "/arcane/home/", "/arcane/home/.games/", "/arcane/home/documents/", "/arcane/home/Zoo/", "/arcane/home/b.txt=bee", "/arcane/home/a b.html=<p>",
            "/arcane/home/song.wav=RIFF", "/arcane/home/game.jx=JX", "/arcane/home/README=read me", "/arcane/home/x.bin=\u{1}", "/arcane/home/pic.png=P",
            "/arcane/usb/", "/arcane/usb/usb0/", "/arcane/usb/usb0/bad.jx=JX", "/arcane/system/", "/arcane/system/version.txt=1",
            "/arcane/system/programs/", "/arcane/system/programs/flat.jx=", "/arcane/system/programs/music.jx=", "/arcane/system/programs/edit.jx=",
        ]);
        os.now = 10_000;
        os.append(VIEW_FILE, b"view list\nhidden\n").unwrap();
        Files::new(os, HOME, W, H, 0x48b4dc)
    }

    #[test]
    fn the_words_fit_in_every_language() {
        for l in 0..4 {
            lang::set(l);
            let mut f = files();
            f.choose("b.txt");
            let p = || String::from("/arcane/home/b.txt");
            for ask in [None, Some(Ask::NewFolder(Field::new(""))), Some(Ask::Rename(Field::new("a"), p())), Some(Ask::Delete(vec![p()], true, false)), Some(Ask::Empty(false)), Some(Ask::Run(p(), true))] {
                f.ask = ask;
                let all = f.buttons();
                for (i, (r, a, label, _)) in all.iter().enumerate() {
                    assert!(jui::text_width(label, 1) + 8 <= r.w, "{label:?}");
                    assert!(all[..i].iter().all(|b| b.0.intersect(*r).is_empty()), "{a:?}");
                }
                if let Some(yes) = all.iter().find(|b| b.1 == Act::Yes) {
                    assert!(16 + jui::text_width(&f.strip_text(), 1) < yes.0.x, "{}", f.strip_text());
                }
                if matches!(f.ask, Some(Ask::NewFolder(_) | Ask::Rename(..))) {
                    assert!(f.field_area().w > 300, "{l}");
                }
            }
            for (name, _) in &f.places {
                assert!(jui::text_width(name, 1) <= f.place_row(0).right() - 48, "{name:?}");
            }
            for k in [Kind::Folder, Kind::Page, Kind::Picture, Kind::Sound, Kind::Text, Kind::Program, Kind::Other] {
                assert!(jui::text_width(k.name(), 1) <= 84, "{:?}", k.name());
            }
            for (r, by, name) in f.columns() {
                assert!(by == Column::Name || jui::text_width(&name, 1) + 16 <= r.w, "{name:?}");
            }
            for label in [t!("size"), t!("kind"), t!("where")] {
                assert!(jui::text_width(label, 1) < 56, "{label:?}");
            }
        }
        // A window told of the new language says it at once.
        let mut f = files();
        lang::set(1);
        f.resize(W, H);
        assert!(f.places.iter().any(|p| p.0 == "mes fichiers"));
        assert_eq!(f.buttons()[2].2, "nouveau dossier");
    }

    fn names(f: &Files<Fake>) -> Vec<&str> {
        f.entries.iter().map(|e| e.name.as_str()).collect()
    }

    fn keys(f: &mut Files<Fake>, all: &[u32]) {
        for &k in all {
            f.event(Event::Key(k));
        }
    }

    fn text(f: &mut Files<Fake>, s: &str) {
        for c in s.chars() {
            f.event(Event::Key(c as u32));
        }
    }

    fn open(f: &mut Files<Fake>, name: &str) {
        f.choose(name);
        f.event(Event::Key(key::ENTER));
    }

    fn press(f: &mut Files<Fake>, a: Act) {
        let r = f.buttons().into_iter().find(|b| b.1 == a).unwrap().0;
        f.event(Event::Click { x: r.x + 3, y: r.y + 3 });
    }

    fn work(f: &mut Files<Fake>) {
        while f.job.is_some() {
            f.tick();
        }
    }

    #[test]
    fn folders_first_then_names() {
        let mut f = files();
        assert_eq!(names(&f), ["documents", "Zoo", ".games", "a b.html", "b.txt", "game.jx", "pic.png", "README", "song.wav", "x.bin"]);
        // Letters find a name; a pause starts another word.
        text(&mut f, "so");
        assert_eq!(f.chosen().unwrap().name, "song.wav");
        f.os.now += 5000;
        text(&mut f, "R");
        assert_eq!(f.chosen().unwrap().name, "README");
        // Down into a folder, up again: it is chosen, and back knows both.
        open(&mut f, "Zoo");
        assert_eq!((f.folder.as_str(), f.entries.len()), ("/arcane/home/Zoo", 0));
        keys(&mut f, &[key::ENTER, key::DELETE, key::ctrl('c')]);
        assert!(f.ask.is_none() && f.os.clip.is_empty(), "nothing chosen, nothing done");
        keys(&mut f, &[key::BACKSPACE]);
        assert_eq!((f.folder.as_str(), f.chosen().unwrap().name.as_str()), (HOME, "Zoo"));
        press(&mut f, Act::Back);
        assert_eq!(f.folder, "/arcane/home/Zoo");
    }

    #[test]
    fn icons_or_rows_and_it_is_remembered() {
        let mut f = files();
        f.choose("Zoo");
        press(&mut f, Act::Grid);
        assert!(f.grid && f.chosen().unwrap().name == "Zoo", "what was chosen still is");
        assert_eq!(f.os.text(VIEW_FILE), "view icons\nhidden\n");
        // Four side by side.
        assert_eq!(f.list_area().w / CELL.0, 4);
        for (k, name) in [(key::DOWN, "game.jx"), (key::RIGHT, "pic.png"), (key::UP, ".games"), (key::LEFT, "Zoo")] {
            keys(&mut f, &[k]);
            assert_eq!(f.chosen().unwrap().name, name);
        }
        // Two clicks on a cell open it.
        let r = f.list.rows(f.entries.len(), f.list_area()).nth(1).unwrap().1;
        for _ in 0..2 {
            f.event(Event::Click { x: r.x + 50, y: r.y + 30 });
        }
        assert_eq!(f.folder, "/arcane/home/Zoo");
        assert!(f.grid, "the next folder too");
        for (w, h) in [(960, 600), (300, 160), (120, 16)] {
            f.resize(w, h);
            f.draw(&mut Canvas::new(&mut vec![0; (w * h) as usize], w, h));
        }
        // The next window: as this one was, until it is told otherwise.
        let mut f = Files::new(f.os, HOME, W, H, 0);
        assert!(f.grid);
        keys(&mut f, &[key::ctrl('g')]);
        assert!(!f.grid && f.os.text(VIEW_FILE) == "view list\nhidden\n");
        assert!(!Files::new(f.os, HOME, W, H, 0).grid);
    }

    #[test]
    fn opens_each_kind_with_its_program() {
        let mut f = files();
        for n in ["a b.html", "b.txt", "song.wav", "README"] {
            open(&mut f, n);
        }
        let p = |n: &str| kinds::program_path(n);
        let want = [
            (p("flat"), "open app.zen_browser.zen /arcane/home/a b.html"),
            (p("edit"), "/arcane/home/b.txt"),
            (p("music"), "/arcane/home/song.wav"),
            (p("edit"), "/arcane/home/README"),
        ];
        assert_eq!(f.os.started, want.map(|(a, b)| (a, String::from(b))));
        // Not a kind it knows; a program that is not there.
        open(&mut f, "x.bin");
        assert!(f.message.1 && f.message.0.contains("nothing that opens x.bin"));
        open(&mut f, "pic.png");
        assert!(f.message.1 && f.message.0.starts_with("view "));
        assert_eq!(f.os.started.len(), 4);
    }

    #[test]
    fn installed_applications_open_what_they_say() {
        let mut f = files();
        for (path, text) in [
            // Its picture comes first, as flat writes it.
            ("/arcane/menu/a.Pdf", format!("menu 1\napp a.Pdf\nname Papers\nrun flat open a.Pdf\n{}opens application/pdf image/png\n", format!("{}\n", "0".repeat(384)).repeat(48)).as_str()),
            ("/arcane/menu/b.Draw", "menu 1\nname Draw\nopens image/png\n"),
            ("/arcane/menu/c.Game", "menu 1\nname Game\n"),
            ("/arcane/home/my paper.pdf", "text, by chance"),
        ] {
            f.os.append(path, text.as_bytes()).unwrap();
        }
        f.os.make_folder("/arcane/menu").unwrap();
        f.os.now += 3000;
        f.tick();
        let flat = |a: &str| (kinds::program_path("flat"), String::from(a));
        open(&mut f, "my paper.pdf");
        assert_eq!(f.os.started, [flat("open a.Pdf /arcane/home/my paper.pdf")]);
        // One arcane opens itself: asked for, and with the second one.
        f.choose("pic.png");
        press(&mut f, Act::OpenWith);
        assert_eq!(f.strip_text(), "open pic.png with Papers?");
        press(&mut f, Act::No);
        assert_eq!(f.strip_text(), "open pic.png with Draw?");
        keys(&mut f, &[key::TAB, key::TAB, key::ENTER]);
        assert_eq!(f.os.started[1], flat("open b.Draw /arcane/home/pic.png"));
        keys(&mut f, &[key::ctrl('o'), key::ESCAPE]);
        assert!(f.ask.is_none() && f.os.started.len() == 2);
        f.choose("song.wav");
        assert!(!f.buttons().iter().any(|b| b.1 == Act::OpenWith));
        keys(&mut f, &[key::ctrl('o')]);
        assert!(f.ask.is_none() && f.message.1);
    }

    #[test]
    fn programs_run_after_asking_and_not_from_a_stick() {
        let mut f = files();
        open(&mut f, "game.jx");
        keys(&mut f, &[key::ENTER]);
        assert!(f.os.started.is_empty() && f.ask.is_none(), "enter twice runs nothing");
        open(&mut f, "game.jx");
        keys(&mut f, &[key::TAB, key::ENTER]);
        assert_eq!(f.os.started, [("/arcane/home/game.jx".into(), "".into())]);
        f.go("/arcane/usb/usb0", true);
        open(&mut f, "bad.jx");
        assert!(f.ask.is_none() && f.message.1);
    }

    #[test]
    fn new_folder_rename_delete() {
        let mut f = files();
        keys(&mut f, &[key::ctrl('n')]);
        text(&mut f, "a/b");
        keys(&mut f, &[key::ENTER]);
        assert!(f.ask.is_some() && f.message.1, "a bad name is asked again");
        keys(&mut f, &[key::BACKSPACE, key::BACKSPACE, key::ENTER]);
        assert!(f.os.has("/arcane/home/a") && f.chosen().unwrap().name == "a");
        // The name of something else: refused, nothing lost.
        keys(&mut f, &[key::ctrl('r'), key::BACKSPACE]);
        text(&mut f, "Zoo");
        keys(&mut f, &[key::ENTER]);
        assert!(f.message.1 && f.os.has("/arcane/home/a"));
        // A file keeps its ending: the name before it is chosen.
        f.choose("b.txt");
        keys(&mut f, &[key::ctrl('r')]);
        text(&mut f, "bee");
        keys(&mut f, &[key::ENTER]);
        assert_eq!(f.os.text("/arcane/home/bee.txt"), "bee");
        assert_eq!(f.chosen().unwrap().name, "bee.txt");
        // Deleted: in the bin.
        press(&mut f, Act::Delete);
        assert!(f.ask.is_none() && f.os.has("/arcane/home/.bin/bee.txt") && !names(&f).contains(&"bee.txt"));
    }

    #[test]
    fn a_click_on_a_column_sorts_by_it() {
        let mut f = files();
        let click = |f: &mut Files<Fake>, i: usize| {
            let r = f.columns()[i].0;
            f.event(Event::Click { x: r.x + 40, y: r.y + 5 });
        };
        f.choose("README");
        click(&mut f, 1);
        assert_eq!(names(&f), ["documents", "Zoo", ".games", "pic.png", "x.bin", "game.jx", "a b.html", "b.txt", "song.wav", "README"]);
        assert_eq!(f.chosen().unwrap().name, "README", "still chosen");
        click(&mut f, 1);
        assert_eq!(names(&f)[..5], ["Zoo", "documents", ".games", "README", "song.wav"], "backwards, folders first still");
        click(&mut f, 2);
        assert_eq!(names(&f)[3..], ["README", "x.bin", "pic.png", "game.jx", "song.wav", "b.txt", "a b.html"]);
        // As much in the next folder; no columns over icons.
        open(&mut f, "Zoo");
        assert!(f.columns()[2].2.ends_with('^') && !f.columns()[0].2.ends_with('^'));
        f.act(Act::Grid);
        assert!(f.columns().iter().all(|c| c.0.is_empty()));
    }

    #[test]
    fn names_with_a_dot_are_hidden() {
        let mut f = files();
        let r = f.list_area();
        f.event(Event::Menu { x: r.x + 50, y: r.bottom() - 60 });
        keys(&mut f, &[key::UP, key::ENTER]);
        assert!(!names(&f).contains(&".games") && names(&f).contains(&"b.txt"));
        let mut f = Files::new(f.os, HOME, W, H, 0);
        assert!(!names(&f).contains(&".games"), "remembered");
        // In the bin nothing is.
        f.os.append("/arcane/home/.x", b"x").unwrap();
        assert!(f.throw("/arcane/home/.x"));
        f.go(BIN, true);
        assert_eq!(names(&f), [".x"]);
        keys(&mut f, &[key::ctrl('d')]);
        f.go(HOME, true);
        assert!(names(&f).contains(&".games"));
    }

    #[test]
    fn several_at_once() {
        let mut f = files();
        let row = |f: &Files<Fake>, name: &str| {
            let i = f.entries.iter().position(|e| e.name == name).unwrap();
            let r = f.list.rows(f.entries.len(), f.list_area()).nth(i).unwrap().1;
            (r.x + 20, r.y + 5)
        };
        let click = |f: &mut Files<Fake>, name: &str, held| {
            let (x, y) = row(f, name);
            f.os.held = held;
            f.event(Event::Click { x, y });
            f.event(Event::Release { x, y });
            f.os.held = (false, false);
        };
        let chosen = |f: &Files<Fake>| f.paths().iter().map(|p| String::from(split(p).1)).collect::<Vec<_>>();
        click(&mut f, "b.txt", (false, false));
        click(&mut f, "README", (false, true));
        click(&mut f, "x.bin", (false, true));
        click(&mut f, "x.bin", (false, true));
        assert_eq!(chosen(&f), ["b.txt", "README"]);
        assert_eq!(f.message.0, "2 chosen");
        f.draw(&mut Canvas::new(&mut vec![0; (W * H) as usize], W, H));
        keys(&mut f, &[key::F2]);
        assert!(f.ask.is_none() && f.message.1);
        // Copied and moved together.
        keys(&mut f, &[key::ctrl('c')]);
        assert_eq!(f.os.clip, "/arcane/home/b.txt\n/arcane/home/README");
        f.go("/arcane/usb/usb0", true);
        keys(&mut f, &[key::ctrl('v')]);
        work(&mut f);
        assert_eq!(names(&f), ["b.txt", "bad.jx", "README"]);
        keys(&mut f, &[key::HOME]);
        f.os.held.0 = true;
        keys(&mut f, &[key::DOWN]);
        f.os.held.0 = false;
        assert_eq!(chosen(&f), ["b.txt", "bad.jx"]);
        keys(&mut f, &[key::ctrl('x')]);
        f.go("/arcane/home/documents", true);
        keys(&mut f, &[key::ctrl('v')]);
        work(&mut f);
        assert_eq!(names(&f), ["b.txt", "bad.jx"]);
        assert!(!f.os.has("/arcane/usb/usb0/b.txt") && f.os.has("/arcane/usb/usb0/README"));
        // Dragged by one of them, to a folder; an arrow or a click ends it.
        f.go(HOME, true);
        click(&mut f, "b.txt", (false, false));
        click(&mut f, "song.wav", (true, false));
        assert_eq!(chosen(&f), ["b.txt", "game.jx", "pic.png", "README", "song.wav"]);
        let (x, y) = row(&f, "Zoo");
        f.dropped("/arcane/home/pic.png".into(), x, y);
        assert!(f.os.has("/arcane/home/Zoo/README") && f.os.has("/arcane/home/Zoo/b.txt") && !f.os.has("/arcane/home/song.wav"));
        open(&mut f, "Zoo");
        keys(&mut f, &[key::ctrl('a')]);
        assert_eq!(f.paths().len(), 5);
        click(&mut f, "README", (false, false));
        assert_eq!(chosen(&f), ["README"]);
        // In the bin and back.
        keys(&mut f, &[key::ctrl('a'), key::DELETE]);
        assert!(f.entries.is_empty() && f.ask.is_none());
        f.go(BIN, true);
        keys(&mut f, &[key::ctrl('a'), key::F2]);
        assert!(f.entries.is_empty() && f.os.has("/arcane/home/Zoo/README"));
        // On a stick, one question for all.
        f.os.append("/arcane/usb/usb0/more", b"1").unwrap();
        f.go("/arcane/usb/usb0", true);
        keys(&mut f, &[key::ctrl('a'), key::DELETE]);
        assert_eq!(f.strip_text(), "delete 2 things? it does not come back");
        press(&mut f, Act::Yes);
        work(&mut f);
        assert!(f.entries.is_empty());
    }

    #[test]
    fn the_bin() {
        let mut f = files();
        assert!(f.places.iter().all(|p| p.1 != BIN), "none before the first");
        // Two of one name, of two folders; and a folder.
        f.os.append("/arcane/home/documents/b.txt", b"other").unwrap();
        f.choose("b.txt");
        keys(&mut f, &[key::DELETE]);
        open(&mut f, "documents");
        keys(&mut f, &[key::DELETE]);
        f.go(HOME, true);
        f.dropped("/arcane/home/Zoo".into(), f.place_row(f.places.len() - 1).x + 2, f.place_row(f.places.len() - 1).y + 2);
        f.go(BIN, true);
        assert_eq!(names(&f), ["Zoo", "b 2.txt", "b.txt"]);
        // Back where they were, or home when that is gone; over nothing.
        f.choose("Zoo");
        keys(&mut f, &[key::F2]);
        assert!(f.os.has("/arcane/home/Zoo") && !f.message.1);
        f.choose("b 2.txt");
        press(&mut f, Act::Rename);
        assert_eq!(f.os.text("/arcane/home/documents/b 2.txt"), "other");
        f.os.append("/arcane/home/b.txt", b"new").unwrap();
        f.choose("b.txt");
        press(&mut f, Act::Rename);
        assert_eq!((f.os.text("/arcane/home/b.txt"), f.os.text("/arcane/home/b 2.txt")), ("new".into(), "bee".into()));
        // Nothing in it: nothing to empty.
        keys(&mut f, &[key::ctrl('n')]);
        assert!(f.ask.is_none());
        f.go("/arcane/home/documents", true);
        keys(&mut f, &[key::DELETE]);
        f.os.delete("/arcane/home/documents").unwrap();
        f.go(BIN, true);
        keys(&mut f, &[key::F2]);
        assert!(f.os.has("/arcane/home/b 3.txt") || f.os.has("/arcane/home/b 2 2.txt"));
        // In the bin deleting is for good, and Enter alone keeps.
        f.go(HOME, true);
        for name in ["README", "Zoo", "b.txt"] {
            f.choose(name);
            keys(&mut f, &[key::DELETE]);
        }
        f.go(BIN, true);
        f.choose("README");
        keys(&mut f, &[key::DELETE, key::ENTER]);
        assert!(f.os.has("/arcane/home/.bin/README"));
        press(&mut f, Act::Delete);
        press(&mut f, Act::Yes);
        work(&mut f);
        assert!(!f.os.has("/arcane/home/.bin/README") && f.os.has(BIN_LIST));
        press(&mut f, Act::NewFolder);
        keys(&mut f, &[key::ENTER]);
        assert_eq!(f.entries.len(), 2);
        press(&mut f, Act::NewFolder);
        press(&mut f, Act::Yes);
        work(&mut f);
        assert!(f.entries.is_empty() && f.folder == BIN && f.os.has(BIN) && !f.os.has(BIN_LIST));
        // What holds the bin does not go into it; a stick has none.
        for path in [HOME, "/arcane/usb/usb0/bad.jx"] {
            assert!(!f.throw(path));
        }
    }

    #[test]
    fn copy_cut_paste() {
        let mut f = files();
        f.choose("b.txt");
        keys(&mut f, &[key::ctrl('c'), key::ctrl('v')]);
        assert_eq!(f.os.clip, "/arcane/home/b.txt");
        work(&mut f);
        assert_eq!(f.os.text("/arcane/home/b 2.txt"), "bee");
        // Cut, and pasted on the same disk.
        f.choose("b.txt");
        keys(&mut f, &[key::ctrl('x'), key::ctrl('v')]);
        assert!(f.message.1, "already here");
        open(&mut f, "documents");
        keys(&mut f, &[key::ctrl('v')]);
        assert!(f.job.is_none() && !f.os.has("/arcane/home/b.txt"));
        assert_eq!(f.os.text("/arcane/home/documents/b.txt"), "bee");
        // To a stick: copied, then deleted.
        keys(&mut f, &[key::ctrl('x')]);
        f.go("/arcane/usb/usb0", true);
        keys(&mut f, &[key::ctrl('v')]);
        work(&mut f);
        assert!(f.os.has("/arcane/usb/usb0/b.txt") && !f.os.has("/arcane/home/documents/b.txt"));
        // Words in the clipboard are no file.
        f.os.clip = "hello".into();
        keys(&mut f, &[key::ctrl('v')]);
        assert!(f.message.1 && f.job.is_none());
    }

    #[test]
    fn dragged_out_and_dropped_in() {
        let mut f = files();
        f.resize(W, H);
        let place = |f: &Files<Fake>, name: &str| {
            let (area, i) = (f.list_area(), f.entries.iter().position(|e| e.name == name).unwrap());
            let r = f.list.rows(f.entries.len(), area).nth(i).unwrap().1;
            (r.x + 20, r.y + 5)
        };
        let (x, y) = place(&f, "b.txt");
        f.event(Event::Drag { x: x + 9, y });
        f.event(Event::Click { x, y });
        f.event(Event::Drag { x: x + 3, y });
        assert!(f.os.dragged.is_empty(), "not yet");
        f.event(Event::Drag { x: x + 9, y });
        f.event(Event::Drag { x: x + 19, y });
        let want = (String::from("/arcane/home/b.txt"), String::from("edit\t/arcane/home/b.txt\n"));
        assert_eq!(f.os.dragged, [want], "once");
        // Over a folder's row, that row; else the folder that is open.
        let (x, y) = place(&f, "Zoo");
        f.event(Event::Over { x, y });
        assert_eq!(f.target(x, y).unwrap().1, "/arcane/home/Zoo");
        assert!(f.under.is_some_and(|r| r.contains(x, y) && r.h < 40));
        f.event(Event::Over { x: -1, y: -1 });
        assert!(f.under.is_none());
        f.dropped("/arcane/home/b.txt".into(), x, y);
        assert!(f.os.has("/arcane/home/Zoo/b.txt") && !f.os.has("/arcane/home/b.txt"), "moved");
        // Back where it is, or into itself: nothing.
        f.dropped("/arcane/home/README".into(), x, f.list_area().bottom() - 3);
        f.dropped("/arcane/home/Zoo".into(), x, y);
        assert!(f.os.has("/arcane/home/README") && f.os.has("/arcane/home/Zoo") && f.job.is_none());
        // From a stick, a copy.
        f.dropped("/arcane/usb/usb0/bad.jx".into(), x, y);
        work(&mut f);
        assert!(f.os.has("/arcane/home/Zoo/bad.jx") && f.os.has("/arcane/usb/usb0/bad.jx"));
    }

    #[test]
    fn arcanes_own_folder_says_no() {
        let mut f = files();
        f.go("/arcane/system", true);
        keys(&mut f, &[key::ctrl('n'), 'a' as u32, key::ENTER]);
        assert!(f.message.1 && f.message.0.contains("arcane keeps that"));
        f.choose("version.txt");
        keys(&mut f, &[key::DELETE, key::LEFT, key::ENTER]);
        work(&mut f);
        assert!(f.message.1 && f.os.has("/arcane/system/version.txt"));
    }

    #[test]
    fn sees_what_others_change() {
        let mut f = files();
        let mut px = vec![0u32; (W * H) as usize];
        f.draw(&mut Canvas::new(&mut px, W, H));
        f.choose("README");
        f.os.now += 3000;
        assert_eq!(f.tick(), Next::Same);
        f.os.append("/arcane/home/a.txt", b"new").unwrap();
        f.os.now += 3000;
        assert_eq!(f.tick(), Next::Redraw);
        assert_eq!(f.chosen().unwrap().name, "README");
        // A stick taken out while it is open.
        f.go("/arcane/usb/usb0", true);
        f.os.delete("/arcane/usb/usb0/bad.jx").unwrap();
        f.os.delete("/arcane/usb/usb0").unwrap();
        f.os.now += 3000;
        assert_eq!(f.tick(), Next::Redraw);
        assert!(f.folder == HOME && f.message.1);
    }

    #[test]
    fn a_text_starts_like_this() {
        assert_eq!(first_lines("abcdef\n\n\tx\nlast", 5, 4), ["abcde", "f", "", "    x"]);
        assert!(first_lines("", 5, 4).is_empty());
    }

    #[test]
    fn the_right_button_says_what_can_be_done() {
        let mut f = files();
        let r = f.list_area();
        // On the first file: chosen, then in the bin.
        let i = f.entries.iter().position(|e| e.name == "b.txt").unwrap() as i32;
        f.event(Event::Menu { x: r.x + 50, y: r.y + i * 26 + 5 });
        assert_eq!(f.chosen().unwrap().name, "b.txt");
        f.draw(&mut Canvas::new(&mut vec![0; (W * H) as usize], W, H));
        keys(&mut f, &[key::UP, key::ENTER]);
        assert!(f.popup.is_none() && f.os.has("/arcane/home/.bin/b.txt"));
        keys(&mut f, &[key::F2]);
        assert!(matches!(f.ask, Some(Ask::Rename(..))));
        // Under the last one: what can be done here.
        f.event(Event::Menu { x: r.x + 50, y: r.bottom() - 60 });
        keys(&mut f, &[key::DOWN, key::DOWN, key::ENTER]);
        assert!(matches!(f.ask, Some(Ask::NewFolder(_))));
        f.event(Event::Menu { x: 5, y: 60 });
        assert!(f.popup.is_none());
    }

    #[test]
    fn clicks_and_small_windows() {
        let mut f = files();
        // Two clicks on the second row open it.
        let r = f.list_area();
        for _ in 0..2 {
            f.event(Event::Click { x: r.x + 50, y: r.y + 30 });
        }
        assert_eq!(f.folder, "/arcane/home/Zoo");
        let crumb = f.crumbs().into_iter().find(|c| c.1 == "arcane").unwrap().0;
        f.event(Event::Click { x: crumb.x + 2, y: crumb.y + 2 });
        assert_eq!(f.folder, "/arcane");
        let i = f.places.iter().position(|p| p.0 == "usb0").unwrap();
        let r = f.place_row(i);
        f.event(Event::Click { x: r.x + 2, y: r.y + 2 });
        assert_eq!(f.folder, "/arcane/usb/usb0");
        // A click beside a question drops it.
        keys(&mut f, &[key::DELETE]);
        f.event(Event::Click { x: 400, y: 300 });
        assert!(f.ask.is_none() && f.os.has("/arcane/usb/usb0/bad.jx"));
        // Draws in any size, with any path.
        let deep = format!("/arcane/{}", ["a long name of a folder"; 9].join("/"));
        for (w, h) in [(960, 600), (640, 400), (300, 160), (120, 16)] {
            f.w = w;
            f.h = h;
            f.folder = deep.clone();
            f.act(Act::NewFolder);
            f.draw(&mut Canvas::new(&mut vec![0; (w * h) as usize], w, h));
            assert!(!f.crumbs().is_empty());
        }
    }
}
