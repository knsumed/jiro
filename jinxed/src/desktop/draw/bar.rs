//! The taskbar, its right-click menus and its edit box: the slim bar of
//! docs/mockups/desktop-simple.html, the controls of taskbar.html.

use super::round::{Under, Which, ALL};
use super::*;
use crate::settings::draw::Buf;
use core::fmt::Write;
use lang::say;
use crate::taskbar::{
    Edge, EditBox, Layout, EDGES, EDIT_FOOTER, EDIT_HEADER, VISIBILITIES, VISIBILITY_NAMES, WIDGETS,
};

pub const BAR_R: i32 = 8;
pub const POPUP_R: i32 = 6;
/// A launcher's icon: an app that is not running, running, with the keys.
pub const IDLE: Color = 0x857c99;
pub const RUNNING: Color = TEXT;
pub const LAUNCHER_HOVER: Color = 0x281f3a;
pub(super) const HATCH: Color = 0x251c36;

/// The corners of the taskbar that face the screen's middle, and the one
/// by the arcane button.
fn bar_corners(edge: Edge) -> (Which, usize) {
    match edge {
        Edge::Bottom => ([true, true, false, false], 0),
        Edge::Top => ([false, false, true, true], 2),
        Edge::Left => ([false, true, false, true], 1),
        Edge::Right => ([true, false, true, false], 0),
    }
}

pub fn bar(c: &mut Canvas, d: &Desktop, a: &Assets, s: &Status, l: &Layout) {
    if !l.shown {
        c.fill(l.hidden_line(), LINE);
        return;
    }
    let rounded = d.bar.rounded;
    let (which, arcane_corner) = bar_corners(l.edge);
    let under = rounded.then(|| Under::save(c, l.bar, BAR_R, which));
    let line = if d.editing { accent() } else { LINE };
    c.fill(l.bar, PANEL);
    if d.editing {
        hatch(c, l.inner(), HATCH);
    }
    c.fill(l.line(), line);
    arcane_button(c, d, a, l, rounded);
    launchers(c, d, a, l);
    widgets(c, a, s, l);
    crate::notify::draw::bell(c, l.bell, s.news, d.bar.quiet, s.list);
    crate::control::button(c, l.control, s.control, false);
    crate::taskbar::draw_signs(c, &l.signs);
    desks(c, d, l, [accent(), DARK_LINE, BUTTON_BG, GREY, TEXT_BRIGHT], &mut |_, _, _| {});
    if let Some(u) = under {
        let mut border = [line; 4];
        border[arcane_corner] = accent();
        u.restore(c, border, None);
    }
}

/// Edit mode: thin diagonal stripes, every 8 pixels. Stripe `k` is the
/// pixels with x + y = k; only its piece inside `r` is drawn, so a long
/// bar costs its area, not its length squared.
pub(super) fn hatch(c: &mut Canvas, r: Rect, col: Color) {
    if r.is_empty() {
        return;
    }
    let clip = c.clip();
    c.set_clip(clip.intersect(r));
    let (top, bottom) = (r.y, r.bottom() - 1);
    // The first stripe at or past the rect's top left corner, in step with
    // the stripes the bar has always had.
    let phase = r.x + r.bottom() - r.w.max(r.h);
    let mut k = r.x + top + (phase - r.x - top).rem_euclid(8);
    while k <= r.right() - 1 + bottom {
        let x0 = r.x.max(k - bottom);
        let x1 = (r.right() - 1).min(k - top);
        if x0 <= x1 {
            c.line(x0, k - x0, x1, k - x1, col);
        }
        k += 8;
    }
    c.set_clip(clip);
}

