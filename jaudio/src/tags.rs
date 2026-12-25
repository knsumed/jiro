//! What files say of themselves: ID3 (v1, v2.2 to v2.4), Vorbis comments,
//! FLAC pictures and the INFO list of WAV files.

use alloc::boxed::Box;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::{vorbis, Input, Tags, COVER_MAX};

/// The longest comments read.
pub const COMMENTS_MAX: usize = 24 << 20;
/// The most of a text that is read, and kept (characters).
const TEXT_READ: usize = 1024;
const TEXT_MAX: usize = 200;
/// Entries looked at in one tag.
const ENTRIES: usize = 1000;

/// Where a picture is in the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cover {
    /// As it is: from, and how long.
    Plain(u64, u64),
    /// An ID3 frame, of the kind v2.2 has (`old`) or later ones. `unsync`: a
    /// 0 after each FF is to be left out.
    Frame { at: u64, len: u64, unsync: bool, old: bool },
    /// In an ID3 tag all of which has such zeros.
    Tag { at: u64, len: u64, version: u8 },
    /// In the comments of an Ogg file.
    Comments,
}

impl Cover {
    pub fn read(self, input: &mut Input) -> Option<Vec<u8>> {
        match self {
            Cover::Plain(at, len) => input.bytes(at, len, COVER_MAX),
            Cover::Frame { at, len, unsync, old } => {
                let mut b = input.bytes(at, len, COVER_MAX)?;
                if unsync {
                    b = resync(b);
                }
                let from = frame_picture(&b, old)?.1;
                Some(b.split_off(from))
            }
            Cover::Tag { at, len, version } => {
                let b = resync(input.bytes(at, len, COVER_MAX)?);
                let mut tags = Tags::default();
                let mut inner = Input::new(Box::new(b));
                frames(&mut inner, 0, version, &mut tags);
                // Never a `Tag` again: `frames` gives none.
                match tags.cover? {
                    f @ Cover::Frame { .. } => f.read(&mut inner),
                    _ => None,
                }
            }
            Cover::Comments => vorbis::cover(input),
        }
    }
}

/// Without the 0 that follows each FF.
fn resync(mut b: Vec<u8>) -> Vec<u8> {
    let mut before = 0;
    b.retain(|&c| {
        let keep = !(before == 0xFF && c == 0);
        before = c;
        keep
    });
    b
}

/// No control characters, no spaces around it, not too long.
fn clean(s: &str) -> String {
    let s: String = s.chars().take_while(|c| *c != '\0').filter(|c| !c.is_control()).take(TEXT_MAX).collect();
    s.trim().to_string()
}

fn latin(b: &[u8]) -> String {
    clean(&b.iter().map(|c| *c as char).collect::<String>())
}

/// UTF-8, or Latin-1 when it is not that.
fn either(b: &[u8]) -> String {
    match core::str::from_utf8(b) {
        Ok(s) => clean(s),
        // Cut in the middle of a character.
        Err(e) if e.error_len().is_none() && e.valid_up_to() > 0 => clean(&String::from_utf8_lossy(&b[..e.valid_up_to()])),
        Err(_) => latin(b),
    }
}

fn wide(b: &[u8], big: bool) -> String {
    let (b, big) = match b {
        [0xFF, 0xFE, rest @ ..] => (rest, false),
        [0xFE, 0xFF, rest @ ..] => (rest, true),
        _ => (b, big),
    };
    let units = b.chunks_exact(2).map(|c| if big { u16::from_be_bytes([c[0], c[1]]) } else { u16::from_le_bytes([c[0], c[1]]) });
    clean(&char::decode_utf16(units).map(|c| c.unwrap_or('\u{FFFD}')).collect::<String>())
}

/// The number at the start of `s` ("3/12").
fn number(s: &str) -> u32 {
    let end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    s[..end].parse().unwrap_or(0)
}

fn set(to: &mut String, s: String) {
    if to.is_empty() {
        *to = s;
    }
}

fn synchsafe(b: [u8; 4]) -> u64 {
    b.iter().fold(0, |n, b| n << 7 | (b & 0x7F) as u64)
}

