//! virtio-gpu, the display adapter of virtual machines (virtio 1.2, 5.7),
//! but for the hardware: the commands, what the device answers, the
//! monitor's EDID, and the sizes a screen can be given.

use crate::desktop::{MAX_H, MAX_W, MIN_H, MIN_W};
use crate::gfx::Rect;

#[cfg(test)]
mod tests;

// Features.
pub const VIRGL: u64 = 1 << 0;
pub const EDID: u64 = 1 << 1;

// Commands.
pub const GET_DISPLAY_INFO: u32 = 0x100;
pub const CREATE_2D: u32 = 0x101;
pub const UNREF: u32 = 0x102;
pub const SET_SCANOUT: u32 = 0x103;
pub const FLUSH: u32 = 0x104;
pub const TO_HOST_2D: u32 = 0x105;
pub const ATTACH_BACKING: u32 = 0x106;
pub const GET_CAPSET_INFO: u32 = 0x108;
pub const GET_CAPSET: u32 = 0x109;
pub const GET_EDID: u32 = 0x10A;
pub const CTX_CREATE: u32 = 0x200;
pub const CTX_DESTROY: u32 = 0x201;
pub const CTX_ATTACH: u32 = 0x202;
pub const CTX_DETACH: u32 = 0x203;
pub const CREATE_3D: u32 = 0x204;
pub const TO_HOST_3D: u32 = 0x205;
pub const FROM_HOST_3D: u32 = 0x206;
pub const SUBMIT_3D: u32 = 0x207;
pub const UPDATE_CURSOR: u32 = 0x300;
pub const MOVE_CURSOR: u32 = 0x301;

// Answers.
const OK_NODATA: u32 = 0x1100;
const OK_DISPLAY_INFO: u32 = 0x1101;
const OK_CAPSET_INFO: u32 = 0x1102;
const OK_EDID: u32 = 0x1104;

/// The sets of capabilities virgl has: the first one, and the longer one
/// that came later.
pub const VIRGL_SETS: [u32; 2] = [1, 2];

// Pixel formats: blue first, with and without what shows through.
pub const BGRA: u32 = 1;
pub const BGRX: u32 = 2;

/// The answer to this command comes only when its work is done.
const FENCE: u32 = 1;

/// Every command and answer starts with this many bytes.
pub const HEADER: usize = 24;
/// The longest command (`CTX_CREATE`), without data after it.
pub const REQUEST: usize = 96;
/// The longest answers: 16 screens; an EDID.
pub const INFO_LEN: usize = HEADER + 16 * 24;
pub const EDID_LEN: usize = HEADER + 8 + 1024;
/// The hardware pointer's picture is this many pixels wide and high.
pub const CURSOR: usize = 64;

/// A command, as the device reads it.
#[derive(Clone, Copy)]
pub struct Request {
    words: [u32; REQUEST / 4],
    n: usize,
}

impl Request {
    /// Command `kind` of context `ctx` (0: jinxed's own), with its fields.
    pub fn new(kind: u32, ctx: u32, fields: &[u32]) -> Request {
        let mut words = [0; REQUEST / 4];
        (words[0], words[4]) = (kind, ctx);
        words[HEADER / 4..HEADER / 4 + fields.len()].copy_from_slice(fields);
        Request { words, n: HEADER / 4 + fields.len() }
    }

    /// To be answered once its work is done.
    pub fn fenced(mut self, id: u64) -> Request {
        self.words[1] = FENCE;
        (self.words[2], self.words[3]) = (id as u32, (id >> 32) as u32);
        self
    }

    pub fn words(&self) -> &[u32] {
        &self.words[..self.n]
    }
}

fn corners(r: Rect) -> [u32; 4] {
    [r.x, r.y, r.w, r.h].map(|v| v.max(0) as u32)
}

pub fn create_2d(id: u32, format: u32, w: u32, h: u32) -> Request {
    Request::new(CREATE_2D, 0, &[id, format, w, h])
}

