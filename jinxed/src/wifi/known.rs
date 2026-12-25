//! The networks the user gave a password for, in `/arcane/system/wifi.txt`,
//! which no program reads (`fs::is_private`):
//!
//! ```text
//! arcane wifi 1
//! on
//! network 686f6d65 wpa2 70617373776f7264
//! ```
//!
//! Names and passwords are bytes in hex: a name is whatever its access point
//! says.

use core::fmt::Write;

use super::{Name, Secret, MAX_NAME, MAX_SECRET, MIN_SECRET};

pub const PATH: &str = "/arcane/system/wifi.txt";
pub const MAX: usize = 16;
/// The longest file `write` makes.
pub const FILE_MAX: usize = 32 + MAX * (24 + 2 * (MAX_NAME + MAX_SECRET));
const FIRST: &str = "arcane wifi 1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Network {
    pub name: Name,
    /// Empty for a network without protection.
    pub secret: Secret,
    /// It said that all its access points have WPA3: WPA2 is not used again.
    pub only_wpa3: bool,
    /// Its name is not in its beacons: it has to be asked for.
    pub hidden: bool,
}

#[derive(Clone, Copy)]
pub struct Known {
    /// Wi-Fi is wanted at all.
    pub on: bool,
    /// The last one used first.
    list: [Option<Network>; MAX],
}

impl Known {
    pub const NONE: Known = Known { on: true, list: [None; MAX] };

    pub fn iter(&self) -> impl Iterator<Item = &Network> {
        self.list.iter().flatten()
    }

    pub fn find(&self, name: &Name) -> Option<&Network> {
        self.iter().find(|n| n.name == *name)
    }

    /// Puts `n` first, in place of what was known of it, or of the one not
    /// used for the longest time.
    pub fn put(&mut self, n: Network) {
        let at = self.list.iter().position(|o| o.is_none_or(|o| o.name == n.name)).unwrap_or(MAX - 1);
        self.list.copy_within(..at, 1);
        self.list[0] = Some(n);
    }

    /// Whether it was known.
    pub fn forget(&mut self, name: &Name) -> bool {
        let Some(at) = self.list.iter().position(|o| o.is_some_and(|o| o.name == *name)) else { return false };
        self.list.copy_within(at + 1.., at);
        self.list[MAX - 1] = None;
        true
    }

    /// What is not a line this file has is left out.
    pub fn parse(text: &[u8]) -> Known {
        let mut k = Known::NONE;
        let text = core::str::from_utf8(text).unwrap_or("");
        let mut lines = text.lines();
        if lines.next() != Some(FIRST) {
            return k;
        }
        let mut n = 0;
        for line in lines {
            if line == "off" {
                k.on = false;
            }
            let Some(got) = line.strip_prefix("network ").and_then(network) else { continue };
            if n < MAX && k.find(&got.name).is_none() {
                k.list[n] = Some(got);
                n += 1;
            }
        }
        k
    }

    pub fn write(&self, out: &mut impl Write) -> core::fmt::Result {
        writeln!(out, "{}\n{}", FIRST, if self.on { "on" } else { "off" })?;
        for n in self.iter() {
            let kind = match (n.secret.get().is_empty(), n.only_wpa3) {
                (true, _) => "open",
                (_, true) => "wpa3",
                _ => "wpa2",
            };
            write!(out, "network ")?;
            n.name.get().iter().try_for_each(|b| write!(out, "{b:02x}"))?;
            write!(out, " {kind} ")?;
            n.secret.get().iter().try_for_each(|b| write!(out, "{b:02x}"))?;
            writeln!(out, "{}", if n.hidden { " hidden" } else { "" })?;
        }
        Ok(())
    }
}

fn unhex(s: &str, out: &mut [u8]) -> Option<usize> {
    let digit = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let s = s.as_bytes();
    if s.len() % 2 != 0 || s.len() / 2 > out.len() {
        return None;
    }
    for (o, p) in out.iter_mut().zip(s.chunks(2)) {
        *o = digit(p[0])? << 4 | digit(p[1])?;
    }
    Some(s.len() / 2)
}

fn network(line: &str) -> Option<Network> {
    let mut parts = line.split(' ');
    let mut b = [0; MAX_SECRET];
    let n = unhex(parts.next()?, &mut b)?;
    let name = Name::new(&b[..n]).filter(|n| !n.get().is_empty())?;
    let kind = parts.next()?;
    let n = unhex(parts.next().unwrap_or(""), &mut b)?;
    let secret = Secret::new(&b[..n])?;
    let good = match kind {
        "open" => n == 0,
        "wpa2" | "wpa3" => n >= MIN_SECRET,
        _ => false,
    };
    good.then_some(Network { name, secret, only_wpa3: kind == "wpa3", hidden: parts.next() == Some("hidden") })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn net(name: &str, secret: &str) -> Network {
        Network { name: Name::new(name.as_bytes()).unwrap(), secret: Secret::new(secret.as_bytes()).unwrap(), only_wpa3: false, hidden: false }
    }

    #[test]
    fn written_and_read_back() {
        let mut k = Known::NONE;
        k.on = false;
        k.put(net("caf\u{e9}", ""));
        k.put(Network { only_wpa3: true, hidden: true, ..net("home", "pass word") });
        let mut text = String::new();
        k.write(&mut text).unwrap();
        assert_eq!(text, "arcane wifi 1\noff\nnetwork 686f6d65 wpa3 7061737320776f7264 hidden\nnetwork 636166c3a9 open \n");
        let got = Known::parse(text.as_bytes());
        assert!(!got.on);
        assert!(got.iter().eq(k.iter()));
        // Full, it is still not longer than the most.
        for i in 0..20 {
            k.put(Network { hidden: true, ..net(&format!("{i:032}"), &"x".repeat(63)) });
        }
        let mut text = String::new();
        k.write(&mut text).unwrap();
        assert!(text.len() <= FILE_MAX && Known::parse(text.as_bytes()).iter().count() == MAX);
        assert_eq!(k.iter().next().unwrap().name.get(), format!("{:032}", 19).as_bytes());
    }

    #[test]
    fn put_and_forgotten() {
        let mut k = Known::NONE;
        for n in ["a", "b", "c", "a"] {
            k.put(net(n, "password"));
        }
        let names = |k: &Known| k.iter().map(|n| n.name.get()[0] as char).collect::<String>();
        assert_eq!(names(&k), "acb");
        assert!(k.forget(&Name::new(b"c").unwrap()) && !k.forget(&Name::new(b"c").unwrap()));
        assert_eq!(names(&k), "ab");
    }

    #[test]
    fn a_damaged_file_gives_what_is_whole() {
        let t = "arcane wifi 1\non\nnetwork 61 wpa2 7061\nnetwork 6 wpa2 70\nnetwork zz open \nnetwork\nnetwork 62 open\nx\nnetwork 63 wep 7061737377\n";
        let k = Known::parse(t.as_bytes());
        assert_eq!(k.iter().map(|n| n.name.get().to_vec()).collect::<Vec<_>>(), [b"b".to_vec()]);
        assert_eq!(Known::parse(b"\xFF").iter().count(), 0);
        assert!(Known::parse(b"").on);
    }
}
