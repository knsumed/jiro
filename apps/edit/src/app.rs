//! What the window does: the keys, the mouse, the questions, the files, and
//! how it all looks.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use lang::{t, text};

use jui::{button, key, look, text_width, ui, Button, Canvas, Event, Field, Next, Picked, Popup, Rect, CELL_H, CELL_W};

use crate::text::Text;
use crate::Os;

const HOME: &str = "/arcane/home/";
/// The biggest file: every change goes through all of the text.
const SIZE_MAX: u32 = 2 << 20;
/// What is not saved is kept this often.
const KEEP_MS: u64 = 5000;
/// Kept files of one text, in one place.
const KEPT_MAX: usize = 9;
const DOUBLE_MS: u64 = 500;
/// Left of the text.
const MARGIN: i32 = 12;

/// A question at the bottom of the window.
#[derive(PartialEq)]
enum Ask {
    Find,
    Open,
    SaveAs,
    /// The file is there already.
    Replace(String),
    /// Opening this path drops what is not saved.
    Drop(String),
    /// What is in this file was not saved the last time.
    Kept(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Open,
    Save,
    SaveAs,
    Find,
    Yes,
    No,
}

pub struct Edit<O: Os> {
    os: O,
    w: i32,
    h: i32,
    accent: u32,
    /// Empty: no name yet.
    path: String,
    text: Text,
    /// The file has `\r\n` at the end of each line.
    crlf: bool,
    /// `text.state` as the file is, and as the kept file is.
    saved: u64,
    kept: u64,
    kept_at: u64,
    /// The kept file, if there is one.
    kept_in: Option<String>,
    /// Kept files deleted here: another window may make them again, so this
    /// one takes other names.
    gone: Vec<String>,
    top: usize,
    ask: Option<Ask>,
    /// What is typed at Find, Open and SaveAs.
    field: Field,
    message: (String, bool),
    clicked: (u64, usize),
    dragging: bool,
    popup: Option<Popup>,
}

/// Whether two paths may name the same file (a stick takes `A` for `a`).
fn same(a: &str, b: &str) -> bool {
    let parts = |p: &str| {
        let mut v: Vec<String> = Vec::new();
        for n in p.split('/').filter(|n| !matches!(*n, "" | ".")) {
            if n == ".." {
                v.pop();
            } else {
                v.push(n.to_lowercase());
            }
        }
        v
    };
    parts(a) == parts(b)
}

/// Where what is not saved of `path` may be: beside it, or at home (from a
/// stick that is full, or from arcane's own folder) under its whole path, so
/// that two files of one name are not taken for each other. Each has a few
/// names: what another window or an earlier time kept is never written over.
fn kept_paths(path: &str) -> impl Iterator<Item = String> {
    let beside = if path.is_empty() { format!("{HOME}new text") } else { String::from(path) };
    let home = format!("{HOME}{}", path.trim_start_matches('/').replace('/', "_"));
    let places = if path.is_empty() { Vec::from([beside]) } else { Vec::from([beside, home]) };
    places.into_iter().flat_map(|p| (1..=KEPT_MAX).map(move |n| if n == 1 { format!("{p}.unsaved") } else { format!("{p}.unsaved{n}") }))
}

impl<O: Os> Edit<O> {
    pub fn new(os: O, path: &str, w: i32, h: i32, accent: u32) -> Edit<O> {
        let mut e = Edit {
            os,
            w,
            h,
            accent,
            path: String::new(),
            text: Text::new(String::new(), 80),
            crlf: false,
            saved: 0,
            kept: 0,
            kept_at: 0,
            kept_in: None,
            gone: Vec::new(),
            top: 0,
            ask: None,
            field: Field::new(""),
            message: (String::new(), false),
            clicked: (0, 0),
            dragging: false,
            popup: None,
        };
        e.set(String::new());
        if !path.is_empty() {
            e.open(path);
        }
        if e.path.is_empty() && e.ask.is_none() {
            e.look_for_kept();
        }
        e
    }

    // Where things are.

    fn area(&self) -> Rect {
        Rect::new(0, 40, self.w - jui::SCROLLBAR, self.strip().y - 40)
    }

    fn strip(&self) -> Rect {
        let h = if self.ask.is_some() { 44 } else { 0 };
        Rect::new(0, self.h - 24 - h, self.w, h)
    }

    fn field_area(&self) -> Rect {
        let s = self.strip();
        let x = (text_width(&self.strip_text(), 1) + 24).max(92);
        let end = self.buttons().iter().find(|b| b.1 == Act::Yes).map_or(s.w, |b| b.0.x);
        Rect::new(x, s.y + 9, (end - 8 - x).min(560), 26)
    }

    fn fits(&self) -> usize {
        ((self.area().h - 8) / CELL_H).max(1) as usize
    }

    fn cols(&self) -> usize {
        ((self.area().w - 2 * MARGIN) / CELL_W).max(10) as usize
    }

