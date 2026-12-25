//! The control centre: the panel that opens from the button beside the bell,
//! or with Super+A, with the volume and a tile for each thing one changes
//! often. Where the tiles are, how they look and what keys do; what they do
//! to the machine is in jinxed's ui (`ui/control.rs`).
//!
//! A new tile: a value of `Id` (its place in `ALL` is its place in the
//! panel), a field of `Now`, its lines in `shows`, `name`, `note`, `on` and
//! `icon`, and what it does in `ui/control.rs::press`.

use core::fmt::Write;

use lang::t;

use crate::battery::Shown;
use crate::desktop::draw::bar::{panel, POPUP_R};
use crate::desktop::draw::{accent, controls, liquid, Assets, BLACK, BUTTON_BG, DARK_LINE, DIM, HOVER, LINE, TEXT, TEXT_BRIGHT, WHITE};
use crate::desktop::Desktop;
use crate::gfx::{Canvas, Color, Font, Rect, CELL_H};
use crate::keyboard::Key;
use crate::mac;
use crate::settings::draw::Buf;
use crate::wifi::Name;

#[cfg(test)]
mod tests;

const W: i32 = 400;
const PAD: i32 = 12;
const GAP: i32 = 10;
/// The volume's height, and that of the tiles, two in a row under it.
const VOLUME_H: i32 = 66;
const TILE_H: i32 = 54;
/// What an arrow key adds to the volume, or takes from it.
const STEP: u8 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Id {
    Volume,
    Network,
    Wifi,
    Bluetooth,
    Quiet,
    Output,
    Battery,
    Shot,
    Lock,
    Suspend,
}

/// The volume first: it has a row of its own.
pub const ALL: [Id; 10] =
    [Id::Volume, Id::Network, Id::Wifi, Id::Bluetooth, Id::Quiet, Id::Output, Id::Battery, Id::Shot, Id::Lock, Id::Suspend];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Network {
    NoCard,
    NoCable,
    /// No address yet.
    Waiting,
    /// Its IPv4 address, if it has one.
    On(Option<[u8; 4]>),
}

/// How things are: what the tiles say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Now {
    pub volume: u8,
    pub network: Network,
    /// On or off, and the network it is on. None without an adapter.
    pub wifi: Option<(bool, Option<Name>)>,
    /// On or off. None without an adapter.
    pub bluetooth: Option<bool>,
    pub quiet: bool,
    pub battery: Option<Shown>,
    /// The output that plays, when there are several to choose from.
    pub output: Option<&'static str>,
    pub can_lock: bool,
    pub can_suspend: bool,
}

/// What a key or a click asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    Nothing,
    Volume(u8),
    /// This tile was pressed; the volume's turns the sound off and on.
    Press(Id),
    Close,
}

impl Now {
    fn shows(&self, id: Id) -> bool {
        match id {
            Id::Battery => self.battery.is_some(),
            Id::Output => self.output.is_some(),
            Id::Wifi => self.wifi.is_some(),
            Id::Bluetooth => self.bluetooth.is_some(),
            Id::Suspend => self.can_suspend,
            _ => true,
        }
    }

