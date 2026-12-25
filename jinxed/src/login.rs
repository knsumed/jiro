//! The login screen of docs/mockups/login-simple.html: arcane's picture in
//! two colours with glyphs falling across it, and on the right a small
//! panel: the account's name, the password, Log in, the session (the
//! desktop or jyu alone), reboot and shut down. What it shows and what
//! keys and clicks do; jinxed's ui checks the password and draws it.

use crate::account::{MAX_NAME, MAX_PASSWORD};
use crate::appearance::{front, Front};
use crate::desktop::dither::{BG, SAND};
use crate::desktop::draw::{self, accent, Assets, DIM, LINE, TEXT, TEXT_BRIGHT};
use crate::desktop::{h, w};
use crate::gfx::{self, blend, Canvas, Color, Font, Rect, CELL_H, CELL_W};
use crate::mac;
use crate::keyboard::Key;
use lang::{t, tr};

#[cfg(test)]
mod tests;

/// After a wrong password, keys are ignored for this long.
pub const WAIT_MS: u64 = 2000;
pub const PANEL_W: i32 = 372;
pub const PANEL_H: i32 = 368;
const PAD: i32 = 30;
const FIELD_H: i32 = 42;
const USER_Y: i32 = 106;
const FIELD_Y: i32 = 160;
const BUTTON_Y: i32 = 214;
const MESSAGE_Y: i32 = 268;
const SESSION_Y: i32 = 294;
const POWER_Y: i32 = 324;
const DOT_STEP: i32 = 8;

/// The panel's colours.
pub const PANEL: Color = 0x261c38;
pub const FIELD: Color = 0x342a4a;
/// The password field's border: it always has the keys.
pub const FOCUS: Color = 0x857799;
pub const BUTTON: Color = 0xa99ac4;
pub const BUTTON_TEXT: Color = 0x1f1730;
const LINK: Color = 0xcdbfb5;
const PLACEHOLDER: Color = 0x857c99;

/// What a click on the screen asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Click {
    LogIn,
    /// The other session: the desktop, or jyu alone.
    Session,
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
    text: bool,
    /// Something jinxed has to say ("" for nothing), until a key.
    note: &'static str,
}

impl Login {
    pub const EMPTY: Login = Login {
        name: [0; MAX_NAME],
        name_len: 0,
        damaged: false,
        typed: [0; MAX_PASSWORD],
        len: 0,
        wrong: false,
        wait_until: 0,
        text: false,
        note: "",
    };

