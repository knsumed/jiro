//! The box in the middle of the screen that the power button opens
//! (restart, shut down, cancel), and the one that says the battery is
//! nearly empty, and the one that asks if a new resolution can be seen.
//! jinxed's ui gives it every key and click while it is there.

use lang::{key, say, t, tr};

use crate::desktop::draw::{accent, controls, Assets, BLACK, BUTTON_BG, DIM, HOVER, LINE, PANEL, TEXT, TEXT_BRIGHT, WHITE};
use crate::desktop::{h, w};
use crate::gfx::{Canvas, Rect, CELL_H, CELL_W};
use crate::keyboard::Key;
use crate::mac;
use crate::settings::draw::Buf;

#[cfg(test)]
mod tests;

const W: i32 = 440;
const H: i32 = 148;
const PAD: i32 = 24;
const BUTTON_W: i32 = 120;
const BUTTON_H: i32 = 32;
/// With no answer, the machine is turned off: someone pressed its button.
const WAIT_MS: u64 = 60_000;
/// With no answer, a new resolution goes: nobody may see the question.
const KEEP_MS: u64 = 15_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// None yet.
    Wait,
    /// The box goes, and nothing else happens.
    Close,
    Restart,
    ShutDown,
    /// The new resolution stays, or the one before comes back.
    Keep,
    Back,
}

/// What the screen goes back to if nobody says that it can be seen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Before {
    Size(i32, i32),
    /// The firmware's screen, without a driver of its own.
    Firmware,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// The power button: when to stop waiting.
    Button { end: u64 },
    /// The battery's percent.
    Low(u8),
    /// A new resolution or a new driver: when to stop waiting, and what was
    /// there before.
    Screen { end: u64, before: Before },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PowerBox {
    kind: Kind,
    /// The button Enter presses, and the one the mouse went down on.
    chosen: usize,
    down: Option<usize>,
    held: bool,
    /// Seconds left, as last drawn.
    left: u64,
}

const ASK: [(&str, Answer); 3] = [("restart", Answer::Restart), ("shut down", Answer::ShutDown), ("cancel", Answer::Close)];
const KEEP: [(&str, Answer); 2] = [(key!("keep"), Answer::Keep), (key!("go back"), Answer::Back)];
const SAY: [(&str, Answer); 1] = [("ok", Answer::Close)];

/// Where it is on the screen.
pub fn area() -> Rect {
    Rect::new((w() - W) / 2, (h() - H) / 2, W, H)
}

impl PowerBox {
    pub fn button(now: u64) -> PowerBox {
        PowerBox { kind: Kind::Button { end: now + WAIT_MS }, chosen: 1, down: None, held: true, left: WAIT_MS / 1000 }
    }

    pub fn low(percent: u8) -> PowerBox {
        PowerBox { kind: Kind::Low(percent), chosen: 0, down: None, held: true, left: 0 }
    }

    /// The screen was as `before` until now.
    pub fn screen(now: u64, before: Before) -> PowerBox {
        PowerBox { kind: Kind::Screen { end: now + KEEP_MS, before }, chosen: 1, down: None, held: true, left: KEEP_MS / 1000 }
    }

    /// What the screen goes back to, if this asks about it.
    pub fn before(&self) -> Option<Before> {
        match self.kind {
            Kind::Screen { before, .. } => Some(before),
            _ => None,
        }
    }

    /// The one the power button opened: pressed again, it means it.
    pub fn asks(&self) -> bool {
        matches!(self.kind, Kind::Button { .. })
    }

    fn buttons(&self) -> &'static [(&'static str, Answer)] {
        match self.kind {
            Kind::Button { .. } => &ASK,
            Kind::Low(_) => &SAY,
            Kind::Screen { .. } => &KEEP,
        }
    }

    /// From the right.
    fn place(&self, i: usize) -> Rect {
        let a = area();
        let back = (self.buttons().len() - i) as i32;
        Rect::new(a.right() - PAD - back * BUTTON_W - (back - 1) * 16, a.bottom() - PAD - BUTTON_H, BUTTON_W, BUTTON_H)
    }

    pub fn key(&mut self, k: Key) -> Answer {
        let n = self.buttons().len();
        match k {
            Key::Enter => return self.buttons()[self.chosen].1,
            Key::Escape => return if self.before().is_some() { Answer::Back } else { Answer::Close },
            Key::Right | Key::Tab => self.chosen = (self.chosen + 1) % n,
            Key::Left => self.chosen = (self.chosen + n - 1) % n,
            _ => {}
        }
        Answer::Wait
    }

    /// The pointer is at `x, y`, its button down or not. A button of the
    /// box is pressed when the mouse goes down and up on it: what is held
    /// as the box comes was not for it, and it leaves nothing held.
    pub fn pointer(&mut self, x: i32, y: i32, held: bool) -> Answer {
        let on = (0..self.buttons().len()).find(|&i| self.place(i).contains(x, y));
        let was = core::mem::replace(&mut self.held, held);
        if held && !was {
            self.down = on;
            self.chosen = on.unwrap_or(self.chosen);
        } else if !held && was {
            if let Some(i) = self.down.take().filter(|&i| on == Some(i)) {
                return self.buttons()[i].1;
            }
        }
        Answer::Wait
    }

    /// Time goes by: true if it must be drawn again.
    pub fn tick(&mut self, now: u64) -> (bool, Answer) {
        let (end, or) = match self.kind {
            Kind::Button { end } => (end, Answer::ShutDown),
            Kind::Screen { end, .. } => (end, Answer::Back),
            Kind::Low(_) => return (false, Answer::Wait),
        };
        let left = end.saturating_sub(now).div_ceil(1000);
        let changed = left != core::mem::replace(&mut self.left, left);
        (changed, if left == 0 { or } else { Answer::Wait })
    }

    pub fn draw(&self, c: &mut Canvas, a: &Assets) {
        let r = area();
        let (mac, font) = (a.glass().is_some(), a.label());
        if mac {
            controls::panel(c, r, 12, mac::CARD, Some(mac::CARD_EDGE));
        } else {
            c.fill(r, PANEL);
            c.frame(r, LINE);
            c.fill(Rect::new(r.x, r.y, r.w, 2), accent());
        }
        let mut line = Buf::<80>::new();
        let title = match self.kind {
            Kind::Button { .. } => {
                let _ = say!(line, "with no answer, arcane shuts down in {} s", self.left);
                t!("turn this computer off?")
            }
            Kind::Low(percent) => {
                let _ = say!(line, "{}% left: plug it in, or save your work", percent);
                t!("the battery is nearly empty")
            }
            Kind::Screen { before, .. } => {
                let _ = say!(line, "with no answer, it goes back in {} s", self.left);
                if before == Before::Firmware { t!("keep arcane's display driver?") } else { t!("keep this resolution?") }
            }
        };
        c.text(r.x + PAD, r.y + 22, title, WHITE, &font);
        c.text(r.x + PAD, r.y + 46, line.as_str(), if mac { mac::DIM } else { DIM }, &font);
        for (i, (name, _)) in self.buttons().iter().enumerate() {
            let (b, name) = (self.place(i), tr(name));
            let on = i == self.chosen;
            if mac {
                controls::button(c, &font, b, name, on, true);
                continue;
            }
            c.fill(b, if on { HOVER } else { BUTTON_BG });
            c.frame(b, if on { TEXT } else { LINE });
            let x = b.x + (b.w - name.chars().count() as i32 * CELL_W) / 2;
            c.text(x, b.y + (b.h - CELL_H) / 2, name, if on { BLACK } else { TEXT_BRIGHT }, &a.font);
        }
    }
}