    /// The tiles there are, in their order.
    pub fn tiles(&self) -> impl Iterator<Item = Id> + '_ {
        ALL.into_iter().filter(|&id| self.shows(id))
    }

    fn count(&self) -> usize {
        self.tiles().count()
    }

    pub fn enabled(&self, id: Id) -> bool {
        id != Id::Lock || self.can_lock
    }

    fn on(&self, id: Id) -> bool {
        match id {
            Id::Network => matches!(self.network, Network::On(_)),
            Id::Quiet => self.quiet,
            Id::Wifi => self.wifi.is_some_and(|w| w.0),
            Id::Bluetooth => self.bluetooth == Some(true),
            Id::Output => true,
            Id::Battery => self.battery.is_some_and(|b| b.charging),
            _ => false,
        }
    }

    fn note(&self, id: Id, out: &mut Buf<32>) -> core::fmt::Result {
        let switch = |on| if on { t!("on") } else { t!("off") };
        let words = match id {
            Id::Network => match self.network {
                Network::NoCard => t!("no card"),
                Network::NoCable => t!("no cable"),
                Network::Waiting => t!("connecting…"),
                Network::On(None) => t!("connected"),
                Network::On(Some([a, b, c, d])) => return write!(out, "{a}.{b}.{c}.{d}"),
            },
            Id::Quiet => switch(self.quiet),
            Id::Wifi => match self.wifi {
                Some((true, Some(net))) => return write!(out, "{net}"),
                w => switch(w.is_some_and(|w| w.0)),
            },
            Id::Bluetooth => switch(self.bluetooth == Some(true)),
            Id::Output => self.output.unwrap_or(""),
            Id::Battery => {
                let Some(b) = self.battery else { return Ok(()) };
                return write!(out, "{}%{}", b.percent, if b.charging { t!(", charging") } else { "" });
            }
            Id::Volume => return write!(out, "{}%", self.volume),
            Id::Shot | Id::Lock | Id::Suspend => "",
        };
        out.write_str(words)
    }
}

fn name(id: Id) -> &'static str {
    match id {
        Id::Volume => t!("sound"),
        Id::Network => t!("network"),
        Id::Wifi => t!("wi-fi"),
        Id::Bluetooth => t!("bluetooth"),
        Id::Quiet => t!("do not disturb"),
        Id::Output => t!("sound output"),
        Id::Battery => t!("battery"),
        Id::Shot => t!("screenshot"),
        Id::Lock => t!("lock"),
        Id::Suspend => t!("suspend"),
    }
}

/// The panel, by the button.
pub fn area(d: &Desktop, now: &Now) -> Rect {
    let l = d.layout();
    let rows = now.count() as i32 / 2;
    let high = 2 * PAD + VOLUME_H + rows * (GAP + TILE_H);
    l.beside(Rect::new(l.control.right() - W, l.control.bottom() - high, 0, 0), W, high)
}

/// Tile `i` in the panel `r`.
fn tile(r: Rect, i: usize) -> Rect {
    if i == 0 {
        return Rect::new(r.x + PAD, r.y + PAD, r.w - 2 * PAD, VOLUME_H);
    }
    let (row, col, w) = ((i as i32 - 1) / 2, (i as i32 - 1) % 2, (r.w - 2 * PAD - GAP) / 2);
    Rect::new(r.x + PAD + col * (w + GAP), r.y + PAD + VOLUME_H + GAP + row * (TILE_H + GAP), w, TILE_H)
}

/// The slider's track in the volume's tile.
fn track(v: Rect) -> Rect {
    Rect::new(v.x + 54, v.bottom() - 28, v.w - 54 - 20, 16)
}

/// The volume with the pointer at `x`, for as long as it is held.
pub fn volume_at(d: &Desktop, now: &Now, x: i32) -> u8 {
    let t = track(tile(area(d, now), 0));
    ((x - t.x) * 100 / t.w).clamp(0, 100) as u8
}

/// The tile at `x, y`, if the pointer is on one; and whether that is on the
/// slider.
pub fn at(d: &Desktop, now: &Now, x: i32, y: i32) -> Option<(usize, bool)> {
    let r = area(d, now);
    let i = (0..now.count()).find(|&i| tile(r, i).contains(x, y))?;
    Some((i, i == 0 && track(tile(r, 0)).inset(-8).contains(x, y)))
}

