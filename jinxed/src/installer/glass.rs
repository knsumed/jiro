//! The installer in the glass look: one sheet over the wallpaper, everything
//! where a click finds it in the other look too.

use super::*;
use crate::desktop::draw::{controls, liquid};
use crate::gfx::Font;
use crate::mac;

/// What is wrong, and the ring of what has the keys: as the login's.
const RED: u32 = 0xffa39c;
const DISC: u32 = 0xff5f57;
const RING: u32 = 0x7fa6dd;
const INSIDE: u32 = 0x14264f;
const R: i32 = 9;

struct Look<'a> {
    label: Font<'a>,
    /// Names, paths and numbers: as they are.
    name: Font<'a>,
    soft: u32,
    dim: u32,
}

pub fn draw(c: &mut Canvas, a: &Assets, k: &liquid::Kit, i: &Installer) {
    let (soft, dim) = liquid::greys(a);
    let l = Look { label: a.label(), name: a.name(), soft, dim };
    let strong = Font::of(mac::STRONG.capital());
    let w = window();
    liquid::sheet(c, k, w, liquid::SHEET_R);

    // The step's name is title enough: only the three lights at the top.
    let x = close_button(true);
    for n in 0..3 {
        let col = if n == 0 && i.can_close() { DISC } else { 0x65708f };
        c.disc(x.x + 8 + n * 20, x.y + 8, 6, col);
    }

    // Steps.
    liquid::line(c, Rect::new(w.x + STEPS_W, w.y + 1, 1, w.h - 2));
    c.text(w.x + 24, w.y + 48, t!("install arcane"), WHITE, &strong);
    for (n, (me, name)) in ORDER.iter().zip(STEPS).enumerate() {
        let r = Rect::new(w.x + 12, w.y + 74 + n as i32 * 34, STEPS_W - 24, 30);
        let ty = r.y + (r.h - CELL_H) / 2;
        let col = if *me == i.step {
            c.round(r, 7, mac::deep(accent()), 255);
            WHITE
        } else if *me < i.step {
            // An update asked for no account.
            if *me != Step::Account || !i.updates() {
                tick(c, r.right() - 20, r.y + 11, l.soft);
            }
            l.soft
        } else {
            l.dim
        };
        c.text(r.x + 12, ty, str_of(&[b'1' + n as u8]), col, &l.name);
        c.text(r.x + 32, ty, tr(name), col, &l.label);
    }
    let mut step = Buf::<24>::new();
    let _ = say!(step, "step {}/5", i.step as u8 + 1);
    c.text(w.x + 24, next_button().y + 6, step.as_str(), l.dim, &l.label);

    // The pane.
    let p = pane();
    let (title, sub) = i.heading();
    c.text(p.x, p.y - 8, title.trim_start_matches('>'), WHITE, &Font::of(mac::TITLE.capital()));
    let sub_y = p.y + 24;
    match i.failed {
        Some(why) => {
            let what = if i.updates() { t!("update failed: ") } else { t!("install failed: ") };
            let x = wrong(c, &l, p.x, sub_y, what);
            c.text(x, sub_y, tr(why), RED, &l.name);
        }
        None => {
            c.text(p.x, sub_y, sub, l.soft, &l.label);
        }
    }
    let body = p.y + 62;
    match i.step {
        Step::Region => region_step(c, &l, i, p),
        Step::Disk => disk_step(c, &l, i, p),
        Step::Account => account_step(c, &l, i, p),
        Step::Install => install_step(c, &l, i, p, body),
        Step::Done => note(c, &l, Rect::new(p.x, body + 10, p.w, 40), t!("remove the USB stick, then restart")),
    }

    let button = |c: &mut Canvas, r: Rect, name: &str, main, on| {
        #[cfg(test)]
        assert!(l.label.width(name) + 8 <= r.w, "{name:?} does not fit");
        controls::button(c, &l.label, r, name, main, on)
    };
    if i.can_go_back() {
        button(c, back_button(), t!("back"), false, true);
    }
    if i.step != Step::Install {
        button(c, next_button(), i.next_label(), i.can_go_on(), i.can_go_on());
    }
}

fn tick(c: &mut Canvas, x: i32, y: i32, col: u32) {
    for k in 0..2 {
        c.line(x, y + 4 + k, x + 3, y + 7 + k, col);
        c.line(x + 3, y + 7 + k, x + 9, y + 1 + k, col);
    }
}

/// `s` after a "!" on a red disc; where the text ends.
fn wrong(c: &mut Canvas, l: &Look, x: i32, y: i32, s: &str) -> i32 {
    c.disc(x + 7, y + 8, 7, DISC);
    c.fill(Rect::new(x + 6, y + 4, 2, 5), WHITE);
    c.fill(Rect::new(x + 6, y + 10, 2, 2), WHITE);
    c.text(x + 22, y, s, RED, &l.label)
}

