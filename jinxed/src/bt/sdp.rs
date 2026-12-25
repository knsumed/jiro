//! What a classic input device says it is (SDP, Core specification, volume
//! 3, part B): the report descriptor in its HID service's record (HID
//! profile, 5.3.4), asked for in as many pieces as it takes.

use super::{be16, bytes, Packet};

/// The longest answer kept, all pieces together.
pub const ANSWER: usize = super::DESC_MAX + 128;
/// Pieces asked for at most.
const PIECES: u8 = 64;
const HID_SERVICE: u16 = 0x1124;
const DESCRIPTORS: u16 = 0x0206;

#[derive(Default)]
pub struct Client {
    have: usize,
    pieces: u8,
}

/// What came of an answer.
#[derive(Debug, PartialEq, Eq)]
pub enum Got {
    /// The next piece was asked for.
    More,
    /// Where the descriptor is in the answer kept.
    Descriptor(core::ops::Range<usize>),
    /// It has none, or speaks nonsense.
    Nothing,
}

impl Client {
    /// Asks for the descriptor; `next`: what the device gave to go on with.
    fn ask(&mut self, next: &[u8], send: &mut dyn FnMut(&[u8])) {
        self.pieces += 1;
        let mut p = Packet::<48>::of(&[&[6, 0, self.pieces, 0, 16 + next.len() as u8]]);
        // The services with this one; at most so many bytes; this attribute.
        p.put(&[0x35, 3, 0x19]);
        p.put(&HID_SERVICE.to_be_bytes());
        p.put(&[2, 0x80, 0x35, 3, 0x09]);
        p.put(&DESCRIPTORS.to_be_bytes());
        p.put(&[next.len() as u8]);
        p.put(next);
        // The length of what follows it.
        let n = (p.len() - 5) as u16;
        p.b[3..5].copy_from_slice(&n.to_be_bytes());
        send(&p);
    }

    pub fn start(&mut self, send: &mut dyn FnMut(&[u8])) {
        *self = Client::default();
        self.ask(&[], send);
    }

    /// The device sent `pdu`; the answer is put together in `room`.
    pub fn receive(&mut self, pdu: &[u8], room: &mut [u8; ANSWER], send: &mut dyn FnMut(&[u8])) -> Got {
        let mut one = || -> Option<Got> {
            // The answer to what was asked last.
            let [code, _, number] = bytes(pdu, 0)?;
            if code != 7 || number != self.pieces {
                return None;
            }
            let part = pdu.get(7..7 + be16(pdu, 5)? as usize)?;
            room.get_mut(self.have..self.have + part.len())?.copy_from_slice(part);
            self.have += part.len();
            let next = &pdu[7 + part.len()..];
            let next = next.get(1..1 + *next.first()? as usize).filter(|n| n.len() <= 16)?;
            if next.is_empty() {
                return descriptor(&room[..self.have]).map(Got::Descriptor);
            }
            // Pieces of nothing do not go on for ever.
            (self.pieces < PIECES).then_some(())?;
            self.ask(next, send);
            Some(Got::More)
        };
        one().unwrap_or(Got::Nothing)
    }
}

/// The data element `b` starts with: its kind, and where its value is.
fn element(b: &[u8]) -> Option<(u8, core::ops::Range<usize>)> {
    let first = *b.first()?;
    let (at, n): (usize, usize) = match first & 7 {
        0 if first >> 3 == 0 => (1, 0),
        size @ 0..=4 => (1, 1 << size),
        5 => (2, *b.get(1)? as usize),
        6 => (3, be16(b, 1)? as usize),
        _ => (5, u32::from_be_bytes(bytes(b, 1)?) as usize),
    };
    let end = at.checked_add(n).filter(|&e| e <= b.len())?;
    Some((first >> 3, at..end))
}

const NUMBER: u8 = 1;
const TEXT: u8 = 4;
const LIST: u8 = 6;

/// Where the elements of the list that `b[at]` starts are, if it is one.
fn list(b: &[u8], at: core::ops::Range<usize>) -> impl Iterator<Item = (u8, core::ops::Range<usize>)> + '_ {
    let inner = element(&b[at.clone()]).filter(|e| e.0 == LIST).map(|(_, r)| at.start + r.start..at.start + r.end);
    let mut left = inner.unwrap_or(0..0);
    core::iter::from_fn(move || {
        let (kind, r) = element(&b[left.clone()])?;
        let start = left.start;
        left.start += r.end;
        // The whole element, its first bytes with it.
        Some((kind, start..left.start))
    })
}

