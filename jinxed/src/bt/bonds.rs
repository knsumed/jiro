//! The paired devices, kept in `/arcane/system/bluetooth.txt`, which no
//! program reads (`fs::is_private`), nor does jsh show it: their keys open
//! what is typed on them.
//!
//! ```text
//! arcane bluetooth 1
//! on yes
//! device random C1:22:33:44:55:66 keyboard
//! name Keyboard
//! key <32 hex digits> <ediv, 4> <rand, 16>
//! trust secure authenticated keys
//! irk <32 hex digits>
//! report <its report descriptor, in hex>
//! ```
//!
//! A device whose lines are damaged is left out: it has to be paired again.

use core::fmt::Write;

use super::toolbox::Key;
use super::{Addr, Class, Kind, DESC_MAX};
use crate::crypto::wipe;
use crate::settings::Name;

pub const PATH: &str = "/arcane/system/bluetooth.txt";
/// Devices paired at most.
pub const MAX: usize = 8;
/// The longest file `write` makes.
pub const FILE_MAX: usize = 64 + MAX * (2 * DESC_MAX + 400);
const FIRST: &str = "arcane bluetooth 1";

const KINDS: [(Kind, &str); 3] = [(Kind::Classic, "classic"), (Kind::Public, "public"), (Kind::Random, "random")];
const CLASSES: [(Class, &str); 4] = [(Class::Keyboard, "keyboard"), (Class::Mouse, "mouse"), (Class::Input, "input"), (Class::Audio, "audio")];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Bond {
    /// Its number, for the user.
    pub id: u16,
    /// The address it keeps.
    pub addr: Addr,
    pub class: Class,
    pub name: Name,
    /// The link key (classic) or long term key (LE), and which it is.
    pub key: Key,
    pub ediv: u16,
    pub rand: [u8; 8],
    /// Made with P-256: less is not taken from the device any more.
    pub secure: bool,
    /// Digits were typed or compared.
    pub authenticated: bool,
    /// What it types is taken.
    pub keys: bool,
    pub irk: Key,
    /// The length of its report descriptor, kept apart: for headphones, the
    /// 2 bytes of their version of AVDTP.
    pub desc: usize,
}

impl Bond {
    pub fn forget(&mut self) {
        wipe(&mut self.key);
        wipe(&mut self.irk);
    }
}

/// The descriptors of the devices, by their places.
pub type Descriptors = [[u8; DESC_MAX]; MAX];

struct Hex<'a>(&'a [u8]);

impl core::fmt::Display for Hex<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        self.0.iter().try_for_each(|b| write!(f, "{:02x}", b))
    }
}

fn unhex(s: &str, out: &mut [u8]) -> Option<usize> {
    let s = s.as_bytes();
    if s.len() % 2 != 0 || s.len() / 2 > out.len() {
        return None;
    }
    let digit = |c: u8| (c as char).to_digit(16);
    for (o, d) in out.iter_mut().zip(s.chunks_exact(2)) {
        *o = (digit(d[0])? << 4 | digit(d[1])?) as u8;
    }
    Some(s.len() / 2)
}

fn unhex_all<const N: usize>(s: &str) -> Option<[u8; N]> {
    let mut b = [0; N];
    (unhex(s, &mut b)? == N).then_some(b)
}

fn address(s: &str) -> Option<[u8; 6]> {
    let mut b = [0; 6];
    let mut parts = s.split(':');
    for x in b.iter_mut().rev() {
        [*x] = unhex_all(parts.next()?)?;
    }
    parts.next().is_none().then_some(b)
}

pub fn write(on: bool, bonds: &[Option<Bond>; MAX], descriptors: &Descriptors, out: &mut dyn Write) -> core::fmt::Result {
    write!(out, "{FIRST}\non {}\n", if on { "yes" } else { "no" })?;
    for (b, desc) in bonds.iter().zip(descriptors).filter_map(|(b, d)| Some((b.as_ref()?, d))) {
        let kind = KINDS.iter().find(|k| k.0 == b.addr.kind).map_or("", |k| k.1);
        let class = CLASSES.iter().find(|k| k.0 == b.class).map_or("", |k| k.1);
        write!(out, "device {} {} {}\nname {}\n", kind, b.addr, class, b.name.as_str())?;
        write!(out, "key {} {:04x} {}\ntrust", Hex(&b.key), b.ediv, Hex(&b.rand))?;
        for (on, word) in [(b.secure, " secure"), (b.authenticated, " authenticated"), (b.keys, " keys")] {
            out.write_str(if on { word } else { "" })?;
        }
        write!(out, "\nirk {}\nreport {}\n", Hex(&b.irk), Hex(&desc[..b.desc.min(DESC_MAX)]))?;
    }
    Ok(())
}

