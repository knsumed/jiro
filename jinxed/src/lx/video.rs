//! `/dev/video0`: the camera for Linux programs, with the calls of V4L2 that
//! browsers and ffmpeg make (the numbers and shapes are those of the kernel's
//! documentation, "Video for Linux API"). Any program may ask what it can
//! do; the first that wants pictures has it until it closes the file or gives
//! its buffers back, and STREAMON waits for the user to say yes.
//! shortcut: 64-bit programs only, and only buffers that are mapped.

use core::ptr::addr_of_mut;

use jinxed::linux::abi::{EACCES, EAGAIN, EBUSY, EFAULT, EINVAL, EIO, ENODEV, ENOTTY, ENXIO};
use jinxed::linux::fds::{self, Fd};
use jinxed::tasks::Slots;
use jinxed::usb::video::{Kind, SECOND};

use super::io::{self, POLLIN};
use super::mem::{read_into, user};
use super::Lx;
use crate::camera::{self, cam, Answer, Owner, Shape, State};
use crate::sched;

const POLLERR: i16 = 0x8;
const POLLRDNORM: i16 = 0x40;
/// How long STREAMON waits for the user (ms), and how often it looks.
const PATIENCE: u64 = 60_000;
const LOOK: u64 = 200;
/// Where picture `i` is mapped: at `i << PLACE`.
const PLACE: u32 = 24;
const CAPTURE: u32 = 1;
const MMAP: u32 = 1;
/// The largest argument there is.
const ARG: usize = 208;

/// The files that watch the camera.
static mut WAITERS: Slots = Slots::EMPTY;

fn waiters() -> &'static mut Slots {
    // SAFETY: jinxed runs one task at a time, and the timer only while a
    // program or no one runs.
    unsafe { &mut *addr_of_mut!(WAITERS) }
}

pub fn wake() {
    for slot in waiters().iter() {
        sched::wake_slot(slot);
    }
    io::changed();
}

pub fn watch() {
    waiters().add(sched::current_slot());
}

pub fn ended(slot: usize) {
    waiters().remove(slot);
}

pub fn open(nonblock: bool) -> Result<Fd, i64> {
    if camera::there() { Ok(Fd::Camera { open: fds::fresh(), nonblock }) } else { Err(-ENODEV) }
}

pub fn events(open: u32) -> i16 {
    let c = cam();
    if camera::file() != Some(open) || c.failed || !c.wants {
        return POLLERR;
    }
    if c.bufs.iter().flatten().any(|b| b.state == State::Done) { POLLIN | POLLRDNORM } else { 0 }
}

/// The memory of the picture at `off`, to be mapped.
pub fn mapping(open: u32, off: u64, len: u64) -> Result<(u8, u16), i64> {
    let i = (off >> PLACE) as usize;
    let b = cam().bufs.get_mut(i).and_then(|b| b.as_mut()).filter(|_| camera::file() == Some(open) && off == (i as u64) << PLACE).ok_or(-EINVAL)?;
    if super::memfd::size(b.mem.0, b.mem.1).is_none_or(|size| len > size) {
        return Err(-EINVAL);
    }
    b.mapped = true;
    Ok(b.mem)
}

/// A call's argument: words of four bytes, copied out of the program's memory
/// and back.
struct Arg([u8; ARG]);

impl Arg {
    fn get(&self, at: usize) -> u32 {
        u32::from_le_bytes([self.0[at], self.0[at + 1], self.0[at + 2], self.0[at + 3]])
    }

