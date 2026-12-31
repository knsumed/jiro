//! 802.11 frames (IEEE 802.11-2020, chapter 9): their headers, the elements
//! management frames are made of, and what a beacon says of its network.
//! All of it is what anybody nearby sends: each length is checked.

use super::{Mac, Name, Security};

/// The longest frame, without its checksum: an A-MSDU of 3839 bytes with its
/// header and what CCMP adds.
pub const MAX: usize = 3839 + 30 + 16;

/// Types with their subtypes, as in the first byte.
pub const ASSOC_REQUEST: u8 = 0x00;
pub const ASSOC_ANSWER: u8 = 0x10;
pub const PROBE_REQUEST: u8 = 0x40;
pub const PROBE_ANSWER: u8 = 0x50;
pub const BEACON: u8 = 0x80;
pub const DISASSOC: u8 = 0xA0;
pub const AUTH: u8 = 0xB0;
pub const DEAUTH: u8 = 0xC0;
pub const ACTION: u8 = 0xD0;
pub const DATA: u8 = 0x08;
pub const NULL: u8 = 0x48;
pub const QOS_DATA: u8 = 0x88;
/// A control frame: what is before this number does not come again.
pub const BAR: u8 = 0x84;

/// Bits of the second byte.
pub const TO_DS: u8 = 1;
pub const FROM_DS: u8 = 2;
pub const MORE: u8 = 4;
pub const SLEEP: u8 = 0x10;
pub const PROTECTED: u8 = 0x40;
const ORDER: u8 = 0x80;

/// Elements.
pub const E_SSID: u8 = 0;
pub const E_RATES: u8 = 1;
const E_CHANNEL: u8 = 3;
pub const E_RSN: u8 = 48;
pub const E_MORE_RATES: u8 = 50;
pub const E_HT: u8 = 45;
const E_HT_NOW: u8 = 61;
pub const E_VHT: u8 = 191;
const E_VHT_NOW: u8 = 192;
pub const E_TIMEOUT: u8 = 56;
pub const E_RSNX: u8 = 244;
pub const E_VENDOR: u8 = 221;
pub const E_EXTENDED: u8 = 255;
/// Extended elements: a token for WPA3.
pub const X_TOKEN: u8 = 93;

/// "Hash-to-element is known", in the RSNX element.
pub const RSNX_H2E: u8 = 0x20;

/// The head of a data or management frame.
#[derive(Clone, Copy, Debug)]
pub struct Head {
    /// Type and subtype, then the flags.
    pub kind: u8,
    pub flags: u8,
    pub to: Mac,
    pub from: Mac,
    pub third: Mac,
    pub seq: u16,
    pub fragment: u8,
    /// QoS control, for the data frames that have it.
    pub qos: Option<u16>,
    pub len: usize,
}

fn mac(b: &[u8]) -> Option<Mac> {
    b.get(..6)?.try_into().ok()
}

pub fn is_group(m: &Mac) -> bool {
    m[0] & 1 != 0
}

impl Head {
    /// None for a frame of another version or type, one too short, or one
    /// passed on between access points (four addresses).
    pub fn parse(f: &[u8]) -> Option<Head> {
        let (kind, flags) = (*f.first()?, *f.get(1)?);
        let data = kind & 0x0F == 8;
        if kind & 0x0F != 0 && !data || f.len() < 24 || flags & (TO_DS | FROM_DS) == TO_DS | FROM_DS {
            return None;
        }
        let mut len = 24;
        let mut qos = None;
        if data && kind & 0x80 != 0 {
            qos = Some(u16::from_le_bytes([*f.get(24)?, *f.get(25)?]));
            len = 26;
        }
        if flags & ORDER != 0 && (!data || qos.is_some()) {
            len += 4;
        }
        let seq = u16::from_le_bytes([f[22], f[23]]);
        (f.len() >= len).then_some(Head {
            kind,
            flags,
            to: mac(&f[4..])?,
            from: mac(&f[10..])?,
            third: mac(&f[16..])?,
            seq: seq >> 4,
            fragment: (seq & 0xF) as u8,
            qos,
            len,
        })
    }

    pub fn is_data(&self) -> bool {
        self.kind & 0x0F == 8
    }
}

