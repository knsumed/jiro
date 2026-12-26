//! What the adapter is told and says (Core specification, volume 4, part E),
//! and how that comes over USB (volume 4, part B): in packets of an
//! endpoint, which nothing ends but the length in their first bytes.

use super::{le16, Addr, Class, Kind, Packet};
use crate::settings::Name;

/// A command: its number and parameters, as sent.
pub type Command = Packet<40>;

pub const INQUIRY: u16 = 0x0401;
pub const INQUIRY_CANCEL: u16 = 0x0402;
pub const CREATE_CONNECTION: u16 = 0x0405;
pub const DISCONNECT: u16 = 0x0406;
pub const CREATE_CONNECTION_CANCEL: u16 = 0x0408;
pub const ACCEPT_CONNECTION: u16 = 0x0409;
pub const REJECT_CONNECTION: u16 = 0x040A;
pub const LINK_KEY: u16 = 0x040B;
pub const NO_LINK_KEY: u16 = 0x040C;
pub const NO_PIN: u16 = 0x040E;
pub const AUTHENTICATE: u16 = 0x0411;
pub const ENCRYPT: u16 = 0x0413;
pub const REMOTE_NAME: u16 = 0x0419;
pub const SYNCHRONOUS_CONNECTION: u16 = 0x0428;
pub const IO_CAPABILITY: u16 = 0x042B;
pub const CONFIRM: u16 = 0x042C;
pub const DO_NOT_CONFIRM: u16 = 0x042D;
pub const NO_PASSKEY: u16 = 0x042F;
pub const NO_OOB: u16 = 0x0433;
pub const NO_IO_CAPABILITY: u16 = 0x0434;
pub const DEFAULT_LINK_POLICY: u16 = 0x080F;
pub const EVENT_MASK: u16 = 0x0C01;
pub const RESET: u16 = 0x0C03;
pub const SCAN_ENABLE: u16 = 0x0C1A;
pub const CLASS_OF_DEVICE: u16 = 0x0C24;
pub const INQUIRY_MODE: u16 = 0x0C45;
pub const SIMPLE_PAIRING_MODE: u16 = 0x0C56;
pub const LE_HOST: u16 = 0x0C6D;
pub const SECURE_CONNECTIONS_HOST: u16 = 0x0C7A;
pub const LOCAL_VERSION: u16 = 0x1001;
pub const LOCAL_FEATURES: u16 = 0x1003;
pub const BUFFER_SIZE: u16 = 0x1005;
pub const BD_ADDR: u16 = 0x1009;
pub const KEY_SIZE: u16 = 0x1408;
pub const LE_EVENT_MASK: u16 = 0x2001;
pub const LE_BUFFER_SIZE: u16 = 0x2002;
pub const LE_SCAN_PARAMETERS: u16 = 0x200B;
pub const LE_SCAN_ENABLE: u16 = 0x200C;
pub const LE_CREATE_CONNECTION: u16 = 0x200D;
pub const LE_CREATE_CONNECTION_CANCEL: u16 = 0x200E;
pub const LE_CONNECTION_UPDATE: u16 = 0x2013;
pub const LE_START_ENCRYPTION: u16 = 0x2019;
pub const LE_NO_LONG_TERM_KEY: u16 = 0x201B;

/// Why a link is ended, or a call refused.
pub const AUTHENTICATION_FAILED: u8 = 0x05;
pub const NO_SUCH_KEY: u8 = 0x06;
pub const REFUSED_ADDRESS: u8 = 0x0F;
pub const USER_ENDED: u8 = 0x13;
pub const PAIRING_NOT_ALLOWED: u8 = 0x18;

pub fn command(opcode: u16, parts: &[&[u8]]) -> Command {
    let len = parts.iter().map(|p| p.len()).sum::<usize>() as u8;
    let mut c = Command::of(&[&opcode.to_le_bytes(), &[len]]);
    parts.iter().for_each(|p| c.put(p));
    c
}

/// Packets put together from what the endpoint gives: `N` is the room for
/// the longest, `ACL` whether they are data or events.
pub struct Joiner<const N: usize, const ACL: bool> {
    b: [u8; N],
    n: usize,
}

impl<const N: usize, const ACL: bool> Joiner<N, ACL> {
    pub const fn new() -> Self {
        Joiner { b: [0; N], n: 0 }
    }