pub fn unref(id: u32) -> Request {
    Request::new(UNREF, 0, &[id, 0])
}

/// The first screen shows `r` of the resource; resource 0: nothing.
pub fn set_scanout(id: u32, r: Rect) -> Request {
    let [x, y, w, h] = corners(r);
    Request::new(SET_SCANOUT, 0, &[x, y, w, h, 0, id])
}

pub fn flush(id: u32, r: Rect) -> Request {
    let [x, y, w, h] = corners(r);
    Request::new(FLUSH, 0, &[x, y, w, h, id, 0])
}

/// `r` goes from memory to the device, from a picture `width` pixels wide.
pub fn to_host_2d(id: u32, r: Rect, width: usize) -> Request {
    let [x, y, w, h] = corners(r);
    let at = (y as u64 * width as u64 + x as u64) * 4;
    Request::new(TO_HOST_2D, 0, &[x, y, w, h, at as u32, (at >> 32) as u32, id, 0])
}

/// The resource's memory: `n` runs, which follow the command.
pub fn attach_backing(id: u32, n: u32) -> Request {
    Request::new(ATTACH_BACKING, 0, &[id, n])
}

/// The pointer: at `x, y`, its picture resource `id` (0: none).
pub fn cursor(kind: u32, id: u32, (x, y): (i32, i32)) -> Request {
    Request::new(kind, 0, &[0, x.max(0) as u32, y.max(0) as u32, 0, id, 0, 0, 0])
}

fn word(b: &[u8], at: usize) -> u32 {
    b.get(at..at + 4).map_or(0, |w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]))
}

/// Why the device did not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    NoMemory,
    /// Anything else, or no answer.
    Failed,
}

/// Did it do it? From the first word of its answer.
pub fn done(kind: u32) -> Result<(), Refused> {
    match kind {
        OK_NODATA..=OK_EDID => Ok(()),
        0x1201 => Err(Refused::NoMemory),
        _ => Err(Refused::Failed),
    }
}

/// The size the first screen should have; None if it is off, or the answer
/// is not one.
pub fn screen_size(answer: &[u8]) -> Option<(u32, u32)> {
    let on = word(answer, 0) == OK_DISPLAY_INFO && word(answer, HEADER + 16) != 0;
    let (w, h) = (word(answer, HEADER + 8), word(answer, HEADER + 12));
    (on && w > 0 && h > 0).then_some((w, h))
}

/// A set of 3D capabilities: its number, version and length.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Capset {
    pub id: u32,
    pub version: u32,
    pub len: u32,
}

pub fn capset(answer: &[u8]) -> Option<Capset> {
    let c = Capset { id: word(answer, HEADER), version: word(answer, HEADER + 4), len: word(answer, HEADER + 8) };
    (word(answer, 0) == OK_CAPSET_INFO && c.id != 0 && c.len > 0).then_some(c)
}

/// What the device's monitor says of itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Monitor {
    /// The size it is best at, and how often it draws it (Hz).
    pub best: (u32, u32),
    pub hz: u32,
    name: [u8; 13],
}

impl Monitor {
    /// Its name; "" if it has none that can be shown.
    pub fn name(&self) -> &str {
        let n = self.name.iter().position(|&c| !(b' '..=b'~').contains(&c)).unwrap_or(13);
        core::str::from_utf8(&self.name[..n]).unwrap_or("").trim_end()
    }
}

/// The monitor in the device's answer to `GET_EDID`.
pub fn monitor(answer: &[u8]) -> Option<Monitor> {
    if word(answer, 0) != OK_EDID {
        return None;
    }
    edid(answer.get(HEADER + 8..)?.get(..word(answer, HEADER) as usize)?)
}