/// Writes frames into a buffer; what does not fit marks it as too full, and
/// the frame is then not sent.
pub struct Writer<'a> {
    pub buf: &'a mut [u8],
    pub len: usize,
    pub full: bool,
}

impl<'a> Writer<'a> {
    /// A frame for `to` in the network of access point `third`.
    pub fn new(buf: &'a mut [u8], kind: u8, flags: u8, to: &Mac, from: &Mac, third: &Mac, seq: u16) -> Writer<'a> {
        let mut w = Writer { buf, len: 0, full: false };
        w.put(&[kind, flags, 0, 0]);
        w.put(to).put(from).put(third).put(&(seq << 4).to_le_bytes());
        w
    }

    pub fn put(&mut self, b: &[u8]) -> &mut Self {
        match self.buf.get_mut(self.len..self.len + b.len()) {
            Some(to) => {
                to.copy_from_slice(b);
                self.len += b.len();
            }
            None => self.full = true,
        }
        self
    }

    pub fn element(&mut self, id: u8, body: &[u8]) -> &mut Self {
        self.full |= body.len() > 255;
        self.put(&[id, body.len() as u8]).put(body)
    }
}

/// The elements in `b`: id and body. They end at the first that is cut.
pub fn elements(mut b: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    core::iter::from_fn(move || {
        let (id, len) = (*b.first()?, *b.get(1)? as usize);
        let body = b.get(2..2 + len)?;
        b = &b[2 + len..];
        Some((id, body))
    })
}

pub fn element(b: &[u8], id: u8) -> Option<&[u8]> {
    elements(b).find(|e| e.0 == id).map(|e| e.1)
}

/// Cipher and key suites are numbers of the standard's own maker number.
const SUITE: [u8; 3] = [0x00, 0x0F, 0xAC];
const CCMP: u8 = 4;
const BIP: u8 = 6;
pub const PSK: u8 = 2;
pub const PSK_SHA256: u8 = 6;
pub const SAE: u8 = 8;
/// Bits of the RSN capabilities.
const PMF_NEEDED: u16 = 1 << 6;
const PMF_CAPABLE: u16 = 1 << 7;

/// What the RSN element of an access point says.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rsn {
    /// CCMP for the group's frames, and for a station's.
    pub ccmp: bool,
    pub psk: bool,
    pub psk_sha256: bool,
    pub sae: bool,
    /// Management frames can be, and have to be, protected.
    pub pmf: bool,
    pub pmf_needed: bool,
}

impl Rsn {
    /// None if it is not one. What is missing at its end has its usual value.
    pub fn parse(b: &[u8]) -> Option<Rsn> {
        if b.get(..2)? != [1, 0] {
            return None;
        }
        let mut at = 2;
        let mut take = |n: usize| {
            let part = b.get(at..at + n);
            at += n;
            part
        };
        let is = |s: &[u8], n: u8| s[..3] == SUITE && s[3] == n;
        let mut r = Rsn::default();
        r.ccmp = is(take(4)?, CCMP);
        let n = u16::from_le_bytes(take(2)?.try_into().ok()?) as usize;
        let mut pair = false;
        for _ in 0..n.min(60) {
            pair |= is(take(4)?, CCMP);
        }
        r.ccmp &= pair;
        let n = u16::from_le_bytes(take(2)?.try_into().ok()?) as usize;
        for _ in 0..n.min(60) {
            let s = take(4)?;
            r.psk |= is(s, PSK);
            r.psk_sha256 |= is(s, PSK_SHA256);
            r.sae |= is(s, SAE);
        }
        let Some(caps) = take(2) else { return Some(r) };
        let caps = u16::from_le_bytes([caps[0], caps[1]]);
        r.pmf = caps & PMF_CAPABLE != 0;
        r.pmf_needed = caps & PMF_NEEDED != 0;
        let keys = take(2).map_or(0, |n| u16::from_le_bytes([n[0], n[1]]) as usize);
        let _ = take(16 * keys.min(16));
        // Another cipher for group management frames than the usual one.
        if r.pmf && take(4).is_some_and(|s| !is(s, BIP)) {
            r.pmf = false;
            r.ccmp &= !r.pmf_needed;
        }
        Some(r)
    }

