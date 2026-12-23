//! The notifications on the screen (`kiro::notify`): what programs, jsh and
//! kiro send, the pointer on the toasts and on the list behind the bell.
//! They never take a key. A text screen gets them as a line.

use core::fmt::Write;
use core::ptr::addr_of_mut;

use kiro::notify::draw::{self, Hit};
use kiro::notify::{Line, Notes, Refused};
use kiro::settings::draw::Buf;

use super::*;

/// The pictures' program.
const VIEW: &str = "/jiro/system/programs/view.jx";
/// How often the USB sticks, and the room on the disk, are looked at.
const LOOK_MS: u64 = 1000;
const ROOM_MS: u64 = 10_000;

/// All zeros: nothing shows.
struct View {
    /// The list is open, from its `top`th.
    open: bool,
    top: usize,
    hover: Option<Hit>,
    left: bool,
    /// The button went down here: until it is up, the pointer is ours.
    held: bool,
    /// What the toasts covered when they were last drawn.
    drawn: Rect,
    /// Something changed since.
    changed: bool,
    look: u64,
    room: u64,
    /// The USB disks seen, a bit for each; none yet.
    sticks: Option<u32>,
    full: bool,
}

static mut NOTES: Notes = Notes::new();
static mut VIEWED: View = View { open: false, top: 0, hover: None, left: false, held: false, drawn: Rect::EMPTY, changed: false, look: 0, room: 0, sticks: None, full: false };

fn notes() -> &'static mut Notes {
    // SAFETY: kiro code is never interrupted by another task, and no one
    // keeps it across a switch.
    unsafe { &mut *addr_of_mut!(NOTES) }
}

fn view() -> &'static mut View {
    // SAFETY: as in `notes`.
    unsafe { &mut *addr_of_mut!(VIEWED) }
}

fn changed() {
    view().changed = true;
    sched::wake_jsh();
}

/// What program `task` asks (`kiro::notify`): its notification's number;
/// or `close NUMBER`, a tab between them.
pub fn send(task: u32, text: &str) -> Option<u32> {
    if let Some(id) = text.strip_prefix("close\t") {
        let id = id.trim_end().parse().ok()?;
        return notes().close(task, id).then(|| {
            changed();
            id
        });
    }
    let name = if task == 0 { "jsh" } else { sched::program_of(task).unwrap_or("?") };
    let sent = notes().send(task, name, crate::lx::bus::serves(task), text, rtc::now().time(), sched::now_ms());
    if let Err(why) = sent {
        let why = if why == Refused::TooMany { "too many" } else { "not one" };
        let _ = writeln!(crate::serial::Serial, "notification: from {}: refused, {}", name, why);
        return None;
    }
    let id = sent.ok()?;
    let n = notes().all().iter().find(|n| n.id == id)?;
    let title = if n.title.is_empty() { &n.text.as_str()[..n.text.as_str().find('\n').unwrap_or(n.text.as_str().len())] } else { n.title.as_str() };
    if !active() || ui().is_some_and(|ui| ui.text) {
        let _ = writeln!(crate::console::ProgramOut, "{}: {}", n.who.as_str(), title);
    } else {
        let _ = writeln!(crate::serial::Serial, "notification: {}: {}", n.who.as_str(), title);
    }
    changed();
    Some(id)
}

/// `notify` in jsh.
pub fn from_jsh(title: &str, text: &str, urgent: bool) -> bool {
    let mut b = Buf::<512>::new();
    let _ = write!(b, "title\t{}\ntext\t{}{}", title, text, if urgent { "\nurgent" } else { "" });
    send(0, b.as_str()).is_some()
}

/// One of kiro's own, on the desktop only; its button opens `path` ("": it
/// has none).
pub fn own(title: &str, text: &str, path: &str) {
    if active() {
        notes().own(title, text, if path.is_empty() { "" } else { "open" }, path, rtc::now().time(), sched::now_ms());
        let _ = writeln!(crate::serial::Serial, "notification: jiro: {}", title);
        changed();
    }
}

/// Syscall: what became of one of `task`'s, `number << 8 | what`.
pub fn next_event(task: u32) -> Option<u64> {
    notes().next_event(task).map(|(id, what)| (id as u64) << 8 | what as u64)
}

pub fn has_event(task: u32) -> bool {
    notes().has_event(task)
}

pub(super) fn ended(task: u32) {
    notes().ended(task);
    if active() {
        changed();
    }
}

pub(super) fn news() -> (bool, bool) {
    (notes().unread > 0, view().open)
}

pub(super) fn draw(c: &mut Canvas, a: &Assets, d: &Desktop) {
    let v = view();
    if v.open {
        draw::draw_list(c, a, notes(), d, v.top, v.hover);
    } else {
        draw::draw_toasts(c, a, notes(), d, v.hover);
    }
}

fn damage(ui: &mut Ui) {
    let v = view();
    let bell = ui.desktop.layout().bell;
    ui.desktop.damage(bell);
    if v.open {
        ui.desktop.damage(draw::list(&ui.desktop).inset(-7));
    }
    let now = if v.open { Rect::EMPTY } else { draw::toasts_area(notes(), &ui.desktop) };
    ui.desktop.damage(core::mem::replace(&mut v.drawn, now));
    ui.desktop.damage(now);
    v.changed = false;
}

