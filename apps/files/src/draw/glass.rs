//! The same window in the glass look: places on the left, a striped list,
//! what is chosen on the right with a large icon.

use super::*;
use crate::kinds::HOME;

const WHITE: u32 = 0xffffff;

fn right(c: &mut Canvas, x: i32, y: i32, s: &str, colour: u32) {
    ui::text(c, x - ui::width(s), y, s, colour);
}

fn inset(r: Rect, x: i32, y: i32) -> Rect {
    Rect::new(r.x + x, r.y + y, r.w - 2 * x, r.h - 2 * y)
}

pub fn draw<O: Os>(f: &Files<O>, c: &mut Canvas) {
    c.fill(c.bounds(), ui::CLEAR);
    toolbar(f, c);
    places(f, c);
    list(f, c);
    details(f, c);
    strip(f, c);
    for (r, act, label, kind) in f.buttons() {
        if matches!(act, Act::Back | Act::Up) {
            arrow(c, r, act == Act::Up, kind != jui::Button::Off);
        } else if act == Act::List {
            // The two halves of the switch in one.
            let both = Rect::new(r.x, r.y, 2 * r.w, r.h);
            ui::round(c, both, 7, WHITE, 26);
            ui::round(c, inset(f.switch(f.grid as i32), 2, 2), 5, mac::RAISED, 255);
            icon_at(c, r.x + 9, r.y + 6, &ROWS, mac::TEXT);
            icon_at(c, r.x + r.w + 9, r.y + 6, &CELLS, mac::TEXT);
        } else if act == Act::Grid {
            // Drawn with the other half.
        } else {
            button(c, r, label, kind, f.accent);
        }
    }
    let s = f.status();
    ui::side(c, s);
    ui::rule(c, Rect::new(0, s.y, s.w, 1));
    let (text, wrong) = &f.message;
    let count = text!("{} item{|s}", f.entries.len());
    let line = ui::fit(if text.is_empty() { &count } else { text }, s.w - 40);
    let x = (s.w - ui::width(&line)) / 2;
    ui::words(c, x, s.y + 4, &line, if *wrong { 0xff8d85 } else { mac::DIM });
}

/// Back or up: an arrow's head.
fn arrow(c: &mut Canvas, r: Rect, up: bool, on: bool) {
    ui::round(c, r, 7, WHITE, if on { 36 } else { 14 });
    let (cx, cy, colour) = (r.x + r.w / 2, r.y + r.h / 2, if on { mac::TEXT } else { mac::OFF });
    for k in -4..=4i32 {
        let (x, y) = if up { (cx + k, cy - 2 + k.abs()) } else { (cx - 2 + k.abs(), cy + k) };
        c.fill(Rect::new(x, y, if up { 1 } else { 2 }, if up { 2 } else { 1 }), colour);
    }
}

fn toolbar<O: Os>(f: &Files<O>, c: &mut Canvas) {
    let r = f.toolbar();
    ui::side(c, r);
    ui::rule(c, Rect::new(0, r.bottom() - 1, r.w, 1));
    ui::round(c, f.path_bar(), 7, mac::FIELD, 170);
    let crumbs = f.crumbs();
    let last = crumbs.len() - 1;
    for (i, (r, name, _)) in crumbs.iter().enumerate() {
        ui::text(c, r.x + 4, r.y + 4, name, if i == last { mac::TEXT } else { mac::DIM });
        if i > 0 && i < last {
            ui::text(c, r.right(), r.y + 4, "/", mac::GREY);
        }
    }
}

fn places<O: Os>(f: &Files<O>, c: &mut Canvas) {
    let area = f.places_area();
    ui::side(c, area);
    c.set_clip(area);
    for (i, (name, path)) in f.places.iter().enumerate() {
        let r = f.place_row(i);
        let y = r.y + (r.h - CELL_H) / 2;
        if path.is_empty() {
            ui::words(c, 14, y + 4, name.trim_start_matches('>'), mac::GREY);
            continue;
        }
        if *path == f.folder {
            ui::round(c, inset(r, 7, 1), 7, WHITE, 40);
        }
        let home = f.icons.home.as_ref().filter(|_| path == HOME);
        match home.or(f.icons.get(Kind::Folder)) {
            Some(p) => p[0].draw(c, 15, r.y + 5),
            None => icon_at(c, 16, y, &FOLDER, f.accent),
        }
        ui::words(c, 43, y, &ui::fit(name, r.right() - 56), mac::TEXT);
    }
    c.set_clip(c.bounds());
    ui::rule(c, Rect::new(area.right() - 1, area.y, 1, area.h));
}

