//! When arcane sleeps by itself, from `/arcane/system/power.txt`:
//!
//! ```text
//! lid suspend
//! button ask
//! battery 15
//! mains never
//! ```
//!
//! `lid`: what closing it does, `suspend` or `lock` (the screen only).
//! `button`: what the power button does, `ask` (the box: restart, shut
//! down) or `suspend`. `battery` and `mains`: after how many minutes without
//! a key or the mouse, or `never`.

use core::fmt::Write;

pub const PATH: &str = "/arcane/system/power.txt";
pub const FILE_MAX: usize = 128;
/// What the settings offer; 0 is never.
pub const MINUTES: [u16; 7] = [0, 5, 10, 15, 30, 60, 120];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sleep {
    /// Closing the lid suspends (else it only locks the screen).
    pub lid: bool,
    /// The power button suspends (else it asks).
    pub button: bool,
    /// Minutes, on battery and on mains; 0: never.
    pub battery: u16,
    pub mains: u16,
}

impl Sleep {
    pub const DEFAULT: Sleep = Sleep { lid: true, button: false, battery: 15, mains: 0 };

    /// What the file says; lines it does not know, or with a value that makes
    /// no sense, are skipped.
    pub fn parse(text: &[u8]) -> Sleep {
        let mut s = Sleep::DEFAULT;
        let minutes = |v: &str| if v == "never" { Some(0) } else { v.parse().ok().filter(|m| (1..=1440).contains(m)) };
        for line in core::str::from_utf8(text).unwrap_or("").lines() {
            let Some((name, value)) = line.trim().split_once(' ') else { continue };
            match (name, value.trim()) {
                ("lid", v @ ("suspend" | "lock")) => s.lid = v == "suspend",
                ("button", v @ ("suspend" | "ask")) => s.button = v == "suspend",
                ("battery", v) => s.battery = minutes(v).unwrap_or(s.battery),
                ("mains", v) => s.mains = minutes(v).unwrap_or(s.mains),
                _ => {}
            }
        }
        s
    }

    pub fn write(&self, out: &mut [u8; FILE_MAX]) -> usize {
        let mut b = crate::settings::draw::Buf::<FILE_MAX>::new();
        let _ = writeln!(b, "lid {}\nbutton {}", if self.lid { "suspend" } else { "lock" }, if self.button { "suspend" } else { "ask" });
        for (name, m) in [("battery", self.battery), ("mains", self.mains)] {
            let _ = if m == 0 { writeln!(b, "{name} never") } else { writeln!(b, "{name} {m}") };
        }
        let text = b.as_str().as_bytes();
        out[..text.len()].copy_from_slice(text);
        text.len()
    }

    /// After how long without a key or the mouse it sleeps, in ms. A machine
    /// that does not say what it runs on is on mains.
    pub fn after(&self, mains: Option<bool>) -> Option<u64> {
        let m = if mains == Some(false) { self.battery } else { self.mains };
        (m > 0).then_some(m as u64 * 60_000)
    }
}

/// The choice `by` places from `m`, round; from a time that is none of them,
/// the nearest that way.
pub fn next(m: u16, by: i32) -> u16 {
    let n = MINUTES.len() as i32;
    let at = MINUTES.iter().position(|&x| x >= m).unwrap_or(0) as i32;
    let from = if by > 0 && MINUTES[at as usize] != m { at - 1 } else { at };
    MINUTES[(from + by).rem_euclid(n) as usize]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_and_back() {
        let s = Sleep { lid: false, button: true, battery: 5, mains: 1440 };
        let mut out = [0; FILE_MAX];
        let n = s.write(&mut out);
        assert_eq!(Sleep::parse(&out[..n]), s);
        assert_eq!(Sleep::parse(b""), Sleep::DEFAULT);
        let odd = b"lid open\nbutton\nbattery 0\nmains 99999\nbattery -3\n\xff";
        assert_eq!(Sleep::parse(odd), Sleep::DEFAULT);
        assert_eq!(Sleep::parse(b" battery  never \nlid lock\nbattery x\nwifi off").battery, 0);
    }

    #[test]
    fn how_long() {
        let s = Sleep::DEFAULT;
        assert_eq!((s.after(Some(false)), s.after(Some(true)), s.after(None)), (Some(900_000), None, None));
        assert_eq!((next(0, 1), next(0, -1), next(120, 1), next(15, -1)), (5, 120, 0, 10));
        // One written by hand.
        assert_eq!((next(20, 1), next(20, -1), next(500, 1)), (30, 15, 0));
    }
}
