//! A file or a folder dragged from a program's window (`sys::drag`) to
//! another window or to the dock.
//!
//! The path stays here until the button goes up. The window under the pointer
//! hears only that something is there; the one it is dropped on may ask for
//! the path, once. A launcher it is dropped on starts its program with what
//! the drag's `openers` say of it.

use jinxed::desktop::draw::controls;
use jinxed::fs::Path;
use jinxed::taskbar;

use super::*;

/// The picture is this wide and high.
const SIDE: i32 = 64;
const OPENERS: usize = 4096;
const NAME_MAX: usize = 32;

struct Carried {
    path: Path,
    openers: [u8; OPENERS],
    n: usize,
    picture: [Color; (SIDE * SIDE) as usize],
    /// The window that was told last that something is over it.
    over: Option<u32>,
    drawn: Rect,
    /// Whom `path` was dropped on, until it asks.
    given: Option<u32>,
}

/// All zeros, but for `Path::NONE`, which is too.
static mut CARRIED: Carried = Carried { path: Path::NONE, openers: [0; OPENERS], n: 0, picture: [0; (SIDE * SIDE) as usize], over: None, drawn: Rect::EMPTY, given: None };

fn carried() -> &'static mut Carried {
    // SAFETY: jinxed code is never interrupted by another task, and no one
    // keeps it across a switch.
    unsafe { &mut *core::ptr::addr_of_mut!(CARRIED) }
}

/// The button is down in `task`'s window, and the user drags `path` from it.
pub fn start(task: u32, path: Path, openers: &str, picture: &[u8]) -> bool {
    let Some(ui) = ui() else { return false };
    let c = carried();
    if ui.gate.is_some() || ui.power.is_some() || ui.text || openers.len() > OPENERS || picture.len() != c.picture.len() * 4 {
        return false;
    }
    let Some(win) = app_of_task(ui, task).and_then(|a| a.win) else { return false };
    if !ui.desktop.carry(win) {
        return false;
    }
    (c.path, c.n, c.over, c.given) = (path, openers.len(), None, None);
    c.openers[..c.n].copy_from_slice(openers.as_bytes());
    for (p, b) in c.picture.iter_mut().zip(picture.chunks_exact(4)) {
        *p = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    }
    moved(ui);
    true
}

/// The path dropped on `task`'s window.
pub fn take(task: u32) -> Option<Path> {
    let c = carried();
    c.given.take_if(|t| *t == task).map(|_| c.path)
}

fn name() -> &'static str {
    let s = carried().path.as_str().rsplit('/').next().unwrap_or("");
    &s[..s.floor_char_boundary(NAME_MAX)]
}

/// Under the picture.
fn label(r: Rect) -> Rect {
    let w = jinxed::gfx::width(name()) + 16;
    Rect::new(r.x + (SIDE - w) / 2, r.y + SIDE + 2, w, CELL_H + 4)
}

fn moved(ui: &mut Ui) {
    let (x, y) = ui.desktop.pointer;
    let at = Rect::new(x + 8, y + 8, SIDE, SIDE);
    let c = carried();
    if at != c.drawn {
        for r in [c.drawn, at] {
            if !r.is_empty() {
                ui.desktop.damage(r.union(label(r)));
            }
        }
        c.drawn = at;
    }
}

/// Tells window `win` that what is dragged is at `x, y`, or left.
fn tell(ui: &mut Ui, win: u32, x: i32, y: i32) {
    if let Some(app) = app_of_window(ui, win).filter(|a| !a.wl) {
        app.events.push_move(event::at(event::OVER, x, y));
    }
}

pub(super) fn over(ui: &mut Ui, at: Option<(u32, i32, i32)>) {
    moved(ui);
    let win = at.map(|a| a.0);
    let was = core::mem::replace(&mut carried().over, win);
    if let Some(old) = was.filter(|_| was != win) {
        tell(ui, old, -1, -1);
    }
    if let Some((win, x, y)) = at {
        tell(ui, win, x, y);
    }
}

/// Escape, the locked screen, or it was let go of: nothing is dragged.
pub(super) fn end(ui: &mut Ui) {
    if ui.desktop.carries() || !carried().drawn.is_empty() {
        ui.desktop.uncarry();
        over(ui, None);
        let old = core::mem::replace(&mut carried().drawn, Rect::EMPTY);
        ui.desktop.damage(old.union(label(old)));
    }
}

pub(super) fn drop_at(ui: &mut Ui, at: Option<(u32, i32, i32)>, item: Option<Item>) {
    // The window it is dropped on hears of that alone.
    carried().over.take_if(|w| at.is_some_and(|a| a.0 == *w));
    end(ui);
    if let Some(item) = item {
        return open(item);
    }
    let Some((win, x, y)) = at else { return };
    let Some(app) = app_of_window(ui, win).filter(|a| !a.wl) else { return };
    carried().given = Some(app.task);
    app.events.push_sure(event::at(event::DROP, x, y));
    // It may ask the user something, or start a program for them.
    ui.desktop.raise(win);
}

/// Starts `item`'s program with it, if it opens such a file.
fn open(item: Item) {
    let c = carried();
    let openers = core::str::from_utf8(&c.openers[..c.n]).unwrap_or("");
    let key = taskbar::file_name(item);
    let Some(args) = openers.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix('\t')) else { return };
    match item {
        Item::Browser => _ = launch(FLAT, args),
        Item::Listed(i) => {
            if let Some((program, _)) = launchers::run(i) {
                launch(program, args);
            }
        }
        _ => _ = launch(key, args),
    }
}

/// Over all the rest, by the pointer.
pub(super) fn draw(c: &mut Canvas, a: &Assets, d: &Desktop) {
    if !d.carries() {
        return;
    }
    let r = carried().drawn;
    c.image_over(r.x, r.y, SIDE, SIDE, &carried().picture);
    let under = label(r);
    if a.glass().is_some() {
        c.fill(under, draw::accent());
    } else {
        c.fill(under, draw::TITLE_BG);
        c.frame(under, draw::accent());
    }
    controls::label(c, &a.name(), under, name(), if a.glass().is_some() { jinxed::mac::on(draw::accent()) } else { draw::WHITE });
}