fn list<O: Os>(f: &Files<O>, c: &mut Canvas) {
    if f.grid {
        return grid(f, c);
    }
    let area = f.list_area();
    let head = Rect::new(area.x, area.y - 26, area.w, 26);
    // The columns end here, bar or not.
    let edge = area.right() - jui::SCROLLBAR;
    let (kind_x, size_x) = (edge - 84, edge - 100);
    let [name, size, kind] = f.columns().map(|c| c.2);
    ui::words(c, area.x + 42, head.y + 5, &name, mac::GREY);
    ui::words(c, size_x - ui::width(&size), head.y + 5, &size, mac::GREY);
    ui::words(c, kind_x, head.y + 5, &kind, mac::GREY);
    c.fill_alpha(Rect::new(area.x + 10, head.bottom() - 1, area.w - 20, 1), WHITE, 30);
    c.set_clip(area);
    if f.entries.is_empty() {
        ui::words(c, area.x + 42, area.y + 12, t!("nothing in this folder"), mac::GREY);
    }
    for (i, r) in f.list.rows(f.entries.len(), area) {
        let e = &f.entries[i];
        let y = r.y + 5;
        let bar = Rect::new(area.x + 7, r.y, edge - area.x - 9, r.h);
        let chosen = f.is_chosen(i);
        if chosen {
            ui::round(c, bar, 6, mac::deep(f.accent), 255);
        } else if i % 2 == 0 {
            ui::round(c, bar, 6, WHITE, 11);
        }
        let dim = if chosen { mac::TEXT } else { mac::DIM };
        match f.icons.get(e.kind()) {
            Some(p) => p[0].draw(c, area.x + 14, r.y + 3),
            None => icon_at(c, area.x + 16, y, picture(e.kind()), mac::TEXT),
        }
        ui::text(c, area.x + 42, y, &ui::fit(&e.name, size_x - 72 - area.x - 42), mac::TEXT);
        if let Some(Some(n)) = e.size {
            right(c, size_x, y, &size_text(n), dim);
        }
        ui::words(c, kind_x, y, &ui::fit(e.kind().name(), 80), dim);
    }
    f.list.scrollbar(c, f.entries.len(), area);
    c.set_clip(c.bounds());
}

fn details<O: Os>(f: &Files<O>, c: &mut Canvas) {
    let area = f.details_area();
    if area.w == 0 {
        return;
    }
    ui::rule(c, Rect::new(area.x, area.y, 1, area.h));
    ui::side(c, Rect::new(area.x + 1, area.y, area.w - 1, area.h));
    let Some(e) = f.chosen() else { return };
    let (x, w) = (area.x + 16, area.w - 32);
    c.set_clip(Rect::new(area.x, area.y, area.w, area.h - 116));
    let mut y = area.y + 14;
    if let Some(p) = f.preview(e, true) {
        p.draw(c, area.x + (area.w - p.w) / 2, y + (LARGE - p.h) / 2);
        y += LARGE + 10;
    } else if let Some(p) = f.icons.get(e.kind()) {
        p[1].draw(c, area.x + (area.w - LARGE) / 2, y);
        y += LARGE + 10;
    }
    // Bold letters are a little wider than `fit` counts.
    let name = ui::fit(&e.name, w - 12);
    ui::strong(c, x + (w - ui::width(&name)) / 2, y, &name, mac::TEXT);
    y += 28;
    let d = &f.details;
    let size = match (e.size, d.items) {
        (_, Some(n)) => text!("{} item{|s}", n),
        (Some(Some(n)), _) => size_text(n),
        _ => String::from(t!("not known")),
    };
    let opens = e.kind().opener().unwrap_or("");
    let rows = [(t!("size"), size.as_str()), (t!("kind"), d.kind), (t!("opens in"), opens), (t!("where"), split(&d.path).0)];
    for (i, (label, value)) in rows.into_iter().filter(|r| !r.1.is_empty()).enumerate() {
        if i > 0 {
            c.fill_alpha(Rect::new(x, y - 4, w, 1), WHITE, 30);
        }
        ui::words(c, x, y, label, mac::GREY);
        right(c, x + w, y, &ui::fit_left(value, w - ui::width(label) - 12), mac::TEXT);
        y += 24;
    }
    if !d.lines.is_empty() {
        let r = Rect::new(x, y + 2, w, d.lines.len() as i32 * CELL_H + 12);
        ui::round(c, r, 7, mac::FIELD, 255);
        for (i, l) in d.lines.iter().enumerate() {
            // A file's text keeps its columns.
            c.text(x + 8, r.y + 6 + i as i32 * CELL_H, l, mac::DIM, 1, false);
        }
    }
    c.set_clip(c.bounds());
}

fn strip<O: Os>(f: &Files<O>, c: &mut Canvas) {
    let s = f.strip();
    if s.h == 0 {
        return;
    }
    c.fill(s, mac::CARD);
    c.line_h(0, s.y, s.w, mac::FIELD);
    ui::words(c, 16, s.y + 14, &ui::fit(&f.strip_text(), s.w - 236), mac::TEXT);
    if let Some(Ask::NewFolder(field) | Ask::Rename(field, _)) = &f.ask {
        field.draw(c, f.field_area(), true, f.accent);
    }
}
