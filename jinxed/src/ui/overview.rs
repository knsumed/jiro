//! All windows at once, small, and the desktops above them: a click, or the
//! arrows and Enter, goes to one. Opened by Super+Tab, the bar's sign or
//! three fingers up a touchpad.
//!
//! shortcut: the windows are drawn small once, as they are when it opens;
//! they do not go on moving in it.

use jinxed::desktop::draw::{controls, wallpaper};
use jinxed::desktop::{DESKS, MAX_WINDOWS};
use jinxed::settings::draw::Buf;

use super::*;

/// Around and between the windows.
const GAP: i32 = 28;
/// The row of desktops, and how much smaller than the screen each is.
const TOP: i32 = 40;
const PART: i32 = 12;

/// All zeros: closed.
struct View {
    /// The whole screen, as it shows: frames of its own (0: closed).
    pixels: u64,
    pages: u64,
    size: (i32, i32),
    windows: [(u32, Rect); MAX_WINDOWS],
    n: usize,
    chosen: usize,
    /// The button is still down from before it opened, or from a click.
    button: bool,
}

static mut VIEWED: View = View { pixels: 0, pages: 0, size: (0, 0), windows: [(0, Rect::EMPTY); MAX_WINDOWS], n: 0, chosen: 0, button: false };

fn view() -> &'static mut View {
    // SAFETY: jinxed code is never interrupted by another task, and no one
    // keeps it across a switch.
    unsafe { &mut *core::ptr::addr_of_mut!(VIEWED) }
}

pub(super) fn is_open() -> bool {
    view().pixels != 0
}

fn screen() -> Rect {
    Rect::new(0, 0, desktop::w(), desktop::h())
}

/// Desktop `i`, small, in the row at the top.
fn desk(i: i32) -> Rect {
    let (w, h) = (desktop::w() / PART, desktop::h() / PART);
    let n = DESKS as i32;
    Rect::new((desktop::w() - n * w - (n - 1) * GAP) / 2 + i * (w + GAP), TOP, w, h)
}

/// The place of window `i` of `n`, as large as `w` x `h` can be in it.
fn place(i: i32, n: i32, w: i32, h: i32) -> Rect {
    let cols = match n {
        1 => 1,
        2..=4 => 2,
        5..=6 => 3,
        _ => 4,
    };
    let rows = (n + cols - 1) / cols;
    let top = desk(0).bottom() + 2 * CELL_H;
    let (cw, ch) = ((desktop::w() - GAP) / cols - GAP, (desktop::h() - top) / rows - GAP - CELL_H);
    // The last row, perhaps shorter, in the middle.
    let in_row = if i / cols == rows - 1 { n - (rows - 1) * cols } else { cols };
    let x = (desktop::w() - in_row * (cw + GAP) + GAP) / 2 + i % cols * (cw + GAP);
    let y = top + i / cols * (ch + GAP + CELL_H);
    let (tw, th) = if w <= cw && h <= ch { (w, h) } else if w * ch > h * cw { (cw, h * cw / w) } else { (w * ch / h, ch) };
    Rect::new(x + (cw - tw) / 2, y + (ch - th) / 2, tw, th)
}

/// `from` of `src`, smaller, in `to`: each pixel is the mean of those it
/// stands for.
fn shrink(c: &mut Canvas, to: Rect, src: &Canvas, from: Rect) {
    for y in 0..to.h {
        let (y0, y1) = (from.y + y * from.h / to.h, from.y + ((y + 1) * from.h + to.h - 1) / to.h);
        for x in 0..to.w {
            let (x0, x1) = (from.x + x * from.w / to.w, from.x + ((x + 1) * from.w + to.w - 1) / to.w);
            let mut sum = [0u32; 3];
            for sy in y0..y1 {
                for p in &src.row(sy)[x0 as usize..x1 as usize] {
                    for (s, k) in sum.iter_mut().zip([16, 8, 0]) {
                        *s += p >> k & 0xFF;
                    }
                }
            }
            let n = ((y1 - y0) * (x1 - x0)) as u32;
            c.fill(Rect::new(to.x + x, to.y + y, 1, 1), sum[0] / n << 16 | sum[1] / n << 8 | sum[2] / n);
        }
    }
}