    fn set(&mut self, at: usize, v: u32) {
        self.0[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }

    /// Everything from `at` on: `words`, then zeros.
    fn rest(&mut self, at: usize, words: &[u32]) {
        self.0[at..].fill(0);
        words.iter().enumerate().for_each(|(i, w)| self.set(at + 4 * i, *w));
    }

    fn text(&mut self, at: usize, s: &str) {
        self.0[at..at + s.len()].copy_from_slice(s.as_bytes());
    }
}

fn kind_of(fourcc: u32) -> Option<Kind> {
    [Kind::Yuy2, Kind::Nv12, Kind::Jpeg].into_iter().find(|k| number(*k) == fourcc)
}

fn number(k: Kind) -> u32 {
    u32::from_le_bytes(k.fourcc())
}

/// `v4l2_pix_format`, at its place in `v4l2_format`.
fn format(a: &mut Arg, s: &Shape) {
    const NO_FIELDS: u32 = 1;
    const MAGIC: u32 = 0xfeed_cafe;
    let (w, h) = (s.w as u32, s.h as u32);
    let line = match s.kind {
        Kind::Yuy2 => 2 * w,
        Kind::Nv12 => w,
        Kind::Jpeg => 0,
    };
    // sRGB, or JPEG's.
    let colours = if s.kind == Kind::Jpeg { 7 } else { 8 };
    a.rest(8, &[w, h, number(s.kind), NO_FIELDS, line, s.bytes(), colours, MAGIC]);
}

/// `v4l2_buffer` for picture `i`.
fn buffer(a: &mut Arg, i: usize) -> Option<()> {
    const MAPPED: u32 = 1;
    const QUEUED: u32 = 2;
    const DONE: u32 = 4;
    const MONOTONIC: u32 = 0x2000;
    let b = cam().bufs.get(i)?.as_ref()?;
    let size = cam().shape?.bytes();
    let state = match b.state {
        State::Free => 0,
        State::Queued => QUEUED,
        State::Done => QUEUED | DONE,
    };
    let us = b.at / 1000;
    a.rest(0, &[i as u32, CAPTURE, b.used, state | MONOTONIC | if b.mapped { MAPPED } else { 0 }, 1, 0]);
    a.0[24..32].copy_from_slice(&(us / 1_000_000).to_le_bytes());
    a.0[32..40].copy_from_slice(&(us % 1_000_000).to_le_bytes());
    for (at, v) in [(56, b.seq.saturating_sub(1)), (60, MMAP), (64, (i as u32) << PLACE), (72, size)] {
        a.set(at, v);
    }
    Some(())
}

/// Waits until the user said whether the program may see.
/// Waits for the user's answer, whether it may through `door`.
pub fn allowed(lx: &mut Lx, door: u16) -> Result<(), i64> {
    let until = sched::now_ms() + PATIENCE;
    loop {
        match camera::may(door, &lx.exe) {
            Answer::Yes => return Ok(()),
            Answer::Wait if sched::now_ms() < until => io::wait(Some(sched::now_ms() + LOOK))?,
            _ => return Err(-EACCES),
        }
    }
}

pub fn ioctl(lx: &mut Lx, root: u64, fd: i64, r: u64, at: u64) -> Result<i64, i64> {
    let Some(&mut Fd::Camera { open, nonblock }) = lx.fds.get(fd) else { return Err(-EINVAL) };
    let (nr, len) = (r as u8, (r >> 16 & 0x3FFF) as usize);
    // Of each call, the length its argument has.
    let right = match nr {
        0 => 104,
        2 => 64,
        4 | 5 | 64 => 208,
        8 => 20,
        9 | 15 | 17 => 88,
        18 | 19 | 38 | 39 => 4,
        21 | 22 => 204,
        26 => 80,
        74 => 44,
        75 => 52,
        _ => return Err(-ENOTTY),
    };
    if r >> 8 & 0xFF != b'V' as u64 || len != right {
        return Err(-ENOTTY);
    }
    let mut a = Arg([0; ARG]);
    if !read_into(lx, root, at, &mut a.0[..len]) {
        return Err(-EFAULT);
    }
    call(lx, open, nonblock, nr, &mut a)?;
    // What has a direction out is given back.
    if r >> 31 & 1 != 0 {
        user(lx, root, at, len as u64, true).ok_or(-EFAULT)?.copy_from_slice(&a.0[..len]);
    }
    Ok(0)
}

fn call(lx: &mut Lx, open: u32, nonblock: bool, nr: u8, a: &mut Arg) -> Result<(), i64> {
    let me = Owner::File(open);
    let mine = camera::file() == Some(open);
    let shape = camera::shape().ok_or(-ENODEV)?;
    let nth = a.get(0) as usize;
    // The kind of buffer, where each call has it.
    let kind_at = match nr {
        2 | 8 | 9 | 15 | 17 => Some(4),
        4 | 5 | 64 | 18 | 19 | 21 | 22 => Some(0),
        _ => None,
    };
    if kind_at.is_some_and(|at| a.get(at) != CAPTURE) {
        return Err(-EINVAL);
    }
    match nr {
        // QUERYCAP: it captures, and streams.
        0 => {
            const CAN: u32 = 1 | 0x20_0000 | 0x400_0000;
            a.rest(0, &[]);
            a.text(0, "uvcvideo");
            a.text(16, "USB camera");
            a.text(48, "usb-arcane-1");
            [6 << 16, CAN | 1 << 31, CAN].iter().enumerate().for_each(|(i, v)| a.set(80 + 4 * i, *v));
        }
        // ENUM_FMT
        2 => {
            let has = |k: &Kind| camera::modes().any(|m| m.kind == *k);
            let k = [Kind::Yuy2, Kind::Nv12, Kind::Jpeg].into_iter().filter(has).nth(nth).ok_or(-EINVAL)?;
            a.rest(8, &[(k == Kind::Jpeg) as u32]);
            a.text(12, match k {
                Kind::Yuy2 => "YUYV 4:2:2",
                Kind::Nv12 => "Y/UV 4:2:0",
                Kind::Jpeg => "Motion-JPEG",
            });
            a.set(44, number(k));
        }
        // G_FMT; S_FMT and TRY_FMT: the nearest there is.
        4 => format(a, &shape),
        5 | 64 => {
            let s = camera::near(kind_of(a.get(16)).unwrap_or(shape.kind), a.get(8), a.get(12), None).ok_or(-ENODEV)?;
            if nr == 5 {
                if camera::file().is_some() || !camera::free_for(me) {
                    return Err(-EBUSY);
                }
                cam().shape = Some(s);
            }
            format(a, &s);
        }
        // REQBUFS: none gives them back.
        8 => {
            if a.get(8) != MMAP {
                return Err(-EINVAL);
            }
            if !camera::free_for(me) {
                return Err(-EBUSY);
            }
            let n = nth.min(camera::BUFS);
            if n == 0 {
                if mine {
                    camera::let_go();
                }
            } else {
                let got = camera::take(me, n.max(2)).ok_or(-jinxed::linux::abi::ENOMEM)?;
                a.set(0, got as u32);
            }
            // It takes mapped ones.
            a.rest(12, &[1]);
            io::collect_if_needed();
        }
        // QUERYBUF, QBUF
        9 | 15 => {
            if !mine {
                return Err(-EINVAL);
            }
            if nr == 15 && (a.get(60) != MMAP || !camera::queue(nth)) {
                return Err(-EINVAL);
            }
            buffer(a, nth).ok_or(-EINVAL)?;
        }
        // DQBUF
        17 => loop {
            if camera::file() != Some(open) || a.get(60) != MMAP {
                return Err(-EINVAL);
            }
            if let Some(i) = camera::next() {
                buffer(a, i).ok_or(-EINVAL)?;
                break;
            }
            if cam().failed {
                return Err(if camera::there() { -EIO } else { -ENODEV });
            }
            if !cam().wants {
                return Err(-EINVAL);
            }
            if nonblock {
                return Err(-EAGAIN);
            }
            watch();
            io::wait(None)?;
        },
        // STREAMON
        18 => {
            if !mine {
                return Err(-EINVAL);
            }
            allowed(lx, camera::SEE)?;
            // Another thread may have given it back meanwhile.
            if camera::file() != Some(open) {
                return Err(-EINVAL);
            }
            if !cam().wants {
                camera::go();
            }
        }
        19 => {
            if !mine {
                return Err(if camera::free_for(me) { -EINVAL } else { -EBUSY });
            }
            camera::stop();
            wake();
        }
        // G_PARM, S_PARM: the time between pictures, as a fraction.
        21 | 22 => {
            let mut s = shape;
            if nr == 22 {
                let (n, d) = (a.get(12) as u64, a.get(16) as u64);
                if !camera::free_for(me) || cam().wants {
                    return Err(-EBUSY);
                }
                if n != 0 && d != 0 {
                    let time = (n * SECOND as u64 / d).min(u32::MAX as u64) as u32;
                    s = camera::near(s.kind, s.w as u32, s.h as u32, Some(time)).ok_or(-ENODEV)?;
                    cam().shape = Some(s);
                }
            }
            let (n, d) = fraction(s.time);
            a.rest(4, &[0x1000, 0, n, d, 0, camera::BUFS as u32]);
        }
        // ENUMINPUT, G_INPUT, S_INPUT: there is one.
        26 => {
            if nth != 0 {
                return Err(-EINVAL);
            }
            a.rest(4, &[]);
            a.text(4, "Camera 1");
            a.set(36, 2);
        }
        38 => a.set(0, 0),
        39 if nth != 0 => return Err(-EINVAL),
        39 => {}
        // ENUM_FRAMESIZES
        74 => {
            let k = kind_of(a.get(4)).ok_or(-EINVAL)?;
            let m = camera::modes().filter(|m| m.kind == k).nth(nth).ok_or(-EINVAL)?;
            a.rest(8, &[1, m.w as u32, m.h as u32]);
        }
        // ENUM_FRAMEINTERVALS
        75 => {
            let k = kind_of(a.get(4)).ok_or(-EINVAL)?;
            let m = camera::modes().find(|m| m.kind == k && (m.w as u32, m.h as u32) == (a.get(8), a.get(12))).ok_or(-EINVAL)?;
            if m.range && nth != 0 {
                return Err(-EINVAL);
            }
            let mut times = m.times().map(fraction);
            if m.range {
                let mut next = || times.next().unwrap_or((1, 30));
                let (low, high, step) = (next(), next(), next());
                a.rest(16, &[3, low.0, low.1, high.0, high.1, step.0, step.1]);
            } else {
                let (n, d) = times.nth(nth).ok_or(-EINVAL)?;
                a.rest(16, &[1, n, d]);
            }
        }
        _ => return Err(-ENXIO),
    }
    Ok(())
}

/// `time` as a fraction of a second: 1/30 for 333 333.
fn fraction(time: u32) -> (u32, u32) {
    let time = time.max(1);
    let rate = (SECOND + time / 2) / time;
    if rate > 0 && SECOND / rate == time { (1, rate) } else { (time, SECOND) }
}
