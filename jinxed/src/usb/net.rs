//! Network devices on USB: a phone that shares its connection (RNDIS on
//! Android, NCM on newer ones) and USB Ethernet adapters (CDC ECM or NCM, or
//! their maker's own way: `adapter`). Realtek's of a version that is not
//! known there have a second configuration that is CDC, which `find_net` in
//! the bin takes: their own program then starts the PHY, and follows the
//! cable.
//! What a configuration descriptor says of them, RNDIS's messages, and how
//! frames are wrapped in bulk transfers; the transfers are in the bin.

use crate::net::Mac;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// One frame a transfer, as it is.
    Ecm,
    /// Frames in a block with a table of where they are.
    Ncm,
    /// Microsoft's: each frame after a header of 44 bytes.
    Rndis,
    /// ASIX's of 100 megabit: each frame after 4 bytes, one stream over all
    /// transfers.
    Ax772,
    /// ASIX's of a gigabit: frames, then a header for each.
    Ax179,
    /// Each frame after 24 bytes, several in a transfer or over two.
    Realtek,
    /// Each frame after 4 bytes; those sent, after 8.
    Smsc,
    /// Frames as they are; those that come, with a byte after them that
    /// says how they came.
    MosChip,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Ecm => "USB (ECM)",
            Kind::Ncm => "USB (NCM)",
            Kind::Rndis => "USB (RNDIS)",
            Kind::Ax772 => "USB (AX88772)",
            Kind::Ax179 => "USB (AX88179)",
            Kind::Realtek => "USB (RTL815x)",
            Kind::Smsc => "USB (LAN95xx)",
            Kind::MosChip => "USB (MCS7830)",
        }
    }
}

/// A network device in a configuration: the configuration's value, its
/// control interface, its data interface and the setting of it with the
/// endpoints (number, packet size), and the string with its address (0:
/// none).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Found {
    pub kind: Kind,
    pub config: u8,
    pub control: u8,
    pub data: u8,
    pub setting: u8,
    pub mac: u8,
    pub bulk_in: (u8, u32),
    pub bulk_out: (u8, u32),
}

/// The first network device jinxed knows in configuration descriptor `desc`.
pub fn find(desc: &[u8]) -> Option<Found> {
    if desc.len() < 9 || desc[1] != 2 {
        return None;
    }
    let total = (desc[2] as usize | (desc[3] as usize) << 8).min(desc.len());
    let (mut control, mut mac) = (None, 0);
    // The data interface being read, with its endpoints.
    let mut data: Option<(u8, u8)> = None;
    let (mut into, mut out) = (None, None);
    let mut at = 0;
    while at + 2 <= total {
        let len = desc[at] as usize;
        if len < 2 || at + len > total {
            break;
        }
        let d = &desc[at..at + len];
        match d[1] {
            4 if len >= 9 => {
                (into, out, data) = (None, None, None);
                match (d[5], d[6], d[7]) {
                    (2, 6, _) => (control, mac) = (Some((Kind::Ecm, d[2])), 0),
                    (2, 0x0D, _) => (control, mac) = (Some((Kind::Ncm, d[2])), 0),
                    (2, 2, 0xFF) | (0xE0, 1, 3) | (0xEF, 4, 1) => (control, mac) = (Some((Kind::Rndis, d[2])), 0),
                    (0x0A, _, _) if control.is_some() => data = Some((d[2], d[3])),
                    _ => control = None,
                }
            }
            // The Ethernet descriptor of CDC.
            0x24 if len >= 4 && d[2] == 0x0F => mac = d[3],
            5 if len >= 7 && d[3] & 3 == 2 && d[2] & 0xF != 0 => {
                let e = (d[2] & 0xF, (d[4] as u32 | (d[5] as u32) << 8) & 0x7FF);
                if e.1 > 0 {
                    if d[2] & 0x80 != 0 { into = into.or(Some(e)) } else { out = out.or(Some(e)) }
                }
            }
            _ => {}
        }
        if let (Some((kind, control)), Some((data, setting)), Some(bulk_in), Some(bulk_out)) = (control, data, into, out) {
            return Some(Found { kind, config: desc[5], control, data, setting, mac, bulk_in, bulk_out });
        }
        at += len;
    }
    None
}

/// An address a card may have.
pub fn good(m: Mac) -> Option<Mac> {
    (m != [0; 6] && m[0] & 1 == 0).then_some(m)
}