    fn buttons(&self) -> Vec<(Rect, Act, &'static str, Button)> {
        let mut b = Vec::new();
        let mut x = self.w - 8;
        for (a, label) in [(Act::Find, t!("find")), (Act::SaveAs, t!("save as")), (Act::Save, t!("save")), (Act::Open, t!("open"))] {
            let w = text_width(label, 1) + 24;
            x -= w + 6;
            let main = a == Act::Save && self.changed();
            b.push((Rect::new(x + 6, 6, w, 28), a, label, if main { Button::Main } else { Button::Plain }));
        }
        let (yes, no) = match &self.ask {
            None => return b,
            Some(Ask::Find) => (t!("next"), t!("done")),
            Some(Ask::Open) => (t!("open"), t!("cancel")),
            Some(Ask::SaveAs) => (t!("save"), t!("cancel")),
            Some(Ask::Replace(_)) => (t!("replace"), t!("cancel")),
            Some(Ask::Drop(_)) => (t!("drop"), t!("cancel")),
            Some(Ask::Kept(_)) => (t!("take back"), t!("delete")),
        };
        // Enter never drops what someone wrote.
        let main = self.enter_says();
        let look = |a| if main == Some(a) { Button::Main } else { Button::Plain };
        let s = self.strip();
        let (first, second) = jui::answers(s, yes, no);
        b.push((first, Act::Yes, yes, look(Act::Yes)));
        b.push((second, Act::No, no, look(Act::No)));
        b
    }

    fn enter_says(&self) -> Option<Act> {
        Some(match self.ask.as_ref()? {
            Ask::Replace(_) | Ask::Drop(_) => Act::No,
            _ => Act::Yes,
        })
    }

    // Files.

    fn changed(&self) -> bool {
        self.text.state != self.saved
    }

    fn say(&mut self, text: String) {
        self.message = (text, false);
    }

    fn fail(&mut self, text: String) {
        self.message = (text, true);
    }

    fn set(&mut self, text: String) {
        self.text = Text::new(text, self.cols());
        (self.saved, self.kept, self.top) = (0, 0, 0);
    }

    /// The text of a file, and whether its lines end in `\r\n`.
    fn read(&mut self, path: &str) -> Result<(String, bool), &'static str> {
        if self.os.size(path).is_some_and(|n| n > SIZE_MAX) {
            return Err(t!("it is bigger than 2 MiB"));
        }
        let b = self.os.read(path).ok_or(t!("it could not be read"))?;
        let text = String::from_utf8(b).ok().filter(|t| !t.contains('\0')).ok_or(t!("it is not a text"))?;
        // One line without its \r and the file stays as it is, \r shown.
        let crlf = text.contains("\r\n") && text.matches('\n').count() == text.matches("\r\n").count();
        Ok((if crlf { text.replace("\r\n", "\n") } else { text }, crlf))
    }

    fn open(&mut self, path: &str) {
        let path = if path.starts_with('/') { String::from(path) } else { format!("{HOME}{path}") };
        if self.os.is_folder(&path) {
            return self.fail(text!("{} is a folder", path));
        }
        if self.os.size(&path).is_none() {
            self.say(String::from(t!("a new file: the first save makes it")));
            self.crlf = false;
            self.set(String::new());
        } else {
            match self.read(&path) {
                Ok((t, crlf)) => {
                    self.crlf = crlf;
                    self.set(t);
                }
                Err(e) => return self.fail(text!("{} was not opened: {}", path, e)),
            }
        }
        self.path = path;
        // The text this one took the place of was dropped.
        if let Some(p) = self.kept_in.take().filter(|p| !same(p, &self.path)) {
            self.os.delete(&p);
        }
        self.look_for_kept();
    }

    fn look_for_kept(&mut self) {
        if let Some(p) = kept_paths(&self.path).find(|p| self.os.size(p).is_some()) {
            self.ask = Some(Ask::Kept(p));
        }
    }

    fn bytes(&self) -> Vec<u8> {
        if self.crlf { self.text.text.replace('\n', "\r\n") } else { self.text.text.clone() }.into_bytes()
    }

    fn save(&mut self) {
        if self.path.is_empty() {
            return self.act(Act::SaveAs);
        }
        let b = self.bytes();
        if !self.os.write(&self.path, &b) {
            let why = if self.path.starts_with("/arcane/system") { t!("arcane keeps its own files as they are") } else { t!("the disk said no, or is full") };
            return self.fail(text!("not saved: {}", why));
        }
        self.saved = self.text.state;
        if let Some(p) = self.kept_in.take() {
            self.os.delete(&p);
        }
        self.say(String::from(t!("saved")));
    }

    fn save_as(&mut self, path: String) {
        // Under its old name it was kept until now.
        let kept = self.kept_in.take();
        self.path = path;
        self.save();
        if self.changed() {
            self.kept_in = kept;
        } else if let Some(p) = kept.filter(|p| !same(p, &self.path)) {
            self.os.delete(&p);
        }
    }

    /// Puts what is not saved in a file of its own.
    fn keep(&mut self) {
        self.kept_at = self.os.time_ms();
        // Until the question about an older one is answered, that one stays.
        if matches!(self.ask, Some(Ask::Kept(_))) {
            return;
        }
        // (Another window may have deleted it.)
        let there = self.kept_in.as_ref().is_none_or(|p| self.os.size(p).is_some());
        if self.text.state == self.kept && there {
            return;
        }
        if !self.changed() {
            if let Some(p) = self.kept_in.take() {
                self.os.delete(&p);
            }
            self.kept = self.text.state;
            return;
        }
        let b = self.bytes();
        let old = self.kept_in.clone();
        for p in old.iter().cloned().chain(kept_paths(&self.path)) {
            let mine = old.as_ref() == Some(&p);
            if (mine || !self.gone.contains(&p) && self.os.size(&p).is_none()) && self.os.write(&p, &b) {
                self.kept = self.text.state;
                self.kept_in = Some(p);
                return;
            }
        }
    }

