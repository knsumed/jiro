//! How jiro looks, from `/jiro/system/appearance.txt`: the accent (the red
//! of the sun, the login, the window dots, the menu and every red line, one
//! colour for all of them) and the wallpaper, one of jiro's own or a
//! picture of the user's.
//!
//! ```text
//! accent e8331c
//! wallpaper pylon
//! ```
//!
//! or `wallpaper /jiro/home/pictures/sea.png`.

use crate::gfx::Color;

#[cfg(test)]
mod tests;

pub const PATH: &str = "/jiro/system/appearance.txt";
/// jiro's own red.
pub const RED: Color = 0xe8331c;

#[cfg(not(test))]
static ACCENT: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(RED);

#[cfg(test)]
std::thread_local! {
    static ACCENT: core::cell::Cell<Color> = const { core::cell::Cell::new(RED) };
}

/// The accent colour now.
pub fn accent() -> Color {
    #[cfg(not(test))]
    return ACCENT.load(core::sync::atomic::Ordering::Relaxed);
    #[cfg(test)]
    ACCENT.with(|a| a.get())
}

pub fn set_accent(c: Color) {
    let c = c & 0xFF_FFFF;
    #[cfg(not(test))]
    ACCENT.store(c, core::sync::atomic::Ordering::Relaxed);
    #[cfg(test)]
    ACCENT.with(|a| a.set(c));
}

/// `rrggbb` (six hex digits, either case) as a colour.
pub fn parse_color(s: &str) -> Option<Color> {
    if s.len() != 6 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(s, 16).ok()
}

/// The accent the file names, if a line says `accent rrggbb`. Lines it
/// does not know are for later settings and are skipped.
pub fn parse(text: &[u8]) -> Option<Color> {
    let text = core::str::from_utf8(text).ok()?;
    text.lines().filter_map(|l| l.trim().strip_prefix("accent ")).filter_map(|v| parse_color(v.trim())).last()
}

/// The accents the settings offer: (colour, name).
pub const ACCENTS: [(Color, &str); 6] = [
    (RED, "red"),
    (0xd99a2b, "amber"),
    (0x5aa85a, "green"),
    (0x2aa6ad, "teal"),
    (0x3a7bd5, "blue"),
    (0x9a5ad8, "violet"),
];

/// The desktop's background.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wall {
    /// The sun, the wires and the pylon.
    Pylon,
    Sun,
    Wires,
    Grid,
    Gradient,
    Solid,
    /// A picture file: `Look::picture`.
    Picture,
}

pub const WALLS: [(Wall, &str); 7] = [
    (Wall::Pylon, "pylon"),
    (Wall::Sun, "sun"),
    (Wall::Wires, "wires"),
    (Wall::Grid, "grid"),
    (Wall::Gradient, "gradient"),
    (Wall::Solid, "solid"),
    (Wall::Picture, "picture"),
];

pub const PICTURE_MAX: usize = 96;
/// Where the settings look for the user's pictures.
pub const PICTURES: &str = "/jiro/home/pictures";
pub const FILE_MAX: usize = 192;

/// Everything appearance.txt says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Look {
    pub accent: Color,
    pub wall: Wall,
    picture: [u8; PICTURE_MAX],
    picture_len: usize,
}

impl Default for Look {
    fn default() -> Self {
        Self::new()
    }
}

impl Look {
    pub const fn new() -> Look {
        Look { accent: RED, wall: Wall::Pylon, picture: [0; PICTURE_MAX], picture_len: 0 }
    }

    /// The picture's path ("" if none).
    pub fn picture(&self) -> &str {
        core::str::from_utf8(&self.picture[..self.picture_len]).unwrap_or("")
    }

    /// The wallpaper becomes the picture at `path`: an absolute path, no
    /// longer than `PICTURE_MAX`, all printable ASCII. False if not.
    pub fn set_picture(&mut self, path: &str) -> bool {
        let ok = path.starts_with('/') && path.len() <= PICTURE_MAX && path.bytes().all(|b| (b'!'..=b'~').contains(&b));
        if ok {
            self.picture[..path.len()].copy_from_slice(path.as_bytes());
            self.picture_len = path.len();
            self.wall = Wall::Picture;
        }
        ok
    }

    /// Reads the file; lines it does not know are skipped, and a file cut
    /// in the middle of a character keeps what comes before.
    pub fn parse(text: &[u8]) -> Look {
        let mut look = Look::new();
        let text = &text[..text.len().min(FILE_MAX)];
        let text = match core::str::from_utf8(text) {
            Ok(t) => t,
            Err(e) => core::str::from_utf8(&text[..e.valid_up_to()]).unwrap_or(""),
        };
        if let Some(c) = parse(text.as_bytes()) {
            look.accent = c;
        }
        for v in text.lines().filter_map(|l| l.trim().strip_prefix("wallpaper ")) {
            let v = v.trim();
            if let Some(w) = WALLS.iter().find(|w| w.1 == v && w.0 != Wall::Picture) {
                look.wall = w.0;
            } else {
                look.set_picture(v);
            }
        }
        look
    }

    pub fn write(&self, out: &mut [u8; FILE_MAX]) -> usize {
        let mut n = 0;
        let mut put = |s: &str| {
            let k = s.len().min(FILE_MAX - n);
            out[n..n + k].copy_from_slice(&s.as_bytes()[..k]);
            n += k;
        };
        put("accent ");
        let hex = b"0123456789abcdef";
        let mut digits = [0u8; 6];
        for (i, d) in digits.iter_mut().enumerate() {
            *d = hex[(self.accent >> (20 - 4 * i) & 0xF) as usize];
        }
        put(core::str::from_utf8(&digits).unwrap_or("e8331c"));
        put("\nwallpaper ");
        match self.wall {
            Wall::Picture => put(self.picture()),
            w => put(WALLS.iter().find(|x| x.0 == w).map_or("pylon", |x| x.1)),
        }
        put("\n");
        n
    }
}

#[cfg(not(test))]
static WALL: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);

#[cfg(test)]
std::thread_local! {
    static WALL: core::cell::Cell<u8> = const { core::cell::Cell::new(0) };
}

/// The wallpaper the desktop draws now.
pub fn wall() -> Wall {
    #[cfg(not(test))]
    let i = WALL.load(core::sync::atomic::Ordering::Relaxed);
    #[cfg(test)]
    let i = WALL.with(|w| w.get());
    WALLS.get(i as usize).map_or(Wall::Pylon, |w| w.0)
}

pub fn set_wall(w: Wall) {
    let i = WALLS.iter().position(|x| x.0 == w).unwrap_or(0) as u8;
    #[cfg(not(test))]
    WALL.store(i, core::sync::atomic::Ordering::Relaxed);
    #[cfg(test)]
    WALL.with(|x| x.set(i));
}