    /// The element a station answers with, of `RSN_LEN` bytes with its head:
    /// CCMP, one kind of key, and protected management frames.
    pub fn choose(akm: u8, pmf: bool, out: &mut [u8; RSN_LEN]) -> usize {
        let caps = if pmf { PMF_CAPABLE | if akm == SAE { PMF_NEEDED } else { 0 } } else { 0 };
        let mut w = Writer { buf: out, len: 0, full: false };
        w.put(&[E_RSN, if pmf { 26 } else { 20 }, 1, 0]).put(&SUITE).put(&[CCMP, 1, 0]).put(&SUITE).put(&[CCMP, 1, 0]).put(&SUITE).put(&[akm]);
        w.put(&caps.to_le_bytes());
        if pmf {
            w.put(&[0, 0]).put(&SUITE).put(&[BIP]);
        }
        w.len
    }
}

pub const RSN_LEN: usize = 28;

/// A copy of an element, to compare with later.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Kept {
    pub len: u8,
    pub b: [u8; 62],
}

impl Kept {
    pub const NONE: Kept = Kept { len: 0, b: [0; 62] };

    /// None if it is longer than any known one.
    fn new(e: Option<&[u8]>) -> Option<Kept> {
        let e = e.unwrap_or(&[]);
        let mut k = Kept::NONE;
        k.b.get_mut(..e.len())?.copy_from_slice(e);
        k.len = e.len() as u8;
        Some(k)
    }

    pub fn get(&self) -> &[u8] {
        &self.b[..self.len as usize]
    }
}