    fn take_back(&mut self, from: String) {
        match self.read(&from) {
            Ok((t, _)) => {
                self.text.choose_all();
                self.text.insert(&t);
                self.text.go(0, false);
                self.top = 0;
                // Kept again before that file goes: another window may be the
                // one that keeps it, and makes it again.
                self.kept_in = None;
                self.keep();
                if self.kept_in.is_some() {
                    self.os.delete(&from);
                    self.gone.push(from);
                } else {
                    self.kept = self.text.state;
                    self.kept_in = Some(from);
                }
                self.say(String::from(t!("this is not saved yet")));
            }
            Err(e) => self.fail(text!("{}: {}", from, e)),
        }
    }

    // What the keys and buttons do.

    fn act(&mut self, a: Act) {
        self.message.0.clear();
        let field = |e: &mut Self, ask, text: &str| {
            e.ask = Some(ask);
            e.field = Field::new(text);
        };
        match a {
            Act::Save => self.save(),
            Act::Find => {
                let chosen = self.text.selected().map(|(a, b)| String::from(&self.text.text[a..b]));
                field(self, Ask::Find, chosen.as_deref().filter(|t| t.len() < 100 && !t.contains('\n')).unwrap_or(""));
            }
            Act::Open => {
                let folder = self.path.rfind('/').map_or(String::from(HOME), |i| String::from(&self.path[..=i]));
                field(self, Ask::Open, &folder);
            }
            Act::SaveAs => {
                // A new one: all of the name is chosen, `answer` ends it.
                let new = self.path.is_empty();
                let path = if new { format!("{HOME}documents/{}.txt", t!("new text")) } else { self.path.clone() };
                self.ask = Some(Ask::SaveAs);
                self.field = Field::renaming(&path, new);
            }
            Act::No => {
                if let Some(Ask::Kept(p)) = self.ask.take() {
                    self.os.delete(&p);
                    self.gone.push(p);
                    // There may be more.
                    self.look_for_kept();
                }
            }
            Act::Yes => self.answer(),
        }
    }

    fn answer(&mut self) {
        let Some(ask) = self.ask.take() else { return };
        let typed = String::from(self.field.text.trim());
        match ask {
            Ask::Find => {
                if !typed.is_empty() && !self.text.find(&self.field.text) {
                    self.fail(text!("no {} here", typed));
                }
                self.ask = Some(ask);
                self.show_cursor();
            }
            Ask::Open => self.open_asking(typed),
            Ask::Drop(p) => self.open(&p),
            Ask::SaveAs => {
                let mut path = if typed.starts_with('/') { typed } else { format!("{HOME}{typed}") };
                let name = path.rsplit('/').next().unwrap_or("");
                if self.path.is_empty() && !name.is_empty() && !name.contains('.') && !self.os.is_folder(&path) {
                    path += ".txt";
                }
                if path.ends_with('/') || self.os.is_folder(&path) {
                    self.fail(String::from(t!("that is a folder: a name is missing")));
                    self.ask = Some(Ask::SaveAs);
                } else if path != self.path && self.os.size(&path).is_some() {
                    self.ask = Some(Ask::Replace(path));
                } else {
                    self.save_as(path);
                }
            }
            Ask::Replace(p) => self.save_as(p),
            Ask::Kept(p) => self.take_back(p),
        }
    }

    /// Not before a yes if something here is not saved.
    fn open_asking(&mut self, path: String) {
        if self.changed() {
            self.ask = Some(Ask::Drop(path));
        } else {
            self.open(&path);
        }
    }

    fn typing_in_field(&self) -> bool {
        matches!(self.ask, Some(Ask::Find | Ask::Open | Ask::SaveAs))
    }

    fn key(&mut self, k: u32) {
        const SAVE: u32 = key::ctrl('s');
        const OPEN: u32 = key::ctrl('o');
        const FIND: u32 = key::ctrl('f');
        const NEW: u32 = key::ctrl('n');
        match k {
            SAVE => return self.act(Act::Save),
            OPEN => return self.act(Act::Open),
            NEW => {
                if !self.os.another() {
                    self.fail(text!("{} could not start", "edit"));
                }
                return;
            }
            FIND if self.ask != Some(Ask::Find) => return self.act(Act::Find),
            _ => {}
        }
        if self.ask.is_some() {
            match k {
                key::ENTER | FIND => {
                    if let Some(a) = self.enter_says() {
                        self.act(a);
                    }
                }
                // The question about what was not saved comes back the next
                // time; what is typed now is kept elsewhere.
                key::ESCAPE => self.ask = None,
                _ if self.typing_in_field() => {
                    self.field.key(k);
                }
                _ => {}
            }
            return;
        }
        self.text_key(k);
        self.show_cursor();
    }