fn set_open(ui: &mut Ui, open: bool) {
    // Both ways: what it covers is drawn again.
    damage(ui);
    let v = view();
    (v.open, v.top, v.hover) = (open, 0, None);
    notes().unread = 0;
    damage(ui);
    ui.desktop.damage(draw::list(&ui.desktop).inset(-7));
}

/// The pointer moves to `x, y`. True: it is on a toast, the list or the
/// bell, and not for what is under them.
pub(super) fn pointer(ui: &mut Ui, x: i32, y: i32, left: bool, dz: i32) -> bool {
    let (x, y) = (x.clamp(0, desktop::w() - 1), y.clamp(0, desktop::h() - 1));
    let v = view();
    let pressed = left && !v.left;
    v.left = left;
    if v.held {
        v.held = left;
        ui.desktop.pointer = (x, y);
        return true;
    }
    if left && !pressed {
        // Something of the desktop's is dragged.
        return false;
    }
    let hit = if v.open { draw::list_at(notes(), &ui.desktop, v.top, x, y) } else { draw::toast_at(notes(), &ui.desktop, x, y) };
    if hit != v.hover {
        v.hover = hit;
        damage(ui);
    }
    let l = ui.desktop.layout();
    let busy = ui.desktop.menu_open || ui.desktop.popup.is_some() || ui.desktop.editing;
    if hit.is_none() && pressed && l.shown && l.bell.contains(x, y) && !busy {
        v.held = true;
        ui.desktop.pointer = (x, y);
        set_open(ui, !v.open);
        return true;
    }
    let Some(hit) = hit else {
        if pressed && v.open {
            set_open(ui, false);
        }
        return false;
    };
    ui.desktop.pointer = (x, y);
    if dz != 0 && v.open {
        v.top = v.top.saturating_add_signed(3 * dz as isize).min(draw::list_end(notes(), &ui.desktop));
        damage(ui);
    }
    if !pressed {
        return true;
    }
    v.held = true;
    match hit {
        Hit::Close(id) => notes().dismiss(id),
        Hit::Press(id, which) => {
            if let Some(path) = notes().press(id, which) {
                if v.open {
                    set_open(ui, false);
                }
                open(&path);
            }
        }
        Hit::Quiet => {
            ui.desktop.bar.quiet = !ui.desktop.bar.quiet;
            act(ui, Action::TaskbarChanged);
        }
        Hit::Clear => {
            notes().clear();
            v.top = 0;
        }
        Hit::List => {}
    }
    v.hover = None;
    damage(ui);
    true
}

/// What the button of one of kiro's own is for.
fn open(path: &Line<96>) {
    let folder = disk::files().info(path.as_str()).is_ok_and(|i| i.kind == jfs::Kind::File);
    launch(if folder { VIEW } else { FILES }, path.as_str());
}

/// Toasts come and go, and kiro looks at what it tells of.
pub(super) fn poll(ui: &mut Ui, now: u64) {
    if ui.gate.is_some() || ui.text {
        return;
    }
    let v = view();
    if now >= v.look {
        v.look = now + LOOK_MS;
        look(now);
    }
    let held = match v.hover {
        Some(Hit::Close(id) | Hit::Press(id, _)) => Some(id),
        _ => None,
    };
    let quiet = ui.desktop.bar.quiet;
    if !v.open && notes().tick(now, quiet, held) || v.changed {
        v.top = v.top.min(draw::list_end(notes(), &ui.desktop));
        damage(ui);
        // Those that waited for what they sent.
        crate::lx::bus::wake();
    }
}

pub(super) fn next_due(ui: &Ui) -> Option<u64> {
    let v = view();
    if ui.gate.is_some() || ui.text {
        return None;
    }
    match notes().next_due() {
        _ if v.changed => Some(0),
        // The one under the pointer stays for as long as it is.
        Some(t) if !v.open => Some(if v.hover.is_some() { t.max(sched::now_ms() + 100) } else { t }),
        _ => None,
    }
}

fn look(now: u64) {
    let v = view();
    let jiro = disk::usb_disk();
    let mut mask = 0;
    let had = v.sticks;
    for d in crate::xhci::disks().filter(|d| !jiro.is_some_and(|j| j.same(d))) {
        let bit = 1 << (d.index() % 32);
        mask |= bit;
        // Not those there from the start.
        if had.is_some_and(|had| had & bit == 0) {
            let mut size = Buf::<80>::new();
            let _ = write!(size, "{}, {} MiB", d.model(), d.sectors() / 2048);
            own("USB stick plugged in", size.as_str(), kiro::fs::MEDIA);
        }
    }
    v.sticks = Some(mask);
    if now >= v.room && !disk::files().disk().in_memory() {
        v.room = now + ROOM_MS;
        let u = disk::files().usage();
        let free = u.sectors.saturating_sub(u.used) as u64;
        // Once, until there is room again.
        if !v.full && free * 20 < u.sectors as u64 {
            let mut left = Buf::<64>::new();
            let _ = write!(left, "{} MiB of {} left", free / 2048, u.sectors / 2048);
            own("the disk is nearly full", left.as_str(), kiro::fs::HOME);
        }
        v.full = free * if v.full { 10 } else { 20 } < u.sectors as u64;
    }
}
