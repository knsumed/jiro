//! The control centre on the screen (`jinxed::control`): what it shows of the
//! machine, the pointer and the keys on it, and what its tiles do. While it
//! is open every key is for it.

use jinxed::control::{self, Ask, Id, Network, Now};
use jinxed::notify::draw::ROUND;
use jinxed::notify::Button;
use jinxed::settings::Section;

use super::*;

/// How often what it shows is looked at.
const LOOK_MS: u64 = 500;

/// All zeros: closed.
struct View {
    /// What it shows, while it is open.
    open: Option<Now>,
    chosen: Option<usize>,
    button: Button,
    /// The slider that is held.
    drag: Option<usize>,
    /// Where it was drawn, shadow too: a tile more moves its edge.
    drawn: Rect,
    look: u64,
    /// A picture of the screen is wanted, once the panel is gone from it.
    shot: bool,
}

static mut VIEWED: View = View { open: None, chosen: None, button: Button::UP, drag: None, drawn: Rect::EMPTY, look: 0, shot: false };

fn view() -> &'static mut View {
    // SAFETY: jinxed code is never interrupted by another task, and no one
    // keeps it across a switch.
    unsafe { &mut *core::ptr::addr_of_mut!(VIEWED) }
}

fn now(ui: &Ui) -> Now {
    use crate::netdev;
    let network = match netdev::status() {
        -1 => Network::NoCard,
        _ if !netdev::cards().any(|(n, used)| used && n.up()) => Network::NoCable,
        1 => Network::On(netdev::config().map(|c| c.ip).filter(|&ip| ip != [0; 4])),
        _ => Network::Waiting,
    };
    Now {
        volume: sound::volume(),
        brightness: crate::backlight::level(),
        network,
        wifi: crate::air::brief(),
        bluetooth: crate::bluetooth::is_on(),
        quiet: ui.desktop.bar.quiet,
        battery: jinxed::battery::shown(),
        output: sound::choice(),
        can_lock: ui.desktop.can_lock,
        can_suspend: crate::power::can_suspend(),
    }
}

pub(super) fn is_open() -> bool {
    view().open.is_some()
}

/// What shows, for `Desktop::grow`.
pub(super) fn pane(d: &Desktop) -> Rect {
    view().open.map_or(Rect::EMPTY, |n| control::area(d, &n))
}

pub(super) fn draw(c: &mut Canvas, a: &Assets, d: &Desktop) {
    let v = view();
    if let Some(n) = &v.open {
        control::draw(c, a, d, n, v.chosen);
    }
}

fn damage(ui: &mut Ui) {
    let v = view();
    let r = pane(&ui.desktop);
    let at = if r.is_empty() { r } else { r.inset(-ROUND) };
    if !at.is_empty() && at == v.drawn {
        return ui.desktop.change_on(r, r);
    }
    ui.desktop.damage_above(core::mem::replace(&mut v.drawn, at));
    ui.desktop.damage_above(at);
}

pub(super) fn close(ui: &mut Ui) {
    if is_open() {
        let v = view();
        (v.open, v.chosen, v.drag) = (None, None, None);
        damage(ui);
        let button = ui.desktop.layout().control;
        ui.desktop.damage_above(button);
    }
}

/// Opens it, or closes it. Opened with a key, its first tile is chosen.
pub(super) fn toggle(ui: &mut Ui, key: bool) {
    if is_open() {
        return close(ui);
    }
    notes::close(ui);
    let v = view();
    (v.open, v.chosen) = (Some(now(ui)), key.then_some(0));
    let button = ui.desktop.layout().control;
    ui.desktop.damage_above(button);
    damage(ui);
    crate::serial::write_str("control: open\n");
}

