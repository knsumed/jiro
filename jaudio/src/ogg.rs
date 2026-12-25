//! Ogg (RFC 3533): the packets of one stream, in pages.

use alloc::vec::Vec;

use crate::Input;

/// A page's header and its table of lengths.
const HEAD: usize = 27;
/// The longest page.
const PAGE_MAX: usize = HEAD + 255 + 255 * 255;
/// The longest packet taken. (A Vorbis setup is some KiB; a comment may have
/// a cover in it.)
const PACKET_MAX: usize = 24 << 20;
/// Bytes that are no page skipped in a row.
const LOST_MAX: u64 = 1 << 20;

#[derive(Clone, Copy, Debug)]
pub struct Page {
    pub at: u64,
    pub len: usize,
    /// The sample its last whole packet ends at; -1 when none ends in it.
    pub granule: i64,
    pub serial: u32,
    /// It starts in the middle of a packet.
    pub continues: bool,
    pub first: bool,
    pub last: bool,
}

const CRC: [u32; 256] = {
    let mut t = [0; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = (i as u32) << 24;
        let mut k = 0;
        while k < 8 {
            c = c << 1 ^ if c >> 31 == 1 { 0x04C1_1DB7 } else { 0 };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
};

/// How long the page at the start of `b` is, and its checksum.
fn sum(b: &[u8]) -> Option<(usize, u32)> {
    let segments = *b.get(HEAD - 1)? as usize;
    let body: usize = b.get(HEAD..HEAD + segments)?.iter().map(|n| *n as usize).sum();
    let len = HEAD + segments + body;
    let sum = b.get(..len)?.iter().enumerate().fold(0u32, |c, (i, b)| {
        let b = if (22..26).contains(&i) { 0 } else { *b };
        c << 8 ^ CRC[((c >> 24) as u8 ^ b) as usize]
    });
    Some((len, sum))
}

#[cfg(test)]
pub fn sign(b: &mut [u8]) {
    if let Some((_, sum)) = sum(b) {
        b[22..26].copy_from_slice(&sum.to_le_bytes());
    }
}

/// The page at the start of `b`, if there is a whole and good one.
fn page(b: &[u8], at: u64) -> Option<Page> {
    if !b.starts_with(b"OggS\0") {
        return None;
    }
    let (len, sum) = sum(b)?;
    let word = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
    (sum == word(22)).then(|| Page {
        at,
        len,
        granule: i64::from_le_bytes(b[6..14].try_into().unwrap()),
        serial: word(14),
        continues: b[5] & 1 != 0,
        first: b[5] & 2 != 0,
        last: b[5] & 4 != 0,
    })
}

/// The first page of `serial` (or of any) at `at` or after it, before `end`.
pub fn find(input: &mut Input, mut at: u64, end: u64, serial: Option<u32>) -> Option<Page> {
    let mut lost = 0;
    while at < end && lost < LOST_MAX {
        let b = input.view(at, PAGE_MAX);
        let near = b.windows(4).position(|w| w == b"OggS")?;
        let p = page(&b[near..], at + near as u64);
        at += near as u64;
        match p {
            Some(p) if p.at < end && serial.is_none_or(|s| s == p.serial) => return Some(p),
            Some(p) => (at, lost) = (at + p.len as u64, lost + p.len as u64),
            // Perhaps only its end is out of view: looked at again from here.
            None if near > 0 => lost += near as u64,
            None => (at, lost) = (at + 4, lost + 4),
        }
    }
    None
}

/// The last page of `serial` that says where it ends.
pub fn last(input: &mut Input, serial: u32) -> Option<Page> {
    for back in [2 * PAGE_MAX as u64, 16 * PAGE_MAX as u64] {
        let mut at = input.size.saturating_sub(back);
        let mut best = None;
        while let Some(p) = find(input, at, input.size, Some(serial)) {
            at = p.at + p.len as u64;
            best = Some(p).filter(|p| p.granule >= 0).or(best);
        }
        if best.is_some() {
            return best;
        }
    }
    None
}

/// One stream's packets, one after the other.
/// shortcut: of a file made of several one after the other, only the first is
/// played; a radio that sends that way needs them all.
pub struct Packets {
    pub serial: u32,
    /// The page read now: how many lengths it has and how many
    /// were read, and where the next packet's bytes are.
    page: Option<Page>,
    segments: usize,
    segment: usize,
    body: u64,
    /// Where the next page is looked for.
    pub next: u64,
    pub packet: Vec<u8>,
}

/// What came with a packet.
#[derive(Clone, Copy)]
pub struct Ends {
    /// It is the last to end in its page: the page's granule is its end.
    pub granule: Option<i64>,
    pub last: bool,
}

impl Packets {
    pub fn new(serial: u32, at: u64) -> Packets {
        Packets { serial, page: None, segments: 0, segment: 0, body: 0, next: at, packet: Vec::new() }
    }

    /// Goes to the page at `at`.
    pub fn go(&mut self, at: u64) {
        (self.page, self.next) = (None, at);
        self.packet.clear();
    }

    /// The next packet, in `packet`; `None` at the end.
    pub fn read(&mut self, input: &mut Input) -> Option<Ends> {
        self.packet.clear();
        // A piece of a packet was read; and is it all of it up to there?
        let (mut begun, mut whole) = (false, true);
        loop {
            let p = match self.page {
                Some(p) => p,
                None => {
                    let p = find(input, self.next, input.size, Some(self.serial))?;
                    if p.continues && !begun {
                        whole = false;
                    }
                    if begun && !p.continues {
                        // Its end is not there.
                        self.packet.clear();
                        whole = true;
                    }
                    self.page = Some(p);
                    self.segment = 0;
                    self.segments = input.view(p.at, HEAD).get(HEAD - 1).copied()? as usize;
                    self.body = p.at + (HEAD + self.segments) as u64;
                    self.next = p.at + p.len as u64;
                    p
                }
            };
            let mut lengths = [0; 255];
            let lengths = &mut lengths[..self.segments];
            lengths.copy_from_slice(input.view(p.at + HEAD as u64, self.segments).get(..self.segments)?);
            let rest = &lengths[self.segment.min(lengths.len())..];
            let full = rest.iter().take_while(|n| **n == 255).count();
            let ends = full < rest.len();
            let n = full * 255 + if ends { rest[full] as usize } else { 0 };
            self.segment += full + ends as usize;
            let after = &lengths[self.segment..];
            let final_one = after.iter().all(|n| *n == 255);
            if whole && self.packet.len() + n <= PACKET_MAX {
                self.packet.extend_from_slice(input.view(self.body, n));
            } else {
                whole = false;
            }
            self.body += n as u64;
            if self.segment >= lengths.len() {
                self.page = None;
            }
            if !ends {
                begun = true;
                continue;
            }
            if whole {
                return Some(Ends { granule: Some(p.granule).filter(|g| final_one && *g >= 0), last: final_one && p.last });
            }
            self.packet.clear();
            (begun, whole) = (false, true);
        }
    }
}