/// An access point, as its beacons and answers say.
#[derive(Clone, Copy, Debug)]
pub struct Bss {
    pub bssid: Mac,
    /// Empty for a network that hides its name.
    pub name: Name,
    pub channel: u8,
    /// In dBm.
    pub signal: i8,
    /// When it was last heard (ms).
    pub seen: u64,
    pub security: Security,
    pub rsn: Rsn,
    pub rsn_raw: Kept,
    pub rsnx_raw: Kept,
    /// In units of 500 kb/s, with the "basic" bit, 0x80, on
    /// those all its stations have to know.
    pub rates: Rates,
    pub ht: bool,
    /// How wide its channel is, in MHz (20, 40 or 80), and whether it has
    /// 802.11ac there.
    pub wide: u8,
    pub vht: bool,
    pub qos: bool,
    pub short_slot: bool,
    pub short_preamble: bool,
    /// Beacon interval, in units of 1024 us.
    pub interval: u16,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rates {
    pub len: u8,
    pub r: [u8; 12],
}

/// Channels above it are of 5 GHz.
pub const LAST_2GHZ: u8 = 14;
/// 1 to 54 Mb/s: all that 2.4 GHz has, before 802.11n. 5 GHz has those from
/// the fifth on.
pub const ALL_RATES: [u8; 12] = [2, 4, 11, 22, 12, 18, 24, 36, 48, 72, 96, 108];

/// The middle of the channel of `mhz` (40 or 80) that `channel` is a part of.
/// They have fixed places in 5 GHz; in 2.4 GHz they would take most of it.
pub fn middle(channel: u8, mhz: u8) -> Option<u8> {
    let from = match channel {
        36..=64 | 100..=144 => 36,
        149..=177 => 149,
        _ => return None,
    };
    let (at, all) = (channel - from, mhz / 5);
    (at % 4 == 0).then(|| from + at / all * all + all / 2 - 2)
}

/// How wide the access point's channel is, and whether it speaks 802.11ac:
/// what it says has to be a channel there is.
fn width(list: &[u8], on: u8) -> (u8, bool) {
    let (Some(ht), Some(now), Some(half)) = (element(list, E_HT), element(list, E_HT_NOW), middle(on, 40)) else { return (20, false) };
    // It has 40 MHz, uses them, and the other half lies above or below.
    let side = if half > on { 1 } else { 3 };
    if ht[0] & 2 == 0 || now.get(1).is_none_or(|n| n & 7 != side | 4) {
        return (20, false);
    }
    let vht = element(list, E_VHT).is_some_and(|v| v.len() == 12 && v[4] & 3 != 3);
    let whole = match element(list, E_VHT_NOW) {
        Some(&[1 | 3, at, ..]) => Some(at) == middle(on, 80),
        // 160 MHz, as they were told of at first: 80 of them.
        Some(&[2, at, ..]) => middle(on, 80).is_some_and(|m| m.abs_diff(at) == 8),
        _ => false,
    };
    (if vht && whole { 80 } else { 40 }, vht)
}

impl Bss {
    /// A beacon or a probe answer, heard on `channel`. None if it is not the
    /// beacon of an access point jinxed could tell the user of.
    pub fn parse(head: &Head, body: &[u8], channel: u8, signal: i8, now: u64) -> Option<Bss> {
        let caps = u16::from_le_bytes(body.get(10..12)?.try_into().ok()?);
        // An access point (ESS), not a computer's own network (IBSS).
        if !matches!(head.kind, BEACON | PROBE_ANSWER) || caps & 3 != 1 || is_group(&head.third) || head.from != head.third {
            return None;
        }
        let list = &body[12..];
        let ssid = element(list, E_SSID)?;
        let on = element(list, E_CHANNEL).or(element(list, E_HT_NOW)).and_then(|c| c.first().copied()).unwrap_or(channel);
        let high = channel > LAST_2GHZ;
        if !if high { (36..=177).contains(&on) } else { (1..=13).contains(&on) } {
            return None;
        }
        let name = if ssid.iter().all(|&c| c == 0) { Name::EMPTY } else { Name::new(ssid)? };
        let raw = element(list, E_RSN);
        let rsn = raw.and_then(Rsn::parse);
        let wpa1 = elements(list).any(|(id, b)| id == E_VENDOR && b.starts_with(&[0x00, 0x50, 0xF2, 1]));
        let kept = (Kept::new(raw), Kept::new(element(list, E_RSNX)));
        let security = match (rsn, kept) {
            (Some(r), (Some(_), Some(_))) if r.ccmp && r.sae && r.pmf && !r.psk && !r.psk_sha256 => Security::Wpa3,
            (Some(r), (Some(_), Some(_))) if r.ccmp && r.sae && r.pmf => Security::Wpa2Wpa3,
            (Some(r), (Some(_), Some(_))) if r.ccmp && (r.psk && !r.pmf_needed || r.psk_sha256 && r.pmf || r.psk && r.pmf) => Security::Wpa2,
            (None, _) if caps & 0x10 == 0 && !wpa1 && raw.is_none() => Security::Open,
            _ => Security::Other,
        };
        let mut rates = Rates::default();
        for r in elements(list).filter(|e| matches!(e.0, E_RATES | E_MORE_RATES)).flat_map(|e| e.1) {
            let plain = r & 0x7F;
            if ALL_RATES[if high { 4 } else { 0 }..].contains(&plain) && !rates.r.iter().any(|o| o & 0x7F == plain) {
                rates.r[rates.len as usize] = *r;
                rates.len += 1;
            }
        }
        if rates.len == 0 {
            return None;
        }
        // 802.11n only goes with CCMP, or no protection.
        let ht = element(list, E_HT).is_some_and(|h| h.len() >= 26 && h[3] != 0);
        let (wide, vht) = if ht { width(list, on) } else { (20, false) };
        let wmm = elements(list).any(|(id, b)| id == E_VENDOR && b.starts_with(&[0x00, 0x50, 0xF2, 2]) && b.len() >= 7);
        Some(Bss {
            bssid: head.third,
            name,
            channel: on,
            signal,
            seen: now,
            security,
            rsn: rsn.unwrap_or_default(),
            rsn_raw: kept.0.unwrap_or(Kept::NONE),
            rsnx_raw: kept.1.unwrap_or(Kept::NONE),
            rates,
            ht: ht && wmm,
            wide: if wmm { wide } else { 20 },
            vht: vht && wmm,
            qos: wmm,
            short_slot: caps & 1 << 10 != 0,
            short_preamble: caps & 1 << 5 != 0,
            interval: u16::from_le_bytes([body[8], body[9]]),
        })
    }

