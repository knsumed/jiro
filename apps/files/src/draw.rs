//! How the window looks: docs/mockups/files.html, in the desktop's colours.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use jui::ui::{self, mac, Picture};
use jui::{button, fit, icon, look, text_width, Canvas, Rect, CELL_H};

use crate::app::{Act, Ask, Files};
use crate::kinds::{size_text, split, Kind};
use crate::Os;

mod glass;

const FOLDER: [&str; 11] = [
    ".XXXXX........",
    "X.....X.......",
    "X......XXXXXX.",
    "X............X",
    "X............X",
    "X............X",
    "X............X",
    "X............X",
    "X............X",
    "X............X",
    "XXXXXXXXXXXXXX",
];
const TEXT: [&str; 13] = [
    "XXXXXXXX...",
    "X......XX..",
    "X......X.X.",
    "X......XXXX",
    "X.........X",
    "X.XXXXXXX.X",
    "X.........X",
    "X.XXXXXXX.X",
    "X.........X",
    "X.XXXX....X",
    "X.........X",
    "X.........X",
    "XXXXXXXXXXX",
];
const OTHER: [&str; 13] = [
    "XXXXXXXX...",
    "X......XX..",
    "X......X.X.",
    "X......XXXX",
    "X.........X",
    "X.........X",
    "X.........X",
    "X.........X",
    "X.........X",
    "X.........X",
    "X.........X",
    "X.........X",
    "XXXXXXXXXXX",
];
const PAGE: [&str; 13] = [
    "....XXXXX....",
    "..XX..X..XX..",
    ".X...X.X...X.",
    ".X..X...X..X.",
    "X...X...X...X",
    "X...X...X...X",
    "XXXXXXXXXXXXX",
    "X...X...X...X",
    "X...X...X...X",
    ".X..X...X..X.",
    ".X...X.X...X.",
    "..XX..X..XX..",
    "....XXXXX....",
];
const PICTURE: [&str; 11] = [
    "XXXXXXXXXXXXXX",
    "X............X",
    "X.........XX.X",
    "X...X.....XX.X",
    "X..XXX.......X",
    "X..XXXX...X..X",
    "X.XXXXXX.XXX.X",
    "X.XXXXXXXXXXXX",
    "XXXXXXXXXXXXXX",
    "X............X",
    "XXXXXXXXXXXXXX",
];
const SOUND: [&str; 11] = [
    ".....X.......",
    ".....X..X....",
    "..X..X..X....",
    "..X.XX..X..X.",
    "X.X.XX.XX..X.",
    "X.XXXXXXXX.XX",
    "X.X.XX.XX..X.",
    "..X.XX..X..X.",
    "..X..X..X....",
    ".....X..X....",
    ".....X.......",
];
const PROGRAM: [&str; 11] = [
    "XXXXXXXXXXXXXX",
    "X............X",
    "XXXXXXXXXXXXXX",
    "X............X",
    "X.X..........X",
    "X..X.........X",
    "X...X........X",
    "X..X..XXXX...X",
    "X.X..........X",
    "X............X",
    "XXXXXXXXXXXXXX",
];

fn picture(kind: Kind) -> &'static [&'static str] {
    match kind {
        Kind::Folder => &FOLDER,
        Kind::Page => &PAGE,
        Kind::Picture => &PICTURE,
        Kind::Sound => &SOUND,
        Kind::Text => &TEXT,
        Kind::Program => &PROGRAM,
        Kind::Other => &OTHER,
    }
}

/// The system's icons, small for a row and large for the details.
pub struct Icons {
    of: Vec<(Kind, Vec<Picture>)>,
    home: Option<Vec<Picture>>,
}

const SMALL: usize = 20;
const LARGE: usize = 96;