/// The first block of an EDID (VESA E-EDID 1.4). None if it is not one.
pub fn edid(b: &[u8]) -> Option<Monitor> {
    let b = b.get(..128)?;
    if b[..8] != [0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0] || b.iter().fold(0u8, |s, v| s.wrapping_add(*v)) != 0 {
        return None;
    }
    let mut m = Monitor::default();
    for d in b[54..126].chunks_exact(18) {
        let clock = u16::from_le_bytes([d[0], d[1]]) as u32 * 10_000;
        if clock == 0 {
            if d[3] == 0xFC {
                m.name.copy_from_slice(&d[5..]);
            }
        } else if m.best == (0, 0) {
            // Twelve bits: eight, and four above them in another byte.
            let of = |low: usize, high: u8| d[low] as u32 | (high as u32 & 0xF) << 8;
            let (w, h) = (of(2, d[4] >> 4), of(5, d[7] >> 4));
            let all = (w + of(3, d[4])) * (h + of(6, d[7]));
            m.best = (w, h);
            m.hz = (clock + all / 2).checked_div(all).unwrap_or(0);
        }
    }
    Some(m)
}

/// Sizes a screen that can change may be given; a multiple of 8 wide, as
/// Bochs's adapter wants them.
const SIZES: [(u32, u32); 13] = [
    (800, 600), (1024, 768), (1280, 720), (1280, 800), (1280, 1024), (1440, 900), (1600, 900), (1600, 1200), (1680, 1050),
    (1920, 1080), (1920, 1200), (2560, 1440), (3840, 2160),
];

/// Those and one the monitor is best at, and one now.
pub const MAX_MODES: usize = SIZES.len() + 2;

/// The sizes a screen can be given.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modes {
    list: [(u16, u16); MAX_MODES],
    n: usize,
}

impl Modes {
    pub const NONE: Modes = Modes { list: [(0, 0); MAX_MODES], n: 0 };

    /// The usual ones and `also`, those that `fits`, smallest first.
    pub fn new(also: [(u32, u32); 2], fits: impl Fn(u32, u32) -> bool) -> Modes {
        let mut m = Modes::NONE;
        for (w, h) in SIZES.into_iter().chain(also) {
            let size = (w as u16, h as u16);
            if !possible(w, h) || !fits(w, h) || m.as_slice().contains(&size) {
                continue;
            }
            let at = m.as_slice().iter().position(|s| *s > size).unwrap_or(m.n);
            m.list.copy_within(at..m.n, at + 1);
            m.list[at] = size;
            m.n += 1;
        }
        m
    }

    pub fn as_slice(&self) -> &[(u16, u16)] {
        &self.list[..self.n]
    }
}

/// Can the desktop be drawn at this size?
pub fn possible(w: u32, h: u32) -> bool {
    (MIN_W..=MAX_W).contains(&w) && (MIN_H..=MAX_H).contains(&h)
}

/// The nearest one that can: a window of the host's may be of any size.
pub fn nearest((w, h): (u32, u32)) -> (u32, u32) {
    (w.clamp(MIN_W, MAX_W), h.clamp(MIN_H, MAX_H))
}

/// Room for what follows the commands (a ring, handed out in order and
/// given back as the oldest command is done): the places are counted from
/// the start and never go back, their remainder by `size` is where it is.
#[derive(Clone, Copy, Debug)]
pub struct Ring {
    pub size: u64,
    pub head: u64,
}

impl Ring {
    /// The place of `len` bytes in a row; `oldest`: the first place still
    /// in use, or `head`. None if there is no room yet.
    pub fn take(&mut self, len: u64, oldest: u64) -> Option<u64> {
        let left = self.size - self.head % self.size;
        let at = if len > left { self.head + left } else { self.head };
        // With nothing in use, what is skipped at the end is not either.
        let oldest = if oldest == self.head { at } else { oldest };
        if len > self.size || at + len - oldest > self.size {
            return None;
        }
        self.head = at + len;
        Some(at)
    }
}