/// The address in string descriptor `d`: 12 hex digits in UTF-16.
pub fn mac(d: &[u8]) -> Option<Mac> {
    if d.len() < 26 || d[0] < 26 || d[1] != 3 {
        return None;
    }
    let mut m = [0; 6];
    for (i, c) in d[2..26].chunks(2).enumerate() {
        let v = (c[0] as char).to_digit(16).filter(|_| c[1] == 0)?;
        m[i / 2] = m[i / 2] << 4 | v as u8;
    }
    good(m)
}

/// Bytes in one transfer, either way: a frame and what goes with it.
pub const BUF: usize = 2048;
/// The same of adapters that gather frames.
pub const BIG: usize = 2 * BUF;

/// What came of a frame whose rest is in the next transfer.
pub struct Carry {
    b: [u8; BUF + 4],
    have: usize,
}

impl Carry {
    pub const fn new() -> Carry {
        Carry { b: [0; BUF + 4], have: 0 }
    }

    /// The frames of ASIX's stream: a length, the same upside down, then
    /// the frame, of an even length.
    fn stream(&mut self, b: &[u8], f: &mut dyn FnMut(Option<&[u8]>)) {
        for &v in b {
            self.b[self.have] = v;
            self.have += 1;
            if self.have < 4 {
                continue;
            }
            let [len, not] = [0, 2].map(|i| u16::from_le_bytes([self.b[i], self.b[i + 1]]) as usize & 0x7FF);
            if len ^ not != 0x7FF {
                // Not a header: the next transfer may start with one.
                self.have = 0;
                return;
            }
            if self.have == 4 + len + len % 2 {
                self.have = 0;
                f(self.b.get(4..4 + len));
            }
        }
    }

    /// The frames of a transfer of Realtek's: 24 bytes that begin with the
    /// length, the frame and its CRC, then up to 7 bytes. One that does not
    /// end in this transfer goes on in the next, if this one was full.
    fn realtek(&mut self, b: &[u8], f: &mut dyn FnMut(Option<&[u8]>)) {
        let mut rest = b;
        while !rest.is_empty() {
            let len = if self.have < 24 { 0 } else { u16::from_le_bytes([self.b[0], self.b[1]]) as usize & 0x7FFF };
            let end = if self.have < 24 { 24 } else { 24 + len.next_multiple_of(8) };
            if self.have >= 24 && (len < 4 || end > self.b.len()) {
                // Not a header: the next transfer may start with one.
                self.have = 0;
                return;
            }
            let n = rest.len().min(end - self.have);
            self.b[self.have..self.have + n].copy_from_slice(&rest[..n]);
            self.have += n;
            rest = &rest[n..];
            // The last one in a transfer has no bytes after it.
            if end > 24 && self.have >= 24 + len && (self.have == end || rest.is_empty()) {
                f(self.b.get(24..24 + len - 4));
                self.have = 0;
            }
        }
        if b.len() < BIG {
            self.have = 0;
        }
    }
}

fn le32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn le16(b: &[u8], at: usize) -> Option<usize> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?) as usize)
}

/// RNDIS's control messages: what is asked, and the answer to it.
pub mod rndis {
    use super::{le32, Mac, BUF};

    pub const INIT: u32 = 2;
    pub const QUERY: u32 = 4;
    pub const SET: u32 = 5;
    const DONE: u32 = 0x8000_0000;
    const PERMANENT_ADDRESS: u32 = 0x0101_0101;
    const PACKET_FILTER: u32 = 0x0001_010E;
    /// Frames for this card, for all, and for groups.
    pub const FILTER: u32 = 0xD;

    /// Message `kind` in `b`: its length.
    pub fn ask(kind: u32, b: &mut [u8; 76]) -> usize {
        b.fill(0);
        // Its number is its kind: they are asked one at a time. What is
        // asked for has 48 empty bytes, as from Windows: some want them.
        let (words, n): ([u32; 8], usize) = match kind {
            INIT => ([INIT, 24, kind, 1, 0, BUF as u32, 0, 0], 24),
            QUERY => ([QUERY, 76, kind, PERMANENT_ADDRESS, 48, 20, 0, 0], 76),
            _ => ([SET, 32, kind, PACKET_FILTER, 4, 20, 0, FILTER], 32),
        };
        for (to, w) in b.chunks_mut(4).zip(words) {
            to.copy_from_slice(&w.to_le_bytes());
        }
        n
    }