/// Reads the ID3v2 tags at `at`; gives where the sound starts.
pub fn id3v2(input: &mut Input, mut at: u64, tags: &mut Tags) -> u64 {
    // More than one is a mistake some programs make.
    for _ in 0..4 {
        let Some([b'I', b'D', b'3', version, _, flags, size @ ..]) = input.array::<10>(at) else { break };
        let len = synchsafe(size);
        let from = at + 10;
        if (2..=4).contains(&version) {
            // Another header may follow, of no use here.
            let skip = match (flags & 0x40 != 0, version) {
                (true, 3) => input.array(from).map_or(0, |b| u32::from_be_bytes(b) as u64 + 4),
                (true, 4) => input.array(from).map_or(0, synchsafe),
                _ => 0,
            };
            if flags & 0x80 != 0 && version < 4 {
                if let Some(b) = input.bytes(from, len, COVER_MAX) {
                    let had = tags.cover;
                    frames(&mut Input::new(Box::new(resync(b))), skip, version, tags);
                    if tags.cover != had {
                        tags.cover = Some(Cover::Tag { at: from, len, version });
                    }
                }
            } else {
                part(input, from + skip, from + len, version, tags);
            }
        }
        at = from + len + if flags & 0x10 != 0 { 10 } else { 0 };
    }
    at
}

/// All of `input` from `from` on is frames.
fn frames(input: &mut Input, from: u64, version: u8, tags: &mut Tags) {
    part(input, from, input.size, version, tags);
}

fn part(input: &mut Input, mut at: u64, end: u64, version: u8, tags: &mut Tags) {
    let old = version == 2;
    let head = if old { 6 } else { 10 };
    let mut front = false;
    for _ in 0..ENTRIES {
        let h = match input.view(at, head) {
            h if h.len() == head && at + head as u64 <= end && h[0] != 0 => h,
            _ => return,
        };
        let id: [u8; 4] = [h[0], h[1], h[2], if old { b' ' } else { h[3] }];
        let len = match version {
            2 => u32::from_be_bytes([0, h[3], h[4], h[5]]) as u64,
            3 => u32::from_be_bytes([h[4], h[5], h[6], h[7]]) as u64,
            _ => synchsafe([h[4], h[5], h[6], h[7]]),
        };
        let flags = if old { 0 } else { h[9] };
        let mut from = at + head as u64;
        at = from + len;
        if at > end {
            return;
        }
        // Packed or secret ones are not read; others may have more numbers
        // before what they hold.
        let (hidden, unsync, more) = match version {
            3 => (flags & 0xC0 != 0, false, (flags >> 5 & 1) as u64),
            4 => (flags & 0x0C != 0, flags & 2 != 0, (flags >> 6 & 1) as u64 + if flags & 1 != 0 { 4 } else { 0 }),
            _ => (false, false, 0),
        };
        if hidden || len <= more {
            continue;
        }
        from += more;
        let len = len - more;
        let text = |input: &mut Input| {
            let b = input.view(from, len.min(TEXT_READ as u64) as usize).to_vec();
            let b = if unsync { resync(b) } else { b };
            match b.split_first() {
                Some((0, b)) => latin(b),
                Some((1, b)) => wide(b, false),
                Some((2, b)) => wide(b, true),
                Some((3, b)) => either(b),
                _ => String::new(),
            }
        };
        match &id {
            b"TIT2" | b"TT2 " => set(&mut tags.title, text(input)),
            b"TPE1" | b"TP1 " => set(&mut tags.artist, text(input)),
            b"TALB" | b"TAL " => set(&mut tags.album, text(input)),
            b"TRCK" | b"TRK " if tags.track == 0 => tags.track = number(&text(input)),
            b"APIC" | b"PIC " if !front && len <= COVER_MAX as u64 => {
                let b = input.view(from, len.min(TEXT_READ as u64) as usize).to_vec();
                let b = if unsync { resync(b) } else { b };
                if let Some((kind, _)) = frame_picture(&b, old) {
                    // The front of the cover (3) before any other.
                    if tags.cover.is_none() || kind == 3 {
                        tags.cover = Some(Cover::Frame { at: from, len, unsync, old });
                    }
                    front = kind == 3;
                }
            }
            _ => {}
        }
    }
}

/// What kind the picture of an ID3 frame is, and where it starts.
fn frame_picture(b: &[u8], old: bool) -> Option<(u8, usize)> {
    let coding = *b.first()?;
    // The kind of file: three letters, or up to a 0.
    let kind = if old { 4 } else { 1 + b[1..].iter().position(|c| *c == 0)? + 1 };
    let words = b.get(kind + 1..)?;
    let len = if coding == 1 || coding == 2 {
        words.chunks_exact(2).position(|c| c == [0, 0])? * 2 + 2
    } else {
        words.iter().position(|c| *c == 0)? + 1
    };
    Some((b[kind], kind + 1 + len))
}