    fn text_key(&mut self, k: u32) {
        const ALL: u32 = key::ctrl('a');
        const COPY: u32 = key::ctrl('c');
        const CUT: u32 = key::ctrl('x');
        const PASTE: u32 = key::ctrl('v');
        const UNDO: u32 = key::ctrl('z');
        const REDO: u32 = key::ctrl('y');
        let shift = self.os.shift();
        let page = self.fits() as isize - 1;
        self.message.0.clear();
        match k {
            key::LEFT if self.os.ctrl() => self.text.go(jui::word_before(&self.text.text, self.text.cursor), shift),
            key::RIGHT if self.os.ctrl() => self.text.go(jui::word_after(&self.text.text, self.text.cursor), shift),
            key::HOME if self.os.ctrl() => self.text.go(0, shift),
            key::END if self.os.ctrl() => self.text.go(self.text.text.len(), shift),
            key::LEFT => self.text.left(shift),
            key::RIGHT => self.text.right(shift),
            key::UP => self.text.rows_down(-1, shift),
            key::DOWN => self.text.rows_down(1, shift),
            key::PAGE_UP => self.text.rows_down(-page, shift),
            key::PAGE_DOWN => self.text.rows_down(page, shift),
            key::HOME => self.text.edge(false, shift),
            key::END => self.text.edge(true, shift),
            key::BACKSPACE => self.text.delete(false),
            key::DELETE => self.text.delete(true),
            key::ENTER => self.type_in(&self.text.new_line()),
            key::TAB => self.type_in("    "),
            ALL => self.text.choose_all(),
            COPY | CUT => {
                let Some((a, b)) = self.text.selected() else { return self.fail(String::from(t!("nothing is selected"))) };
                if !self.os.clip_set(&self.text.text[a..b]) {
                    self.fail(String::from(t!("too much for the clipboard: 64 KiB at once")));
                } else if k == CUT {
                    self.text.delete(false);
                }
            }
            PASTE => {
                let clip = self.os.clip_get().unwrap_or_default().replace("\r\n", "\n");
                self.type_in(&clip);
            }
            UNDO => {
                if !self.text.undo() {
                    self.say(String::from(t!("nothing more to undo")));
                }
            }
            REDO => {
                if !self.text.redo() {
                    self.say(String::from(t!("nothing to redo")));
                }
            }
            _ => {
                if let Some(c) = char::from_u32(k).filter(|c| !c.is_control() && k < 0x100 || k > 0x107) {
                    self.type_in(c.encode_utf8(&mut [0; 4]));
                }
            }
        }
    }

    fn type_in(&mut self, s: &str) {
        // As the file is: with a \r on each line, if it has them.
        let size = |t: &str| t.len() + if self.crlf { t.matches('\n').count() } else { 0 };
        if size(&self.text.text) + size(s) > SIZE_MAX as usize {
            return self.fail(String::from(t!("a text here is 2 MiB at most")));
        }
        self.text.insert(s);
    }

    fn show_cursor(&mut self) {
        let row = self.text.row_of(self.text.cursor);
        self.top = self.top.clamp((row + 1).saturating_sub(self.fits()), row);
    }

    fn place_at(&self, x: i32, y: i32) -> usize {
        let a = self.area();
        let row = self.top as i32 + (y - a.y - 4).div_euclid(CELL_H);
        let col = ((x - a.x - MARGIN).max(0) * 2 / CELL_W + 1) / 2;
        self.text.place(row.max(0) as usize, col as usize)
    }

    fn click(&mut self, x: i32, y: i32) {
        self.dragging = false;
        if let Some((_, a, ..)) = self.buttons().into_iter().find(|(r, ..)| r.contains(x, y)) {
            return self.act(a);
        }
        let r = self.field_area();
        if self.typing_in_field() && r.contains(x, y) {
            return self.field.click(x, r);
        }
        if !self.area().contains(x, y) {
            return;
        }
        if self.typing_in_field() {
            self.ask = None;
        }
        let (at, now) = (self.place_at(x, y), self.os.time_ms());
        if self.clicked.1 == at && now - self.clicked.0 < DOUBLE_MS && self.clicked.0 > 0 {
            self.text.choose_word(at);
            self.clicked.0 = 0;
            return;
        }
        self.clicked = (now, at);
        let shift = self.os.shift();
        self.text.go(at, shift);
        self.dragging = true;
    }

    /// The right button on the text.
    fn menu(&mut self, x: i32, y: i32) {
        if !self.area().contains(x, y) || self.ask.is_some() {
            return;
        }
        let at = self.place_at(x, y);
        if self.text.selected().is_none_or(|(a, b)| !(a..=b).contains(&at)) {
            self.text.go(at, false);
        }
        let mut rows = Vec::new();
        if self.text.selected().is_some() {
            rows.extend([(key::ctrl('x'), t!("cut")), (key::ctrl('c'), t!("copy"))]);
        }
        rows.extend([(key::ctrl('v'), t!("paste")), (key::ctrl('a'), t!("select all")), (key::ctrl('z'), t!("undo"))]);
        self.popup = Some(Popup::new(x, y, self.w, self.h, rows));
    }

    fn wheel(&mut self, n: i32) {
        self.top = self.top.saturating_add_signed(3 * n as isize).min(self.text.row_count().saturating_sub(self.fits()));
    }

    // How it looks.

    fn strip_text(&self) -> String {
        match &self.ask {
            Some(Ask::Find) => String::from(t!("find")),
            Some(Ask::Open) => String::from(t!("open")),
            Some(Ask::SaveAs) => String::from(t!("save as")),
            Some(Ask::Replace(p)) => text!("{} is there already: replace it?", p),
            Some(Ask::Drop(_)) => String::from(t!("this text is not saved: drop it?")),
            Some(Ask::Kept(_)) => String::from(t!("the last changes here were not saved: take them back?")),
            None => String::new(),
        }
    }