    /// Whether `b` answers message `kind`, and that all went well.
    pub fn answer(kind: u32, b: &[u8]) -> Option<bool> {
        (le32(b, 0)? == kind | DONE && le32(b, 8)? == kind).then_some(le32(b, 12)? == 0)
    }

    /// The address in the answer to `QUERY`.
    pub fn mac(b: &[u8]) -> Option<Mac> {
        if le32(b, 16)? < 6 {
            return None;
        }
        let at = (le32(b, 20)? as usize).checked_add(8)?;
        super::good(b.get(at..at.checked_add(6)?)?.try_into().ok()?)
    }
}

/// How an NCM device wants the blocks it gets: what the table's place is a
/// multiple of, and what is left of a frame's place divided by `divisor`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    table: usize,
    divisor: usize,
    left: usize,
}

impl Layout {
    pub const PLAIN: Layout = Layout { table: 4, divisor: 4, left: 0 };

    /// From the answer to GET_NTB_PARAMETERS. None if a frame does not fit
    /// that way in what jinxed sends.
    pub fn new(b: &[u8]) -> Option<Layout> {
        let (max, divisor, left, table) = (le32(b, 16)? as usize, le16(b, 20)?, le16(b, 22)?, le16(b, 24)?);
        let l = Layout { table: table.max(4), divisor: divisor.max(1), left: left % divisor.max(1) };
        (l.table.is_power_of_two() && l.frame() + 1514 < max.min(BUF)).then_some(l)
    }

    fn table(&self) -> usize {
        12usize.next_multiple_of(self.table)
    }

    fn frame(&self) -> usize {
        let after = self.table() + 16;
        after + (self.left + self.divisor - after % self.divisor) % self.divisor
    }
}

/// Puts `frame` in `out` as the device wants it; `n` counts them. How
/// many bytes to send: never a whole number of packets of `mps`, so that
/// the device sees the end of it.
pub fn wrap(kind: Kind, layout: Layout, n: u16, mps: u32, frame: &[u8], out: &mut [u8; BUF]) -> Option<usize> {
    let at = match kind {
        Kind::Ecm | Kind::MosChip => 0,
        Kind::Rndis => 44,
        Kind::Ncm => layout.frame(),
        Kind::Ax772 => 4,
        Kind::Ax179 | Kind::Realtek | Kind::Smsc => 8,
    };
    let end = at + frame.len();
    let short = end % mps.max(1) as usize != 0;
    // One more for the byte below.
    if end >= BUF || frame.is_empty() {
        return None;
    }
    out[..at].fill(0);
    out[at..end].copy_from_slice(frame);
    let mut put = |at: usize, b: &[u8]| out[at..at + b.len()].copy_from_slice(b);
    // The byte below is part of the frame.
    let long = (frame.len() + !short as usize) as u32;
    match kind {
        Kind::Ecm | Kind::MosChip => {}
        Kind::Ax772 => put(0, &(long | !long << 16).to_le_bytes()),
        Kind::Ax179 => put(0, &long.to_le_bytes()),
        // The first and the last part of a frame at once.
        Kind::Realtek => put(0, &(long | 3 << 30).to_le_bytes()),
        Kind::Smsc => {
            put(0, &(long | 3 << 12).to_le_bytes());
            put(4, &long.to_le_bytes());
        }
        Kind::Rndis => {
            for (i, w) in [1, end as u32, 36, frame.len() as u32].into_iter().enumerate() {
                put(4 * i, &w.to_le_bytes());
            }
        }
        Kind::Ncm => {
            let t = layout.table();
            put(0, b"NCMH");
            put(t, b"NCM0");
            for (at, v) in [(4, 12), (6, n as usize), (8, end), (10, t), (t + 4, 16), (t + 8, at), (t + 10, frame.len())] {
                put(at, &(v as u16).to_le_bytes());
            }
        }
    }
    out[end] = 0;
    Some(end + !short as usize)
}

