//! Wi-Fi, what does not touch the hardware: 802.11's frames (`frame`), the
//! protection of WPA2 and WPA3 (`sae`, `keys`, `ccmp`), a station that finds
//! networks and joins them (`station`), the ones the user knows (`known`), and
//! how to talk to Atheros' USB adapters and cards (`ath9k`). Written from IEEE
//! 802.11-2020 and the RFCs named in each file.

use crate::sha256::hmac;

pub mod ath9k;
pub mod ccmp;
pub mod frame;
pub mod iwl;
pub mod keys;
pub mod known;
pub mod sae;
pub mod mediatek;
pub mod mt76;
pub mod realtek;
pub mod station;
pub mod unknown;

/// Fills `out` from a file as tools/make-wifi-*.sh pack them: 4 bytes, the
/// length of `out`, then a zlib stream. `read` gives the file from a byte on.
pub fn unpack(mut read: impl FnMut(u32, &mut [u8]) -> Option<usize>, out: &mut [u8]) -> bool {
    let mut b = [0; 1024];
    let (mut at, mut n, mut i) = (4u32, 0, 0);
    let bytes = core::iter::from_fn(|| {
        if i == n {
            n = read(at, &mut b)?.min(b.len());
            (at, i) = (at.checked_add(n as u32)?, 0);
        }
        i += 1;
        b[..n].get(i - 1).copied()
    });
    crate::image::inflate::zlib(bytes, out) == Ok(out.len())
}

pub use crate::net::Mac;

pub const MAX_NAME: usize = 32;
/// WPA's passwords have 8 to 63 characters; 64 hex digits are the key itself.
pub const MIN_SECRET: usize = 8;
pub const MAX_SECRET: usize = 64;

/// A few bytes kept by value.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Bytes<const N: usize> {
    len: u8,
    b: [u8; N],
}

impl<const N: usize> Bytes<N> {
    pub const EMPTY: Self = Bytes { len: 0, b: [0; N] };

    /// None if it is too long.
    pub const fn new(s: &[u8]) -> Option<Self> {
        if s.len() > N {
            return None;
        }
        let mut n = Self::EMPTY;
        n.b.split_at_mut(s.len()).0.copy_from_slice(s);
        n.len = s.len() as u8;
        Some(n)
    }

    pub fn get(&self) -> &[u8] {
        &self.b[..self.len as usize]
    }
}

/// A network's name: any bytes, usually UTF-8.
pub type Name = Bytes<MAX_NAME>;
/// A password. It is never shown: not by `Debug` either.
pub type Secret = Bytes<MAX_SECRET>;

impl core::fmt::Debug for Name {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        write!(f, "{self}")
    }
}

impl core::fmt::Debug for Secret {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        f.write_str(if self.len == 0 { "none" } else { "(secret)" })
    }
}

/// What can be shown of a name: a stranger chose it, so no control
/// characters, and what is not UTF-8 as question marks.
impl core::fmt::Display for Name {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        for part in self.get().utf8_chunks() {
            for c in part.valid().chars() {
                core::fmt::Write::write_char(f, if c.is_control() { '?' } else { c })?;
            }
            if !part.invalid().is_empty() {
                f.write_str("?")?;
            }
        }
        Ok(())
    }
}

/// A password the user may have typed for a protected network.
pub fn good_secret(s: &[u8]) -> bool {
    let shown = s.iter().all(|c| (0x20..0x7F).contains(c));
    (MIN_SECRET..MAX_SECRET).contains(&s.len()) && shown || s.len() == MAX_SECRET && s.iter().all(u8::is_ascii_hexdigit)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Security {
    Open,
    Wpa2,
    /// Either, by the station's choice.
    Wpa2Wpa3,
    Wpa3,
    /// WEP, the WPA of 2003, a company's network with a login, and what came
    /// after WPA3: not joined.
    Other,
}

impl Security {
    /// In the language in use.
    pub fn name(self) -> &'static str {
        match self {
            Security::Open => lang::t!("unprotected"),
            Security::Wpa2 => "WPA2",
            Security::Wpa2Wpa3 => "WPA2/WPA3",
            Security::Wpa3 => "WPA3",
            Security::Other => lang::t!("not supported"),
        }
    }
}

/// How well a signal is heard, in bars out of 4.
pub fn bars(dbm: i8) -> u8 {
    match dbm {
        -55.. => 4,
        -67.. => 3,
        -77.. => 2,
        _ => 1,
    }
}

/// The standard's key derivation (12.7.1.7.2) with SHA-256.
fn kdf(key: &[u8; 32], label: &[u8], context: &[&[u8]], out: &mut [u8]) {
    let bits = (out.len() as u16 * 8).to_le_bytes();
    let mut m = [0u8; 160];
    for (i, part) in out.chunks_mut(32).enumerate() {
        let mut n = 0;
        for b in [&(i as u16 + 1).to_le_bytes()[..], label].iter().chain(context).chain(&[&bits[..]]) {
            m[n..n + b.len()].copy_from_slice(b);
            n += b.len();
        }
        part.copy_from_slice(&hmac(key, &m[..n])[..part.len()]);
    }
    crate::crypto::wipe(&mut m);
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn hex(s: &str) -> Vec<u8> {
        let s: Vec<u8> = s.bytes().filter(|c| c.is_ascii_hexdigit()).collect();
        s.chunks(2).map(|p| u8::from_str_radix(core::str::from_utf8(p).unwrap(), 16).unwrap()).collect()
    }

    #[test]
    fn names_are_shown_without_harm() {
        assert_eq!(Name::new(b"caf\xC3\xA9 \x1B[2J\xFF\xFE!").unwrap().to_string(), "caf\u{e9} ?[2J??!");
        assert!(Name::new(&[b'a'; 33]).is_none());
        assert_eq!(format!("{:?}", Secret::new(b"password").unwrap()), "(secret)");
    }

    #[test]
    fn passwords() {
        assert!(good_secret(b"8 chars!") && !good_secret(b"7 chars") && good_secret(&[b'x'; 63]));
        assert!(!good_secret(&[b'x'; 64]) && good_secret(&[b'a'; 64]) && !good_secret(b"tab\tinside"));
    }
}
