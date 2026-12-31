//! How the window looks: docs/mockups/files.html, in the desktop's colours.

use alloc::string::String;
use alloc::vec::Vec;
use lang::{t, text};

use jui::ui::{self, mac, Picture};
use jui::{button, fit, icon, look, text_width, Canvas, Rect, CELL_H};

use crate::app::{Act, Ask, Entry, Files, CELL, ICON, LARGE};
use crate::kinds::{size_text, split, Kind, ICONS};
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

/// The two halves of the switch: rows, and icons.
const ROWS: [&str; 10] = [
    "XX.XXXXXXXXXX",
    "XX.XXXXXXXXXX",
    ".............",
    ".............",
    "XX.XXXXXXXXXX",
    "XX.XXXXXXXXXX",
    ".............",
    ".............",
    "XX.XXXXXXXXXX",
    "XX.XXXXXXXXXX",
];
const CELLS: [&str; 12] = [
    "XXXXX..XXXXX",
    "XXXXX..XXXXX",
    "XXXXX..XXXXX",
    "XXXXX..XXXXX",
    "XXXXX..XXXXX",
    "............",
    "............",
    "XXXXX..XXXXX",
    "XXXXX..XXXXX",
    "XXXXX..XXXXX",
    "XXXXX..XXXXX",
    "XXXXX..XXXXX",
];

/// The system's icons, small for a row, large for the details, and for a
/// cell of the grid.
pub struct Icons {
    of: Vec<(Kind, Vec<Picture>)>,
    home: Option<Vec<Picture>>,
}

const SIZES: [usize; 3] = [20, LARGE as usize, ICON as usize];

impl Icons {
    /// None with the classic look.
    pub fn load() -> Icons {
        if !ui::glass() {
            return Icons { of: Vec::new(), home: None };
        }
        let of = ICONS.into_iter().filter_map(|(k, name)| Some((k, Picture::load(name, &SIZES)?))).collect();
        Icons { of, home: Picture::load("home", &SIZES[..1]) }
    }

    fn get(&self, kind: Kind) -> Option<&Vec<Picture>> {
        self.of.iter().find(|i| i.0 == kind).map(|i| &i.1)
    }
}

/// `rows` in the middle of the 16 x 16 at x, y.
fn icon_at(c: &mut Canvas, x: i32, y: i32, rows: &[&str], colour: u32) {
    icon(c, x + (16 - rows[0].len() as i32) / 2, y + (16 - rows.len() as i32) / 2, rows, colour);
}

/// The same three times as large, in the middle of `r`.
fn icon_large(c: &mut Canvas, r: Rect, rows: &[&str], colour: u32) {
    let (x, y) = (r.x + (r.w - 3 * rows[0].len() as i32) / 2, r.y + (r.h - 3 * rows.len() as i32) / 2);
    for (dy, row) in rows.iter().enumerate() {
        for (dx, _) in row.bytes().enumerate().filter(|(_, b)| *b == b'X') {
            c.fill(Rect::new(x + 3 * dx as i32, y + 3 * dy as i32, 3, 3), colour);
        }
    }
}

/// `name` in two lines `w` wide at most, cut at a space, a dash or a dot
/// if there is one; "…" where it does not fit.
fn name_lines(name: &str, w: i32) -> (String, String) {
    if ui::width(name) <= w {
        return (String::from(name), String::new());
    }
    let ends = name.char_indices().map(|(i, ch)| i + ch.len_utf8());
    let end = ends.take_while(|&i| ui::width(&name[..i]) <= w).last().unwrap_or(0);
    // The dot goes with what the name ends with.
    let after = |i: usize| i + !name[i..].starts_with('.') as usize;
    let cut = name[..end].rfind([' ', '-', '_', '.']).map(after).filter(|&i| i > end / 2).unwrap_or(end);
    (String::from(name[..cut].trim_end()), ui::fit(name[cut..].trim_start(), w))
}

/// `e`'s picture or icon in `r`, `ICON` wide and high.
pub fn symbol<O: Os>(f: &Files<O>, c: &mut Canvas, e: &Entry, r: Rect, colour: u32) {
    match (f.preview(e, false), f.icons.get(e.kind())) {
        (Some(p), _) => p.draw(c, r.x + (ICON - p.w) / 2, r.y + (ICON - p.h) / 2),
        (None, Some(p)) => p[2].draw(c, r.x, r.y),
        _ => icon_large(c, r, picture(e.kind()), colour),
    }
}