/// Reads the file: whether Bluetooth is on (it is when there is no file),
/// and the devices.
pub fn read(text: &str, bonds: &mut [Option<Bond>; MAX], descriptors: &mut Descriptors) -> bool {
    bonds.fill(None);
    let Some(rest) = text.strip_prefix(FIRST).and_then(|r| r.strip_prefix('\n')) else { return true };
    // At the start of a line: a name may hold the word.
    let mut blocks = rest.split("\ndevice ");
    let on = blocks.next().is_none_or(|l| l.trim() != "on no");
    let mut n = 0;
    for block in blocks {
        if n == MAX {
            break;
        }
        if let Some(b) = one(block, &mut descriptors[n]).filter(|b| !bonds.iter().flatten().any(|o| o.addr == b.addr)) {
            bonds[n] = Some(b);
            n += 1;
        }
    }
    on
}

fn one(block: &str, desc: &mut [u8; DESC_MAX]) -> Option<Bond> {
    let mut lines = block.lines();
    let mut words = lines.next()?.split(' ');
    let kind = words.next().and_then(|w| KINDS.iter().find(|k| k.1 == w))?.0;
    let addr = Addr { kind, bytes: address(words.next()?)? };
    let class = words.next().and_then(|w| CLASSES.iter().find(|k| k.1 == w))?.0;
    let name = super::hci::name(lines.next()?.strip_prefix("name ")?.as_bytes());
    let mut words = lines.next()?.strip_prefix("key ")?.split(' ');
    let key = unhex_all(words.next()?)?;
    let ediv = u16::from_be_bytes(unhex_all(words.next()?)?);
    let rand = unhex_all(words.next()?)?;
    let trust = lines.next()?.strip_prefix("trust")?;
    let has = |w: &str| trust.split(' ').any(|t| t == w);
    let irk = unhex_all(lines.next()?.strip_prefix("irk ")?)?;
    let desc = unhex(lines.next()?.strip_prefix("report ")?, desc)?;
    // A key of nothing would open to all.
    (key != [0; 16]).then_some(Bond {
        id: 0,
        addr,
        class,
        name,
        key,
        ediv,
        rand,
        secure: has("secure"),
        authenticated: has("authenticated"),
        keys: has("keys"),
        irk,
        desc,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn written_and_read() {
        let mut bonds = [None; MAX];
        let mut descs = [[0; DESC_MAX]; MAX];
        let a = Bond {
            addr: Addr { kind: Kind::Random, bytes: [1, 2, 3, 4, 5, 0xC6] },
            class: Class::Keyboard,
            name: Name::new("My device keyboard"),
            key: [0xAB; 16],
            ediv: 0x1234,
            rand: [7; 8],
            authenticated: true,
            keys: true,
            desc: 3,
            ..Bond::default()
        };
        // Its name holds the word the file is cut at.
        let b = Bond { addr: Addr { kind: Kind::Classic, ..a.addr }, class: Class::Mouse, name: Name::EMPTY, secure: true, desc: DESC_MAX, ..a };
        (bonds[1], bonds[4]) = (Some(a), Some(b));
        descs[1][..3].copy_from_slice(&[5, 1, 9]);
        descs[4].fill(0xEE);
        let mut out = String::new();
        write(false, &bonds, &descs, &mut out).unwrap();
        assert!(out.len() < FILE_MAX);
        let (mut got, mut got_descs) = ([None; MAX], [[0; DESC_MAX]; MAX]);
        assert!(!read(&out, &mut got, &mut got_descs));
        assert_eq!((got[0], got[1], got[2]), (Some(a), Some(b), None));
        assert_eq!((&got_descs[0][..3], got_descs[1]), (&[5, 1, 9][..], descs[4]));
        // One damaged line, and only that device is gone.
        let bad = out.replacen("1234", "123x", 1);
        read(&bad, &mut got, &mut got_descs);
        assert_eq!((got[0], got[1]), (Some(b), None));
        for cut in 0..200 {
            read(&out[..cut], &mut got, &mut got_descs);
        }
        assert!(read("", &mut got, &mut got_descs) && got == [None; MAX]);
        read(&out.replace(&"ab".repeat(16), &"00".repeat(16)), &mut got, &mut got_descs);
        assert_eq!(got, [None; MAX]);
    }
}