    fn draw_text(&self, c: &mut Canvas) {
        let a = self.area();
        let glass = ui::glass();
        let back = Rect::new(0, a.y, self.w, a.h);
        if glass {
            // Dark enough to read on, whatever is behind.
            c.fill_alpha(back, ui::mac::FIELD, 120);
        } else {
            c.fill(back, look::BG);
        }
        let (on, ink) = if glass { (ui::mac::deep(self.accent), ui::mac::TEXT) } else { (look::CHOSEN, look::PANEL) };
        c.set_clip(a);
        let sel = self.text.selected().unwrap_or((0, 0));
        let at = self.text.row_of(self.text.cursor);
        for i in self.top..self.text.row_count().min(self.top + self.fits() + 1) {
            let y = a.y + 4 + (i - self.top) as i32 * CELL_H;
            let x = |col: usize| a.x + MARGIN + col as i32 * CELL_W;
            for (k, ch, col, w) in self.text.cells(i) {
                let chosen = k >= sel.0 && k < sel.1;
                if chosen {
                    c.fill(Rect::new(x(col), y, w as i32 * CELL_W, CELL_H), on);
                }
                let (ch, colour) = if ch.is_control() && ch != '\t' { ('?', look::GREY) } else { (ch, look::TEXT) };
                if !ch.is_whitespace() {
                    c.text(x(col), y, ch.encode_utf8(&mut [0; 4]), if chosen { ink } else { colour }, 1, false);
                }
            }
            if i == at {
                c.fill(Rect::new(x(self.text.col(self.text.cursor)), y, 2, CELL_H), self.accent);
            }
        }
        c.set_clip(c.bounds());
        let (all, fits) = (self.text.row_count() as i32, self.fits() as i32);
        if all > fits {
            let h = (a.h * fits / all).max(24);
            let y = a.y + ((a.h - h) as i64 * self.top as i64 / (all - fits) as i64) as i32;
            let bar = Rect::new(a.right() + 2, y.min(a.bottom() - h), jui::SCROLLBAR - 4, h);
            if glass {
                ui::round(c, bar, 2, 0xffffff, 90);
            } else {
                c.fill(bar, look::LINE);
            }
        }
    }
}

impl<O: Os> jui::App for Edit<O> {
    fn event(&mut self, e: Event) -> Next {
        if let Some(p) = self.popup.as_mut().filter(|_| e != Event::Close) {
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
            Event::Key(k) => self.key(k),
            Event::Click { x, y } => self.click(x, y),
            Event::Drag { x, y } if self.dragging => {
                let at = self.place_at(x, y);
                self.text.go(at, true);
                self.show_cursor();
            }
            Event::Wheel(n) => self.wheel(n),
            Event::Close => self.keep(),
            _ => return Next::Same,
        }
        Next::Redraw
    }

    fn dropped(&mut self, path: String, _: i32, _: i32) -> Next {
        self.open_asking(path);
        Next::Redraw
    }

    fn tick(&mut self) -> Next {
        if self.os.time_ms().saturating_sub(self.kept_at) >= KEEP_MS {
            self.keep();
        }
        Next::Same
    }

    fn resize(&mut self, w: i32, h: i32) {
        (self.w, self.h) = (w, h);
        self.popup = None;
        self.text.set_cols(self.cols());
        self.show_cursor();
    }