impl Icons {
    /// None with the classic look.
    pub fn load() -> Icons {
        if !ui::glass() {
            return Icons { of: Vec::new(), home: None };
        }
        let files = [
            (Kind::Folder, "files"),
            (Kind::Page, "page"),
            (Kind::Picture, "picture"),
            (Kind::Sound, "sound"),
            (Kind::Text, "text"),
            (Kind::Program, "program"),
            (Kind::Other, "other"),
        ];
        let of = files.into_iter().filter_map(|(k, name)| Some((k, Picture::load(name, &[SMALL, LARGE])?))).collect();
        Icons { of, home: Picture::load("home", &[SMALL]) }
    }

    fn get(&self, kind: Kind) -> Option<&Vec<Picture>> {
        self.of.iter().find(|i| i.0 == kind).map(|i| &i.1)
    }
}

/// `rows` in the middle of the 16 x 16 at x, y.
fn icon_at(c: &mut Canvas, x: i32, y: i32, rows: &[&str], colour: u32) {
    icon(c, x + (16 - rows[0].len() as i32) / 2, y + (16 - rows.len() as i32) / 2, rows, colour);
}

fn right(c: &mut Canvas, x: i32, y: i32, s: &str, colour: u32) {
    c.text(x - text_width(s, 1), y, s, colour, 1, false);
}

pub fn draw<O: Os>(f: &Files<O>, c: &mut Canvas) {
    if ui::glass() {
        return glass::draw(f, c);
    }
    c.fill(c.bounds(), look::PANEL);
    places(f, c);
    list(f, c);
    details(f, c);
    toolbar(f, c);
    strip(f, c);
    for (r, _, label, kind) in f.buttons() {
        button(c, r, label, kind, f.accent);
    }
    let s = f.status();
    c.line_h(0, s.y, s.w, look::DARK_LINE);
    let y = s.y + 5;
    let count = f.entries.len();
    let (text, wrong) = &f.message;
    let hint = "enter opens · backspace goes up";
    let left = if !text.is_empty() {
        text.clone()
    } else if count == 1 {
        String::from("1 item")
    } else {
        format!("{count} items")
    };
    c.text(10, y, &fit(&left, s.w - text_width(hint, 1) - 40), if *wrong { f.accent } else { look::DIM }, 1, false);
    right(c, s.w - 10, y, hint, look::GREY);
}

fn toolbar<O: Os>(f: &Files<O>, c: &mut Canvas) {
    let r = f.toolbar();
    c.line_h(0, r.bottom() - 1, r.w, look::DARK_LINE);
    let bar = f.path_bar();
    c.fill(bar, look::BLACK);
    c.frame(bar, look::LINE);
    let crumbs = f.crumbs();
    let last = crumbs.len() - 1;
    for (i, (r, name, _)) in crumbs.iter().enumerate() {
        c.text(r.x + 4, r.y + 4, name, if i == last { look::TEXT } else { look::DIM }, 1, false);
        if i > 0 && i < last {
            c.text(r.right(), r.y + 4, "/", look::GREY, 1, false);
        }
    }
}

fn places<O: Os>(f: &Files<O>, c: &mut Canvas) {
    let area = f.places_area();
    c.set_clip(area);
    for (i, (name, path)) in f.places.iter().enumerate() {
        let r = f.place_row(i);
        let y = r.y + (r.h - CELL_H) / 2;
        if path.is_empty() {
            c.text(16, y, name, look::GREY, 1, false);
            continue;
        }
        let here = *path == f.folder;
        if here {
            c.fill(r, look::CHOSEN);
        }
        let colour = if here { look::PANEL } else { look::TEXT };
        icon_at(c, 16, y, &FOLDER, colour);
        c.text(42, y, &fit(name, r.right() - 48), colour, 1, false);
    }
    c.set_clip(c.bounds());
    c.fill(Rect::new(area.right() - 1, area.y, 1, area.h), look::DARK_LINE);
}