    pub fn hash_to_element(&self) -> bool {
        self.rsnx_raw.get().first().is_some_and(|b| b & RSNX_H2E != 0)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub const AP: Mac = [2, 0, 0, 0, 0, 1];

    pub fn beacon(caps: u16, list: &[(u8, &[u8])]) -> Vec<u8> {
        let mut buf = vec![0; 600];
        let mut w = Writer::new(&mut buf, BEACON, 0, &[0xFF; 6], &AP, &AP, 5);
        w.put(&[0; 8]).put(&[100, 0]).put(&caps.to_le_bytes());
        for (id, b) in list {
            w.element(*id, b);
        }
        assert!(!w.full);
        let n = w.len;
        buf.truncate(n);
        buf
    }

    fn read(f: &[u8]) -> Option<Bss> {
        let h = Head::parse(f)?;
        Bss::parse(&h, &f[h.len..], 6, -40, 1000)
    }

    pub const RSN_WPA2: &[u8] = &[1, 0, 0, 0xF, 0xAC, 4, 1, 0, 0, 0xF, 0xAC, 4, 1, 0, 0, 0xF, 0xAC, 2, 0, 0];
    pub const RSN_WPA3: &[u8] = &[1, 0, 0, 0xF, 0xAC, 4, 1, 0, 0, 0xF, 0xAC, 4, 1, 0, 0, 0xF, 0xAC, 8, 0xC0, 0, 0, 0, 0, 0xF, 0xAC, 6];

    #[test]
    fn networks_by_their_beacons() {
        let rates: (u8, &[u8]) = (E_RATES, &[0x82, 0x84, 0x8B, 0x96, 12, 18, 24, 36]);
        let b = read(&beacon(0x11, &[(E_SSID, b"home"), rates, (E_CHANNEL, &[11]), (E_RSN, RSN_WPA2)])).unwrap();
        assert_eq!((b.name.get(), b.channel, b.security, b.rates.len), (&b"home"[..], 11, Security::Wpa2, 8));
        assert_eq!(b.rates.r[..8], [0x82, 0x84, 0x8B, 0x96, 12, 18, 24, 36], "the basic ones stay marked");
        assert_eq!(b.rsn_raw.get(), RSN_WPA2);
        let b = read(&beacon(0x11, &[(E_SSID, b"home"), rates, (E_RSN, RSN_WPA3), (E_RSNX, &[0x20])])).unwrap();
        assert_eq!((b.security, b.channel, b.hash_to_element()), (Security::Wpa3, 6, true));
        // 5 GHz: no 802.11b, and no number out of its range.
        let f = beacon(0x11, &[(E_SSID, b"home"), rates, (E_RSN, RSN_WPA2)]);
        let on = |c| Bss::parse(&Head::parse(&f).unwrap(), &f[24..], c, -50, 0);
        assert!(on(36).is_some_and(|b| (b.channel, b.rates.len) == (36, 4)) && on(200).is_none());
        let b = read(&beacon(0x01, &[(E_SSID, &[0; 5]), rates])).unwrap();
        assert_eq!((b.name.get(), b.security), (&b""[..], Security::Open));
        // WEP, WPA of 2003, a company's network (802.1X), TKIP, and a cut element.
        for list in [
            &[rates][..],
            &[rates, (E_VENDOR, &[0, 0x50, 0xF2, 1, 1, 0])],
            &[rates, (E_RSN, &[1, 0, 0, 0xF, 0xAC, 4, 1, 0, 0, 0xF, 0xAC, 4, 1, 0, 0, 0xF, 0xAC, 1, 0, 0])],
            &[rates, (E_RSN, &[1, 0, 0, 0xF, 0xAC, 2, 1, 0, 0, 0xF, 0xAC, 4, 1, 0, 0, 0xF, 0xAC, 2, 0, 0])],
            &[rates, (E_RSN, &[1, 0, 0, 0xF, 0xAC, 4, 0xFF, 0xFF, 0, 0xF])],
        ] {
            let mut l = vec![(E_SSID, &b"x"[..])];
            l.extend(list);
            assert_eq!(read(&beacon(0x11, &l)).unwrap().security, Security::Other);
        }
        assert!(read(&beacon(0x02, &[(E_SSID, b"adhoc"), rates])).is_none());
        assert!(read(&beacon(0x01, &[(E_SSID, &[b'a'; 33]), rates])).is_none(), "a name too long");
        assert!(read(&beacon(0x01, &[(E_SSID, b"x"), rates, (E_CHANNEL, &[200])])).is_none());
        // Cut anywhere, it is refused or read, never past its end.
        let whole = beacon(0x11, &[(E_SSID, b"home"), rates, (E_HT, &[0xFF; 26]), (E_RSN, RSN_WPA3), (E_RSNX, &[0x20])]);
        for n in 0..whole.len() {
            let _ = read(&whole[..n]);
            let mut f = whole.clone();
            f[n] ^= 0xFF;
            let _ = read(&f);
        }
    }

    #[test]
    fn channels_with_their_neighbours() {
        let all = |mhz| [36, 40, 44, 48, 64, 100, 144, 149, 161, 165].map(|c| middle(c, mhz).unwrap());
        assert_eq!(all(40), [38, 38, 46, 46, 62, 102, 142, 151, 159, 167]);
        assert_eq!(all(80), [42, 42, 42, 42, 58, 106, 138, 155, 155, 171]);
        assert_eq!([0, 1, 14, 35, 38, 68, 98, 148, 178, 255].map(|c| middle(c, 80)), [None; 10]);
        let ht = [&[0x6E, 0, 0x1B, 0xFF, 0xFF][..], &[0; 21]].concat();
        let vht = [0x20, 0, 0, 0, 0xFA, 0xFF, 0, 0, 0xFA, 0xFF, 0, 0];
        let wmm: (u8, &[u8]) = (E_VENDOR, &[0, 0x50, 0xF2, 2, 1, 1, 0]);
        let wide = |on: u8, side: u8, now: &[u8]| {
            let f = beacon(1, &[(E_SSID, b"x"), (E_RATES, &[12]), (E_HT, &ht), (E_HT_NOW, &[on, side, 0]), (E_VHT, &vht), (E_VHT_NOW, now), wmm]);
            let b = Bss::parse(&Head::parse(&f).unwrap(), &f[24..], on, -50, 0).unwrap();
            (b.wide, b.vht)
        };
        assert_eq!(wide(36, 5, &[1, 42, 0, 0, 0]), (80, true));
        assert_eq!(wide(48, 7, &[1, 42, 50, 0, 0]), (80, true), "160 MHz, of which 80");
        assert_eq!(wide(52, 5, &[2, 50, 0, 0, 0]), (80, true));
        assert_eq!(wide(36, 5, &[0, 0, 0, 0, 0]), (40, true));
        // Channels there are not, or that do not go together.
        assert_eq!(wide(36, 5, &[1, 58, 0, 0, 0]), (40, true));
        assert_eq!(wide(36, 7, &[1, 42, 0, 0, 0]), (20, false));
        assert_eq!(wide(36, 1, &[1, 42, 0, 0, 0]), (20, false), "it uses 20 MHz now");
        assert_eq!(wide(6, 5, &[1, 42, 0, 0, 0]), (20, false));
    }

    #[test]
    fn what_is_answered_is_what_the_standard_says() {
        let mut out = [0; RSN_LEN];
        assert_eq!(Rsn::choose(PSK, false, &mut out), 22);
        assert_eq!(out[2..22], *RSN_WPA2);
        assert_eq!(Rsn::choose(SAE, true, &mut out), 28);
        assert_eq!(out[2..28], *RSN_WPA3);
    }

    #[test]
    fn heads() {
        let mut f = vec![QOS_DATA, FROM_DS, 0, 0];
        f.extend([1; 6]);
        f.extend([2; 6]);
        f.extend([3; 6]);
        f.extend([0x23, 0x01, 0x85, 0, 9]);
        let h = Head::parse(&f).unwrap();
        assert_eq!((h.seq, h.fragment, h.qos, h.len), (0x12, 3, Some(0x85), 26));
        assert!(Head::parse(&f[..25]).is_none());
        f[1] = TO_DS | FROM_DS;
        assert!(Head::parse(&f).is_none(), "four addresses");
        f[1] = FROM_DS | ORDER;
        assert!(Head::parse(&f).is_none(), "its HT control is cut");
        f[0] = 0xD4;
        assert!(Head::parse(&f).is_none(), "an acknowledgement");
    }
}
