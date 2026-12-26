//! What a classic device says it is (SDP, Core specification, volume 3, part
//! B): the report descriptor in an input device's HID service (HID profile,
//! 5.3.4), or that headphones take sound (A2DP, 5.3), asked for in as many
//! pieces as it takes. And what arcane says it is, to headphones that ask.

use super::{be16, bytes, Packet};

/// The longest answer kept, all pieces together.
pub const ANSWER: usize = super::DESC_MAX + 128;
/// Pieces asked for at most.
const PIECES: u8 = 64;
const HID_SERVICE: u16 = 0x1124;
const DESCRIPTORS: u16 = 0x0206;
const AUDIO_SINK: u16 = 0x110B;
const HANDS_FREE: u16 = 0x111E;
const RFCOMM: u16 = 0x0003;
const PROTOCOLS: u16 = 0x0004;
const AVDTP: u16 = 0x0019;

/// What is looked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Want {
    #[default]
    Descriptor,
    Sink,
    Headset,
}

#[derive(Default)]
pub struct Client {
    pub want: Want,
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
    /// It takes sound, with this version of AVDTP.
    Sink(u16),
    /// It has a microphone: the number of its serial line.
    Headset(u8),
    /// It has none, or speaks nonsense.
    Nothing,
}

impl Client {
    /// Asks for it; `next`: what the device gave to go on with.
    fn ask(&mut self, next: &[u8], send: &mut dyn FnMut(&[u8])) {
        let (service, attribute) = match self.want {
            Want::Descriptor => (HID_SERVICE, DESCRIPTORS),
            Want::Sink => (AUDIO_SINK, PROTOCOLS),
            Want::Headset => (HANDS_FREE, PROTOCOLS),
        };
        self.pieces += 1;
        let mut p = Packet::<48>::of(&[&[6, 0, self.pieces, 0, 16 + next.len() as u8]]);
        // The services with this one; at most so many bytes; this attribute.
        p.put(&[0x35, 3, 0x19]);
        p.put(&service.to_be_bytes());
        p.put(&[2, 0x80, 0x35, 3, 0x09]);
        p.put(&attribute.to_be_bytes());
        p.put(&[next.len() as u8]);
        p.put(next);
        // The length of what follows it.
        let n = (p.len() - 5) as u16;
        p.b[3..5].copy_from_slice(&n.to_be_bytes());
        send(&p);
    }