fn arcane_button(c: &mut Canvas, d: &Desktop, a: &Assets, l: &Layout, rounded: bool) {
    let j = l.arcane;
    let line = l.line();
    let bg = if d.menu_open { BUTTON_BG } else { PANEL };
    // The accent on the taskbar's line, one pixel past it when square.
    let out = if rounded { 0 } else { 1 };
    if l.vertical() {
        c.fill(Rect::new(j.x, j.y, j.w, j.h - 1), bg);
        c.fill(Rect::new(j.x, j.bottom() - 1, j.w, 1), DARK_LINE);
        let x = if l.edge == Edge::Left { line.x - 1 + out } else { line.x - out };
        c.fill(Rect::new(x, j.y, 2, j.h - 1), accent());
        c.mask(j.x + (j.w - 24) / 2, j.y + (j.h - 1 - 24) / 2, &a.logo_24, accent(), 255);
        return;
    }
    c.fill(Rect::new(j.x, j.y, j.w - 1, j.h), bg);
    c.fill(Rect::new(j.right() - 1, j.y, 1, j.h), DARK_LINE);
    let y = if l.edge == Edge::Bottom { line.y - out } else { line.y - 1 + out };
    c.fill(Rect::new(j.x, y, j.w - 1, 2), accent());
    if d.bar.label {
        c.mask(j.x + 6, j.y + (j.h - 24) / 2, &a.logo_24, accent(), 255);
        c.text(j.x + 34, j.y + (j.h - CELL_H) / 2, "arcane", TEXT_BRIGHT, &a.font);
    } else {
        c.mask(j.x + (j.w - 1 - 24) / 2, j.y + (j.h - 24) / 2, &a.logo_24, accent(), 255);
    }
}

/// The desktops, small, with their windows where they are: a tint for the one
/// shown, then the lines between them, a window, its edge, and the window with
/// the keys. `icon` draws a window's in its middle, 16 wide.
pub(super) fn desks(c: &mut Canvas, d: &Desktop, l: &Layout, [here, line, back, edge, front]: [Color; 5], icon: &mut dyn FnMut(&mut Canvas, &Window, Rect)) {
    let (w, h) = l.screen;
    let clip = c.clip();
    for i in 0..DESKS {
        let r = l.desk(i);
        c.fill(if l.vertical() { Rect::new(r.x, r.y, r.w, 1) } else { Rect::new(r.x, r.y, 1, r.h) }, line);
        let r = if l.vertical() { Rect::new(r.x, r.y + 1, r.w, r.h - 1) } else { Rect::new(r.x + 1, r.y, r.w - 1, r.h) };
        if i == d.desk {
            c.fill_alpha(r, here, 110);
        }
        c.set_clip(clip.intersect(r));
        for win in d.windows().filter(|w| w.desk == i && !w.minimized) {
            let f = win.frame;
            // At least a few pixels: a small window is still one.
            let small = Rect::new(r.x + f.x * r.w / w, r.y + f.y * r.h / h, (f.w * r.w / w).max(4), (f.h * r.h / h).max(4));
            let focused = d.focused() == Some(win.id);
            c.fill(small, if focused { front } else { back });
            c.frame(small, edge);
            if small.w >= 18 && small.h >= 18 {
                icon(c, win, Rect::new(small.x + (small.w - 16) / 2, small.y + (small.h - 16) / 2, 16, 16));
            }
        }
        c.set_clip(clip);
    }
}

fn launchers(c: &mut Canvas, d: &Desktop, a: &Assets, l: &Layout) {
    let focused = d.focused();
    let pinned = d.bar.pinned().len();
    for (i, &s) in d.slots().as_slice().iter().enumerate() {
        let r = l.launcher(i);
        if r.is_empty() {
            continue;
        }
        let running = d.slot_windows(s).count() > 0;
        let active = focused.is_some() && d.slot_windows(s).any(|w| Some(w.id) == focused);
        if d.moving() == Some(i) {
            c.fill(r, BUTTON_BG);
        } else if d.hover_launcher == Some(i) {
            c.fill(r, LAUNCHER_HOVER);
        }
        let fg = if active {
            TEXT_BRIGHT
        } else if running {
            RUNNING
        } else {
            IDLE
        };
        match s {
            Slot::App(item) => app_icon(c, a, item, r, fg, r.w),
            Slot::Window(_) => {
                let icon = &a.bar[2];
                c.mask(r.x + (r.w - icon.w as i32) / 2, r.y + (r.h - icon.h as i32) / 2, icon, fg, 255);
            }
        }
        if running {
            c.fill(l.mark(r, active), if active { accent() } else { GREY });
        }
        if d.editing && i < pinned {
            dashed(c, r.inset(2), DIM);
        }
    }
}

/// A dashed outline: 3 pixels on, 3 off.
pub fn dashed(c: &mut Canvas, r: Rect, colour: Color) {
    let mut x = r.x;
    while x < r.right() {
        let w = 3.min(r.right() - x);
        c.fill(Rect::new(x, r.y, w, 1), colour);
        c.fill(Rect::new(x, r.bottom() - 1, w, 1), colour);
        x += 6;
    }
    let mut y = r.y;
    while y < r.bottom() {
        let h = 3.min(r.bottom() - y);
        c.fill(Rect::new(r.x, y, 1, h), colour);
        c.fill(Rect::new(r.right() - 1, y, 1, h), colour);
        y += 6;
    }
}