fn note(c: &mut Canvas, l: &Look, r: Rect, s: &str) {
    c.round(r, R, WHITE, 26);
    c.text(r.x + 14, r.y + (r.h - CELL_H) / 2, s, mac::TEXT, &l.label);
}

/// A field, ringed if it has the keys, and its name at its left.
fn frame(c: &mut Canvas, l: &Look, p: Rect, r: Rect, name: &str, on: bool) {
    c.text(p.x, r.y + (r.h - CELL_H) / 2, name, l.soft, &l.label);
    if on {
        controls::panel(c, r, R, INSIDE, Some(RING));
    } else {
        c.round(r, R, WHITE, 26);
    }
}

fn cursor(c: &mut Canvas, x: i32, r: Rect) {
    c.fill(Rect::new(x + 1, r.y + r.h / 2 - 8, 2, 16), WHITE);
}

/// `<` or `>`, its point at `x`.
fn chevron(c: &mut Canvas, x: i32, mid: i32, back: bool, col: u32) {
    let d = if back { 4 } else { -4 };
    for k in 0..2 {
        c.line(x + d + k, mid - 4, x + k, mid, col);
        c.line(x + k, mid, x + d + k, mid + 4, col);
    }
}

fn region_step(c: &mut Canvas, l: &Look, i: &Installer, p: Rect) {
    for (n, (label, pick, value)) in i.region_rows().into_iter().enumerate() {
        let f = field(n as i32);
        let on = i.pick == pick;
        frame(c, l, p, f, label, on);
        let mid = f.y + f.h / 2;
        chevron(c, f.x + 12, mid, true, if on { WHITE } else { l.soft });
        chevron(c, f.right() - 13, mid, false, if on { WHITE } else { l.soft });
        controls::label(c, &l.name, f, value, mac::TEXT);
    }
    // The time in the zone chosen.
    if let Some(utc) = i.utc {
        let t = region::local(i.region.zone, utc).time();
        let f = field(2);
        c.text(f.right() + 12, f.y + (f.h - CELL_H) / 2, str_of(&t), mac::TEXT, &l.name);
    }
    let f = field(3);
    let on = i.pick == Pick::Try;
    frame(c, l, p, f, t!("try the keys"), on);
    let x = c.text(f.x + 12, f.y + (f.h - CELL_H) / 2, i.tried(), mac::TEXT, &l.name);
    if on {
        cursor(c, x, f);
    }
    let y = f.bottom() + 18;
    let (_, name, _, spoken) = LANGUAGES[i.region.language.min(LANGUAGES.len() - 1)];
    if spoken {
        c.text(p.x, y, t!("arrows or clicks change a row; tab goes to the next"), l.dim, &l.label);
    } else {
        let x = c.text(p.x, y, t!("arcane speaks English for now: "), l.dim, &l.label);
        let x = c.text(x, y, name, mac::TEXT, &l.name);
        c.text(x, y, t!(" comes later"), l.dim, &l.name);
    }
}

fn disk_step(c: &mut Canvas, l: &Look, i: &Installer, p: Rect) {
    let shown = i.shown();
    let list = disk_list(shown.len());
    c.round(list, R, WHITE, 26);
    for (x, s) in [(0, t!("disk")), (84, t!("size")), (180, t!("model"))] {
        c.text(list.x + 14 + x, list.y + 5, s, l.dim, &l.label);
    }
    liquid::line(c, Rect::new(list.x + 1, list.y + 26, list.w - 2, 1));
    if i.n_targets > DISK_ROWS {
        let page = i.page();
        let x = list.right() - 14;
        chevron(c, x, list.y + 13, false, l.soft);
        c.text(x - 14 - l.name.width(page.as_str()), list.y + 5, page.as_str(), l.soft, &l.name);
    }
    if i.n_targets == 0 {
        c.text(list.x + 14, disk_row(0).y + (DISK_ROW_H - CELL_H) / 2, t!("none"), l.dim, &l.label);
    }
    for k in shown.clone() {
        let Some(t) = &i.targets[k] else { continue };
        let row = disk_row(k - shown.start);
        if k == i.chosen {
            c.round(row.inset(3), 7, mac::deep(accent()), 255);
        }
        let (x, ty) = (list.x + 14, row.y + (DISK_ROW_H - CELL_H) / 2);
        let mut size = [0u8; 16];
        let n = size_text(t.sectors, &mut size);
        c.text(x, ty, t.name, mac::TEXT, &l.name);
        c.text(x + 84, ty, str_of(&size[..n]), mac::TEXT, &l.name);
        // 40 characters at most, but wide ones do not all fit.
        let clip = c.clip();
        c.set_clip(clip.intersect(Rect::new(x + 180, row.y, row.right() - 12 - x - 180, row.h)));
        c.text(x + 180, ty, t.model(), mac::TEXT, &l.name);
        c.set_clip(clip);
    }
    let mut y = list.bottom() + 16;
    if i.error.is_none() && i.target().is_some_and(|t| t.arcane) {
        let r = keep_box(shown.len());
        let words = t!("arcane is on this disk: update it, keep my files");
        controls::check(c, &l.label, r, words, i.keep, false);
        c.text(r.x + 21 + l.label.width(words), r.y + (r.h - CELL_H) / 2, t!(" (space)"), l.dim, &l.name);
        y = r.bottom() + 6;
    }
    if !i.updates() {
        wrong(c, l, p.x, y, tr(i.error.unwrap_or(key!("everything on this disk will be erased"))));
    }
}