/// The value of the element at `r`.
fn value(b: &[u8], r: core::ops::Range<usize>) -> core::ops::Range<usize> {
    element(&b[r.clone()]).map_or(0..0, |(_, v)| r.start + v.start..r.start + v.end)
}

/// The report descriptor in the records `b`: in each, attributes by turns
/// with their values; the value is a list of (kind, text).
fn descriptor(b: &[u8]) -> Option<core::ops::Range<usize>> {
    const REPORT: u8 = 0x22;
    for (_, record) in list(b, 0..b.len()) {
        let mut wanted = false;
        for (kind, r) in list(b, record) {
            if !wanted {
                wanted = kind == NUMBER && b[value(b, r)] == DESCRIPTORS.to_be_bytes();
                continue;
            }
            for (_, one) in list(b, r) {
                let mut parts = list(b, one);
                if let (Some((NUMBER, k)), Some((TEXT, text))) = (parts.next(), parts.next()) {
                    let text = value(b, text);
                    if b[value(b, k)] == [REPORT] && (1..=super::DESC_MAX).contains(&text.len()) {
                        return Some(text);
                    }
                }
            }
            break;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn records(desc: &[u8]) -> Vec<u8> {
        let text = [&[0x25, desc.len() as u8], desc].concat();
        let pair = [&[0x35, text.len() as u8 + 2, 0x08, 0x22][..], &text].concat();
        let all = [&[0x35, pair.len() as u8][..], &pair].concat();
        let record = [&[0x35, all.len() as u8 + 3, 0x09, 0x02, 0x06][..], &all].concat();
        [&[0x35, record.len() as u8 + 2, 0x35, 0][..], &record].concat()
    }

    fn piece(n: u8, b: &[u8], next: &[u8]) -> Vec<u8> {
        [&[7, 0, n, 0, (b.len() + next.len() + 3) as u8, 0, b.len() as u8][..], b, &[next.len() as u8], next].concat()
    }

    #[test]
    fn a_descriptor_in_pieces() {
        let all = records(&[5, 1, 9, 2]);
        let (mut c, mut room, mut sent) = (Client::default(), [0; ANSWER], vec![]);
        c.start(&mut |p| sent.push(p.to_vec()));
        assert_eq!(sent[0], [6, 0, 1, 0, 13, 0x35, 3, 0x19, 0x11, 0x24, 2, 0x80, 0x35, 3, 9, 2, 6, 0]);
        assert_eq!(c.receive(&piece(1, &all[..7], &[9, 8]), &mut room, &mut |p| sent.push(p.to_vec())), Got::More);
        assert_eq!(sent[1][17..], [2, 9, 8]);
        assert_eq!(sent[1][4], 15);
        let Got::Descriptor(r) = c.receive(&piece(2, &all[7..], &[]), &mut room, &mut |_| {}) else { panic!() };
        assert_eq!(room[r], [5, 1, 9, 2]);
    }

    #[test]
    fn nonsense_is_nothing() {
        let all = records(&[5, 1, 9, 2]);
        let mut room = [0; ANSWER];
        for cut in 0..all.len() {
            let mut c = Client { have: 0, pieces: 1 };
            assert_eq!(c.receive(&piece(1, &all[..cut], &[]), &mut room, &mut |_| {}), Got::Nothing, "{cut}");
        }
        for i in 0..all.len() {
            for v in 0..=255 {
                let mut bad = all.clone();
                bad[i] = v;
                Client { have: 0, pieces: 1 }.receive(&piece(1, &bad, &[]), &mut room, &mut |_| {});
            }
        }
        // Pieces of nothing, for ever; more than there is room for.
        let mut c = Client::default();
        c.start(&mut |_| {});
        let mut n = 1;
        while c.receive(&piece(n, &[], &[1]), &mut room, &mut |_| {}) == Got::More {
            n += 1;
        }
        assert_eq!(n, PIECES);
        let mut c = Client { have: ANSWER - 3, pieces: 1 };
        assert_eq!(c.receive(&piece(1, &[0; 4], &[1]), &mut room, &mut |_| {}), Got::Nothing);
        assert_eq!(c.receive(&[7, 0, 1, 0, 3, 0xFF, 0xFF], &mut room, &mut |_| {}), Got::Nothing);
    }
}