fn widgets(c: &mut Canvas, a: &Assets, s: &Status, l: &Layout) {
    // The line before each widget.
    let sep = |c: &mut Canvas, r: Rect, colour: Color| {
        if l.vertical() {
            c.fill(Rect::new(r.x, r.y, r.w, 1), colour);
        } else {
            c.fill(Rect::new(r.x, r.y, 1, r.h), colour);
        }
    };
    if let Some(v) = l.volume {
        sep(c, v, DARK_LINE);
        let icon = if s.volume == 0 { &a.volume_off } else { &a.volume };
        c.mask(v.x + (v.w - icon.w as i32) / 2, v.y + (v.h - icon.h as i32) / 2, icon, TEXT, 255);
    }
    if let (Some(b), Some(s)) = (l.battery, crate::battery::shown()) {
        sep(c, b, DARK_LINE);
        crate::battery::draw(c, a, b, l.vertical(), s);
    }
    if let Some(k) = l.clock {
        sep(c, k, DARK_LINE);
        if l.vertical() {
            let (hh, mm) = s.time.split_once(':').unwrap_or((s.time, ""));
            let top = k.y + (k.h - 2 * CELL_H) / 2;
            for (n, part) in [hh, mm].iter().enumerate() {
                let x = k.x + (k.w - part.len() as i32 * CELL_W) / 2;
                c.text(x, top + n as i32 * CELL_H, part, if n == 0 { TEXT_BRIGHT } else { DIM }, &a.font);
            }
        } else {
            let top = k.y + (k.h - 2 * CELL_H) / 2;
            let tw = s.time.len() as i32 * CELL_W;
            let dw = s.date.len() as i32 * CELL_W;
            c.text(k.right() - 12 - tw, top, s.time, TEXT_BRIGHT, &a.font);
            c.text(k.right() - 12 - dw, top + CELL_H, s.date, DIM, &a.font);
        }
    }
    if let Some(sd) = l.show_desktop {
        sep(c, sd, LINE);
    }
}

fn label(c: Choice) -> &'static str {
    match c {
        Choice::Open => t!("open"),
        Choice::OpenNew => t!("open new window"),
        Choice::Pin => t!("pin to taskbar"),
        Choice::Unpin => t!("unpin from taskbar"),
        Choice::Close => t!("close"),
        Choice::Edit => t!("edit taskbar…"),
        Choice::ShowDesktop => t!("show desktop"),
    }
}

/// The 12-pixel icon before a right-click menu row.
fn glyph(c: &mut Canvas, x: i32, y: i32, ch: Choice, fg: Color) {
    let pin = |c: &mut Canvas| {
        c.fill(Rect::new(x + 3, y, 6, 5), fg);
        c.fill(Rect::new(x + 1, y + 5, 10, 1), fg);
        c.fill(Rect::new(x + 5, y + 6, 2, 6), fg);
    };
    match ch {
        Choice::Open | Choice::OpenNew => {
            c.frame(Rect::new(x, y + 1, 12, 10), fg);
            c.fill(Rect::new(x, y + 1, 12, 3), fg);
        }
        Choice::Pin => pin(c),
        Choice::Unpin => {
            pin(c);
            c.line(x, y, x + 11, y + 11, fg);
        }
        Choice::Close => {
            c.line(x + 1, y + 1, x + 10, y + 10, fg);
            c.line(x + 10, y + 1, x + 1, y + 10, fg);
        }
        Choice::Edit => {
            c.line(x + 1, y + 10, x + 9, y + 2, fg);
            c.line(x + 2, y + 11, x + 10, y + 3, fg);
            c.fill(Rect::new(x, y + 11, 3, 1), fg);
        }
        Choice::ShowDesktop => {
            c.frame(Rect::new(x, y + 1, 12, 8), fg);
            c.fill(Rect::new(x + 3, y + 10, 6, 1), fg);
        }
    }
}

/// What a right-click menu's header says.
fn target_name(d: &Desktop, t: Target) -> &str {
    match t {
        Target::Slot(Slot::App(item)) | Target::MenuApp(item) => tr(task_name(item)),
        Target::Slot(Slot::Window(id)) => d.get(id).map_or(t!("window"), title),
        Target::Bar => t!("taskbar"),
    }
}

