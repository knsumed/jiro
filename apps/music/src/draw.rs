//! How the window looks: with glass, and in the classic look.

use lang::{t, text};

use jui::ui::{self, mac};
use jui::{button, icon, look, Button, Canvas, Rect, CELL_H};

use crate::app::{clock, Act, Music, COVER, MUSIC, TOP};
use crate::Os;

const PLAY: [&str; 13] = [
    "XX.........",
    "XXXX.......",
    "XXXXXX.....",
    "XXXXXXXX...",
    "XXXXXXXXXX.",
    "XXXXXXXXXXX",
    "XXXXXXXXXXX",
    "XXXXXXXXXXX",
    "XXXXXXXXXX.",
    "XXXXXXXX...",
    "XXXXXX.....",
    "XXXX.......",
    "XX.........",
];
const HOLD: [&str; 1] = ["XXXX...XXXX"];
const NEXT: [&str; 10] = [
    "XX.....XX..XX",
    "XXXX...XXX.XX",
    "XXXXX..XXXXXX",
    "XXXXXXXXXXXXX",
    "XXXXXXXXXXXXX",
    "XXXXXXXXXXXXX",
    "XXXXXXXXXXXXX",
    "XXXXX..XXXXXX",
    "XXXX...XXX.XX",
    "XX.....XX..XX",
];
const SPEAKER: [&str; 11] = [
    ".....X.......",
    "....XX....X..",
    "...XXX..X..X.",
    "XXXXXX...X.X.",
    "XXXXXX...X..X",
    "XXXXXX...X..X",
    "XXXXXX...X..X",
    "XXXXXX...X.X.",
    "...XXX..X..X.",
    "....XX....X..",
    ".....X.......",
];

/// The colours of the look in use: text, less of it, labels.
fn colours() -> (u32, u32, u32) {
    if ui::glass() { (mac::TEXT, mac::DIM, mac::GREY) } else { (look::TEXT, look::DIM, look::GREY) }
}

/// A line of the window, dark on glass.
fn rule(c: &mut Canvas, r: Rect) {
    if ui::glass() { ui::rule(c, r) } else { c.fill(r, look::DARK_LINE) }
}

pub fn draw<O: Os>(m: &Music<O>, c: &mut Canvas) {
    let glass = ui::glass();
    c.fill(c.bounds(), if glass { ui::CLEAR } else { look::PANEL });
    let (top, bar) = (Rect::new(0, 0, m.w, TOP), m.bar());
    if glass {
        ui::side(c, top);
        ui::side(c, m.side());
        ui::side(c, bar);
    } else {
        c.fill(m.list_area(), look::BG);
        let a = m.list_area();
        c.fill(Rect::new(a.x, TOP, a.w, a.y - TOP), look::BG);
    }
    rule(c, Rect::new(0, TOP - 1, m.w, 1));
    rule(c, Rect::new(0, bar.y, m.w, 1));
    head(m, c);
    list(m, c);
    side(m, c);
    foot(m, c);
}

fn head<O: Os>(m: &Music<O>, c: &mut Canvas) {
    let (text, dim, _) = colours();
    let r = m.field_area();
    if let Some(f) = &m.field {
        return f.draw(c, r, true, m.accent);
    }
    let count = text!("{} title{|s}", m.tracks.len());
    let room = r.w - ui::width(&count) - 20;
    let x = ui::text(c, r.x + 4, r.y + 4, &ui::fit_left(&m.folder, room), text);
    ui::text(c, x + 14, r.y + 4, &count, dim);
}

fn list<O: Os>(m: &Music<O>, c: &mut Canvas) {
    let (text, dim, grey) = colours();
    let glass = ui::glass();
    let area = m.list_area();
    let edge = area.right() - jui::SCROLLBAR - 12;
    let x = area.x + 34;
    // The titles take three fifths.
    let artist_x = x + (edge - 64 - x) * 3 / 5;
    let y = TOP + 6;
    ui::words(c, x, y, t!("title"), grey);
    ui::words(c, artist_x, y, t!("artist"), grey);
    ui::words(c, edge - ui::width(t!("length")), y, t!("length"), grey);
    rule(c, Rect::new(area.x + 1, area.y - 1, area.w - 1, 1));
    c.set_clip(area);
    if m.tracks.is_empty() {
        ui::words(c, x, area.y + 12, &ui::fit(&text!("no music in {}", if m.folder.is_empty() { MUSIC } else { &m.folder }), area.w - 50), grey);
    }
    for (i, r) in m.list.rows(m.tracks.len(), area) {
        let t = &m.tracks[i];
        let chosen = i == m.list.at;
        if glass {
            let bar = Rect::new(r.x + 7, r.y, edge + 8 - r.x - 9, r.h);
            if chosen {
                ui::round(c, bar, 6, mac::deep(m.accent), 255);
            } else if i % 2 == 0 {
                ui::round(c, bar, 6, 0xffffff, 11);
            }
        } else if chosen {
            c.fill(r, m.accent);
        }
        let (text, dim) = match (chosen, glass) {
            (true, true) => (mac::TEXT, mac::TEXT),
            (true, false) => (look::PANEL, look::PANEL),
            _ if t.bad => (grey, grey),
            _ => (text, dim),
        };
        let y = r.y + 5;
        if m.now() == Some(i) {
            // Three bars, like a sound; low ones when it is held.
            for (k, h) in [6, 11, 8].into_iter().enumerate() {
                let h = if m.held { 3 } else { h };
                c.fill(Rect::new(r.x + 14 + 5 * k as i32, y + 13 - h, 3, h), if chosen { text } else { m.accent });
            }
        }
        ui::text(c, x, y, &ui::fit(&t.title, artist_x - x - 12), text);
        ui::text(c, artist_x, y, &ui::fit(&t.artist, edge - 60 - artist_x), dim);
        if let Some(ms) = t.ms.filter(|ms| *ms > 0) {
            let s = clock(ms);
            ui::text(c, edge - ui::width(&s), y, &s, dim);
        }
    }
    m.list.scrollbar(c, m.tracks.len(), area);
    c.set_clip(c.bounds());
}