/// The folder as icons, its names under them: both looks.
fn grid<O: Os>(f: &Files<O>, c: &mut Canvas) {
    let (area, glass) = (f.list_area(), ui::glass());
    c.set_clip(area);
    if f.entries.is_empty() {
        ui::words(c, area.x + 42, area.y + 12, t!("nothing in this folder"), if glass { mac::GREY } else { look::GREY });
    }
    for (i, r) in f.list.rows(f.entries.len(), area) {
        let e = &f.entries[i];
        let chosen = f.is_chosen(i);
        let spot = Rect::new(r.x + (r.w - ICON - 8) / 2, r.y + 2, ICON + 8, ICON + 8);
        if chosen && glass {
            c.fill_alpha(spot, 0xffffff, 44);
        } else if chosen {
            c.fill(spot, look::CHOSEN);
        }
        let inside = Rect::new(spot.x + 4, spot.y + 4, ICON, ICON);
        symbol(f, c, e, inside, if chosen { look::PANEL } else { look::TEXT });
        let (first, second) = name_lines(&e.name, CELL.0 - 12);
        for (k, line) in [first, second].iter().enumerate().filter(|l| !l.1.is_empty()) {
            let w = ui::width(line);
            let at = Rect::new(r.x + (r.w - w) / 2, spot.bottom() + 3 + k as i32 * (CELL_H + 1), w, CELL_H + 1);
            let under = Rect::new(at.x - 5, at.y, w + 10, at.h);
            if chosen && glass {
                c.fill(under, f.accent);
            } else if chosen {
                c.fill(under, f.accent);
            }
            ui::text(c, at.x, at.y, line, if chosen && glass { mac::on(f.accent) } else if glass { mac::TEXT } else if chosen { look::PANEL } else { look::TEXT });
        }
    }
    f.list.scrollbar(c, f.entries.len(), area);
    c.set_clip(c.bounds());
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
    for (r, act, label, kind) in f.buttons() {
        button(c, r, label, kind, f.accent);
        if let Act::List | Act::Grid = act {
            let rows: &[&str] = if act == Act::List { &ROWS } else { &CELLS };
            icon_at(c, r.x + 9, r.y + 6, rows, look::TEXT);
        }
    }
    let s = f.status();
    c.line_h(0, s.y, s.w, look::DARK_LINE);
    let y = s.y + 5;
    let count = f.entries.len();
    let (text, wrong) = &f.message;
    let hint = t!("enter opens · backspace goes up");
    let left = if !text.is_empty() {
        text.clone()
    } else {
        text!("{} item{|s}", count)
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
    if f.grid {
        c.fill(Rect::new(area.x, 40, area.w, area.bottom() - 40), look::BG);
        return grid(f, c);
    }
    let head = Rect::new(area.x, area.y - 26, area.w, 26);
    c.fill(Rect::new(head.x, head.y, head.w, head.h + area.h), look::BG);
    // The columns end here, bar or not.
    let edge = area.right() - jui::SCROLLBAR;
    let (kind_x, size_x) = (edge - 84, edge - 100);
    let [name, size, kind] = f.columns().map(|c| c.2);
    c.text(area.x + 38, head.y + 5, &name, look::GREY, 1, false);
    right(c, size_x, head.y + 5, &size, look::GREY);
    c.text(kind_x, head.y + 5, &kind, look::GREY, 1, false);
    c.line_h(area.x, head.bottom() - 1, area.w, look::DARK_LINE);
    c.set_clip(area);
    if f.entries.is_empty() {
        c.text(area.x + 38, area.y + 12, t!("nothing in this folder"), look::GREY, 1, false);
    }
    for (i, r) in f.list.rows(f.entries.len(), area) {
        let e = &f.entries[i];
        let y = r.y + 5;
        let chosen = f.is_chosen(i);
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
    c.set_clip(Rect::new(area.x, area.y, area.w, area.h - 148));
    c.text(x, area.y + 15, t!(">details"), look::GREY, 1, false);
    let mut y = area.y + 41;
    if let Some(e) = f.chosen() {
        let d = &f.details;
        if let Some(p) = f.preview(e, true) {
            p.draw(c, x + (w - p.w) / 2, y);
            y += p.h + 12;
        }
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
            (_, Some(n)) => text!("{} item{|s}", n),
            (Some(Some(n)), _) => size_text(n),
            _ => String::from(t!("not known")),
        };
        let opens = match e.kind().opener() {
            Some(o) => text!("opens in {}", o),
            None => String::new(),
        };
        for (label, value) in [(t!("size"), size.as_str()), (t!("kind"), d.kind), ("", opens.as_str()), (t!("where"), split(&d.path).0)] {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_names_take_two_lines_and_are_cut() {
        let two = |n: &str| name_lines(n, 100);
        assert_eq!(two("notes.txt"), ("notes.txt".into(), "".into()));
        assert_eq!(name_lines("a letter to my aunt", ui::width("a letter to m")), ("a letter to".into(), "my aunt".into()));
        for name in ["screen-2026-12-25-023458.png", &"é".repeat(200), &"W".repeat(255), "漢字漢字漢字漢字漢字漢字漢字漢字漢字"] {
            let (a, b) = two(name);
            assert!(!a.is_empty() && !b.is_empty() && ui::width(&a) <= 100 && ui::width(&b) <= 100, "{a:?} {b:?}");
            assert!(name.starts_with(&a) && (b.ends_with('…') || b.ends_with("..") || [a, b.clone()].concat() == name), "{b:?}");
        }
    }
}