/// A box drawn over the rest: shadow, border, corners.
pub fn panel(c: &mut Canvas, d: &Desktop, a: &Assets, r: Rect, radius: i32) -> (Option<Under>, Option<(Rect, u8)>) {
    if a.glass().is_some() {
        neko::sheet(c, r);
        return (None, None);
    }
    let shade = shadow(c, r, d.bar.edge);
    let under = d.bar.rounded.then(|| Under::save(c, r, radius, ALL));
    c.fill(r, PANEL);
    c.frame(r, LINE);
    (under, shade)
}

pub fn popup(c: &mut Canvas, d: &Desktop, a: &Assets, p: &Popup) {
    let (dim, grey) = neko::greys(a);
    let font = a.label();
    let r = p.rect;
    let (under, shade) = panel(c, d, a, r, POPUP_R);
    let clip = c.clip();
    c.set_clip(clip.intersect(Rect::new(r.x + 1, r.y, r.w - 2, r.h)));
    let mut head = Buf::<64>::new();
    let _ = write!(head, "{}{}", if a.glass().is_some() { "" } else { ">" }, target_name(d, p.target));
    c.text(r.x + 12, r.y + POPUP_PAD + 4, head.as_str(), dim, &font);
    c.set_clip(clip);
    if let Some(s) = p.sep {
        let y = p.row(s).y - POPUP_SEP + 4;
        match a.glass() {
            Some(_) => neko::line(c, Rect::new(r.x + 10, y, r.w - 20, 1)),
            None => c.fill(Rect::new(r.x + 1, y, r.w - 2, 1), DARK_LINE),
        }
    }
    for (i, &ch) in p.choices().iter().enumerate() {
        let row = p.row(i);
        let on = p.hover == Some(i);
        if on {
            match a.glass() {
                Some(_) => neko::row(c, row.inset(1).intersect(r.inset(5))),
                None => c.fill(row, ROW_HOVER),
            }
        }
        let fg = if on { TEXT_BRIGHT } else { TEXT };
        glyph(c, row.x + 11, row.y + 8, ch, dim);
        c.text(row.x + 33, row.y + 6, label(ch), fg, &font);
        if let (Choice::Close, Target::Slot(s)) = (ch, p.target) {
            let n = d.slot_windows(s).count();
            let mut buf = Buf::<24>::new();
            let _ = say!(buf, "{} window{|s}", n);
            let note = buf.as_str();
            let x = row.right() - 12 - font.width(note);
            c.text(x, row.y + 6, note, grey, &font);
        }
    }
    if let Some(u) = under {
        u.restore(c, [LINE; 4], shade);
    }
}

/// Two or more buttons in a row, one chosen.
pub fn segment(c: &mut Canvas, a: &Assets, r: Rect, text: &str, on: bool) {
    if a.glass().is_some() {
        return controls::segments(c, &a.label(), &[r], &[text], if on { 0 } else { 1 }, true);
    }
    c.fill(r, if on { HOVER } else { BLACK });
    c.frame(r, if on { HOVER } else { DARK_LINE });
    let x = r.x + (r.w - gfx::width(text)) / 2;
    c.text(x, r.y + (r.h - CELL_H) / 2, text, if on { BLACK } else { TEXT }, &a.font);
}

fn radio(c: &mut Canvas, a: &Assets, r: Rect, text: &str, on: bool) {
    if a.glass().is_some() {
        return controls::check(c, &a.label(), r, text, on, true);
    }
    let (cx, cy) = (r.x + 7, r.y + r.h / 2);
    c.disc(cx, cy, 7, LINE);
    c.disc(cx, cy, 6, BLACK);
    if on {
        c.disc(cx, cy, 3, accent());
    }
    c.text(r.x + 22, r.y + (r.h - CELL_H) / 2, text, if on { TEXT_BRIGHT } else { TEXT }, &a.font);
}

pub fn check(c: &mut Canvas, a: &Assets, r: Rect, text: &str, on: bool) {
    if a.glass().is_some() {
        return controls::check(c, &a.label(), r, text, on, false);
    }
    let b = Rect::new(r.x, r.y + (r.h - 14) / 2, 14, 14);
    c.fill(b, BLACK);
    c.frame(b, LINE);
    if on {
        c.fill(b.inset(3), accent());
    }
    c.text(r.x + 22, r.y + (r.h - CELL_H) / 2, text, if on { TEXT_BRIGHT } else { TEXT }, &a.font);
}

