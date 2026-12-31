//! How the window looks: with glass, and in the classic look.

use alloc::format;
use alloc::string::String;
use lang::{t, text};

use jui::ui::{self, mac};
use jui::{button, look, Button, Canvas, Rect};

use crate::{percent, size, Column, Look, Monitor, Os, SHOWN, TOP};

fn colours() -> (u32, u32, u32) {
    if ui::glass() { (mac::TEXT, mac::DIM, mac::GREY) } else { (look::TEXT, look::DIM, look::GREY) }
}

fn rule(c: &mut Canvas, r: Rect) {
    if ui::glass() { ui::rule(c, r) } else { c.fill(r, look::DARK_LINE) }
}

fn right(c: &mut Canvas, x: i32, y: i32, s: &str, colour: u32) {
    ui::text(c, x - ui::width(s), y, s, colour);
}

pub fn draw<O: Os>(m: &Monitor<O>, c: &mut Canvas) {
    let (glass, (_, dim, _)) = (ui::glass(), colours());
    c.fill(c.bounds(), if glass { ui::CLEAR } else { look::PANEL });
    if glass {
        ui::side(c, Rect::new(0, 0, m.w, TOP));
        ui::side(c, m.graphs());
    } else {
        c.fill(Rect::new(0, TOP, m.w, m.graphs().y - TOP), look::BG);
    }
    rule(c, Rect::new(0, TOP - 1, m.w, 1));
    list(m, c);
    let f = m.field_area();
    m.search.draw(c, f, m.ask.is_none(), m.accent);
    if m.search.text.is_empty() {
        ui::words(c, f.x + 14, f.y + 4, t!("search"), dim);
    }
    let (r, kind) = m.end_button();
    button(c, r, t!("end the program"), kind, m.accent);
    let count = text!("{} program{|s}", m.rows.len());
    let s = if m.message.is_empty() { &count } else { &m.message };
    ui::words(c, f.right() + 16, f.y + 4, &ui::fit(s, r.x - f.right() - 30), dim);
    graphs(m, c);
    if let Some((_, name)) = &m.ask {
        let s = m.strip();
        c.fill(s, if glass { mac::RAISED } else { look::BLACK });
        c.fill(Rect::new(0, s.y, s.w, 1), m.accent);
        let (yes, no) = m.answers();
        let q = text!("end {}? what it has not saved is lost", name);
        ui::words(c, 16, s.y + 14, &ui::fit(&q, yes.x - 30), colours().0);
        button(c, yes, t!("end it"), Button::Main, m.accent);
        button(c, no, t!("cancel"), Button::Plain, m.accent);
    }
}

fn list<O: Os>(m: &Monitor<O>, c: &mut Canvas) {
    let (text, dim, grey) = colours();
    let glass = ui::glass();
    let columns = m.columns();
    for (col, label, x) in columns {
        let colour = if m.by == col { text } else { grey };
        let w = ui::width(label);
        let x = if col == Column::Name { x } else { x - w };
        ui::words(c, x, TOP + 5, label, colour);
        if m.by == col {
            // Which way it goes: a small arrow's head.
            for k in 0..4 {
                let y = TOP + if m.up { 11 + k } else { 14 - k };
                let x = if col == Column::Name { x + w + 11 } else { x - 9 };
                c.fill(Rect::new(x - k, y, 2 * k + 1, 1), colour);
            }
        }
    }
    let area = m.list_area();
    rule(c, Rect::new(0, area.y - 1, m.w, 1));
    c.set_clip(area);
    if m.rows.is_empty() {
        ui::words(c, 16, area.y + 12, t!("no program of that name"), grey);
    }
    for (i, r) in m.list.rows(m.rows.len(), area) {
        let p = m.row(i);
        let chosen = m.chosen == Some(p.id);
        if glass {
            let bar = Rect::new(r.x + 7, r.y, m.w - jui::SCROLLBAR - 12, r.h);
            if chosen {
                c.fill(bar, m.accent);
            } else if i % 2 == 0 {
                c.fill_alpha(bar, 0xffffff, 11);
            }
        } else if chosen {
            c.fill(r, m.accent);
        }
        let (text, dim) = match (chosen, glass) {
            (true, true) => (mac::on(m.accent), mac::on(m.accent)),
            (true, false) => (look::PANEL, look::PANEL),
            _ => (text, dim),
        };
        let y = r.y + 5;
        ui::text(c, 16, y, &ui::fit(&p.name, columns[1].2 - 90 - 16), text);
        right(c, columns[1].2, y, p.kind(), dim);
        right(c, columns[2].2, y, &percent(p.part), text);
        right(c, columns[3].2, y, &size(p.memory), text);
    }
    m.list.scrollbar(c, m.rows.len(), area);
    c.set_clip(c.bounds());
}

