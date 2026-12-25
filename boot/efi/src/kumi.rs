//! kumi, the boot menu of arcane-boot (docs/mockups/kumi.html): the entries,
//! the countdown, the keys, the optional \ARCANE\KUMI.TXT, where things go on
//! a screen of any size, and the drawing itself, on the framebuffer.

/// The kumi block jinxed reads at boot info + `OFFSET`: `MAGIC`, then the
/// start option (jinxed/src/bootinfo.rs).
pub const OFFSET: u64 = 0x840;
pub const MAGIC: u32 = 0x494D_554B; // "KUMI"

/// The menu's file, next to JINXED.BIN; it may be missing.
pub const CONFIG_PATH: &str = "\\ARCANE\\KUMI.TXT";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Entry {
    Arcane,
    Text,
    Safe,
    Check,
    Report,
    Firmware,
    Reboot,
    PowerOff,
}

impl Entry {
    pub fn label(self) -> &'static str {
        match self {
            Entry::Arcane => "arcane",
            Entry::Text => "arcane (text mode)",
            Entry::Safe => "arcane (safe mode)",
            Entry::Check => "check the disk",
            Entry::Report => "hardware report",
            Entry::Firmware => "UEFI firmware settings",
            Entry::Reboot => "reboot",
            Entry::PowerOff => "power off",
        }
    }

    /// jinxed's start option, for the entries that start jinxed.
    pub fn option(self) -> Option<u32> {
        match self {
            Entry::Arcane => Some(0),
            Entry::Text => Some(1),
            Entry::Safe => Some(2),
            Entry::Check => Some(3),
            Entry::Report => Some(4),
            _ => None,
        }
    }
}

/// What KUMI.TXT may change: the entry the countdown boots and its length.
/// A later settings page writes the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    pub default: Entry,
    /// Seconds; 0 boots the default at once, with no menu.
    pub wait: u32,
}

impl Config {
    pub const DEFAULT: Config = Config { default: Entry::Arcane, wait: 5 };

    /// Lines `default arcane|text|safe|check` and `wait 0..60`; blank lines,
    /// `#` notes and anything else are skipped.
    pub fn parse(text: &[u8]) -> Config {
        let mut c = Config::DEFAULT;
        for line in text.split(|&b| b == b'\n') {
            let line = core::str::from_utf8(line).unwrap_or("").trim();
            let (key, value) = line.split_once(' ').map_or((line, ""), |(k, v)| (k, v.trim()));
            match key {
                "default" => {
                    c.default = match value {
                        "arcane" => Entry::Arcane,
                        "text" => Entry::Text,
                        "safe" => Entry::Safe,
                        "check" => Entry::Check,
                        _ => c.default,
                    }
                }
                "wait" => {
                    if let Ok(n) = value.parse::<u32>() {
                        c.wait = n.min(60);
                    }
                }
                _ => {}
            }
        }
        c
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    Enter,
    Other,
}

pub const MAX_ENTRIES: usize = 8;

pub struct Menu {
    entries: [Entry; MAX_ENTRIES],
    n: usize,
    pub sel: usize,
    default: Entry,
    /// Seconds left; `None` once a key stopped the countdown.
    pub left: Option<u32>,
}

impl Menu {
    /// "UEFI firmware settings" only if the firmware can start them.
    pub fn new(firmware: bool, c: &Config) -> Menu {
        let mut entries = [Entry::Arcane; MAX_ENTRIES];
        let mut n = 0;
        for e in [Entry::Arcane, Entry::Text, Entry::Safe, Entry::Check, Entry::Report, Entry::Firmware, Entry::Reboot, Entry::PowerOff] {
            if e != Entry::Firmware || firmware {
                entries[n] = e;
                n += 1;
            }
        }
        let sel = entries[..n].iter().position(|&e| e == c.default).unwrap_or(0);
        Menu { entries, n, sel, default: c.default, left: Some(c.wait) }
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries[..self.n]
    }

    /// A key: Up and Down move (round), Enter chooses; every key stops the
    /// countdown.
    pub fn key(&mut self, k: Key) -> Option<Entry> {
        self.left = None;
        match k {
            Key::Up => self.sel = (self.sel + self.n - 1) % self.n,
            Key::Down => self.sel = (self.sel + 1) % self.n,
            Key::Enter => return Some(self.entries[self.sel]),
            Key::Other => {}
        }
        None
    }

    /// One second went by: the default entry when the countdown ends.
    pub fn second(&mut self) -> Option<Entry> {
        let left = self.left?;
        if left <= 1 {
            self.left = Some(0);
            return Some(self.default);
        }
        self.left = Some(left - 1);
        None
    }

