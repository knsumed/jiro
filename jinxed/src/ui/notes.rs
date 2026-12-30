//! The notifications on the screen (`jinxed::notify`): what programs, jsh and
//! jinxed send, the pointer on the toasts and on the list behind the bell.
//! They never take a key. A text screen gets them as a line.

use core::fmt::Write;
use core::ptr::addr_of_mut;

use lang::{key, say, sayln, t, tr};
use jinxed::notify::draw::{self, Hit};
use jinxed::notify::{Button, Line, Notes, SHOWN};
use jinxed::settings::draw::Buf;

use super::*;

/// The pictures' program.
const VIEW: &str = "/arcane/system/programs/view.jx";
/// What opens a window, its number after it.
const WINDOW: &str = "window ";
/// What answers a question of the firewall's, its number after it.
const WALL: &str = "firewall ";
/// The same for who may see through the camera, or hear by the microphone.
const CAMERA: &str = "camera ";
/// How often the USB sticks, and the room on the disk, are looked at.
const LOOK_MS: u64 = 1000;
const ROOM_MS: u64 = 10_000;
/// And how often the disks are asked for their health.
const HEALTH_MS: u64 = 3_600_000;

/// All zeros: nothing shows.
struct View {
    /// The list is open, from its `top`th.
    open: bool,
    top: usize,
    hover: Option<Hit>,
    button: Button,
    /// What the toasts covered when they were last drawn.
    drawn: Rect,
    /// Something changed since.
    changed: bool,
    look: u64,
    room: u64,
    /// The USB disks seen, a bit for each; none yet.
    sticks: Option<u32>,
    full: bool,
    health: u64,
    /// The disks not to ask again: they said they are failing, or nothing.
    asked: u32,
}

static mut NOTES: Notes = Notes::new();
static mut VIEWED: View = View { open: false, top: 0, hover: None, button: Button::UP, drawn: Rect::EMPTY, changed: false, look: 0, room: 0, sticks: None, full: false, health: 0, asked: 0 };

fn notes() -> &'static mut Notes {
    // SAFETY: jinxed code is never interrupted by another task, and no one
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