    /// For the account `name`; `None` when the account file is damaged
    /// (no one can log in).
    pub fn new(name: Option<&str>) -> Login {
        let mut l = Login { damaged: name.is_none(), ..Login::EMPTY };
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

    /// The session asked for is jyu alone, in text.
    pub fn text_session(&self) -> bool {
        self.text
    }

    pub fn toggle_session(&mut self) {
        self.text = !self.text;
    }

    /// A key at `now` (ms). True when Enter asks to check the password,
    /// which `password` then gives.
    pub fn key(&mut self, k: Key, now: u64) -> bool {
        if now < self.wait_until || self.damaged {
            return false;
        }
        self.note = "";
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

    pub fn say(&mut self, note: &'static str) {
        self.note = note;
    }

    pub fn click(&self, x: i32, y: i32) -> Option<Click> {
        let [restart, shut] = buttons();
        [(log_in(), Click::LogIn), (session(), Click::Session), (restart, Click::Restart), (shut, Click::ShutDown)]
            .into_iter()
            .find(|(r, _)| r.contains(x, y))
            .map(|(_, c)| c)
    }
}

/// The panel, on the right, as the mockup puts it.
pub fn panel() -> Rect {
    Rect::new(w() - draw::sx(100) - PANEL_W, (h() - PANEL_H) / 2, PANEL_W, PANEL_H)
}

/// What a key changes.
pub fn area() -> Rect {
    panel()
}

fn row(y: i32, h: i32) -> Rect {
    let p = panel();
    Rect::new(p.x + PAD, p.y + y, PANEL_W - 2 * PAD, h)
}

pub fn user_field() -> Rect {
    row(USER_Y, FIELD_H)
}

pub fn field() -> Rect {
    row(FIELD_Y, FIELD_H)
}

pub fn log_in() -> Rect {
    row(BUTTON_Y, FIELD_H)
}

/// "Session: desktop >": a click takes the other one.
pub fn session() -> Rect {
    let r = row(SESSION_Y, 22);
    Rect::new(r.x, r.y, 24 * CELL_W, r.h)
}

/// Reboot and shut down.
pub fn buttons() -> [Rect; 2] {
    let r = row(POWER_Y, 22);
    let (restart, shut) = (gfx::width(t!("Reboot")), gfx::width(t!("Shut down")));
    [Rect::new(r.x, r.y, restart + 4, r.h), Rect::new(r.x + restart + 3 * CELL_W, r.y, shut + 4, r.h)]
}

/// The note at the bottom left: where the picture comes from.
pub fn note() -> Rect {
    Rect::new(draw::sx(24), h() - draw::sy(20) - 22, 57 * CELL_W + 16, 22)
}

/// The glyphs' columns: where they start in the mockup's 1440x900, how
/// many, and how bright (out of 100).
const COLUMNS: usize = 44;
const GLYPHS: &[u8] = b"0123456789abcdefghjkmnpqrstuvwxyz@%&#/\\=<>{}[]*+?!;:~^";

/// Glyphs falling at a slant across the picture, as the mockup's are at
/// one moment: the same every time.
pub fn rain(c: &mut Canvas, a: &Assets) {
    let mut seed = 0x6a69_726fu32;
    let mut next = |n: u32| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed % n
    };
    // The mockup turns its columns by -0.52 rad about the screen's middle.
    const COS: i32 = 868;
    const SIN: i32 = 497;
    for i in 0..COLUMNS as i32 {
        let x0 = -300 + i * 50 + next(24) as i32;
        let y0 = next(1300) as i32 - 100;
        let n = 7 + next(13) as i32;
        let bright = 60 + next(40) as i32;
        for k in 0..n {
            let (dx, dy) = (x0 - 720, y0 - k * 26 - 450);
            let x = 720 + (dx * COS + dy * SIN) / 1000;
            let y = 450 + (dy * COS - dx * SIN) / 1000;
            let (x, y) = (draw::sx(x) - CELL_W / 2, draw::sy(y) - CELL_H / 2);
            let glyph = GLYPHS[next(GLYPHS.len() as u32) as usize];
            if !Rect::new(x, y, CELL_W, CELL_H).intersect(c.clip()).is_empty() {
                let colour = if k == 0 {
                    0xefe6cf
                } else {
                    blend(BG, SAND, (bright * (100 - 70 * k / n) * 255 / 10000) as u8)
                };
                let mut buf = [0u8; 4];
                c.text(x, y, (glyph as char).encode_utf8(&mut buf), colour, &a.font);
            }
        }
    }
}

/// The picture behind the panel, inside the canvas's clip: arcane's (from
/// its screen-sized copy, if there is one) or the wallpaper.
pub fn backdrop(c: &mut Canvas, a: &Assets) {
    if front() == Front::Wall {
        draw::wallpaper(c, a);
        return;
    }
    match a.backdrop(true) {
        Some(px) => c.image(0, 0, w(), h(), px),
        None => {
            draw::paint_dithered(c, a.login_grey, None, Rect::new(0, 0, w(), h()));
            rain(c, a);
        }
    }
}

fn centred(c: &mut Canvas, r: Rect, s: &str, colour: Color, a: &Assets) {
    let x = r.x + (r.w - a.label().width(s)) / 2;
    c.text(x, r.y + (r.h - CELL_H) / 2, s, colour, &a.label());
}

/// Draws the screen inside the canvas's clip.
pub fn draw(c: &mut Canvas, a: &Assets, l: &Login) {
    backdrop(c, a);
    front_of(c, a, l);
}

/// The note and the panel, over the picture.
fn front_of(c: &mut Canvas, a: &Assets, l: &Login) {
    let n = note();
    let (which, rest) = match front() {
        Front::Arcane => ("arcane", t!(" - yours to change in settings > appearance")),
        Front::Wall => (t!("the wallpaper"), t!(" - see settings > appearance")),
    };
    match a.glass() {
        Some(_) => {
            let words = a.label().width(t!("picture: ")) + a.name().width(which) + a.name().width(rest);
            c.round(Rect::new(n.x, n.y, words + 20, n.h), n.h / 2, draw::BLACK, 110);
        }
        None => c.fill(n, 0x140e0e),
    }
    let x = n.x + if a.glass().is_some() { 10 } else { 8 };
    let x = c.text(x, n.y + 3, t!("picture: "), 0xb9aaa1, &a.label());
    let x = c.text(x, n.y + 3, which, SAND, &a.name());
    c.text(x, n.y + 3, rest, 0xb9aaa1, &a.name());

    let p = panel();
    match a.glass() {
        Some(k) => draw::liquid::sheet(c, k, p, draw::liquid::SHEET_R),
        None => {
            c.fill(p, PANEL);
            c.frame(p, LINE);
        }
    }
    let glass = a.glass().is_some();
    let (dim, link, hint) = if glass { (0xc3cfe6, 0xe3e9f5, 0x9fb0d0) } else { (DIM, LINK, PLACEHOLDER) };
    if glass {
        c.text(p.x + PAD, p.y + PAD, "arcane", draw::WHITE, &Font::of(mac::TITLE.capital()));
    } else {
        c.text_big(p.x + PAD, p.y + PAD, "arcane", TEXT_BRIGHT, &a.font);
    }
    c.text(p.x + PAD, p.y + 72, t!("written from the first byte"), dim, &a.label());

    let u = user_field();
    if glass {
        c.round(u, 9, draw::WHITE, 26);
    } else {
        c.fill(u, FIELD);
    }
    let name = if l.damaged { "arcane" } else { l.name() };
    c.text(u.x + 12, u.y + (u.h - CELL_H) / 2, name, dim, &a.name());

    let f = field();
    let ring = l.wrong || l.damaged;
    if glass {
        draw::controls::panel(c, f, 9, 0x14264f, Some(if ring { 0xff6b61 } else { 0x7fa6dd }));
    } else {
        c.fill(f, FIELD);
        c.frame(f, if ring { accent() } else { FOCUS });
    }
    // The dots, the last ones if they do not all fit, then the cursor.
    let room = ((f.w - 24 - 10) / DOT_STEP) as usize;
    let shown = l.len.min(room);
    let mut x = f.x + 12;
    let mid = f.y + f.h / 2;
    for _ in 0..shown {
        c.fill(Rect::new(x + 2, mid - 2, 4, 4), TEXT_BRIGHT);
        x += DOT_STEP;
    }
    if l.len == 0 && !l.damaged {
        c.text(f.x + 22, mid - CELL_H / 2, t!("Password"), hint, &a.label());
    }
    if !l.damaged {
        c.fill(Rect::new(x + 1, mid - 8, 2, 16), TEXT);
    }

    let b = log_in();
    if glass {
        c.round(b, 9, mac::deep(accent()), 255);
    } else {
        c.fill(b, BUTTON);
    }
    centred(c, b, t!("Log in"), if glass { draw::WHITE } else { BUTTON_TEXT }, a);

    let message = if l.damaged {
        t!("account file damaged")
    } else if l.wrong {
        t!("wrong password, try again")
    } else {
        tr(l.note)
    };
    c.text(p.x + PAD, p.y + MESSAGE_Y, message, if glass { 0xffa39c } else { accent() }, &a.label());

    let s = session();
    let label = if l.text { t!("Session: jyu (text) >") } else { t!("Session: desktop >") };
    c.text(s.x, s.y + 3, label, link, &a.label());
    let [restart, shut] = buttons();
    c.text(restart.x, restart.y + 3, t!("Reboot"), link, &a.label());
    c.text(shut.x, shut.y + 3, t!("Shut down"), link, &a.label());
}
