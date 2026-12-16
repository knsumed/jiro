//! The login screen of docs/mockups/login.html: the account's name, the
//! password field, restart and shut down, the clock, over the wallpaper.
//! What it shows and what keys and clicks do; kiro's ui checks the
//! password and draws it.

use crate::account::{MAX_NAME, MAX_PASSWORD};
use crate::desktop::draw::{self, accent, Assets, BLACK, DIM, LINE, PANEL, TEXT, TEXT_BRIGHT, WHITE};
use crate::desktop::h;
use crate::gfx::{Canvas, Rect, CELL_H, CELL_W};
use crate::keyboard::Key;

#[cfg(test)]
mod tests;

/// After a wrong password, keys are ignored for this long.
pub const WAIT_MS: u64 = 2000;
pub const PANEL_W: i32 = 320;
pub const PANEL_H: i32 = 252;
const FIELD_X: i32 = 32;
const FIELD_Y: i32 = 170;
const FIELD_W: i32 = PANEL_W - 64;
const FIELD_H: i32 = 34;
const DOT_STEP: i32 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Power {
    Restart,
    ShutDown,
}

pub struct Login {
    name: [u8; MAX_NAME],
    name_len: usize,
    damaged: bool,
    typed: [u8; MAX_PASSWORD],
    len: usize,
    wrong: bool,
    wait_until: u64,
}

impl Login {
    /// For the account `name`; `None` when the account file is damaged
    /// (no one can log in).
    pub fn new(name: Option<&str>) -> Login {
        let mut l = Login {
            name: [0; MAX_NAME],
            name_len: 0,
            damaged: name.is_none(),
            typed: [0; MAX_PASSWORD],
            len: 0,
            wrong: false,
            wait_until: 0,
        };
        let n = name.unwrap_or("").as_bytes();
        let n = &n[..n.len().min(MAX_NAME)];
        l.name[..n.len()].copy_from_slice(n);
        l.name_len = n.len();
        l
    }

    pub fn name(&self) -> &str {
        core::str::from_utf8(&self.name[..self.name_len]).unwrap_or("")
    }

    pub fn typed(&self) -> usize {
        self.len
    }

    pub fn is_wrong(&self) -> bool {
        self.wrong
    }

    pub fn is_damaged(&self) -> bool {
        self.damaged
    }

    /// A key at `now` (ms). True when Enter asks to check the password,
    /// which `password` then gives.
    pub fn key(&mut self, k: Key, now: u64) -> bool {
        if now < self.wait_until || self.damaged {
            return false;
        }
        match k {
            Key::Enter => return self.len > 0,
            Key::Char(c) if (' '..='~').contains(&c) => {
                if self.len < MAX_PASSWORD {
                    self.typed[self.len] = c as u8;
                    self.len += 1;
                }
                self.wrong = false;
            }
            Key::Backspace => self.len = self.len.saturating_sub(1),
            Key::CtrlC => self.clear(),
            _ => {}
        }
        false
    }

    pub fn password(&self) -> &[u8] {
        &self.typed[..self.len]
    }

    /// Forgets what was typed.
    pub fn clear(&mut self) {
        self.typed = [0; MAX_PASSWORD];
        self.len = 0;
    }

    /// The password was wrong: say so, forget it, and wait.
    pub fn wrong(&mut self, now: u64) {
        self.clear();
        self.wrong = true;
        self.wait_until = now.saturating_add(WAIT_MS);
    }

    pub fn click(&self, x: i32, y: i32) -> Option<Power> {
        let [restart, shut] = buttons();
        if restart.contains(x, y) {
            Some(Power::Restart)
        } else if shut.contains(x, y) {
            Some(Power::ShutDown)
        } else {
            None
        }
    }
}

/// The box, centred where the mockup puts it.
pub fn panel() -> Rect {
    Rect::new(draw::sx(720) - PANEL_W / 2, draw::sy(206), PANEL_W, PANEL_H)
}

/// The box with its shadow and the buttons under it: what a key changes.
pub fn area() -> Rect {
    let p = panel();
    Rect::new(p.x, p.y, p.w + 6, p.h + 6).union(buttons()[0]).union(buttons()[1])
}

pub fn field() -> Rect {
    let p = panel();
    Rect::new(p.x + FIELD_X, p.y + FIELD_Y, FIELD_W, FIELD_H)
}

/// Restart and shut down, under the box.
pub fn buttons() -> [Rect; 2] {
    let p = panel();
    let y = p.y + 264;
    [Rect::new(p.x + 52, y, 100, 26), Rect::new(p.x + 168, y, 110, 26)]
}

/// The clock at the bottom left (time and the day).
pub fn clock() -> Rect {
    Rect::new(draw::sx(28), h() - draw::sy(28) - 56, 40 * CELL_W, 56)
}