pub(super) fn open(ui: &mut Ui) {
    if is_open() {
        return close(ui);
    }
    if ui.gate.is_some() || ui.text || ui.power.is_some() {
        return;
    }
    carry::end(ui);
    control::close(ui);
    notes::close(ui);
    let (w, h) = desktop::size();
    let Some((pixels, pages)) = pixels_for(w, h) else { return };
    // SAFETY: frames just taken, freed by `close`.
    let px = unsafe { core::slice::from_raw_parts_mut(pixels as *mut Color, (w * h) as usize) };
    let mut c = Canvas::new(px, w as usize, h as usize);
    wallpaper(&mut c, &ui.assets);
    c.fill_alpha(screen(), 0, 110);

    let v = view();
    (v.pixels, v.pages, v.size, v.n, v.chosen, v.button) = (pixels, pages, (w, h), 0, 0, ui.button);
    let me = &*ui;
    let d = &me.desktop;
    let n = d.windows().count() as i32;
    let font = me.assets.name();
    // The one with the keys first, as Alt+Tab would.
    let mut last = [0; MAX_WINDOWS];
    for (at, win) in last.iter_mut().zip(d.windows()) {
        *at = win.id;
    }
    for (i, &id) in last[..n as usize].iter().rev().enumerate() {
        let Some(mut win) = d.get(id).copied() else { continue };
        // Each is drawn whole on the back screen, which is all drawn again
        // when this is shown.
        let f = win.frame;
        let (x, y) = (f.x.min(w - f.w).max(0), f.y.min(h - f.h).max(0));
        win.frame = Rect::new(x, y, f.w, f.h);
        let seen = win.frame.intersect(screen());
        let mut back = fb::back();
        back.set_clip(seen);
        draw::alone(&mut back, d, &me.assets, &win, &mut |win, c| content(me, win, c));
        let r = place(i as i32, n, seen.w, seen.h);
        shrink(&mut c, r, &back, seen);
        v.windows[v.n] = (id, r);
        v.n += 1;
        let name = Rect::new(r.x - GAP / 2, r.bottom() + 6, r.w + GAP, CELL_H);
        c.set_clip(name);
        controls::label(&mut c, &font, name, draw::title(&win), draw::WHITE);
        c.set_clip(screen());
    }
    for i in 0..DESKS {
        let r = desk(i as i32);
        c.fill_alpha(r, draw::WHITE, 40);
        for win in d.windows().filter(|w| w.desk == i && !w.minimized) {
            let f = win.frame;
            let small = Rect::new(r.x + f.x / PART, r.y + f.y / PART, f.w / PART, f.h / PART).intersect(r);
            c.fill(small, 0x8fa3c8);
            c.frame(small, 0x3d5078);
        }
        c.frame(r.inset(-2), if i == d.desk { draw::accent() } else { 0x8fa3c8 });
        let mut name = Buf::<4>::new();
        let _ = core::fmt::Write::write_fmt(&mut name, format_args!("{}", i + 1));
        controls::label(&mut c, &font, Rect::new(r.x, r.bottom() + 6, r.w, CELL_H), name.as_str(), draw::WHITE);
    }
    ui.desktop.redraw();
}

pub(super) fn close(ui: &mut Ui) {
    let v = view();
    for k in 0..v.pages {
        process::frames().free(v.pixels + k * PAGE);
    }
    if v.pixels != 0 {
        (v.pixels, v.pages, v.n) = (0, 0, 0);
        ui.desktop.redraw();
    }
}

fn choose_at(ui: &mut Ui, i: usize) {
    let v = view();
    if i < v.n && i != v.chosen {
        for k in [v.chosen, i] {
            ui.desktop.damage(v.windows[k].1.inset(-6));
        }
        v.chosen = i;
    }
}

/// The chosen window comes in front, on its desktop.
fn go(ui: &mut Ui) {
    let v = view();
    let id = v.windows[..v.n].get(v.chosen).map(|w| w.0);
    close(ui);
    if let Some(id) = id {
        ui.desktop.raise(id);
    }
}

/// True: it is open, and the pointer is its own.
pub(super) fn pointer(ui: &mut Ui, x: i32, y: i32, left: bool) -> bool {
    let v = view();
    if !is_open() {
        // Until the button that closed it is up.
        v.button &= left;
        if v.button {
            ui.desktop.pointer = (x.clamp(0, desktop::w() - 1), y.clamp(0, desktop::h() - 1));
        }
        return v.button;
    }
    let (x, y) = (x.clamp(0, desktop::w() - 1), y.clamp(0, desktop::h() - 1));
    ui.desktop.pointer = (x, y);
    let pressed = left && !v.button;
    v.button = left;
    let at = v.windows[..v.n].iter().position(|w| w.1.contains(x, y));
    if let Some(i) = at {
        choose_at(ui, i);
    }
    if pressed {
        match (at, (0..DESKS).find(|&i| desk(i as i32).contains(x, y))) {
            (Some(_), _) => go(ui),
            (None, n) => {
                close(ui);
                if let Some(n) = n {
                    ui.desktop.show_desk(n);
                }
            }
        }
    }
    true
}

/// Every key is its own while it is open.
pub(super) fn key(ui: &mut Ui, k: Key) {
    let (at, n) = (view().chosen, view().n.max(1));
    match k {
        Key::Left | Key::Up => choose_at(ui, (at + n - 1) % n),
        Key::Right | Key::Down | Key::Tab => choose_at(ui, (at + 1) % n),
        Key::Enter => go(ui),
        Key::Escape => close(ui),
        _ => {}
    }
}

pub(super) fn draw(c: &mut Canvas, d: &Desktop) {
    let v = view();
    // SAFETY: frames taken by `open`, until `close`.
    let px = unsafe { core::slice::from_raw_parts(v.pixels as *const Color, (v.size.0 * v.size.1) as usize) };
    c.image(0, 0, v.size.0, v.size.1, px);
    if let Some((_, r)) = v.windows[..v.n].get(v.chosen) {
        for i in 3..6 {
            c.frame(r.inset(-i), draw::accent());
        }
    }
    // The bar is not there to say that the camera is on.
    if let Some(r) = d.layout().camera {
        jinxed::taskbar::camera_sign(c, r);
    }
}