    /// The bytes of the packet there now, once its length came.
    fn whole(&self) -> Option<usize> {
        if ACL {
            (self.n >= 4).then(|| 4 + le16(&self.b, 2).unwrap_or(0) as usize)
        } else {
            (self.n >= 2).then(|| 2 + self.b[1] as usize)
        }
    }

    /// One more packet of the endpoint: calls `f` with each whole one. False
    /// if one is longer than any the adapter may send: where the next starts
    /// is not known then.
    pub fn add(&mut self, mut data: &[u8], mut f: impl FnMut(&[u8])) -> bool {
        while !data.is_empty() {
            let need = self.whole().unwrap_or(if ACL { 4 } else { 2 });
            if need > N {
                self.n = 0;
                return false;
            }
            let k = (need - self.n).min(data.len());
            self.b[self.n..self.n + k].copy_from_slice(&data[..k]);
            self.n += k;
            data = &data[k..];
            if self.whole() == Some(self.n) {
                f(&self.b[..self.n]);
                self.n = 0;
            }
        }
        true
    }
}

impl<const N: usize, const ACL: bool> Default for Joiner<N, ACL> {
    fn default() -> Self {
        Self::new()
    }
}

/// A name over the radio as the screen may show it: nothing that moves the
/// cursor or turns the text round.
pub fn name(b: &[u8]) -> Name {
    let b = &b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())];
    let mut out = Packet::<{ crate::settings::NAME_MAX }>::default();
    for chunk in b.utf8_chunks() {
        for c in chunk.valid().chars().chain((!chunk.invalid().is_empty()).then_some('?')) {
            let c = if matches!(c, ' '..='~' | '\u{A1}'..='\u{FF}') { c } else { '?' };
            let mut t = [0; 4];
            let t = c.encode_utf8(&mut t).as_bytes();
            if out.len() + t.len() > crate::settings::NAME_MAX {
                return Name::new(core::str::from_utf8(&out).unwrap_or(""));
            }
            out.put(t);
        }
    }
    Name::new(core::str::from_utf8(&out).unwrap_or("").trim())
}

/// What a device tells to all who listen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Told {
    pub addr: Addr,
    pub class: Option<Class>,
    /// Empty if it did not say it.
    pub name: Name,
    pub strength: i8,
    /// It can be connected to.
    pub open: bool,
}

/// What the 3 bytes of a classic device's class say (Assigned Numbers, 2.8).
pub fn class(c: [u8; 3]) -> Option<Class> {
    match (c[1] & 0x1F, c[0] >> 6) {
        (5, 1 | 3) => Some(Class::Keyboard),
        (5, 2) => Some(Class::Mouse),
        (5, _) => Some(Class::Input),
        // Headsets, speakers, headphones, cars: not what only films or records.
        (4, _) if matches!(c[0] >> 2, 0..=2 | 5..=8 | 10) => Some(Class::Audio),
        _ => None,
    }
}

/// The data a device tells of itself: (length, type, value) each.
fn fields(mut b: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    core::iter::from_fn(move || {
        let n = *b.first()? as usize;
        let field = b.get(1..1 + n).filter(|f| !f.is_empty())?;
        b = &b[1 + n..];
        Some((field[0], &field[1..]))
    })
}

fn read(data: &[u8], told: &mut Told) {
    let mut hid = false;
    for (kind, v) in fields(data) {
        match kind {
            // Services: the human interface one.
            2 | 3 => hid |= v.chunks_exact(2).any(|u| u == [0x12, 0x18]),
            8 | 9 => told.name = name(v),
            // Its appearance.
            0x19 => match le16(v, 0) {
                Some(0x03C1) => told.class = Some(Class::Keyboard),
                Some(0x03C2) => told.class = Some(Class::Mouse),
                Some(0x03C0..=0x03FF) => told.class = Some(Class::Input),
                _ => {}
            },
            _ => {}
        }
    }
    if hid && told.class.is_none() {
        told.class = Some(Class::Input);
    }
}

