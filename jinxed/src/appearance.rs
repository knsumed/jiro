//! How arcane looks, from `/arcane/system/appearance.txt`: the accent (the blue
//! of the pictures, the login, the window dots, the menu and every coloured
//! line, one colour for all of them), the wallpaper, arcane's own or a
//! picture of the user's, and the login's picture.
//!
//! ```text
//! accent dbc46a
//! wallpaper arcane
//! login arcane
//! style neko
//! screen 1280x800
//! ```
//!
//! or `wallpaper /arcane/home/pictures/sea.png`, `login wallpaper`.

use core::fmt::Write;

use crate::gfx::Color;

#[cfg(test)]
mod tests;

pub const PATH: &str = "/arcane/system/appearance.txt";
/// The gold of the neko look, the accent by default.
pub const GOLD: Color = 0xdbc46a;
/// The blue of Jinx's hair.
pub const JINX: Color = 0x48b4dc;
/// The red of arcane's first desktop.
pub const RED: Color = 0xe8331c;

#[cfg(not(test))]
static ACCENT: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(GOLD);

#[cfg(test)]
std::thread_local! {
    static ACCENT: core::cell::Cell<Color> = const { core::cell::Cell::new(GOLD) };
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
pub const ACCENTS: [(Color, &str); 8] = [
    (GOLD, "gold"),
    (JINX, "jinx"),
    (RED, "red"),
    (0xd99a2b, "amber"),
    (0x5aa85a, "green"),
    (0xd0778a, "rose"),
    (0x3a7bd5, "blue"),
    (0x9a5ad8, "violet"),
];

/// The desktop's background.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wall {
    /// arcane's own picture, the only one that comes with it.
    Arcane,
    /// A picture file: `Look::picture`.
    Picture,
}

pub const WALLS: [(Wall, &str); 2] = [
    (Wall::Arcane, "arcane"),
    (Wall::Picture, "picture"),
];

/// The login's picture: arcane's own, or the wallpaper.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Front {
    Arcane,
    Wall,
}

pub const FRONTS: [(Front, &str); 2] = [(Front::Arcane, "arcane"), (Front::Wall, "wallpaper")];

pub const PICTURE_MAX: usize = 96;
/// Where the settings look for the user's pictures.
pub const PICTURES: &str = "/arcane/home/pictures";
pub const FILE_MAX: usize = 192;

/// Everything appearance.txt says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Look {
    pub accent: Color,
    pub wall: Wall,
    pub login: Front,
    /// Cream and gold, rather than arcane's first look.
    pub glass: bool,
    /// The screen's size, if the user chose one.
    pub screen: Option<(u16, u16)>,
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
        Look { accent: GOLD, wall: Wall::Arcane, login: Front::Arcane, glass: true, screen: None, picture: [0; PICTURE_MAX], picture_len: 0 }
    }

    /// The picture's path ("" if none).
    pub fn picture(&self) -> &str {
        core::str::from_utf8(&self.picture[..self.picture_len]).unwrap_or("")
    }

    /// The wallpaper becomes the picture at `path`: an absolute path, no
    /// longer than `PICTURE_MAX`, that a line of the file holds. False if not.
    pub fn set_picture(&mut self, path: &str) -> bool {
        let ok = path.starts_with('/') && path.len() <= PICTURE_MAX && path.trim() == path && !path.contains(char::is_control);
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
        for v in text.lines().filter_map(|l| l.trim().strip_prefix("login ")) {
            if let Some(f) = FRONTS.iter().find(|f| f.1 == v.trim()) {
                look.login = f.0;
            }
        }
        for v in text.lines().filter_map(|l| l.trim().strip_prefix("style ")) {
            match v.trim() {
                // ("glass": what the look before this one was called.)
                "neko" | "glass" => look.glass = true,
                "classic" => look.glass = false,
                _ => {}
            }
        }
        for v in text.lines().filter_map(|l| l.trim().strip_prefix("screen ")) {
            if let Some((w, h)) = v.trim().split_once('x') {
                look.screen = w.parse().ok().zip(h.parse().ok());
            }
        }
        look
    }

    pub fn write(&self, out: &mut [u8; FILE_MAX]) -> usize {
        let mut screen = crate::settings::draw::Buf::<20>::new();
        if let Some((w, h)) = self.screen {
            let _ = writeln!(screen, "screen {w}x{h}");
        }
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
        put(core::str::from_utf8(&digits).unwrap_or("dbc46a"));
        put("\nwallpaper ");
        match self.wall {
            Wall::Picture => put(self.picture()),
            w => put(WALLS.iter().find(|x| x.0 == w).map_or("arcane", |x| x.1)),
        }
        put("\nlogin ");
        put(FRONTS.iter().find(|x| x.0 == self.login).map_or("arcane", |x| x.1));
        put(if self.glass { "\nstyle neko\n" } else { "\nstyle classic\n" });
        put(screen.as_str());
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
    WALLS.get(i as usize).map_or(Wall::Arcane, |w| w.0)
}

pub fn set_wall(w: Wall) {
    let i = WALLS.iter().position(|x| x.0 == w).unwrap_or(0) as u8;
    #[cfg(not(test))]
    WALL.store(i, core::sync::atomic::Ordering::Relaxed);
    #[cfg(test)]
    WALL.with(|x| x.set(i));
}

#[cfg(not(test))]
static FRONT: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
std::thread_local! {
    static FRONT: core::cell::Cell<bool> = const { core::cell::Cell::new(false) };
}

/// The login's picture now.
pub fn front() -> Front {
    #[cfg(not(test))]
    let wall = FRONT.load(core::sync::atomic::Ordering::Relaxed);
    #[cfg(test)]
    let wall = FRONT.with(|f| f.get());
    if wall { Front::Wall } else { Front::Arcane }
}

pub fn set_front(f: Front) {
    #[cfg(not(test))]
    FRONT.store(f == Front::Wall, core::sync::atomic::Ordering::Relaxed);
    #[cfg(test)]
    FRONT.with(|x| x.set(f == Front::Wall));
}

#[cfg(not(test))]
static GLASS: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
std::thread_local! {
    static GLASS: core::cell::Cell<bool> = const { core::cell::Cell::new(false) };
}

/// The desktop is drawn in the neko look now: the look asks for it, and what it
/// needs (its icons) is there.
pub fn glass() -> bool {
    #[cfg(not(test))]
    return GLASS.load(core::sync::atomic::Ordering::Relaxed);
    #[cfg(test)]
    GLASS.with(|g| g.get())
}

pub fn set_glass(on: bool) {
    #[cfg(not(test))]
    GLASS.store(on, core::sync::atomic::Ordering::Relaxed);
    #[cfg(test)]
    GLASS.with(|g| g.set(on));
}
