//! The battery as people see it: its place in the taskbar, and in words
//! for the settings and jsh. What it is comes from `acpi::devices`.

use core::fmt::{Result, Write};

use lang::{say, sayln, t};

use crate::acpi::devices::{Battery, State};
use crate::desktop::draw::{accent, Assets, TEXT, TEXT_BRIGHT};
use crate::gfx::{Canvas, Rect, CELL_H};

#[cfg(test)]
mod tests;

/// Its place in the taskbar, along it: beside the percent, or over it on
/// the left or right.
pub const WIDGET_W: i32 = 84;
pub const WIDGET_H_VERTICAL: i32 = 44;
/// The percent from which it is drawn in the accent, while it is used.
const LOW: u8 = 10;

/// What the taskbar shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shown {
    pub percent: u8,
    pub charging: bool,
}

/// No battery.
const NONE: u32 = u32::MAX;

#[cfg(not(test))]
static SHOWN: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(NONE);

#[cfg(test)]
std::thread_local! {
    static SHOWN: core::cell::Cell<u32> = const { core::cell::Cell::new(NONE) };
}

/// `None`: there is none, and it has no place in the taskbar.
pub fn shown() -> Option<Shown> {
    #[cfg(not(test))]
    let v = SHOWN.load(core::sync::atomic::Ordering::Relaxed);
    #[cfg(test)]
    let v = SHOWN.with(|s| s.get());
    (v != NONE).then_some(Shown { percent: v as u8, charging: v >> 8 != 0 })
}

pub fn show(s: Option<Shown>) {
    let v = s.map_or(NONE, |s| s.percent as u32 | (s.charging as u32) << 8);
    #[cfg(not(test))]
    SHOWN.store(v, core::sync::atomic::Ordering::Relaxed);
    #[cfg(test)]
    SHOWN.with(|s| s.set(v));
}

/// What the taskbar shows of `s`.
pub fn of(s: &State) -> Option<Shown> {
    let b = s.battery()?;
    Some(Shown { percent: b.percent()?, charging: b.charging })
}

/// The lightning over a battery that charges, 6 x 9.
const BOLT: [u8; 9] = [0b000110, 0b001100, 0b011000, 0b111110, 0b011111, 0b000110, 0b001100, 0b011000, 0b110000];

/// The widget at `r` in the taskbar.
pub fn draw(c: &mut Canvas, a: &Assets, r: Rect, vertical: bool, s: Shown) {
    let mut text = [0u8; 4];
    let text = percent(s.percent, !vertical, &mut text);
    let font = a.label();
    let tw = font.width(text);
    let (x, y) = if vertical {
        c.text(r.x + (r.w - tw) / 2, r.y + 22, text, TEXT_BRIGHT, &font);
        (r.x + (r.w - 24) / 2, r.y + 8)
    } else {
        c.text(r.right() - 12 - tw, r.y + (r.h - CELL_H) / 2, text, TEXT_BRIGHT, &font);
        (r.x + 12, r.y + (r.h - 11) / 2)
    };
    let case = Rect::new(x, y, 22, 11);
    let fill = if s.percent <= LOW && !s.charging { accent() } else { TEXT };
    c.frame(case, TEXT);
    c.fill(Rect::new(case.right(), y + 3, 2, 5), TEXT);
    // At least a line of it, as long as the machine runs.
    let full = case.w - 4;
    let level = Rect::new(x + 2, y + 2, (full * s.percent.min(100) as i32 / 100).max(1), case.h - 4);
    c.fill(level, fill);
    if s.charging {
        for (dy, row) in BOLT.iter().enumerate() {
            for dx in (0..6).filter(|dx| row >> (5 - dx) & 1 != 0) {
                let (px, py) = (x + 8 + dx, y + 1 + dy as i32);
                // Dark on what is full, bright on what is empty.
                let colour = if level.contains(px, py) { crate::desktop::draw::PANEL } else { TEXT_BRIGHT };
                c.fill(Rect::new(px, py, 1, 1), colour);
            }
        }
    }
}