    fn draw(&mut self, c: &mut Canvas) {
        let glass = ui::glass();
        c.fill(c.bounds(), if glass { ui::CLEAR } else { look::PANEL });
        let line = |c: &mut Canvas, y: i32| {
            let r = Rect::new(0, y, self.w, 1);
            if glass { ui::rule(c, r) } else { c.fill(r, look::DARK_LINE) }
        };
        if glass {
            ui::side(c, Rect::new(0, 0, self.w, 40));
            ui::side(c, Rect::new(0, self.h - 24, self.w, 24));
        }
        self.draw_text(c);
        line(c, 39);
        let buttons = self.buttons();
        let name = if self.path.is_empty() { t!("new text") } else { &self.path };
        let room = buttons.iter().filter(|b| b.0.y == 6).map(|b| b.0.x).min().unwrap_or(self.w) - 60;
        let name = ui::fit_left(name, room);
        let end = ui::text(c, 14, 12, &name, look::TEXT);
        if self.changed() {
            let dot = Rect::new(14 + end.max(ui::width(&name)).min(room) + 10, 17, 7, 7);
            if glass {
                ui::round(c, dot, 4, self.accent, 255);
            } else {
                c.fill(dot, self.accent);
            }
        }
        let s = self.strip();
        if s.h > 0 {
            c.fill(s, if glass { ui::mac::CARD } else { look::BLACK });
            c.fill(Rect::new(0, s.y, s.w, 1), if glass { ui::mac::CARD_EDGE } else { self.accent });
            ui::words(c, 16, s.y + 14, &ui::fit(&self.strip_text(), buttons.iter().find(|b| b.1 == Act::Yes).map_or(s.w, |b| b.0.x) - 32), look::TEXT);
            if self.typing_in_field() {
                self.field.draw(c, self.field_area(), true, self.accent);
            }
        }
        for (r, _, label, kind) in buttons {
            button(c, r, label, kind, self.accent);
        }
        let y = self.h - 24;
        line(c, y);
        let (row, col) = self.text.line_col();
        let place = text!("line {} · column {}", row, col);
        let (text, wrong) = &self.message;
        let left = if !text.is_empty() {
            text.as_str()
        } else if self.changed() {
            t!("not saved")
        } else {
            t!("ctrl+s saves · ctrl+z undoes · ctrl+f finds")
        };
        let (dim, grey, red) = if glass { (ui::mac::DIM, ui::mac::GREY, 0xff8d85) } else { (look::DIM, look::GREY, self.accent) };
        ui::words(c, 14, y + 4, &ui::fit(left, self.w - ui::width(&place) - 40), if *wrong { red } else { dim });
        ui::words(c, self.w - 16 - ui::width(&place), y + 4, &place, grey);
        if let Some(p) = &self.popup {
            p.draw(c, self.accent);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jui::App;
    use std::collections::BTreeMap;

    #[derive(Default)]
    struct Fake {
        files: BTreeMap<String, Vec<u8>>,
        clip: String,
        now: u64,
        shift: bool,
        ctrl: bool,
        others: u32,
    }

    impl Os for Fake {
        fn size(&mut self, path: &str) -> Option<u32> {
            self.files.get(path).map(|f| f.len() as u32)
        }
        fn read(&mut self, path: &str) -> Option<Vec<u8>> {
            self.files.get(path).cloned()
        }
        fn write(&mut self, path: &str, data: &[u8]) -> bool {
            let ok = !path.starts_with("/arcane/system");
            if ok {
                self.files.insert(path.into(), data.into());
            }
            ok
        }
        fn delete(&mut self, path: &str) {
            self.files.remove(path);
        }
        fn is_folder(&mut self, path: &str) -> bool {
            self.files.keys().any(|f| f.starts_with(&format!("{}/", path.trim_end_matches('/'))))
        }
        fn clip_set(&mut self, text: &str) -> bool {
            self.clip = text.into();
            true
        }
        fn clip_get(&mut self) -> Option<String> {
            Some(self.clip.clone())
        }
        fn time_ms(&mut self) -> u64 {
            self.now
        }
        fn shift(&mut self) -> bool {
            self.shift
        }
        fn ctrl(&mut self) -> bool {
            self.ctrl
        }
        fn another(&mut self) -> bool {
            self.others += 1;
            true
        }
    }

    fn open(files: &[(&str, &str)], path: &str) -> Edit<Fake> {
        let files = files.iter().map(|(p, t)| (String::from(*p), t.as_bytes().to_vec())).collect();
        Edit::new(Fake { files, now: 1, ..Fake::default() }, path, 860, 600, look::JINX)
    }

    impl Edit<Fake> {
        fn keys(&mut self, s: &str) {
            for c in s.chars() {
                self.event(Event::Key(if c == '\n' { key::ENTER } else { c as u32 }));
            }
        }
        fn ctrl(&mut self, c: char) {
            self.event(Event::Key(key::ctrl(c)));
        }
        fn file(&self, path: &str) -> Option<&str> {
            self.os.files.get(path).map(|b| std::str::from_utf8(b).unwrap())
        }
        fn press(&mut self, a: Act) {
            let r = self.buttons().into_iter().find(|b| b.1 == a).unwrap().0;
            self.event(Event::Click { x: r.x + 3, y: r.y + 3 });
        }
        fn paint(&mut self) {
            let (w, h) = (self.w, self.h);
            let mut px = vec![0u32; (w * h) as usize];
            self.draw(&mut Canvas::new(&mut px, w, h));
        }
    }

    const NOTES: &str = "/arcane/home/notes.txt";

    #[test]
    fn a_new_text_gets_a_name_and_the_right_button_helps() {
        let mut e = open(&[], "");
        for (typed, name) in [("essai", "essai.txt"), ("essai.txt", "essai.txt"), ("notes.md", "notes.md")] {
            let mut e = open(&[], "");
            e.keys("one two");
            e.ctrl('s');
            e.keys(typed);
            e.keys("\n");
            assert_eq!(e.file(&format!("/arcane/home/documents/{name}")), Some("one two"));
        }
        e.keys("one two");
        e.os.ctrl = true;
        e.event(Event::Key(key::LEFT));
        assert_eq!(e.text.cursor, 4);
        e.event(Event::Key(key::HOME));
        e.os.shift = true;
        e.event(Event::Key(key::RIGHT));
        assert_eq!(e.text.selected(), Some((0, 4)));
        let a = e.area();
        e.event(Event::Menu { x: a.x + MARGIN + CELL_W, y: a.y + 10 });
        e.paint();
        e.event(Event::Key(key::DOWN));
        e.keys("\n");
        assert_eq!((e.text.text.as_str(), e.os.clip.as_str()), ("two", "one "));
        e.ctrl('n');
        assert_eq!(e.os.others, 1);
    }

    #[test]
    fn the_words_fit_in_every_language() {
        for l in 0..4 {
            lang::set(l);
            let mut e = Edit::new(Fake::default(), "", 860, 600, 0);
            for ask in [None, Some(Ask::Find), Some(Ask::Open), Some(Ask::SaveAs), Some(Ask::Replace("/arcane/home/a.txt".into())), Some(Ask::Drop("".into())), Some(Ask::Kept("".into()))] {
                e.ask = ask;
                let all = e.buttons();
                for (i, (r, a, label, _)) in all.iter().enumerate() {
                    assert!(text_width(label, 1) + 8 <= r.w, "{label:?}");
                    assert!(all[..i].iter().all(|b| b.0.intersect(*r).is_empty()), "{a:?}");
                }
                if let Some(yes) = all.iter().find(|b| b.1 == Act::Yes) {
                    assert!(16 + text_width(&e.strip_text(), 1) < yes.0.x, "{}", e.strip_text());
                }
                assert!(!e.typing_in_field() || e.field_area().w > 300, "{l}");
            }
        }
    }

    #[test]
    fn a_file_is_changed_and_saved() {
        let mut e = open(&[(NOTES, "one\r\ntwo\r\n")], "notes.txt");
        e.keys("x\n");
        assert!(e.changed());
        e.ctrl('s');
        assert_eq!((e.file(NOTES), e.changed()), (Some("x\r\none\r\ntwo\r\n"), false));
        e.ctrl('z');
        assert!(e.changed());
        e.ctrl('y');
        assert!(!e.changed(), "the saved text again");
        // Shift selects; cut and paste.
        e.os.shift = true;
        e.event(Event::Key(key::DOWN));
        e.os.shift = false;
        e.ctrl('x');
        assert_eq!((e.os.clip.as_str(), e.text.text.as_str()), ("one\n", "x\ntwo\n"));
        e.ctrl('v');
        assert_eq!(e.text.text, "x\none\ntwo\n");
        e.paint();
    }

    #[test]
    fn what_is_not_saved_is_kept_and_offered() {
        let mut e = open(&[(NOTES, "old")], NOTES);
        e.keys("new ");
        e.tick();
        assert_eq!(e.os.files.len(), 1, "not yet");
        e.event(Event::Close);
        let kept = "/arcane/home/notes.txt.unsaved";
        assert_eq!((e.file(NOTES), e.file(kept)), (Some("old"), Some("new old")));
        // Escape: asked again the next time. Closing leaves both files.
        let mut e = Edit::new(e.os, NOTES, 860, 600, 0);
        assert!(e.ask == Some(Ask::Kept(kept.into())));
        e.paint();
        e.event(Event::Close);
        let mut e = Edit::new(e.os, NOTES, 860, 600, 0);
        e.keys("\n");
        assert_eq!((e.text.text.as_str(), e.changed(), e.file(kept)), ("new old", true, None));
        let kept = "/arcane/home/notes.txt.unsaved2";
        assert_eq!(e.file(kept), Some("new old"));
        e.ctrl('s');
        assert_eq!((e.file(NOTES), e.file(kept)), (Some("new old"), None));
        // Kept in time; undone by hand, it goes.
        e.keys("!");
        e.os.now = 9000;
        e.tick();
        assert_eq!(e.file(kept), Some("!new old"));
        e.ctrl('z');
        e.os.now = 19000;
        e.tick();
        assert_eq!(e.file(kept), None);
    }

    /// The kept file, chosen by its own name, is a file like another.
    #[test]
    fn the_kept_file_itself_is_saved_over_or_opened() {
        let kept = "/arcane/home/notes.txt.unsaved";
        for (act, name) in [(Act::SaveAs, kept), (Act::SaveAs, "/arcane/home/x/../Notes.txt.unsaved"), (Act::Open, kept)] {
            let mut e = open(&[(NOTES, "old")], NOTES);
            e.keys("new ");
            e.event(Event::Close);
            assert_eq!(e.file(kept), Some("new old"));
            e.act(act);
            e.field = Field::new(name);
            e.keys("\n");
            e.act(Act::Yes);
            assert_eq!((e.text.text.as_str(), e.file(kept)), ("new old", Some("new old")), "{name}");
        }
    }

    /// Nothing kept by another window, or before, is ever lost.
    #[test]
    fn what_others_kept_stays() {
        // The question put off, then typing goes on.
        let kept = "/arcane/home/notes.txt.unsaved";
        let mut e = open(&[(NOTES, "old"), (kept, "earlier")], NOTES);
        e.event(Event::Key(key::ESCAPE));
        e.keys("new ");
        e.event(Event::Close);
        assert_eq!((e.file(kept), e.file(&format!("{kept}2"))), (Some("earlier"), Some("new old")));
        // One after the other is offered; taken back, it is kept elsewhere
        // before it goes, for a window that still has it.
        let mut e = Edit::new(e.os, NOTES, 860, 600, 0);
        e.press(Act::No);
        assert!(e.ask == Some(Ask::Kept(format!("{kept}2"))));
        e.press(Act::Yes);
        assert_eq!((e.text.text.as_str(), e.file(kept), e.file(&format!("{kept}2")), e.file(&format!("{kept}3"))), ("new old", None, None, Some("new old")));

        // Two texts without a name; the second is taken for the first, and
        // deletes it: the first is kept again.
        let mut a = open(&[], "");
        a.keys("A");
        a.event(Event::Close);
        let mut b = Edit::new(core::mem::take(&mut a.os), "", 860, 600, 0);
        b.press(Act::No);
        b.keys("B");
        b.event(Event::Close);
        a.os = b.os;
        a.event(Event::Close);
        assert!(["A", "B"].iter().all(|t| a.os.files.values().any(|f| f == t.as_bytes())), "{:?}", a.os.files);

        // The same name in another folder is another file.
        let e = open(&[("/arcane/home/a", "1"), ("/arcane/home/a.unsaved", "2"), ("/arcane/home/docs/a", "3")], "docs/a");
        assert!(e.ask.is_none());

        // What is not dropped after all is still kept.
        let mut e = open(&[(NOTES, "old"), ("/arcane/home/docs/a", "3")], NOTES);
        e.keys("new ");
        e.event(Event::Close);
        e.ctrl('o');
        e.field = Field::new("docs");
        e.keys("\n");
        e.press(Act::Yes);
        assert_eq!((e.text.text.as_str(), e.file(kept)), ("new old", Some("new old")));
    }

    #[test]
    fn long_lines_follow_the_window() {
        let mut e = open(&[(NOTES, &"word ".repeat(100))], NOTES);
        let rows = e.text.row_count();
        e.resize(1700, 900);
        assert!(e.text.row_count() < rows);
        e.resize(860, 600);
        assert_eq!(e.text.row_count(), rows);
        assert!(e.text.cells(0).all(|c| c.2 + c.3 <= e.cols() + 1));
    }

    #[test]
    fn a_text_fits_in_its_file() {
        let line = "x".repeat(1022) + "\r\n";
        let mut e = open(&[(NOTES, &line.repeat(2048))], NOTES);
        e.keys("\n");
        e.event(Event::Key(key::TAB));
        assert!(e.message.1 && !e.changed());
        e.event(Event::Key(key::DELETE));
        e.event(Event::Key(key::DELETE));
        e.keys("\n");
        assert_eq!(e.bytes().len(), SIZE_MAX as usize);
    }

    #[test]
    fn a_new_text_asks_its_name_and_never_replaces_unasked() {
        let mut e = open(&[(NOTES, "mine"), ("/arcane/home/documents/a", "")], "");
        e.keys("hello");
        e.ctrl('s');
        assert!(e.ask == Some(Ask::SaveAs));
        e.field = Field::new("/arcane/home/documents");
        e.keys("\n");
        assert!(e.ask == Some(Ask::SaveAs), "a folder");
        e.field = Field::new("notes.txt");
        e.keys("\n\n");
        assert_eq!((e.file(NOTES), e.changed()), (Some("mine"), true), "Enter keeps the old one");
        e.act(Act::SaveAs);
        e.field = Field::new("notes.txt");
        e.keys("\n");
        e.press(Act::Yes);
        assert_eq!((e.file(NOTES), e.path.as_str(), e.changed()), (Some("hello"), NOTES, false));
    }

    #[test]
    fn files_that_are_no_text_and_arcanes_own() {
        let mut e = open(&[("/arcane/home/x", "a\0b"), ("/arcane/system/startup.txt", "s")], "x");
        assert!(e.message.1 && e.path.is_empty());
        e.open("/arcane/system/startup.txt");
        e.keys("z");
        e.ctrl('s');
        assert!(e.message.1 && e.changed());
        e.event(Event::Close);
        assert_eq!(e.file("/arcane/home/arcane_system_startup.txt.unsaved"), Some("zs"));
    }

    #[test]
    fn opening_another_asks_first() {
        let mut e = open(&[(NOTES, "a"), ("/arcane/home/b", "b")], NOTES);
        e.keys("x");
        e.ctrl('o');
        e.field = Field::new("b");
        e.keys("\n\n");
        assert_eq!(e.text.text, "xa", "Enter keeps it");
        e.ctrl('o');
        e.field = Field::new("b");
        e.keys("\n");
        e.press(Act::Yes);
        assert_eq!((e.text.text.as_str(), e.path.as_str()), ("b", "/arcane/home/b"));
        // Dropped on the window: the same.
        e.dropped(NOTES.into(), 0, 0);
        assert_eq!(e.text.text, "a");
        e.keys("x");
        e.dropped("/arcane/home/b".into(), 0, 0);
        assert_eq!(e.text.text, "xa", "asks first");
    }

    #[test]
    fn the_mouse_and_a_long_text() {
        let long: String = (0..200).map(|i| format!("line {i}\n")).collect();
        let mut e = open(&[(NOTES, &long)], NOTES);
        let at = |col: i32, row: i32| Event::Click { x: MARGIN + col * CELL_W + 1, y: 44 + row * CELL_H + 1 };
        e.event(at(2, 1));
        e.event(at(2, 1));
        assert_eq!(e.text.selected(), Some((7, 11)), "a word by two clicks");
        e.event(at(0, 0));
        e.event(Event::Drag { x: MARGIN + 4 * CELL_W, y: 50 });
        assert_eq!(e.text.selected(), Some((0, 4)));
        e.event(Event::Wheel(5));
        assert_eq!(e.top, 15);
        e.keys("X");
        assert_eq!(e.top, 0, "typing shows the cursor");
        for _ in 0..20 {
            e.event(Event::Key(key::PAGE_DOWN));
        }
        assert_eq!(e.top + e.fits(), e.text.row_count());
        e.ctrl('f');
        e.keys("LINE 7\n");
        assert_eq!(e.text.line_col(), (8, 7));
        e.paint();
    }
}