pub const EDIT_ROWS: [&str; 6] = ["position", "height", "visibility", "launchers", "widgets", "corners"];

pub fn edit_box(c: &mut Canvas, d: &Desktop, a: &Assets) {
    let (dim, grey) = neko::greys(a);
    let font = a.label();
    let e: EditBox = d.edit_box();
    let r = e.0;
    let cfg = &d.bar;
    let (under, shade) = panel(c, d, a, r, BAR_R);
    if a.glass().is_none() {
        c.fill(Rect::new(r.x, r.y, r.w, 2), accent());
    }
    let hy = r.y + 2 + (EDIT_HEADER - CELL_H) / 2;
    c.text(r.x + 16, hy, if a.glass().is_some() { t!("edit taskbar") } else { t!(">edit taskbar") }, TEXT_BRIGHT, &font);
    let hint = t!("drag a launcher to move it");
    c.text(r.right() - 16 - font.width(hint), hy, hint, dim, &font);
    let line = |c: &mut Canvas, y: i32| match a.glass() {
        Some(_) => neko::line(c, Rect::new(r.x + 14, y, r.w - 28, 1)),
        None => c.fill(Rect::new(r.x + 1, y, r.w - 2, 1), DARK_LINE),
    };
    line(c, r.y + 2 + EDIT_HEADER - 1);
    for (i, name) in EDIT_ROWS.iter().enumerate() {
        let row = e.row(i as i32);
        c.text(r.x + 16, row.y + (row.h - CELL_H) / 2, tr(name), dim, &font);
    }
    for (i, (edge, name)) in EDGES.iter().enumerate() {
        segment(c, a, e.edge(i), tr(name), cfg.edge == *edge);
    }
    // The height slider.
    let t = e.track();
    let span = taskbar::MAX_SIZE - taskbar::MIN_SIZE;
    let kx = t.x + (cfg.size - taskbar::MIN_SIZE) * t.w / span;
    if a.glass().is_some() {
        controls::slider(c, t, cfg.size - taskbar::MIN_SIZE, span);
    } else {
        c.fill(Rect::new(t.x, t.y + 6, t.w, 2), DARK_LINE);
        c.fill(Rect::new(t.x, t.y + 6, kx - t.x, 2), accent());
        c.fill(Rect::new(kx - 5, t.y, 10, t.h), TEXT);
    }
    let mut px = *b"00 px";
    px[0] = b'0' + (cfg.size / 10) as u8;
    px[1] = b'0' + (cfg.size % 10) as u8;
    c.text(t.right() + 14, t.y - 1, core::str::from_utf8(&px).unwrap_or(""), TEXT, &font);
    c.text(t.x - 32, t.y - 1, "32", grey, &font);
    for (i, (v, _)) in VISIBILITIES.iter().enumerate() {
        radio(c, a, e.visibility(i), tr(VISIBILITY_NAMES[i]), cfg.visibility == *v);
    }
    segment(c, a, e.align(0), t!("left"), !cfg.centred);
    segment(c, a, e.align(1), t!("centre"), cfg.centred);
    let on = [cfg.label, cfg.volume, cfg.clock, cfg.show_desktop];
    for (i, (_, name)) in WIDGETS.iter().enumerate() {
        check(c, a, e.widget(i), tr(name), on[i]);
    }
    segment(c, a, e.corners(0), t!("square"), !cfg.rounded);
    segment(c, a, e.corners(1), t!("rounded"), cfg.rounded);
    // Footer.
    let fy = r.bottom() - EDIT_FOOTER;
    line(c, fy);
    c.text(r.x + 16, fy + (EDIT_FOOTER - CELL_H) / 2, t!("right-click a launcher to unpin it"), dim, &font);
    let (more, done) = (e.more(), e.done());
    if a.glass().is_some() {
        controls::button(c, &font, more, t!("more settings…"), false, true);
        controls::button(c, &font, done, t!("done"), true, true);
    } else {
        c.fill(more, BLACK);
        c.frame(more, DARK_LINE);
        c.text(more.x + 6, more.y + 6, t!("more settings…"), grey, &font);
        c.fill(done, BLACK);
        c.frame(done, accent());
        c.text(done.x + (done.w - font.width(t!("done"))) / 2, done.y + 6, t!("done"), TEXT_BRIGHT, &font);
    }
    if let Some(u) = under {
        u.restore(c, [accent(), accent(), LINE, LINE], shade);
    }
}