    pub fn start(&mut self, want: Want, send: &mut dyn FnMut(&[u8])) {
        *self = Client { want, ..Client::default() };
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
                let all = &room[..self.have];
                return match self.want {
                    Want::Descriptor => descriptor(all).map(Got::Descriptor),
                    Want::Sink => sink(all).map(Got::Sink),
                    Want::Headset => line(all).map(Got::Headset),
                };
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
const UUID: u8 = 3;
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

/// The value of attribute `which` in each of the records `b` that has it:
/// attributes come by turns with their values.
fn attributes(b: &[u8], which: u16) -> impl Iterator<Item = core::ops::Range<usize>> + '_ {
    list(b, 0..b.len()).filter_map(move |(_, record)| {
        let mut parts = list(b, record);
        while let (Some((kind, r)), Some((_, v))) = (parts.next(), parts.next()) {
            if kind == NUMBER && b[value(b, r)] == which.to_be_bytes() {
                return Some(v);
            }
        }
        None
    })
}

/// The report descriptor in the records `b`: in a list of (kind, text).
fn descriptor(b: &[u8]) -> Option<core::ops::Range<usize>> {
    const REPORT: u8 = 0x22;
    attributes(b, DESCRIPTORS).flat_map(|all| list(b, all)).find_map(|(_, one)| {
        let mut parts = list(b, one);
        let (Some((NUMBER, k)), Some((TEXT, text))) = (parts.next(), parts.next()) else { return None };
        let text = value(b, text);
        (b[value(b, k)] == [REPORT] && (1..=super::DESC_MAX).contains(&text.len())).then_some(text)
    })
}

/// The version of AVDTP in the records `b`: in a list of protocols, each a
/// list of its number and what there is to know.
fn sink(b: &[u8]) -> Option<u16> {
    attributes(b, PROTOCOLS).flat_map(|all| list(b, all)).find_map(|(_, one)| {
        let mut parts = list(b, one);
        let (Some((UUID, name)), Some((NUMBER, version))) = (parts.next(), parts.next()) else { return None };
        (b[value(b, name)] == AVDTP.to_be_bytes()).then(|| be16(&b[value(b, version)], 0)).flatten()
    })
}

/// The serial line in the records `b`: as `sink`.
fn line(b: &[u8]) -> Option<u8> {
    attributes(b, PROTOCOLS).flat_map(|all| list(b, all)).find_map(|(_, one)| {
        let mut parts = list(b, one);
        let (Some((UUID, name)), Some((NUMBER, line))) = (parts.next(), parts.next()) else { return None };
        (b[value(b, name)] == RFCOMM.to_be_bytes()).then(|| b[value(b, line)].first().copied()).flatten()
    })
    .filter(|n| (1..=30).contains(n))
}

// ---- What arcane is.

/// Its records (A2DP 5.3, AVRCP 8): it gives sound, by AVDTP 1.3; it has
/// what plays, for the keys; it sets the volume; and it is what headsets
/// talk to (HFP 5.3), 1.7 with mSBC. Attributes go up.
const RECORDS: [&[u8]; 4] = [
    &[
        9, 0, 0, 0x0A, 0, 1, 0, 1, 9, 0, 1, 0x35, 3, 0x19, 0x11, 0x0A, 9, 0, 4, 0x35, 16, 0x35, 6, 0x19, 1, 0, 9, 0, 0x19, 0x35, 6, 0x19, 0, 0x19, 9, 1, 3,
        9, 0, 5, 0x35, 3, 0x19, 0x10, 2, 9, 0, 9, 0x35, 8, 0x35, 6, 0x19, 0x11, 0x0D, 9, 1, 3, 9, 3, 0x11, 9, 0, 1,
    ],
    &[
        9, 0, 0, 0x0A, 0, 1, 0, 2, 9, 0, 1, 0x35, 3, 0x19, 0x11, 0x0C, 9, 0, 4, 0x35, 16, 0x35, 6, 0x19, 1, 0, 9, 0, 0x17, 0x35, 6, 0x19, 0, 0x17, 9, 1, 4,
        9, 0, 5, 0x35, 3, 0x19, 0x10, 2, 9, 0, 9, 0x35, 8, 0x35, 6, 0x19, 0x11, 0x0E, 9, 1, 6, 9, 3, 0x11, 9, 0, 1,
    ],
    &[
        9, 0, 0, 0x0A, 0, 1, 0, 3, 9, 0, 1, 0x35, 6, 0x19, 0x11, 0x0E, 0x19, 0x11, 0x0F, 9, 0, 4, 0x35, 16, 0x35, 6, 0x19, 1, 0, 9, 0, 0x17, 0x35, 6, 0x19, 0,
        0x17, 9, 1, 4, 9, 0, 5, 0x35, 3, 0x19, 0x10, 2, 9, 0, 9, 0x35, 8, 0x35, 6, 0x19, 0x11, 0x0E, 9, 1, 6, 9, 3, 0x11, 9, 0, 2,
    ],
    &[
        9, 0, 0, 0x0A, 0, 1, 0, 4, 9, 0, 1, 0x35, 6, 0x19, 0x11, 0x1F, 0x19, 0x12, 0x03, 9, 0, 4, 0x35, 12, 0x35, 3, 0x19, 1, 0, 0x35, 5, 0x19, 0, 3, 8,
        super::rfcomm::OURS, 9, 0, 5, 0x35, 3, 0x19, 0x10, 2, 9, 0, 9, 0x35, 8, 0x35, 6, 0x19, 0x11, 0x1E, 9, 1, 7, 9, 3, 1, 8, 0, 9, 3, 0x11, 9, 0, 0x20,
    ],
];
/// The first record's number; the others follow.
const FIRST: u32 = 0x1_0001;
/// All records together, with the lists they are in.
const ALL: usize = 384;
const _: () = assert!(RECORDS[0].len() + RECORDS[1].len() + RECORDS[2].len() + RECORDS[3].len() + 11 <= ALL);

/// Whether `record` names service or protocol `name` anywhere.
fn names(record: &[u8], name: &[u8]) -> bool {
    record.windows(3).any(|w| w[0] == 0x19 && w[1..] == *name)
}

/// Whether `record` has all the services the list at the start of `b` names.
fn matches(record: &[u8], b: &[u8]) -> bool {
    /// What the short numbers stand for the first bytes of.
    const BASE: [u8; 12] = [0, 0, 0x10, 0, 0x80, 0, 0, 0x80, 0x5F, 0x9B, 0x34, 0xFB];
    let mut some = false;
    list(b, 0..b.len()).all(|(kind, r)| {
        some = true;
        let v = &b[value(b, r)];
        let short = match v.len() {
            2 => v,
            4 if v[..2] == [0; 2] => &v[2..],
            16 if v[..2] == [0; 2] && v[4..] == BASE => &v[2..4],
            _ => return false,
        };
        kind == UUID && names(record, short)
    }) && some
}

/// The attributes of `record` that the list at the start of `asked` has, as
/// a list, at the end of `out`.
fn chosen<const N: usize>(record: &[u8], asked: &[u8], out: &mut Packet<N>) {
    let start = out.len();
    out.put(&[0x35, 0]);
    let mut rest = record;
    while let Some((_, name)) = element(rest) {
        let end = name.end + element(&rest[name.end..]).map_or(0, |v| v.1.end);
        let id = be16(rest, name.start).unwrap_or(0);
        let wanted = list(asked, 0..asked.len()).any(|(_, r)| {
            let v = &asked[value(asked, r)];
            match (be16(v, 0), be16(v, 2)) {
                (Some(from), Some(to)) => (from..=to).contains(&id),
                (one, _) => one == Some(id),
            }
        });
        if wanted {
            out.put(&rest[..end]);
        }
        rest = &rest[end..];
    }
    // Each record is shorter than 256 bytes.
    out.b[start + 1] = (out.n - start - 2) as u8;
}

/// Answers `pdu`, a question of a device that takes `mtu` bytes at once.
/// Long answers go in pieces: how far it is goes to the device and back.
pub fn answer(pdu: &[u8], mtu: u16, send: &mut dyn FnMut(&[u8])) {
    let Some([code, t1, t2]) = bytes(pdu, 0) else { return };
    let mut all = Packet::<ALL>::default();
    let mut one = || -> Option<(u8, usize, usize)> {
        let p = pdu.get(5..5 + be16(pdu, 3)? as usize)?;
        // The services asked for, but in the second question, which has a
        // record's number; the most bytes wanted; the attributes.
        let first = if code == 4 { 4 } else { element(p)?.1.end };
        let most = be16(p, first)? as usize;
        let asked = p.get(first + 2..)?;
        let attributes = if code == 2 { 0 } else { element(asked)?.1.end };
        let next = asked.get(attributes..)?;
        let from = match next {
            [0, ..] => 0,
            [2, a, b, ..] => u16::from_be_bytes([*a, *b]) as usize,
            _ => return None,
        };
        let found = |r: &&&[u8]| matches(r, p);
        match code {
            2 => {
                let numbers = (FIRST..).zip(&RECORDS).filter(|(_, r)| matches(r, p));
                numbers.take(most).for_each(|(n, _)| all.put(&n.to_be_bytes()));
                Some((3, 0, usize::MAX))
            }
            4 => {
                let n = u32::from_be_bytes(bytes(p, 0)?).checked_sub(FIRST)?;
                chosen(RECORDS.get(n as usize)?, asked, &mut all);
                Some((5, from, most))
            }
            6 => {
                all.put(&[0x36, 0, 0]);
                RECORDS.iter().filter(found).for_each(|r| chosen(r, asked, &mut all));
                let n = (all.n - 3) as u16;
                all.b[1..3].copy_from_slice(&n.to_be_bytes());
                Some((7, from, most))
            }
            _ => None,
        }
        .filter(|a| a.1 <= all.len() && a.2 >= 7)
    };
    let Some((code, from, most)) = one() else {
        // It makes no sense.
        return send(&[1, t1, t2, 0, 2, 0, 3]);
    };
    // Room for its first bytes, and for what comes after.
    let n = (all.len() - from).min(most).min((mtu as usize).clamp(48, ALL) - 12);
    let to = ((from + n) as u16).to_be_bytes();
    let next: &[u8] = if from + n < all.len() { &[2, to[0], to[1]] } else { &[0] };
    let numbers = ((all.len() / 4) as u16).to_be_bytes();
    let head: &[u8] = if code == 3 { &[numbers[0], numbers[1], numbers[0], numbers[1]] } else { &(n as u16).to_be_bytes() };
    let len = ((head.len() + n + next.len()) as u16).to_be_bytes();
    send(&Packet::<{ ALL + 12 }>::of(&[&[code, t1, t2], &len, head, &all[from..from + n], next]));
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
        c.start(Want::Descriptor, &mut |p| sent.push(p.to_vec()));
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
            let mut c = Client { pieces: 1, ..Client::default() };
            assert_eq!(c.receive(&piece(1, &all[..cut], &[]), &mut room, &mut |_| {}), Got::Nothing, "{cut}");
        }
        for i in 0..all.len() {
            for v in 0..=255 {
                let mut bad = all.clone();
                bad[i] = v;
                Client { pieces: 1, ..Client::default() }.receive(&piece(1, &bad, &[]), &mut room, &mut |_| {});
            }
        }
        // Pieces of nothing, for ever; more than there is room for.
        let mut c = Client::default();
        c.start(Want::Descriptor, &mut |_| {});
        let mut n = 1;
        while c.receive(&piece(n, &[], &[1]), &mut room, &mut |_| {}) == Got::More {
            n += 1;
        }
        assert_eq!(n, PIECES);
        let mut c = Client { have: ANSWER - 3, pieces: 1, ..Client::default() };
        assert_eq!(c.receive(&piece(1, &[0; 4], &[1]), &mut room, &mut |_| {}), Got::Nothing);
        assert_eq!(c.receive(&[7, 0, 1, 0, 3, 0xFF, 0xFF], &mut room, &mut |_| {}), Got::Nothing);
    }

    /// Asks `answer` until it has given all, `most` bytes at a time.
    fn all(code: u8, first: &[u8], most: u16, attributes: &[u8], mtu: u16) -> Vec<u8> {
        let (mut got, mut next) = (vec![], vec![0]);
        for _ in 0..100 {
            let body = [first, &most.to_be_bytes(), attributes, &next].concat();
            let mut said = vec![];
            answer(&[&[code, 0, 9, 0, body.len() as u8][..], &body].concat(), mtu, &mut |p| said.push(p.to_vec()));
            let p = &said[0];
            assert!(said.len() == 1 && p.len() <= mtu.max(48) as usize && p[..3] == [code + 1, 0, 9], "{p:?}");
            assert_eq!(be16(p, 3).unwrap() as usize, p.len() - 5);
            let n = be16(p, 5).unwrap() as usize;
            got.extend(&p[7..7 + n]);
            next = p[7 + n..].to_vec();
            if next == [0] {
                return got;
            }
        }
        panic!("no end");
    }

    #[test]
    fn arcane_says_what_it_is() {
        for (i, r) in RECORDS.iter().enumerate() {
            // Whole elements, by twos, and its own number.
            let whole = [&[0x35, r.len() as u8][..], r].concat();
            let parts: Vec<_> = list(&whole, 0..whole.len()).collect();
            assert!(parts.len() % 2 == 0 && parts.last().unwrap().1.end == whole.len());
            assert_eq!(u32::from_be_bytes(bytes(r, 4).unwrap()), FIRST + i as u32);
        }
        const EVERY: [u8; 7] = [0x35, 5, 0x0A, 0, 0, 0xFF, 0xFF];
        let source = [0x35, 3, 0x19, 0x11, 0x0A];
        for (most, mtu) in [(1000, 672), (1000, 48), (20, 672), (7, 48)] {
            let one = all(6, &source, most, &EVERY, mtu);
            assert_eq!(one[..5], [0x36, 0, RECORDS[0].len() as u8 + 2, 0x35, RECORDS[0].len() as u8]);
            assert_eq!((&one[5..], sink(&one)), (RECORDS[0], Some(0x0103)));
        }
        // By what all have; by the long name; what nobody has.
        assert_eq!(all(6, &[0x35, 3, 0x19, 1, 0], 1000, &EVERY, 672).len(), RECORDS.iter().map(|r| r.len() + 2).sum::<usize>() + 3);
        let long = [&[0x35, 17, 0x1C, 0, 0, 0x11, 0x0A][..], &[0, 0, 0x10, 0, 0x80, 0, 0, 0x80, 0x5F, 0x9B, 0x34, 0xFB]].concat();
        assert_eq!(all(6, &long, 1000, &[0x35, 3, 9, 0, 1], 672), [0x36, 0, 10, 0x35, 8, 9, 0, 1, 0x35, 3, 0x19, 0x11, 0x0A]);
        assert_eq!(all(6, &[0x35, 3, 0x19, 0x11, 0x24], 1000, &EVERY, 672), [0x36, 0, 0]);
        assert_eq!(all(4, &[0, 1, 0, 2], 1000, &[0x35, 3, 9, 3, 0x11], 672), [0x35, 6, 9, 3, 0x11, 9, 0, 1]);
        let mut said = vec![];
        answer(&[2, 0, 9, 0, 8, 0x35, 3, 0x19, 0x11, 0x0E, 0, 9, 0], 672, &mut |p| said.push(p.to_vec()));
        assert_eq!(said, [[3, 0, 9, 0, 13, 0, 2, 0, 2, 0, 1, 0, 2, 0, 1, 0, 3, 0]]);
    }

    #[test]
    fn odd_questions() {
        let good = [6, 0, 9, 0, 15, 0x35, 3, 0x19, 0x11, 0x0A, 1, 0, 0x35, 5, 0x0A, 0, 0, 0xFF, 0xFF, 0];
        let mut n = 0;
        for i in 0..good.len() {
            for v in 0..=255 {
                let mut bad = good;
                bad[i] = v;
                answer(&bad, 48, &mut |_| n += 1);
                answer(&bad[..i], 48, &mut |_| {});
            }
        }
        assert_eq!(n, good.len() * 256);
        let mut x = 1u32;
        for _ in 0..100_000 {
            let mut p: [u8; 24] = core::array::from_fn(|i| {
                x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
                if i < 13 && x >> 30 != 0 { good[i] } else { (x >> 16) as u8 }
            });
            p[0] = [2, 4, 6, 6][p[23] as usize % 4];
            answer(&p, p[22] as u16, &mut |a| assert!(a.len() <= 48));
        }
    }

    #[test]
    fn headphones_are_known_by_their_record() {
        // Protocols: L2CAP with a channel, AVDTP with its version.
        let record = [0x35, 23, 0x35, 21, 9, 0, 4, 0x35, 16, 0x35, 6, 0x19, 1, 0, 9, 0, 0x19, 0x35, 6, 0x19, 0, 0x19, 9, 1, 2];
        let (mut c, mut room, mut sent) = (Client::default(), [0; ANSWER], vec![]);
        c.start(Want::Sink, &mut |p| sent.push(p.to_vec()));
        assert_eq!(sent[0][5..], [0x35, 3, 0x19, 0x11, 0x0B, 2, 0x80, 0x35, 3, 9, 0, 4, 0]);
        assert_eq!(c.receive(&piece(1, &record, &[]), &mut room, &mut |_| {}), Got::Sink(0x0102));
        for i in 0..record.len() {
            for v in 0..=255 {
                let mut bad = record;
                bad[i] = v;
                sink(&bad);
            }
        }
        c.start(Want::Sink, &mut |_| {});
        assert_eq!(c.receive(&piece(1, &[0x35, 0], &[]), &mut room, &mut |_| {}), Got::Nothing);
    }
}