/// A key while the panel is open: `chosen` is the tile it is for.
pub fn key(now: &Now, chosen: &mut Option<usize>, k: Key) -> Ask {
    let n = now.count();
    let Some(at) = chosen.filter(|&at| at < n) else {
        if k == Key::Escape {
            return Ask::Close;
        }
        *chosen = Some(0);
        return Ask::Nothing;
    };
    let to = match k {
        Key::Escape => return Ask::Close,
        Key::Enter | Key::Char(' ') => return now.tiles().nth(at).filter(|&id| now.enabled(id)).map_or(Ask::Nothing, Ask::Press),
        Key::Left if at == 0 => return Ask::Volume(now.volume.saturating_sub(STEP)),
        Key::Right if at == 0 => return Ask::Volume(now.volume.saturating_add(STEP).min(100)),
        Key::Left => at - 1,
        Key::Right => at + 1,
        Key::Tab => (at + 1) % n,
        Key::Up => at.saturating_sub(2),
        // From the volume to the first under it.
        Key::Down if at == 0 => 1,
        Key::Down => at + 2,
        Key::Home => 0,
        Key::End => n - 1,
        _ => at,
    };
    if to < n {
        *chosen = Some(to);
    }
    Ask::Nothing
}

/// The taskbar's button in `r`: two switches, one on, one off.
pub fn button(c: &mut Canvas, r: Rect, on: bool, glass: bool) {
    if on {
        if glass {
            liquid::row(c, r);
        } else {
            c.fill(r, crate::desktop::draw::ROW_HOVER);
        }
    }
    let (x, y, colour) = (r.x + (r.w - 16) / 2, r.y + (r.h - 14) / 2, if glass { WHITE } else { TEXT });
    for (dy, knob) in [(0, 10), (8, 0)] {
        c.round(Rect::new(x, y + dy + 1, 16, 4), 2, colour, 110);
        c.round(Rect::new(x + knob, y + dy, 6, 6), 3, colour, 255);
    }
}

/// `now` as the panel, `chosen` its tile the keys or the pointer are on.
pub fn draw(c: &mut Canvas, a: &Assets, d: &Desktop, now: &Now, chosen: Option<usize>) {
    let r = area(d, now);
    if r.inset(-crate::notify::draw::ROUND).intersect(c.clip()).is_empty() {
        return;
    }
    let glass = a.glass().is_some();
    let (under, shade) = panel(c, d, a, r, POPUP_R);
    for (i, id) in now.tiles().enumerate() {
        let t = tile(r, i);
        let lit = chosen == Some(i);
        if glass {
            c.round(t, 14, WHITE, if lit { 58 } else { 26 });
        } else {
            c.fill(t, if lit { BUTTON_BG } else { BLACK });
            c.frame(t, if lit { HOVER } else { DARK_LINE });
        }
        let (on, off) = (now.on(id), !now.enabled(id));
        let spot = Rect::new(t.x + 10, t.y + (t.h - 34) / 2, 34, 34);
        let back = match (glass, on) {
            (true, true) => mac::deep(accent()),
            (true, false) => mac::BUTTON,
            (false, true) => accent(),
            (false, false) => LINE,
        };
        c.round(spot, if glass { 17 } else { 0 }, back, if off { 110 } else { 255 });
        icon(c, a, id, now, spot, back, if off { mac::GREY } else { WHITE });
        let mut note = Buf::<32>::new();
        let _ = now.note(id, &mut note);
        let (bright, dim) = if glass { (mac::TEXT, liquid::greys(a).0) } else { (TEXT_BRIGHT, DIM) };
        let font = a.label();
        let (x, bright) = (spot.right() + 10, if off { dim } else { bright });
        if id == Id::Volume {
            c.text(x, t.y + 12, name(id), bright, &font);
            c.text(t.right() - 20 - font.width(note.as_str()), t.y + 12, note.as_str(), dim, &font);
            slider(c, track(t), now.volume, glass);
        } else if note.as_str().is_empty() {
            c.text(x, t.y + (t.h - CELL_H) / 2, name(id), bright, &font);
        } else {
            c.text(x, t.y + 10, name(id), bright, &font);
            // A network's name can be long.
            let clip = c.clip();
            c.set_clip(clip.intersect(Rect::new(x, t.y, t.right() - 8 - x, t.h)));
            // No capital that the network's name does not have.
            let own = id == Id::Wifi && glass && now.wifi.is_some_and(|w| w.1.is_some());
            c.text(x, t.y + 28, note.as_str(), dim, &if own { Font::of(mac::PLAIN) } else { font });
            c.set_clip(clip);
        }
    }
    if let Some(u) = under {
        u.restore(c, [LINE; 4], shade);
    }
}