/// The devices in an advertising report (`b`: after its subevent code).
pub fn advertised(b: &[u8], mut f: impl FnMut(Told)) {
    let mut b = b.get(1..).unwrap_or(&[]);
    while b.len() >= 10 {
        let n = b[8] as usize;
        let Some(data) = b.get(9..9 + n).filter(|_| b.len() > 9 + n) else { return };
        let bytes = [b[2], b[3], b[4], b[5], b[6], b[7]];
        let addr = Addr { kind: if b[1] & 1 == 0 { Kind::Public } else { Kind::Random }, bytes };
        // 0: open to all; 1: to this PC; 4: more of what it says.
        let mut told = Told { addr, class: None, name: Name::EMPTY, strength: b[9 + n] as i8, open: b[0] < 2 };
        read(data, &mut told);
        if b[1] < 2 {
            f(told);
        }
        b = &b[10 + n..];
    }
}

/// The device in one of the three events that answer an inquiry.
pub fn found(event: u8, b: &[u8]) -> Option<Told> {
    let bytes = super::bytes(b, 1)?;
    let at = if event == 0x02 { 10 } else { 9 };
    let class = class(super::bytes(b, at)?);
    let strength = if event == 0x02 { -100 } else { *b.get(14)? as i8 };
    let mut told = Told { addr: Addr { kind: Kind::Classic, bytes }, class, name: Name::EMPTY, strength, open: true };
    if event == 0x2F {
        read(b.get(15..)?, &mut told);
    }
    Some(Told { class, ..told })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packets_are_put_together() {
        let mut j = Joiner::<16, false>::new();
        let mut got: Vec<Vec<u8>> = vec![];
        for part in [&[0x0E][..], &[4, 1, 3], &[0x0C, 0, 0x0F, 0], &[], &[0x10, 1, 9]] {
            assert!(j.add(part, |p| got.push(p.to_vec())));
        }
        assert_eq!(got, [&[0x0E, 4, 1, 3, 0x0C, 0][..], &[0x0F, 0], &[0x10, 1, 9]]);
        assert!(!j.add(&[1, 200, 1, 1], |_| panic!()));
        let mut j = Joiner::<16, true>::new();
        let mut got = 0;
        assert!(j.add(&[1, 0x20, 3, 0, 7, 7], |_| panic!()));
        assert!(j.add(&[7, 1], |p| got = p.len()));
        assert_eq!(got, 7);
        assert!(!j.add(&[0x20, 0xFF, 0xFF, 1], |_| panic!()));
    }

    #[test]
    fn names_are_made_safe() {
        assert_eq!(name(b"Kbd\x1b[2J\n\0rest").as_str(), "Kbd?[2J?");
        assert_eq!(name("caf\u{e9} \u{202E}x".as_bytes()).as_str(), "caf\u{e9} ?x");
        assert_eq!(name(&[0xFF, 0xFE, b'a']).as_str(), "??a");
        assert_eq!(name("\u{e9}".repeat(100).as_bytes()).as_str().chars().count(), 20);
    }

    #[test]
    fn what_devices_say() {
        let mut all = vec![];
        let mut b = vec![1, 0, 1, 1, 2, 3, 4, 5, 0xC6, 13, 2, 1, 6, 3, 3, 0x12, 0x18, 5, 9, b'K', b'e', b'y', b's', 0xC8];
        advertised(&b, |t| all.push(t));
        // The name's field says 5 but holds "Keys" whole.
        assert_eq!((all[0].class, all[0].name.as_str(), all[0].strength, all[0].open), (Some(Class::Input), "Keys", -56, true));
        assert_eq!(all[0].addr.to_string(), "C6:05:04:03:02:01");
        assert!(all[0].addr.is_identity() && !all[0].addr.is_resolvable());
        // Cut anywhere, it is no device or the same one: never a panic.
        for n in 0..b.len() {
            advertised(&b[..n], |_| panic!());
        }
        b[9] = 200;
        advertised(&b, |_| panic!());
        let mut e = vec![1, 1, 2, 3, 4, 5, 6, 0, 0, 0x40, 0x25, 0, 0, 0, 0xB0];
        assert_eq!(found(0x22, &e).unwrap().class, Some(Class::Keyboard));
        e.extend([4, 9, b'K', b'b', b'd', 0, 0]);
        assert_eq!(found(0x2F, &e).unwrap().name.as_str(), "Kbd");
        for n in 0..15 {
            assert_eq!(found(0x2F, &e[..n]), None);
        }
    }
}