/// The last minute of four things: of 1000 or `most`, up to two lines.
fn graphs<O: Os>(m: &Monitor<O>, c: &mut Canvas) {
    let all = m.graphs();
    rule(c, Rect::new(0, all.y, all.w, 1));
    let now = m.looks.last().copied().unwrap_or_default();
    let a_second = |n: u64| format!("{}/s", size(n));
    let most = |i: usize| m.looks.iter().map(|l| l.moved[i].max(l.moved[i + 1])).max().unwrap_or(0).max(64 << 10);
    let two = |i: usize| format!("↓ {}  ↑ {}", a_second(now.moved[i]), a_second(now.moved[i + 1]));
    type Get = fn(&Look) -> u64;
    let memory = format!("{} / {}", size(now.memory), size(m.last.memory));
    let mut processor = percent(now.cpu);
    if m.last.heat > 0 {
        processor += &text!(" · {} °C", m.last.heat / 10);
    }
    let graphs: [(&str, String, u64, Get, Option<Get>); 4] = [
        (t!("processor"), processor, 1000, |l| l.cpu as u64, None),
        (t!("memory"), memory, m.last.memory.max(1), |l| l.memory, None),
        (t!("network"), two(0), most(0), |l| l.moved[0], Some(|l| l.moved[1])),
        (t!("disk"), two(2), most(2), |l| l.moved[2], Some(|l| l.moved[3])),
    ];
    let w = (all.w - 10) / 4;
    for (i, (label, value, most, first, second)) in graphs.into_iter().enumerate() {
        let r = Rect::new(10 + i as i32 * w, all.y + 10, w - 10, all.h - 20);
        graph(m, c, r, (label, &value), most, first, second);
    }
}

fn graph<O: Os>(m: &Monitor<O>, c: &mut Canvas, r: Rect, (label, value): (&str, &str), most: u64, first: fn(&Look) -> u64, second: Option<fn(&Look) -> u64>) {
    let (text, dim, _) = colours();
    ui::words(c, r.x + 2, r.y, label, text);
    // Beside its name, or under it.
    ui::text(c, r.x + 2, r.y + 18, &ui::fit(value, r.w), dim);
    let b = Rect::new(r.x, r.y + 40, r.w, r.h - 40);
    if ui::glass() {
        c.fill(b, mac::FIELD);
        c.frame(b, mac::CARD_EDGE);
    } else {
        c.fill(b, look::BLACK);
        c.frame(b, look::DARK_LINE);
    }
    let inside = Rect::new(b.x + 2, b.y + 3, b.w - 4, b.h - 5);
    for q in 1..4 {
        c.fill_alpha(Rect::new(inside.x, inside.y + inside.h * q / 4, inside.w, 1), 0xffffff, 16);
    }
    // The newest look is at the right end.
    let from = SHOWN - m.looks.len().min(SHOWN);
    let height = |l: &Look, get: fn(&Look) -> u64| (get(l) as u128 * inside.h as u128 / most as u128).min(inside.h as u128) as i32;
    for (k, l) in m.looks.iter().enumerate() {
        let x = |k: usize| inside.x + inside.w * k as i32 / SHOWN as i32;
        let (x0, x1) = (x(from + k), x(from + k + 1));
        let h = height(l, first);
        c.fill_alpha(Rect::new(x0, inside.bottom() - h, x1 - x0, h), m.accent, 90);
        c.fill(Rect::new(x0, inside.bottom() - h.max(1), x1 - x0, 1), m.accent);
        if let Some(get) = second {
            c.fill(Rect::new(x0, inside.bottom() - height(l, get).max(1), x1 - x0, 1), text);
        }
    }
}