fn slider(c: &mut Canvas, t: Rect, volume: u8, glass: bool) {
    if glass {
        return controls::slider(c, t, volume as i32, 100);
    }
    let x = t.w * volume as i32 / 100;
    c.fill(Rect::new(t.x, t.y + 7, t.w, 2), LINE);
    c.fill(Rect::new(t.x, t.y + 7, x, 2), accent());
    c.fill(Rect::new(t.x + x - 5, t.y, 10, t.h), TEXT);
}

/// The picture of `id` in the middle of `r`, whose colour is `back`.
fn icon(c: &mut Canvas, a: &Assets, id: Id, now: &Now, r: Rect, back: Color, ink: Color) {
    let (x, y) = (r.x + r.w / 2, r.y + r.h / 2);
    let mut part = |dx: i32, dy: i32, w: i32, h: i32, radius: i32, colour: Color| c.round(Rect::new(x + dx, y + dy, w, h), radius, colour, 255);
    match id {
        Id::Volume | Id::Output => {
            let m = if id == Id::Volume && now.volume == 0 { &a.volume_off } else { &a.volume };
            c.mask(x - m.w as i32 / 2, y - m.h as i32 / 2, m, ink, 255);
        }
        // A computer over two others.
        Id::Network => {
            part(-3, -8, 6, 6, 1, ink);
            part(-1, -2, 2, 4, 0, ink);
            part(-7, 0, 14, 2, 0, ink);
            part(-7, 0, 2, 3, 0, ink);
            part(5, 0, 2, 3, 0, ink);
            part(-9, 3, 6, 6, 1, ink);
            part(3, 3, 6, 6, 1, ink);
        }
        // The strength of a signal.
        Id::Wifi => (0..4).for_each(|i| part(-8 + 4 * i, 4 - 4 * i, 3, 4 + 4 * i, 1, ink)),
        // The rune: a line, and the two points that cross behind it.
        Id::Bluetooth => {
            part(-1, -9, 2, 18, 0, ink);
            for i in 0..5 {
                part(i - 1, i - 9, 2, 2, 0, ink);
                part(i - 1, 7 - i, 2, 2, 0, ink);
            }
            for i in 0..9 {
                part(i - 5, 3 - i, 2, 2, 0, ink);
                part(i - 5, i - 5, 2, 2, 0, ink);
            }
        }
        // Asleep: a "z".
        Id::Suspend => {
            part(-6, -7, 12, 3, 1, ink);
            part(-6, 5, 12, 3, 1, ink);
            (0..10).for_each(|i| part(2 - i * 8 / 9, i - 5, 4, 2, 0, ink));
        }
        // The moon: a disc, less another.
        Id::Quiet => {
            part(-8, -8, 16, 16, 8, ink);
            part(-3, -10, 14, 14, 7, back);
        }
        Id::Battery => {
            let level = now.battery.map_or(0, |b| b.percent.min(100)) as i32;
            part(-10, -5, 18, 10, 3, ink);
            part(-9, -4, 16, 8, 2, back);
            part(9, -2, 2, 4, 0, ink);
            part(-8, -3, (14 * level / 100).max(1), 6, 1, ink);
        }
        Id::Shot => {
            part(-3, -8, 6, 5, 1, ink);
            part(-9, -6, 18, 13, 3, ink);
            part(-4, -3, 8, 8, 4, back);
            part(-2, -1, 4, 4, 2, ink);
        }
        Id::Lock => {
            part(-5, -9, 10, 14, 5, ink);
            part(-3, -7, 6, 12, 3, back);
            part(-7, -2, 14, 10, 2, ink);
        }
    }
}