/// The day of the week of a date of the Gregorian calendar.
pub fn weekday(y: u32, m: u32, d: u32) -> &'static str {
    const NAMES: [&str; 7] = ["sunday", "monday", "tuesday", "wednesday", "thursday", "friday", "saturday"];
    const T: [u32; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    if !(1..=12).contains(&m) {
        return "";
    }
    let y = if m < 3 { y.saturating_sub(1) } else { y };
    NAMES[((y + y / 4 - y / 100 + y / 400 + T[m as usize - 1] + d) % 7) as usize]
}

/// The day of "2026-12-16", or "" if it is not such a date.
pub fn weekday_of(date: &str) -> &'static str {
    let mut parts = date.split('-').map(|p| p.parse::<u32>().ok());
    match (parts.next().flatten(), parts.next().flatten(), parts.next().flatten()) {
        (Some(y), Some(m), Some(d)) if (1..=31).contains(&d) => weekday(y, m, d),
        _ => "",
    }
}

fn centred(c: &mut Canvas, cx: i32, y: i32, s: &str, color: u32, a: &Assets, big: bool) {
    let cw = if big { 2 * CELL_W } else { CELL_W };
    let x = cx - s.len() as i32 * cw / 2;
    if big {
        c.text_2x(x, y, s, color, &a.font);
    } else {
        c.text(x, y, s, color, &a.font);
    }
}

/// Draws the screen inside the canvas's clip.
pub fn draw(c: &mut Canvas, a: &Assets, l: &Login, time: &str, date: &str) {
    draw::wallpaper(c, a);
    let p = panel();
    c.fill_alpha(Rect::new(p.x + 6, p.bottom(), p.w, 6), BLACK, 153);
    c.fill_alpha(Rect::new(p.right(), p.y + 6, 6, p.h - 6), BLACK, 153);
    c.fill(p, PANEL);
    c.frame(p, LINE);
    c.fill(Rect::new(p.x, p.y, p.w, 2), accent());
    let cx = p.x + p.w / 2;
    c.mask(cx - 20, p.y + 34, &a.logo_40, WHITE, 255);
    let name = if l.damaged { "jiro" } else { l.name() };
    centred(c, cx, p.y + 88, name, WHITE, a, true);
    c.text(p.x + FIELD_X, p.y + 148, ">password", DIM, &a.font);

    let f = field();
    c.fill(f, BLACK);
    c.frame(f, if l.wrong || l.damaged { accent() } else { TEXT });
    // The dots, the last ones if they do not all fit, then the cursor.
    let room = ((f.w - 20 - 10) / DOT_STEP) as usize;
    let shown = l.len.min(room);
    let mut x = f.x + 10;
    let mid = f.y + f.h / 2;
    for _ in 0..shown {
        c.fill(Rect::new(x + 2, mid - 2, 4, 4), TEXT_BRIGHT);
        x += DOT_STEP;
    }
    if !l.damaged {
        c.fill(Rect::new(x + 1, mid - 8, 9, 16), WHITE);
    }

    let hint_y = p.y + 214;
    if l.damaged {
        c.fill(Rect::new(p.x + FIELD_X, hint_y + 5, 6, 6), accent());
        c.text(p.x + FIELD_X + 14, hint_y, "account file damaged", accent(), &a.font);
    } else if l.wrong {
        c.fill(Rect::new(p.x + FIELD_X, hint_y + 5, 6, 6), accent());
        c.text(p.x + FIELD_X + 14, hint_y, "wrong password", accent(), &a.font);
        c.text(f.right() - 9 * CELL_W, hint_y, "try again", DIM, &a.font);
    } else {
        c.text(p.x + FIELD_X, hint_y, "enter to log in", DIM, &a.font);
        c.text(f.right() - 9 * CELL_W, hint_y, "us qwerty", DIM, &a.font);
    }

    let [restart, shut] = buttons();
    c.mask(restart.x + 2, restart.y + 6, &a.restart, LINE, 255);
    c.text(restart.x + 22, restart.y + 5, "restart", DIM, &a.font);
    c.mask(shut.x + 2, shut.y + 6, &a.shutdown, accent(), 255);
    c.text(shut.x + 22, shut.y + 5, "shut down", DIM, &a.font);

    let k = clock();
    c.text_2x(k.x, k.y, time, TEXT, &a.font);
    let day = weekday_of(date);
    let x = c.text(k.x, k.y + 2 * CELL_H + 8, day, DIM, &a.font);
    let x = if day.is_empty() { k.x } else { x + CELL_W };
    c.text(x, k.y + 2 * CELL_H + 8, date, DIM, &a.font);
}