    /// "arcane boots in 5 s", or "countdown stopped".
    pub fn countdown<'a>(&self, buf: &'a mut [u8; 64]) -> &'a str {
        let Some(left) = self.left else { return "countdown stopped" };
        let mut n = 0;
        let mut put = |s: &[u8]| {
            let k = s.len().min(buf.len() - n);
            buf[n..n + k].copy_from_slice(&s[..k]);
            n += k;
        };
        put(self.default.label().as_bytes());
        put(b" boots in ");
        if left >= 10 {
            put(&[b'0' + (left / 10 % 10) as u8]);
        }
        put(&[b'0' + (left % 10) as u8]);
        put(b" s");
        core::str::from_utf8(&buf[..n]).unwrap_or("")
    }
}

// ---- where things go ----

/// The font's cells (jinxed/assets/font.a8).
pub const CELL_W: i32 = 8;
pub const CELL_H: i32 = 16;
/// The picture: the arcane logo in cables, PIC_W x PIC_H, drawn `scale`
/// times as large, with its row PIC_MID (the logo's middle) at the
/// screen's. At least PIC_ROWS rows show: the whole logo.
pub const PIC_W: i32 = 420;
pub const PIC_H: i32 = 900;
const PIC_MID: i32 = 470;
const PIC_ROWS: i32 = 400;
/// The longest line at the left: "arcane (text mode) boots in 5 s" and room.
const MENU_CHARS: i32 = 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Picture {
    pub x: i32,
    /// Where the picture's top would be: above the screen when it is
    /// taller than the screen.
    pub y: i32,
    pub scale: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    /// The text's scale (1, 2 or 3).
    pub k: i32,
    /// The title's top-left.
    pub x: i32,
    pub y: i32,
    /// The entries: left, first top, line height.
    pub list_x: i32,
    pub list_y: i32,
    pub line: i32,
    /// The countdown line's top.
    pub count_y: i32,
    /// The signature's top-left.
    pub sig: (i32, i32),
    pub picture: Option<Picture>,
}

/// The mock-up's 1440x900 places, scaled by the screen's height. The
/// picture takes the right side at the largest whole scale that leaves the
/// menu its room, and is left out when even scale 1 does not.
pub fn layout(w: i32, h: i32, entries: usize, sig_h: i32) -> Layout {
    let k = ((h + 450) / 900).clamp(1, 3);
    let at = |v: i32| v * h / 900;
    let (x, y) = (at(96), at(150) - CELL_H * k / 2);
    let list_x = x + 30 * k;
    let list_y = y + 60 * k;
    let line = 30 * k;
    let count_y = list_y + entries as i32 * line + 26 * k;
    let sig = (at(12), h - at(14) - sig_h * k);
    let room = list_x + MENU_CHARS * CELL_W * k + 24 * k;
    let mut scale = (h / PIC_ROWS).max(1);
    while scale > 1 && w - PIC_W * scale < room {
        scale -= 1;
    }
    let picture = (w - PIC_W * scale >= room).then(|| Picture { x: w - PIC_W * scale, y: h / 2 - PIC_MID * scale, scale });
    Layout { k, x, y, list_x, list_y, line, count_y, sig, picture }
}

// ---- drawing ----

pub const PAPER: u32 = 0xd4d4cb;
pub const INK: u32 = 0x2b2b28;
pub const DIM: u32 = 0x7a7a71;
pub const RED: u32 = 0x7a1f1f;
const SIG_WHITE: u32 = 0xfbfbf6;
const SIG_BLUE: u32 = 0x1f2c8f;
const SIG_RED: u32 = 0xa4161a;

static FONT: &[u8] = include_bytes!("../../../jinxed/assets/font.a8");
static PICTURE: &[u8] = include_bytes!("../assets/kumi-picture.bin");
static SIG: &[u8] = include_bytes!("../assets/kumi-sig.bin");

fn u16_at(b: &[u8], at: usize) -> i32 {
    u16::from_le_bytes([b[at], b[at + 1]]) as i32
}

/// The signature's height in its file (1x).
pub fn sig_h() -> i32 {
    u16_at(SIG, 2)
}

/// A framebuffer: 32 bits a pixel, `stride` pixels a line; `rgb`: red in
/// the low byte (else blue, as colours are written here: 0xRRGGBB).
pub struct Screen<'a> {
    pub px: &'a mut [u32],
    pub w: i32,
    pub h: i32,
    pub stride: i32,
    pub rgb: bool,
}

fn mix(bg: u32, fg: u32, a: u32) -> u32 {
    let ch = |s: u32| ((bg >> s & 0xFF) * (255 - a) + (fg >> s & 0xFF) * a) / 255;
    ch(16) << 16 | ch(8) << 8 | ch(0)
}