/// "85%", or "85" where there is no room.
fn percent(p: u8, sign: bool, out: &mut [u8; 4]) -> &str {
    let p = p.min(100);
    let mut n = 0;
    for d in [p / 100, p / 10 % 10, p % 10] {
        if d != 0 || n > 0 {
            out[n] = b'0' + d;
            n += 1;
        }
    }
    if n == 0 {
        (out[0], n) = (b'0', 1);
    }
    if sign {
        out[n] = b'%';
        n += 1;
    }
    core::str::from_utf8(&out[..n]).unwrap_or("")
}

/// "85%, charging, full in 1 h 05 min".
pub fn describe(b: &Battery, out: &mut impl Write) -> Result {
    match b.percent() {
        Some(p) => say!(out, "{}%", p)?,
        None => out.write_str(t!("there, but it does not say how full it is"))?,
    }
    let what = match (b.charging, b.discharging, b.percent()) {
        (true, ..) => t!(", charging"),
        (_, true, _) => t!(", in use"),
        (.., Some(100)) => t!(", full"),
        (.., Some(_)) => t!(", not charging"),
        _ => "",
    };
    out.write_str(what)?;
    let Some(m) = b.minutes().filter(|&m| m > 0) else { return Ok(()) };
    out.write_str(if b.charging { t!(", full in ") } else { ", " })?;
    match (m / 60, m % 60) {
        (0, m) => say!(out, "{} min", m)?,
        (h, m) => say!(out, "{} h {} min", h, format_args!("{m:02}"))?,
    }
    out.write_str(if b.charging { "" } else { t!(" left") })
}

/// "4000 of 5000 mAh, 5200 when new, 77 cycles", of these what is known.
pub fn amounts(b: &Battery, out: &mut impl Write) -> Result {
    let unit = if b.amps { "mAh" } else { "mWh" };
    match (b.percent(), b.full, b.design) {
        (Some(_), 0, _) => write!(out, "{} {unit}", b.left)?,
        (Some(_), full, _) => say!(out, "{} of {} {}", b.left, full, unit)?,
        (None, _, 0) => return Ok(()),
        (None, _, design) => return say!(out, "{} {} when new", design, unit),
    }
    if b.design != 0 {
        say!(out, ", {} when new", b.design)?;
    }
    if b.cycles != 0 {
        say!(out, ", {} cycle{|s}", b.cycles)?;
    }
    Ok(())
}

/// "52 °C".
pub fn degrees(tenths: i32, out: &mut impl Write) -> Result {
    write!(out, "{} °C", (tenths + 5) / 10)
}

/// What the command `battery` says. False if the machine has none.
pub fn report(s: &State, out: &mut dyn Write) -> bool {
    let mut out = out;
    let all = s.battery();
    let _ = match &all {
        Some(b) => out.write_str(t!("battery: ")).and_then(|()| describe(b, &mut out)).and_then(|()| out.write_str("\n")),
        None => out.write_str(t!("battery: none\n")),
    };
    for b in s.batteries.iter().filter(|b| b.here) {
        let _ = out.write_str("         ");
        if !b.model.as_str().is_empty() {
            let _ = write!(out, "{}: ", b.model.as_str());
        }
        let _ = amounts(b, &mut out);
        if b.mv != 0 {
            let _ = write!(out, ", {}.{} V", b.mv / 1000, b.mv % 1000 / 100);
        }
        let _ = out.write_str("\n");
    }
    if let Some(on) = s.mains {
        let _ = sayln!(out, "mains:   {}", if on { t!("plugged in") } else { t!("not plugged in") });
    }
    if let Some(t) = s.temperature {
        let _ = out.write_str(t!("heat:    ")).and_then(|()| degrees(t, &mut out)).and_then(|()| out.write_str("\n"));
    }
    if let Some(open) = s.lid_open {
        let _ = if open { sayln!(out, "lid:     open") } else { sayln!(out, "lid:     closed") };
    }
    all.is_some()
}