/// What program `task` asks (`jinxed::notify`): its notification's number;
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
    let id = notes().send(task, name, crate::lx::bus::serves(task), text, rtc::now().time(), sched::now_ms()).ok()?;
    let n = notes().all().iter().find(|n| n.id == id)?;
    let title = if n.title.is_empty() { &n.text.as_str()[..n.text.as_str().find('\n').unwrap_or(n.text.as_str().len())] } else { n.title.as_str() };
    if !active() || ui().is_some_and(|ui| ui.text) {
        let _ = writeln!(crate::console::ProgramOut, "{}: {}", n.who.as_str(), title);
    } else {
        let _ = writeln!(crate::serial::Echo, "notification: {}: {}", n.who.as_str(), title);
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

/// One of jinxed's own, on the desktop only; its button opens `path` ("": it
/// has none). `title` and `text` in English, if they are arcane's words.
pub fn own(title: &str, text: &str, path: &str) {
    if active() {
        notes().own(tr(title), tr(text), if path.is_empty() { "" } else { t!("open") }, path, rtc::now().time(), sched::now_ms());
        let _ = writeln!(crate::serial::Echo, "notification: arcane: {}", title);
        changed();
    }
}

/// The window of a question a program asked opened behind the others.
pub(super) fn waits(win: u32, title: &str) {
    let mut open = Buf::<24>::new();
    let _ = write!(open, "{WINDOW}{win}");
    notes().question(title, open.as_str(), rtc::now().time(), sched::now_ms());
    let _ = writeln!(crate::serial::Echo, "notification: arcane: a program asks: {}", title);
    changed();
}

fn numbered(what: &str, id: u32) -> Buf<24> {
    let mut open = Buf::new();
    let _ = write!(open, "{what}{id}");
    open
}

/// The program at `path` listens on `port`, which the firewall closes to
/// others: question `id` to the user.
pub fn firewall_asks(id: u32, path: &str, port: u16) {
    let _ = writeln!(crate::serial::Serial, "firewall: port {} is closed to others: {}", port, path);
    if !active() || ui().is_some_and(|ui| ui.text) {
        let _ = sayln!(crate::console::ProgramOut, "the firewall keeps others from port {}, where {} listens: firewall allow {}", port, path, port);
        return;
    }
    // The port first: a long path is cut at its end.
    let mut text = Buf::<{ jinxed::fs::MAX_PATH + 64 }>::new();
    let _ = say!(text, "port {}, for {}", port, path);
    notes().own(t!("let others on the network in?"), text.as_str(), t!("allow"), numbered(WALL, id).as_str(), rtc::now().time(), sched::now_ms());
    changed();
}

/// Can question `id` still be answered?
pub fn firewall_waits(id: u32) -> bool {
    notes().of_own(numbered(WALL, id).as_str()).is_some()
}

/// The program at `path` wants to see through the camera, or to `hear`:
/// question `id`.
pub fn camera_asks(id: u32, path: &str, hear: bool) {
    let (what, does) = if hear { ("microphone", "hear") } else { ("camera", "see") };
    let _ = writeln!(crate::serial::Echo, "{}: {} asks to {}", what, path, does);
    let text = if hear { t!("let it listen to the microphone?") } else { t!("let it see through the camera?") };
    notes().own(text, path, t!("allow"), numbered(CAMERA, id).as_str(), rtc::now().time(), sched::now_ms());
    changed();
}

/// Can it still be answered?
pub fn camera_waits(id: u32) -> bool {
    notes().of_own(numbered(CAMERA, id).as_str()).is_some()
}

/// Window `win` came in front, or is gone: nothing tells of it any more.
pub(super) fn window_seen(win: u32) {
    let mut open = Buf::<24>::new();
    let _ = write!(open, "{WINDOW}{win}");
    if notes().close_own(open.as_str()) {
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

/// What shows, for `Desktop::grow`.
pub(super) fn panes(d: &Desktop) -> [Rect; SHOWN + 1] {
    let mut out = [Rect::EMPTY; SHOWN + 1];
    out[SHOWN] = control::pane(d);
    if view().open {
        out[0] = draw::list(d);
    } else {
        out[..SHOWN].iter_mut().zip(draw::toasts(notes(), d)).for_each(|(o, (_, r))| *o = r);
    }
    out
}

/// The toasts and the list are elsewhere on a screen of another size.
pub(super) fn screen_changed() {
    let v = view();
    (v.top, v.hover, v.drawn, v.changed) = (0, None, Rect::EMPTY, true);
}

fn damage(ui: &mut Ui) {
    let v = view();
    let bell = ui.desktop.layout().bell;
    ui.desktop.damage_above(bell);
    if v.open {
        ui.desktop.damage_above(draw::list(&ui.desktop).inset(-draw::ROUND));
    }
    let now = if v.open { Rect::EMPTY } else { draw::toasts_area(notes(), &ui.desktop) };
    ui.desktop.damage_above(core::mem::replace(&mut v.drawn, now));
    ui.desktop.damage_above(now);
    v.changed = false;
}

/// What is on the open list, and nothing beside it; or the toasts.
fn list_changed(ui: &mut Ui) {
    if view().open {
        let r = draw::list(&ui.desktop);
        ui.desktop.change_on(r, r);
    } else {
        damage(ui);
    }
}

fn set_open(ui: &mut Ui, open: bool) {
    // Both ways: what it covers is drawn again.
    damage(ui);
    let v = view();
    (v.open, v.top, v.hover) = (open, 0, None);
    notes().unread = 0;
    damage(ui);
    ui.desktop.damage_above(draw::list(&ui.desktop).inset(-draw::ROUND));
}

/// The list goes: the control centre takes its place.
pub(super) fn close(ui: &mut Ui) {
    if view().open {
        set_open(ui, false);
    }
}

/// The pointer moves to `x, y`. True: it is on a toast, the list or the
/// bell, and not for what is under them.
pub(super) fn pointer(ui: &mut Ui, x: i32, y: i32, left: bool, dz: i32) -> bool {
    let (x, y) = (x.clamp(0, desktop::w() - 1), y.clamp(0, desktop::h() - 1));
    let v = view();
    let held = v.button.held();
    let hit = if v.open { draw::list_at(notes(), &ui.desktop, v.top, x, y) } else { draw::toast_at(notes(), &ui.desktop, x, y) };
    let l = ui.desktop.layout();
    let busy = ui.desktop.menu_open || ui.desktop.popup.is_some() || ui.desktop.editing;
    let bell = left && hit.is_none() && l.takes(x, y) && l.bell.contains(x, y) && !busy;
    let (ours, pressed) = v.button.now(left, hit.is_some() || bell);
    if ours {
        ui.desktop.pointer = (x, y);
    }
    if held {
        return ours;
    }
    if hit != v.hover {
        v.hover = hit;
        list_changed(ui);
    }
    let Some(hit) = hit else {
        if pressed && (bell || v.open) {
            set_open(ui, bell && !v.open);
        }
        return ours;
    };
    if dz != 0 && v.open {
        v.top = v.top.saturating_add_signed(3 * dz as isize).min(draw::list_end(notes(), &ui.desktop));
        list_changed(ui);
    }
    if !pressed {
        return true;
    }
    match hit {
        Hit::Close(id) => notes().dismiss(id),
        Hit::Press(id, which) => {
            // A toast that slides under the pointer lets no one in.
            let asks = notes().all().iter().any(|n| n.id == id && (n.opens().starts_with(WALL) || n.opens().starts_with(CAMERA)));
            if asks && notes().just_came(id, sched::now_ms()) {
                return true;
            }
            if let Some(path) = notes().press(id, which) {
                if v.open {
                    set_open(ui, false);
                }
                open(ui, &path);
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
    crate::lx::bus::wake();
    true
}

/// What the button of one of jinxed's own is for.
fn open(ui: &mut Ui, path: &Line<96>) {
    if let Some(win) = path.as_str().strip_prefix(WINDOW) {
        return ui.desktop.raise(win.parse().unwrap_or(0));
    }
    if let Some(id) = path.as_str().strip_prefix(WALL) {
        if let Err(why) = crate::firewall::allowed(id.parse().unwrap_or(0)) {
            own(key!("firewall"), why, "");
        }
        return;
    }
    if let Some(id) = path.as_str().strip_prefix(CAMERA) {
        if let Err(why) = crate::camera::answered(id.parse().unwrap_or(0)) {
            own(key!("privacy"), why, "");
        }
        return;
    }
    let folder = disk::files().info(path.as_str()).is_ok_and(|i| i.kind == jfs::Kind::File);
    launch(if folder { VIEW } else { FILES }, path.as_str());
}

/// Toasts come and go, and jinxed looks at what it tells of.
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
    notes().settle(now);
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
    let mut mask = 0;
    let had = v.sticks;
    for (at, d) in crate::media::plugged().filter(|(_, d)| !disk::files().disk().is_on(d)) {
        let bit = 1 << (at % 32);
        mask |= bit;
        // Not those there from the start.
        if had.is_some_and(|had| had & bit == 0) {
            let mut size = Buf::<80>::new();
            let _ = write!(size, "{}, {} MiB", d.model(), d.sectors() / 2048);
            own(if matches!(d, crate::block::Blk::Usb(_)) { key!("USB stick plugged in") } else { key!("card put in") }, size.as_str(), jinxed::fs::MEDIA);
        }
    }
    v.sticks = Some(mask);
    if now >= v.room && !disk::files().disk().in_memory() {
        v.room = now + ROOM_MS;
        let u = disk::files().usage();
        let free = u.sectors.saturating_sub(u.used);
        // Once, until there is room again.
        if !v.full && free * 20 < u.sectors {
            let mut left = Buf::<64>::new();
            let _ = say!(left, "{} MiB of {} left", free / 2048, u.sectors / 2048);
            own(key!("the disk is nearly full"), left.as_str(), jinxed::fs::HOME);
        }
        v.full = free * if v.full { 10 } else { 20 } < u.sectors;
    }
    if now >= v.health {
        v.health = now + HEALTH_MS;
        for (i, d) in crate::block::disks().enumerate() {
            if v.asked & 1 << i != 0 {
                continue;
            }
            let health = d.health();
            if health.is_none_or(|h| !h.good) {
                v.asked |= 1 << i;
            }
            if health.is_some_and(|h| !h.good) {
                let mut text = Buf::<128>::new();
                let _ = say!(text, "{}, {}: copy your files now", d.name(), d.model());
                own(key!("a disk is failing"), text.as_str(), jinxed::fs::HOME);
            }
        }
    }
}