impl Screen<'_> {
    fn put(&mut self, x: i32, y: i32, c: u32) {
        if x >= 0 && y >= 0 && x < self.w && y < self.h {
            let c = if self.rgb { (c & 0xFF) << 16 | (c & 0xFF00) | (c >> 16 & 0xFF) } else { c };
            self.px[(y * self.stride + x) as usize] = c;
        }
    }

    pub fn fill(&mut self, x: i32, y: i32, w: i32, h: i32, c: u32) {
        for py in y.max(0)..(y + h).min(self.h) {
            for px in x.max(0)..(x + w).min(self.w) {
                self.put(px, py, c);
            }
        }
    }

    /// `s` in `c` on `bg`, `k` times the font's size; returns the x after it.
    pub fn text(&mut self, x: i32, y: i32, k: i32, s: &str, c: u32, bg: u32) -> i32 {
        let mut x = x;
        for ch in s.chars() {
            let g = match ch {
                ' '..='~' => ch as usize - 0x20,
                '—' => 95,
                '·' => 96,
                '…' => 97,
                _ => 98,
            };
            for row in 0..CELL_H {
                for col in 0..CELL_W {
                    let a = FONT[4 + ((g as i32 * CELL_H + row) * CELL_W + col) as usize] as u32;
                    if a != 0 {
                        self.fill(x + col * k, y + row * k, k, k, mix(bg, c, a));
                    }
                }
            }
            x += CELL_W * k;
        }
        x
    }

    /// The picture, on the rows of the screen it covers.
    pub fn picture(&mut self, p: Picture) {
        let (w, h, n) = (u16_at(PICTURE, 0), u16_at(PICTURE, 2), PICTURE[4] as usize);
        let colour = |i: usize| {
            let c = &PICTURE[5 + 3 * i..8 + 3 * i];
            (c[0] as u32) << 16 | (c[1] as u32) << 8 | c[2] as u32
        };
        let mut pal = [0u32; 16];
        for (i, c) in pal.iter_mut().enumerate().take(n) {
            *c = colour(i);
        }
        let px = &PICTURE[5 + 3 * n..];
        for sy in p.y.max(0)..(p.y + h * p.scale).min(self.h) {
            let row = (sy - p.y) / p.scale;
            for sx in p.x.max(0)..(p.x + w * p.scale).min(self.w) {
                let i = (row * w + (sx - p.x) / p.scale) as usize;
                let b = px[i / 2];
                let v = if i % 2 == 0 { b >> 4 } else { b & 0xF };
                self.put(sx, sy, pal[v as usize]);
            }
        }
    }

    /// "more To come", the T blue and the o red, on the paper.
    pub fn signature(&mut self, x: i32, y: i32, k: i32) {
        let (w, h, t, o, e) = (u16_at(SIG, 0), u16_at(SIG, 2), u16_at(SIG, 4), u16_at(SIG, 6), u16_at(SIG, 8));
        for row in 0..h {
            for col in 0..w {
                let a = SIG[10 + (row * w + col) as usize] as u32;
                if a == 0 {
                    continue;
                }
                let c = match col {
                    _ if col >= t && col < o => SIG_BLUE,
                    _ if col >= o && col < e => SIG_RED,
                    _ => SIG_WHITE,
                };
                self.fill(x + col * k, y + row * k, k, k, mix(PAPER, c, a));
            }
        }
    }
}

/// The whole screen.
pub fn draw(s: &mut Screen, m: &Menu, l: &Layout) {
    s.fill(0, 0, s.w, s.h, PAPER);
    if let Some(p) = l.picture {
        s.picture(p);
    }
    let x = s.text(l.x, l.y, l.k, "kumi", INK, PAPER);
    s.text(x, l.y, l.k, " · arcane-boot 0.1", DIM, PAPER);
    draw_list(s, m, l);
    draw_status(s, l, m.countdown(&mut [0; 64]));
    s.signature(l.sig.0, l.sig.1, l.k);
}

/// The entries, the chosen one in red.
pub fn draw_list(s: &mut Screen, m: &Menu, l: &Layout) {
    for (i, e) in m.entries().iter().enumerate() {
        let y = l.list_y + i as i32 * l.line + (l.line - CELL_H * l.k) / 2;
        let c = if i == m.sel { RED } else { INK };
        s.text(l.list_x, y, l.k, e.label(), c, PAPER);
    }
}

/// The quiet line under the entries: the countdown, or what is starting.
pub fn draw_status(s: &mut Screen, l: &Layout, text: &str) {
    let room = MENU_CHARS * CELL_W * l.k;
    s.fill(l.list_x, l.count_y, room, CELL_H * l.k, PAPER);
    s.text(l.list_x, l.count_y, l.k, text, DIM, PAPER);
}

#[cfg(test)]
mod tests;
