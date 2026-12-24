//! Gamepads for Linux programs: `/dev/input/eventN` (`jinxed::usb::pad`), as
//! games and SDL read them. Keyboards and mice are not there: a program
//! hears of those only in its own window.

use core::ptr::addr_of_mut;

use jinxed::fs;
use jinxed::linux::abi::{EAGAIN, EFAULT, EINVAL, ENODEV, ENOENT, PADS};
use jinxed::linux::fds::Fd;
use jinxed::linux::notify::Did;
use jinxed::tasks::Slots;
use jinxed::usb::pad::{event, Pad};

use super::io::{POLLHUP, POLLIN};
use super::mem::user;
use super::misc::{mono_ns, real_ns};
use super::Lx;
use crate::{input, sched};

const NONBLOCK: u32 = 0o4000;
const POLLERR: i16 = 0x8;

/// Task slots waiting for any gamepad.
static mut WAITERS: Slots = Slots::EMPTY;

fn waiters() -> &'static mut Slots {
    // SAFETY: jinxed runs one thing at a time.
    unsafe { &mut *addr_of_mut!(WAITERS) }
}

/// A gamepad has something new, or is gone.
pub fn changed() {
    super::io::changed();
    for slot in waiters().iter() {
        sched::wake_slot(slot);
    }
}

/// Gamepad `n` was plugged in, or taken out: programs that watch the folder
/// hear of it.
pub fn plugged(n: u8, did: Did) {
    let mut path = [0u8; PADS.len() + 7];
    path[..PADS.len()].copy_from_slice(PADS.as_bytes());
    path[PADS.len()..].copy_from_slice(b"/event0");
    path[PADS.len() + 6] += n;
    if let Ok(p) = core::str::from_utf8(&path) {
        fs::did(p, did);
    }
}

fn get(id: u8, gen: u16) -> Option<&'static Pad> {
    input::pad(id as usize).filter(|p| p.gen == gen)
}

pub fn there(id: u8) -> bool {
    input::pad(id as usize).is_some()
}

pub fn open(id: u8, flags: u32) -> Result<Fd, i64> {
    let p = input::pad(id as usize).ok_or(-ENOENT)?;
    // Only what comes from now on.
    Ok(Fd::Input { open: jinxed::linux::fds::fresh(), id, gen: p.gen, seen: p.count, nonblock: flags & NONBLOCK != 0, mono: false })
}

/// The events of `file` not seen yet, as many as fit.
pub fn read(lx: &mut Lx, root: u64, fd: i64, buf: u64, len: u64) -> Result<i64, i64> {
    let short = lx.compat;
    let size = if short { 16 } else { 24 };
    if len < size {
        return Err(-EINVAL);
    }
    loop {
        let Some(&mut Fd::Input { id, gen, mut seen, nonblock, mono, .. }) = lx.fds.get(fd) else { return Err(-EINVAL) };
        let p = get(id, gen).ok_or(-ENODEV)?;
        let (now, clock) = (sched::now_ms(), if mono { mono_ns() } else { real_ns() });
        let mut done = 0;
        while let (true, Some((e, next))) = (done + size <= len, p.next(seen)) {
            let ns = clock.saturating_sub(now.saturating_sub(e.at) * 1_000_000);
            let (bytes, n) = event(&e, ns, short);
            user(lx, root, buf + done, size, true).ok_or(-EFAULT)?.copy_from_slice(&bytes[..n]);
            (done, seen) = (done + size, next);
        }
        if done > 0 {
            if let Some(Fd::Input { seen: s, .. }) = lx.fds.get(fd) {
                *s = seen;
            }
            return Ok(done as i64);
        }
        if nonblock {
            return Err(-EAGAIN);
        }
        watch();
        super::io::wait(None)?;
    }
}

pub fn events(id: u8, gen: u16, seen: u32) -> i16 {
    match get(id, gen) {
        None => POLLHUP | POLLERR,
        Some(p) if p.count != seen => POLLIN,
        Some(_) => 0,
    }
}

pub fn watch() {
    waiters().add(sched::current_slot());
}

/// The task in `slot` waits for no gamepad anymore.
pub fn ended(slot: usize) {
    waiters().remove(slot);
}

pub fn ioctl(lx: &mut Lx, root: u64, fd: i64, req: u64, arg: u64) -> Result<i64, i64> {
    // For this program only, and the clock events are told in.
    const GRAB: u64 = 0x4004_4590;
    const CLOCK: u64 = 0x4004_45A0;
    let Some(&mut Fd::Input { id, gen, .. }) = lx.fds.get(fd) else { return Err(-EINVAL) };
    // 32 bits of it count: musl's ioctl takes an int, and a reading one's
    // top bit is set.
    let req = req as u32 as u64;
    let p = get(id, gen).ok_or(-ENODEV)?;
    let (nr, size) = (req as u8, req >> 16 & 0x3FFF);
    match req {
        GRAB => Ok(0),
        CLOCK => {
            let clock = user(lx, root, arg, 4, false).ok_or(-EFAULT)?;
            let on = match clock[0] {
                0 => false,
                1 | 7 => true,
                _ => return Err(-EINVAL),
            };
            if let Some(Fd::Input { mono, .. }) = lx.fds.get(fd) {
                *mono = on;
            }
            Ok(0)
        }
        // Reading ones of type 'E'. Where it is, and its serial number.
        _ if req >> 30 != 2 || req >> 8 & 0xFF != 0x45 => Err(-EINVAL),
        _ if matches!(nr, 7 | 8) => Err(-ENOENT),
        _ => {
            let n = p.answer(nr, user(lx, root, arg, size, true).ok_or(-EFAULT)?).ok_or(-EINVAL)?;
            // Those of a size the program chooses say how much there was.
            Ok(if (6..0x40).contains(&nr) { n as i64 } else { 0 })
        }
    }
}
