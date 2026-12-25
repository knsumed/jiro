//! `/dev/dri/renderD128` as Linux's driver for virtio-gpu has it, but for
//! the device: the calls Mesa's virgl driver makes and the shapes of what
//! they carry (from libdrm's drm.h and virtgpu_drm.h, both MIT), what a
//! program may ask for, and the places its resources have in its memory.

use super::PAGE;

#[cfg(test)]
mod tests;

/// The node's number, as `stat` tells it: 226, 128.
pub const NODE: u64 = 226 << 8 | 128;

/// The most a call's argument is long.
pub const ARG: usize = 128;

/// The calls, by number; the driver's own start at 0x40.
pub mod req {
    pub const VERSION: u8 = 0x00;
    pub const GEM_CLOSE: u8 = 0x09;
    pub const GET_CAP: u8 = 0x0C;
    pub const HANDLE_TO_FD: u8 = 0x2D;
    pub const FD_TO_HANDLE: u8 = 0x2E;
    pub const MAP: u8 = 0x41;
    pub const EXECBUFFER: u8 = 0x42;
    pub const GETPARAM: u8 = 0x43;
    pub const CREATE: u8 = 0x44;
    pub const INFO: u8 = 0x45;
    pub const FROM_HOST: u8 = 0x46;
    pub const TO_HOST: u8 = 0x47;
    pub const WAIT: u8 = 0x48;
    pub const GET_CAPS: u8 = 0x49;
}

/// Which call `r` is and how long its argument is, if it is one of DRM's
/// (type `d`, an argument read and written) this file knows.
pub fn call(r: u64) -> Option<(u8, usize)> {
    let (nr, len) = (r as u8, (r >> 16 & 0x3FFF) as usize);
    // As long as the kernel's own, or longer: what follows is not looked at.
    let least = match nr {
        req::VERSION => 64,
        req::GEM_CLOSE | req::WAIT => 8,
        req::GET_CAP | req::MAP | req::GETPARAM | req::INFO => 16,
        req::HANDLE_TO_FD | req::FD_TO_HANDLE => 12,
        // Up to its fence; synchronization objects came later.
        req::EXECBUFFER => 32,
        req::CREATE => 56,
        req::FROM_HOST | req::TO_HOST => 44,
        req::GET_CAPS => 24,
        _ => return None,
    };
    // GEM_CLOSE only writes, by its number.
    let both = r >> 30 == if nr == req::GEM_CLOSE { 1 } else { 3 };
    (both && r >> 8 & 0xFF == b'd' as u64 && (least..=ARG).contains(&len)).then_some((nr, len))
}

/// A call's argument, copied out of the program's memory.
pub struct Arg(pub [u8; ARG]);

impl Arg {
    pub fn u32(&self, at: usize) -> u32 {
        u32::from_le_bytes([self.0[at], self.0[at + 1], self.0[at + 2], self.0[at + 3]])
    }

    pub fn u64(&self, at: usize) -> u64 {
        self.u32(at) as u64 | (self.u32(at + 4) as u64) << 32
    }

    pub fn put(&mut self, at: usize, v: u32) {
        self.0[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }

    pub fn put64(&mut self, at: usize, v: u64) {
        self.0[at..at + 8].copy_from_slice(&v.to_le_bytes());
    }
}

/// The most memory one resource has here, and a buffer of commands is long.
pub const SIZE_MAX: u64 = 64 << 20;
pub const COMMANDS_MAX: u32 = 512 << 10;

/// Used by more than the program that made it (a window's picture).
const BIND_SCANOUT: u32 = 1 << 18;
const BIND_SHARED: u32 = 1 << 20;

/// A resource to make.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Create {
    /// Target, format, bind, width, height, depth, array size, last level,
    /// samples, flags: as the device wants them.
    pub words: [u32; 10],
    pub pages: u32,
    pub shared: bool,
}

/// What `CREATE` asks for; None: more than any GPU makes, or this file
/// gives.
pub fn create(a: &Arg) -> Option<Create> {
    let words: [u32; 10] = core::array::from_fn(|i| a.u32(4 * i));
    let [target, format, bind, w, h, depth, layers, level, samples, _] = words;
    // A buffer's width is its bytes.
    let wide = if target == 0 { SIZE_MAX as u32 } else { 16384 };
    let size = (a.u32(48) as u64).max(1);
    let ok = target <= 8 && format < 1024 && (1..=wide).contains(&w) && h <= 16384 && depth <= 2048 && layers <= 2048 && level <= 15 && samples <= 32;
    (ok && size <= SIZE_MAX).then_some(Create { words, pages: size.div_ceil(PAGE) as u32, shared: bind & (BIND_SCANOUT | BIND_SHARED) != 0 })
}

/// Pages a program's resources have of its memory, one bit each.
pub struct Pages(pub [u64; Pages::N / 64]);

impl Pages {
    /// 256 MiB.
    pub const N: usize = 1 << 16;

    /// The first `n` free ones in a row, taken.
    pub fn take(&mut self, n: u32) -> Option<u32> {
        let (mut from, mut at) = (0, 0);
        while at < Pages::N {
            let word = self.0[at / 64] >> (at % 64);
            // As many as are the same from here on in this word.
            let left = 64 - at % 64;
            let free = (word.trailing_zeros() as usize).min(left);
            at += free;
            if at - from >= n as usize {
                self.set(from, n as usize, true);
                return Some(from as u32);
            }
            if free < left {
                at += (word >> free).trailing_ones() as usize;
                from = at;
            }
        }
        None
    }

    pub fn give(&mut self, at: u32, n: u32) {
        self.set(at as usize, n as usize, false);
    }

    fn set(&mut self, at: usize, n: usize, taken: bool) {
        for i in (at..at + n).take_while(|i| *i < Pages::N) {
            if taken { self.0[i / 64] |= 1 << (i % 64) } else { self.0[i / 64] &= !(1 << (i % 64)) }
        }
    }
}

/// Pictures a window can show, in virgl's numbers: blue first, four bytes a
/// pixel, with and without what shows through.
const BGRA: u32 = 1;
const BGRX: u32 = 2;

/// Does a resource of `w` x `h` in virgl's `format` hold a picture a window
/// can show: 2D, once, of what the device can hand back?
pub fn shows(c: &Create) -> bool {
    let [target, format, _, w, h, depth, layers, level, samples, _] = c.words;
    // As the device writes it: a row after the other.
    target == 2 && matches!(format, BGRA | BGRX) && depth <= 1 && layers <= 1 && level == 0 && samples <= 1 && h > 0 && w as u64 * h as u64 * 4 <= c.pages as u64 * PAGE
}

/// Is a program's picture of `w` x `h`, its rows `stride` bytes apart from
/// byte `offset` on, in a resource of `size` (w, h) with this many `pages`?
pub fn holds(size: (u32, u32), pages: u32, (w, h): (i32, i32), offset: u32, stride: u32) -> bool {
    let (w64, h64) = (w as i64, h as i64);
    w > 0 && h > 0 && w64 <= size.0 as i64 && h64 <= size.1 as i64 && offset == 0 && stride % 4 == 0 && stride as i64 >= w64 * 4 && stride as i64 * h64 <= pages as i64 * PAGE as i64
}