/// The pointer moves to `x, y`. True: it is on the panel or its button, and
/// not for what is under them.
pub(super) fn pointer(ui: &mut Ui, x: i32, y: i32, left: bool) -> bool {
    let (x, y) = (x.clamp(0, desktop::w() - 1), y.clamp(0, desktop::h() - 1));
    let v = view();
    let hit = v.open.and_then(|n| control::at(&ui.desktop, &n, x, y));
    let on = pane(&ui.desktop).contains(x, y);
    let l = ui.desktop.layout();
    let busy = ui.desktop.menu_open || ui.desktop.popup.is_some() || ui.desktop.editing;
    let button = left && !on && l.takes(x, y) && l.control.contains(x, y) && !busy;
    let (ours, pressed) = v.button.now(left, on || button);
    if ours {
        ui.desktop.pointer = (x, y);
    }
    v.drag = v.drag.filter(|_| left);
    if let (Some(i), Some(n)) = (v.drag, v.open) {
        ask(ui, n.slide(i, control::slider_at(&ui.desktop, &n, i, x)));
        return true;
    }
    if !pressed {
        if let (Some((i, _)), false) = (hit, left) {
            if v.chosen.replace(i) != Some(i) {
                damage(ui);
            }
        }
        return ours;
    }
    match (hit, v.open) {
        (Some((i, true)), Some(n)) => {
            v.drag = Some(i);
            ask(ui, n.slide(i, control::slider_at(&ui.desktop, &n, i, x)));
        }
        (Some((i, _)), Some(n)) => {
            v.chosen = Some(i);
            if let Some(id) = n.tiles().nth(i).filter(|&id| n.enabled(id)) {
                ask(ui, Ask::Press(id));
            }
        }
        _ if button => toggle(ui, false),
        // Beside it: it goes, and the click is for what is there.
        _ if !on => close(ui),
        _ => {}
    }
    ours
}

/// A key typed while it is open.
pub(super) fn key(ui: &mut Ui, k: Key) {
    let v = view();
    let Some(n) = v.open else { return };
    let a = control::key(&n, &mut v.chosen, k);
    damage(ui);
    ask(ui, a);
}

fn ask(ui: &mut Ui, a: Ask) {
    match a {
        Ask::Nothing => {}
        Ask::Close => close(ui),
        Ask::Volume(v) => {
            prefs::set_volume(ui, v);
            follow(ui);
        }
        Ask::Brightness(v) => {
            crate::backlight::set(v);
            prefs::backlight_changed(ui);
            follow(ui);
        }
        Ask::Press(id) => press(ui, id),
    }
}

fn press(ui: &mut Ui, id: Id) {
    match id {
        Id::Volume => prefs::volume_key(ui, Key::Mute),
        // Nothing to turn off.
        Id::Brightness => {}
        Id::Quiet => {
            ui.desktop.bar.quiet = !ui.desktop.bar.quiet;
            act(ui, Action::TaskbarChanged);
        }
        Id::Wifi => crate::air::turn(!view().open.is_some_and(|n| n.wifi.is_some_and(|w| w.0))),
        Id::Bluetooth => {
            let on = view().open.is_some_and(|n| n.bluetooth == Some(true));
            let _ = crate::bluetooth::order(jinxed::bt::host::Order::On(!on));
        }
        Id::Suspend => {
            close(ui);
            return crate::suspend::ask();
        }
        Id::Output => sound::next_output(),
        // More of them is in the settings.
        Id::Network | Id::Battery => {
            close(ui);
            return prefs::open(ui, Some(if id == Id::Battery { Section::Power } else { Section::Network }));
        }
        Id::Shot => {
            close(ui);
            view().shot = true;
            return;
        }
        Id::Lock => {
            close(ui);
            return lock(ui);
        }
    }
    follow(ui);
}

/// Something it shows changed, but not by it.
pub(super) fn changed(ui: &mut Ui) {
    if is_open() {
        follow(ui);
    }
}

/// What it shows is as things are now.
fn follow(ui: &mut Ui) {
    let n = now(ui);
    let v = view();
    if v.open.is_some_and(|old| old != n) {
        v.open = Some(n);
        damage(ui);
    }
}

pub(super) fn poll(ui: &mut Ui, now: u64) {
    if ui.gate.is_some() || ui.text || ui.power.is_some() {
        return close(ui);
    }
    let v = view();
    if v.open.is_some() && now >= v.look {
        v.look = now + LOOK_MS;
        follow(ui);
    }
}

pub(super) fn next_due() -> Option<u64> {
    let v = view();
    if v.shot { Some(0) } else { v.open.map(|_| v.look) }
}

/// The screen is as it should be, all of it drawn.
pub(super) fn drawn() {
    if core::mem::take(&mut view().shot) {
        let _ = shot::take();
    }
}