/// Calls `f` with each frame of transfer `b`; `carry` is the device's.
pub fn unwrap(kind: Kind, carry: &mut Carry, b: &[u8], f: &mut dyn FnMut(&[u8])) {
    // Nothing on a wire is shorter than its two addresses and its type.
    let mut frame = |r: Option<&[u8]>| {
        if let Some(r) = r.filter(|r| r.len() >= 14) {
            f(r);
        }
    };
    match kind {
        Kind::Ecm => frame(Some(b)),
        Kind::Ax772 => carry.stream(b, &mut frame),
        Kind::Realtek => carry.realtek(b, &mut frame),
        Kind::Smsc => {
            let mut at = 0;
            while let Some(head) = le32(b, at) {
                let len = (head >> 16 & 0x3FFF) as usize;
                // It came whole.
                if head & 0x8000 == 0 {
                    frame(b.get(at + 4..at + 4 + len));
                }
                at += 4 + len.next_multiple_of(4);
            }
        }
        // Whole, neither too short nor too long, and its CRC was right. Its
        // type may look like a wrong length: that does not count.
        Kind::MosChip => {
            if let Some((_, b)) = b.split_last().filter(|(s, _)| *s & 0x3D == 0x20) {
                frame(Some(b));
            }
        }
        Kind::Ax179 => {
            // Last: how many headers, and where they are.
            let Some(end) = b.len().checked_sub(4) else { return };
            let (count, table) = (le16(b, end).unwrap_or(0), le16(b, end + 2).unwrap_or(0));
            let mut at = 0;
            for i in 0..count.min(end.saturating_sub(table) / 4) {
                let head = le32(b, table + 4 * i).unwrap_or(0);
                let len = (head >> 16 & 0x1FFF) as usize;
                if at + len > table {
                    break;
                }
                // Bad, or cut; the newer ones have empty ones too.
                if head & 0xA000_0000 == 0 && len > 0 {
                    frame(b.get(at..at + len));
                }
                at += len.next_multiple_of(8);
            }
        }
        Kind::Rndis => {
            let mut rest = b;
            while let (Some(1), Some(len), Some(at), Some(n)) = (le32(rest, 0), le32(rest, 4), le32(rest, 8), le32(rest, 12)) {
                let len = len as usize;
                if len < 44 || len > rest.len() {
                    break;
                }
                let at = (at as usize).saturating_add(8);
                frame(rest[..len].get(at..at.saturating_add(n as usize)));
                rest = &rest[len..];
            }
        }
        Kind::Ncm => {
            if !b.starts_with(b"NCMH") {
                return;
            }
            let mut table = le16(b, 10).unwrap_or(0);
            // As many frames as fit in a transfer, if they do not overlap.
            let mut left = BUF / 60;
            // Tables are few; one that leads back to itself ends here.
            for _ in 0..4 {
                let sum = match b.get(table..table + 4) {
                    Some(b"NCM0") if table != 0 => 0,
                    // Each frame is followed by its CRC.
                    Some(b"NCM1") => 4,
                    _ => return,
                };
                let entries = le16(b, table + 4).unwrap_or(0).saturating_sub(8) / 4;
                for i in 0..entries {
                    if left == 0 {
                        return;
                    }
                    left -= 1;
                    match (le16(b, table + 8 + 4 * i), le16(b, table + 10 + 4 * i)) {
                        (Some(at), Some(n)) if at != 0 && n > sum => frame(b.get(at..at + n - sum)),
                        _ => break,
                    }
                }
                table = le16(b, table + 6).unwrap_or(0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn iface(n: u8, setting: u8, class: [u8; 3]) -> Vec<u8> {
        vec![9, 4, n, setting, 2, class[0], class[1], class[2], 0]
    }

    fn config(value: u8, parts: &[Vec<u8>]) -> Vec<u8> {
        let mut d = vec![9, 2, 0, 0, 2, value, 0, 0x80, 50];
        parts.iter().for_each(|p| d.extend(p));
        let n = d.len() as u16;
        d[2..4].copy_from_slice(&n.to_le_bytes());
        d
    }

    const IN: [u8; 7] = [7, 5, 0x82, 2, 0, 2, 0];
    const OUT: [u8; 7] = [7, 5, 0x03, 2, 0, 2, 0];
    const NOTICE: [u8; 7] = [7, 5, 0x81, 3, 16, 0, 9];
    const ETHER: [u8; 13] = [13, 0x24, 0x0F, 5, 0, 0, 0, 0, 0xEA, 5, 0, 0, 0];

    #[test]
    fn finds_phones_and_adapters() {
        // An Android phone: RNDIS, then its debugging interface.
        let phone = config(1, &[iface(0, 0, [0xE0, 1, 3]), NOTICE.into(), iface(1, 0, [10, 0, 0]), IN.into(), OUT.into(), iface(2, 0, [255, 66, 1]), OUT.into()]);
        let want = Found { kind: Kind::Rndis, config: 1, control: 0, data: 1, setting: 0, mac: 0, bulk_in: (2, 512), bulk_out: (3, 512) };
        assert_eq!(find(&phone), Some(want));
        // Adapters: endpoints only in setting 1 of the data interface.
        for (sub, kind) in [(6, Kind::Ecm), (13, Kind::Ncm)] {
            let d = config(2, &[iface(4, 0, [2, sub, 0]), ETHER.into(), NOTICE.into(), iface(5, 0, [10, 0, 1]), iface(5, 1, [10, 0, 1]), IN.into(), OUT.into()]);
            assert_eq!(find(&d), Some(Found { kind, config: 2, control: 4, data: 5, setting: 1, mac: 5, ..want }));
        }
        // A disk, a serial port, and a phone's descriptor cut anywhere.
        assert_eq!(find(&config(1, &[iface(0, 0, [8, 6, 0x50]), IN.into(), OUT.into()])), None);
        assert_eq!(find(&config(1, &[iface(0, 0, [2, 2, 1]), iface(1, 0, [10, 0, 0]), IN.into(), OUT.into()])), None);
        for n in 0..phone.len() {
            let _ = find(&phone[..n]);
        }
    }

    #[test]
    fn addresses() {
        let text = |s: &str| {
            let mut d = vec![2 + 2 * s.len() as u8, 3];
            s.bytes().for_each(|b| d.extend([b, 0]));
            d
        };
        assert_eq!(mac(&text("5254001234aB")), Some([0x52, 0x54, 0, 0x12, 0x34, 0xAB]));
        for bad in ["5254001234a", "5254001234ag", "000000000000", "01005e000001", ""] {
            assert_eq!(mac(&text(bad)), None, "{bad}");
        }
    }

    #[test]
    fn rndis_answers() {
        let mut b = [0; 76];
        assert_eq!((rndis::ask(rndis::INIT, &mut b), &b[..4]), (24, &[2, 0, 0, 0][..]));
        let words = |w: &[u32]| w.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<u8>>();
        let mut a = words(&[0x8000_0004, 30, 4, 0, 6, 16]);
        a.extend([2, 1, 2, 3, 4, 5]);
        assert_eq!(rndis::answer(rndis::QUERY, &a), Some(true));
        assert_eq!(rndis::answer(rndis::SET, &a), None);
        assert_eq!(rndis::mac(&a), Some([2, 1, 2, 3, 4, 5]));
        assert_eq!(rndis::mac(&words(&[0x8000_0004, 30, 4, 0, 6, u32::MAX])), None);
        assert_eq!(rndis::answer(rndis::INIT, &[0; 4]), None);
    }

    #[test]
    fn frames_go_and_come_back() {
        let odd = Layout::new(&{
            let mut p = [0; 28];
            p[16..20].copy_from_slice(&16384u32.to_le_bytes());
            p[20..26].copy_from_slice(&[32, 0, 2, 0, 8, 0]);
            p
        })
        .unwrap();
        assert_eq!(odd.frame() % 32, 2);
        for kind in [Kind::Ecm, Kind::Ncm, Kind::Rndis] {
            for layout in [Layout::PLAIN, odd] {
                for len in [14, 60, 64, 468, 512, 1514] {
                    let frame: Vec<u8> = (0..len).map(|i| i as u8).collect();
                    let mut out = [0xAA; BUF];
                    let n = wrap(kind, layout, 7, 512, &frame, &mut out).unwrap();
                    assert_ne!(n % 512, 0, "a short packet ends it");
                    let mut got = vec![];
                    unwrap(kind, &mut Carry::new(), &out[..n], &mut |f| got.push(f.to_vec()));
                    assert_eq!(got.len(), 1);
                    assert!(got[0].starts_with(&frame) && got[0].len() <= len + 1, "{kind:?} {len}");
                }
                assert_eq!(wrap(kind, layout, 0, 512, &[0; BUF], &mut [0; BUF]), None);
            }
        }
        assert_eq!(Layout::new(&[0; 28]), None, "no room for a frame");
        assert_eq!(Layout::new(&[0; 10]), None);
    }

    #[test]
    fn asix_frames() {
        let frame = |len: usize| (0..len).map(|i| (i * 7 + len) as u8).collect::<Vec<u8>>();
        // Lengths that end on a packet get one byte more, as part of them.
        for (kind, len) in [(Kind::Ax772, 508), (Kind::Ax179, 504), (Kind::Ax772, 60), (Kind::Ax179, 1514)] {
            let mut out = [0xAA; BUF];
            let n = wrap(kind, Layout::PLAIN, 0, 512, &frame(len), &mut out).unwrap();
            assert!(n % 512 != 0 && n == len + if kind == Kind::Ax772 { 4 } else { 8 } + (len > 500 && len < 510) as usize);
            assert_eq!(le16(&out, 0), Some(n - if kind == Kind::Ax772 { 4 } else { 8 }));
        }
        // The stream, cut anywhere.
        let lens = [60, 61, 1514, 14, 99];
        let mut all = vec![];
        for len in lens {
            all.extend((len as u32 | !(len as u32) << 16).to_le_bytes());
            all.extend(frame(len));
            all.resize(all.len().next_multiple_of(2), 0);
        }
        for cut in [1, 2, 3, 63, 64, 512, BUF] {
            let (mut carry, mut got) = (Carry::new(), vec![]);
            all.chunks(cut).for_each(|b| unwrap(Kind::Ax772, &mut carry, b, &mut |f| got.push(f.to_vec())));
            assert_eq!(got, lens.map(frame));
            // Nonsense, then a good transfer.
            unwrap(Kind::Ax772, &mut carry, &[9; 40], &mut |_| panic!());
            unwrap(Kind::Ax772, &mut carry, &all[..64], &mut |f| assert_eq!(f, frame(60)));
        }
        // Frames, one of them bad, with an empty header between.
        let (mut b, mut heads) = (vec![], vec![]);
        for (len, bad) in [(60, 0), (0, 0), (1514, 0), (99, 1 << 29), (61, 0)] {
            b.extend(frame(len));
            b.resize(b.len().next_multiple_of(8), 0);
            heads.extend(((len as u32) << 16 | bad).to_le_bytes());
        }
        let end = 5 | (b.len() as u32) << 16;
        b.extend(heads);
        b.extend(end.to_le_bytes());
        let mut got = vec![];
        unwrap(Kind::Ax179, &mut Carry::new(), &b, &mut |f| got.push(f.to_vec()));
        assert_eq!(got, [60, 1514, 61].map(frame));
        // Anything else at the end of it, and a stream of anything.
        let (mut x, mut carry) = (1u32, Carry::new());
        for i in 0..200_000 {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let n = b.len();
            b[n - 1 - (x >> 16) as usize % 24] = (x >> 24) as u8;
            unwrap(Kind::Ax179, &mut Carry::new(), &b[(x >> 3) as usize % n * (i % 2)..], &mut |_| {});
            unwrap(Kind::Ax772, &mut carry, &[x as u8, (x >> 8) as u8 & 7, !x as u8, !(x >> 8) as u8, 1, 2][..(x >> 20) as usize % 7], &mut |_| {});
        }
    }

    /// Whatever a device sends: nothing outside the transfer is read, and
    /// it ends.
    #[test]
    fn hostile_transfers() {
        let mut out = [0; BUF];
        let mut x = 1u32;
        for kind in [Kind::Ecm, Kind::Ncm, Kind::Rndis, Kind::Smsc, Kind::MosChip] {
            for _ in 0..20_000 {
                let n = wrap(kind, Layout::PLAIN, 0, 512, &[1; 100], &mut out).unwrap();
                for _ in 0..3 {
                    x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    out[(x >> 8) as usize % 48] = (x >> 24) as u8;
                }
                let mut frames = 0;
                unwrap(kind, &mut Carry::new(), &out[..n - (x as usize >> 4) % 90], &mut |_| frames += 1);
                assert!(frames <= BUF / 44);
            }
        }
        // A table that leads to itself.
        wrap(Kind::Ncm, Layout::PLAIN, 0, 512, &[1; 100], &mut out).unwrap();
        out[18] = 12;
        let mut frames = 0;
        unwrap(Kind::Ncm, &mut Carry::new(), &out, &mut |_| frames += 1);
        assert_eq!(frames, 4);
    }
}
