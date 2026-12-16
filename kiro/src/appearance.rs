//! How jiro looks, from `/jiro/system/appearance.txt`. For now the accent:
//! the red of the sun, the login, the window dots, the menu and every red
//! line, one colour for all of them.
//!
//! ```text
//! accent e8331c
//! ```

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