fn account_step(c: &mut Canvas, l: &Look, i: &Installer, p: Rect) {
    let rows = [
        (t!("name"), Field::Name, i.name.get()),
        (t!("password"), Field::Password, i.password.get()),
        (t!("password again"), Field::Again, i.again.get()),
    ];
    for (n, (label, f, text)) in rows.into_iter().enumerate() {
        let r = field(n as i32);
        let on = i.focus == f;
        frame(c, l, p, r, label, on);
        let mut x = r.x + 12;
        if f == Field::Name {
            x = c.text(x, r.y + (r.h - CELL_H) / 2, str_of(text), mac::TEXT, &l.name);
        } else {
            // The first ones: the box has not room for all.
            for _ in 0..text.len().min(((r.w - 30) / DOT_STEP) as usize) {
                c.disc(x + 3, r.y + r.h / 2, 2, mac::TEXT);
                x += DOT_STEP;
            }
        }
        if on {
            cursor(c, x, r);
        }
    }
    let y = field(2).bottom() + 22;
    match i.error {
        Some(e) => {
            wrong(c, l, p.x, y + 11, tr(e));
        }
        None => {
            let r = Rect::new(p.x, y, p.w, 40);
            note(c, l, r, "");
            let ty = r.y + (r.h - CELL_H) / 2;
            let x = c.text(r.x + 14, ty, t!("arcane has one account; your files live in "), l.soft, &l.label);
            let x = c.text(x, ty, "/arcane/home", mac::TEXT, &l.name);
            c.text(x, ty, ".", l.soft, &l.name);
        }
    }
}

fn install_step(c: &mut Canvas, l: &Look, i: &Installer, p: Rect, y: i32) {
    let bar = Rect::new(p.x, y + 10, p.w, 8);
    c.round(bar, 4, WHITE, 40);
    let done = bar.w * i.percent() as i32 / 100;
    if done > 0 {
        c.round(Rect::new(bar.x, bar.y, done.max(8), bar.h), 4, accent(), 255);
    }
    let ty = bar.bottom() + 8;
    let mut b = Buf::<8>::new();
    let _ = say!(b, "{}%", i.percent());
    c.text(p.x, ty, b.as_str(), l.soft, &l.name);
    if let Some(m) = i.left {
        let mut t = Buf::<40>::new();
        let _ = say!(t, "about {} min left", m);
        c.text(p.right() - l.label.width(t.as_str()), ty, t.as_str(), l.soft, &l.label);
    }

    // Each phase, those to come too.
    let phases = i.phases();
    let log = Rect::new(p.x, ty + CELL_H + 12, p.w, phases.len() as i32 * 22 + 14);
    c.round(log, R, WHITE, 26);
    for (n, &(phase, name)) in phases.iter().enumerate() {
        let ly = log.y + 10 + n as i32 * 22;
        let now = phase == i.phase;
        let col = if now { mac::TEXT } else if phase < i.phase { l.soft } else { l.dim };
        c.text(log.x + 14, ly, tr(name), col, &l.label);
        let end = log.right() - 14;
        if phase < i.phase {
            tick(c, end - 10, ly + 3, l.soft);
        } else if now && i.failed.is_some() {
            c.text(end - l.label.width(t!("failed")), ly, t!("failed"), RED, &l.label);
        } else if now && phase == Phase::Copy {
            let mut t = Buf::<24>::new();
            let _ = core::fmt::write(&mut t, format_args!("{}/{}", i.files.0, i.files.1));
            c.text(end - l.name.width(t.as_str()), ly, t.as_str(), col, &l.name);
        }
    }
}