/// The tag of 128 bytes at the end, where nothing else said it.
pub fn id3v1(input: &mut Input, tags: &mut Tags) {
    let Some(b) = input.size.checked_sub(128).and_then(|at| input.array::<128>(at)).filter(|b| b.starts_with(b"TAG")) else { return };
    set(&mut tags.title, latin(&b[3..33]));
    set(&mut tags.artist, latin(&b[33..63]));
    set(&mut tags.album, latin(&b[63..93]));
    if tags.track == 0 && b[125] == 0 {
        tags.track = b[126] as u32;
    }
}

/// The comments of Vorbis and FLAC: `NAME=text`.
fn each_comment<'a>(b: &'a [u8], mut f: impl FnMut(&str, &'a [u8])) -> Option<()> {
    let mut at = 0;
    let piece = |at: &mut usize| {
        let len = u32::from_le_bytes(b.get(*at..*at + 4)?.try_into().unwrap()) as usize;
        let p = b.get(*at + 4..)?.get(..len)?;
        *at += 4 + len;
        Some(p)
    };
    // The program that wrote it.
    piece(&mut at)?;
    let count = u32::from_le_bytes(b.get(at..at + 4)?.try_into().unwrap()) as usize;
    at += 4;
    for _ in 0..count.min(ENTRIES) {
        let c = piece(&mut at)?;
        if let Some(i) = c.iter().take(32).position(|c| *c == b'=') {
            f(&String::from_utf8_lossy(&c[..i]).to_ascii_uppercase(), &c[i + 1..]);
        }
    }
    Some(())
}

const PICTURE: &str = "METADATA_BLOCK_PICTURE";

pub fn comments(b: &[u8], tags: &mut Tags) {
    each_comment(b, |name, v| {
        let text = || either(&v[..v.len().min(TEXT_READ)]);
        match name {
            "TITLE" => set(&mut tags.title, text()),
            "ARTIST" => set(&mut tags.artist, text()),
            "ALBUM" => set(&mut tags.album, text()),
            "TRACKNUMBER" if tags.track == 0 => tags.track = number(&text()),
            PICTURE if tags.cover.is_none() => tags.cover = Some(Cover::Comments),
            _ => {}
        }
    });
}

/// The picture among the comments.
pub fn picture_in_comments(b: &[u8]) -> Option<Vec<u8>> {
    let mut found = None;
    each_comment(b, |name, v| {
        if name == PICTURE && found.is_none() && v.len() <= COVER_MAX / 3 * 4 {
            found = Some(v);
        }
    });
    let mut all = Vec::new();
    let (mut bits, mut n) = (0u32, 0);
    for c in found? {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => continue,
        };
        (bits, n) = (bits << 6 | v as u32, n + 6);
        if n >= 8 {
            n -= 8;
            all.push((bits >> n) as u8);
        }
    }
    let mut inner = Input::new(Box::new(all));
    let mut tags = Tags::default();
    let len = inner.size;
    picture(&mut inner, 0, len, &mut tags);
    match tags.cover? {
        Cover::Plain(at, len) => inner.bytes(at, len, COVER_MAX),
        _ => None,
    }
}

/// A FLAC picture block at `at`.
pub fn picture(input: &mut Input, at: u64, len: u64, tags: &mut Tags) {
    let mut word = |at: u64| input.array(at).map_or(0, |b| u32::from_be_bytes(b) as u64);
    let kind = word(at);
    let words = 8 + word(at + 4);
    let numbers = words + 4 + word(at + words);
    let (from, size) = (numbers + 20, word(at + numbers + 16));
    if from + size <= len && size > 0 && (tags.cover.is_none() || kind == 3) {
        tags.cover = Some(Cover::Plain(at + from, size));
    }
}

/// The INFO list of a WAV file.
pub fn riff_list(input: &mut Input, at: u64, len: u64, tags: &mut Tags) {
    if input.array(at) != Some(*b"INFO") {
        return;
    }
    let mut i = at + 4;
    for _ in 0..ENTRIES {
        let Some(h) = input.array::<8>(i).filter(|_| i + 8 <= at + len) else { return };
        let n = u32::from_le_bytes([h[4], h[5], h[6], h[7]]) as u64;
        let text = either(input.view(i + 8, n.min(TEXT_READ as u64) as usize));
        match &h[..4] {
            b"INAM" => set(&mut tags.title, text),
            b"IART" => set(&mut tags.artist, text),
            b"IPRD" => set(&mut tags.album, text),
            b"IPRT" | b"ITRK" if tags.track == 0 => tags.track = number(&text),
            _ => {}
        }
        i += 8 + n + n % 2;
    }
}