fn list<O: Os>(f: &Files<O>, c: &mut Canvas) {
    let area = f.list_area();
    let head = Rect::new(area.x, area.y - 26, area.w, 26);
    c.fill(Rect::new(head.x, head.y, head.w, head.h + area.h), look::BG);
    // The columns end here, bar or not.
    let edge = area.right() - jui::SCROLLBAR;
    let (kind_x, size_x) = (edge - 84, edge - 100);
    c.text(area.x + 38, head.y + 5, "name", look::GREY, 1, false);
    right(c, size_x, head.y + 5, "size", look::GREY);
    c.text(kind_x, head.y + 5, "kind", look::GREY, 1, false);
    c.line_h(area.x, head.bottom() - 1, area.w, look::DARK_LINE);
    c.set_clip(area);
    if f.entries.is_empty() {
        c.text(area.x + 38, area.y + 12, "nothing in this folder", look::GREY, 1, false);
    }
    for (i, r) in f.list.rows(f.entries.len(), area) {
        let e = &f.entries[i];
        let y = r.y + 5;
        let chosen = i == f.list.at;
        if chosen {
            c.fill(r, f.accent);
        }
        let (text, dim) = if chosen { (look::PANEL, look::PANEL) } else { (look::TEXT, look::DIM) };
        icon_at(c, area.x + 12, y, picture(e.kind()), text);
        c.text(area.x + 38, y, &fit(&e.name, size_x - 72 - area.x - 38), text, 1, false);
        if let Some(Some(n)) = e.size {
            right(c, size_x, y, &size_text(n), dim);
        }
        c.text(kind_x, y, e.kind().name(), dim, 1, false);
    }
    f.list.scrollbar(c, f.entries.len(), area);
    c.set_clip(c.bounds());
}

fn details<O: Os>(f: &Files<O>, c: &mut Canvas) {
    let area = f.details_area();
    if area.w == 0 {
        return;
    }
    c.fill(Rect::new(area.x, area.y, 1, area.h), look::DARK_LINE);
    let x = area.x + 16;
    let w = area.w - 32;
    c.set_clip(Rect::new(area.x, area.y, area.w, area.h - 116));
    c.text(x, area.y + 15, ">details", look::GREY, 1, false);
    let mut y = area.y + 41;
    if let Some(e) = f.chosen() {
        let d = &f.details;
        if !d.lines.is_empty() {
            let r = Rect::new(x, y, w, d.lines.len() as i32 * CELL_H + 12);
            c.fill(r, look::BLACK);
            c.frame(r, look::DARK_LINE);
            for (i, l) in d.lines.iter().enumerate() {
                c.text(x + 8, y + 6 + i as i32 * CELL_H, l, look::DIM, 1, false);
            }
            y = r.bottom() + 12;
        }
        c.text(x, y, &fit(&e.name, w), look::TEXT, 1, true);
        y += 26;
        let size = match (e.size, d.items) {
            (_, Some(1)) => String::from("1 item"),
            (_, Some(n)) => format!("{n} items"),
            (Some(Some(n)), _) => size_text(n),
            _ => String::from("not known"),
        };
        let opens = match e.kind().opener() {
            Some(o) => format!("opens in {o}"),
            None => String::new(),
        };
        for (label, value) in [("size", size.as_str()), ("kind", d.kind), ("", opens.as_str()), ("where", split(&d.path).0)] {
            if value.is_empty() {
                continue;
            }
            c.text(x, y, label, look::GREY, 1, false);
            c.text(x + 56, y, &jui::fit_left(value, w - 56), if label.is_empty() { look::GREY } else { look::DIM }, 1, false);
            y += 22;
        }
    }
    c.set_clip(c.bounds());
}

fn strip<O: Os>(f: &Files<O>, c: &mut Canvas) {
    let s = f.strip();
    if s.h == 0 {
        return;
    }
    c.fill(s, look::BLACK);
    c.fill(Rect::new(0, s.y, s.w, 1), f.accent);
    c.text(16, s.y + 14, &fit(&f.strip_text(), s.w - 236), look::TEXT, 1, false);
    if let Some(Ask::NewFolder(field) | Ask::Rename(field, _)) = &f.ask {
        field.draw(c, f.field_area(), true, f.accent);
    }
}