/// A note, where no cover is.
fn note(c: &mut Canvas, r: Rect, colour: u32) {
    let (x, y) = (r.x + r.w / 2, r.y + r.h / 2);
    ui::round(c, Rect::new(x - 42, y + 18, 34, 26), 13, colour, 255);
    ui::round(c, Rect::new(x + 12, y + 8, 34, 26), 13, colour, 255);
    c.fill(Rect::new(x - 15, y - 36, 7, 66), colour);
    c.fill(Rect::new(x + 39, y - 46, 7, 66), colour);
    // The beam between them goes up a little.
    for k in 0..61 {
        c.fill(Rect::new(x - 15 + k, y - 36 - k / 6, 1, 14), colour);
    }
}

fn side<O: Os>(m: &Music<O>, c: &mut Canvas) {
    let area = m.side();
    if area.w == 0 {
        return;
    }
    let (text, dim, grey) = colours();
    rule(c, Rect::new(area.right() - 1, area.y, 1, area.h));
    c.set_clip(area);
    let square = Rect::new(area.x + 17, area.y + 18, COVER, COVER);
    if let Some(p) = &m.cover {
        let (w, h) = (p.w as i32, p.h as i32);
        c.picture(Rect::new(square.x + (COVER - w) / 2, square.y + (COVER - h) / 2, w, h), (&p.px, p.w, p.h));
    } else if ui::glass() {
        ui::round(c, square, 12, 0xffffff, 20);
        note(c, square, mac::OFF);
    } else {
        c.fill(square, look::BLACK);
        c.frame(square, look::DARK_LINE);
        note(c, square, look::LINE);
    }
    let mut y = square.bottom() + 16;
    let mut line = |s: &str, colour, strong: bool| {
        if s.is_empty() {
            return;
        }
        let s = ui::fit(s, COVER - 4);
        let x = square.x + (COVER - ui::width(&s)) / 2;
        if strong { ui::strong(c, x, y, &s, colour) } else { ui::text(c, x, y, &s, colour) };
        y += CELL_H + 6;
    };
    match m.now().map(|i| &m.tracks[i]) {
        Some(t) => {
            line(&t.title, text, true);
            line(&t.artist, dim, false);
            line(&t.album, grey, false);
        }
        None => {
            let s = t!("nothing is playing");
            ui::words(c, square.x + (COVER - ui::width(s)) / 2, y, s, grey);
        }
    }
    c.set_clip(c.bounds());
}

/// A bar filled up to `part` of `all`, with a knob there.
fn bar(c: &mut Canvas, r: Rect, part: i32, colour: u32, knob: bool) {
    let part = part.clamp(0, r.w);
    if ui::glass() {
        ui::round(c, r, 3, 0xffffff, 50);
        if part > 0 {
            ui::round(c, Rect::new(r.x, r.y, part.max(6), r.h), 3, colour, 255);
        }
        if knob {
            ui::round(c, Rect::new(r.x + part - 6, r.y - 3, 12, 12), 6, 0xffffff, 255);
        }
    } else {
        c.fill(r, look::BLACK);
        c.frame(r, look::DARK_LINE);
        c.fill(Rect::new(r.x, r.y, part, r.h), colour);
        if knob {
            c.fill(Rect::new(r.x + part - 3, r.y - 4, 6, 14), look::TEXT);
        }
    }
}

fn foot<O: Os>(m: &Music<O>, c: &mut Canvas) {
    let (text, dim, _) = colours();
    let r = m.progress();
    let (place, length) = (m.place(), m.length());
    let y = r.y - 5;
    if m.now().is_some() {
        let s = clock(place);
        ui::text(c, r.x - 12 - ui::width(&s), y, &s, dim);
        if length > 0 {
            ui::text(c, r.right() + 12, y, &clock(length), dim);
        }
    }
    bar(c, r, (place.min(length) * r.w as u64).checked_div(length).unwrap_or(0) as i32, m.accent, length > 0);
    if !m.message.is_empty() {
        let s = ui::fit(&m.message, m.w - 148);
        ui::words(c, (m.w - ui::width(&s)) / 2, r.bottom() + 6, &s, if ui::glass() { 0xff8d85 } else { m.accent });
    }
    let v = m.loudness();
    icon(c, v.x - 22, v.y - 3, &SPEAKER, dim);
    bar(c, v, m.volume * v.w / 100, m.accent, true);
    for (r, act, label, kind) in m.buttons() {
        button(c, r, label, kind, m.accent);
        let colour = match kind {
            Button::Off if ui::glass() => mac::OFF,
            Button::Off => look::GREY,
            _ => text,
        };
        let (x, y) = (r.x + r.w / 2, r.y + r.h / 2);
        match act {
            Act::Play if m.now().is_some() && !m.held => (0..13).for_each(|k| icon(c, x - 5, y - 6 + k, &HOLD, colour)),
            Act::Play => icon(c, x - 4, y - 6, &PLAY, colour),
            Act::Next => icon(c, x - 6, y - 5, &NEXT, colour),
            Act::Previous => {
                // The other way round.
                for (dy, row) in NEXT.iter().enumerate() {
                    for (dx, _) in row.bytes().rev().enumerate().filter(|p| p.1 == b'X') {
                        c.fill(Rect::new(x - 6 + dx as i32, y - 5 + dy as i32, 1, 1), colour);
                    }
                }
            }
            _ => {}
        }
    }
}
