//! `/dev/snd`: sound for Linux programs, as ALSA's kernel side has it
//! (`jinxed::linux::alsa` keeps the shapes and the places). Each program that
//! plays has a stream of its own, mixed with the others by the timer
//! (`sound::tick`), and each that records gets what the microphone hears, if
//! the user lets it (`camera`).

use core::ptr::addr_of_mut;

use jinxed::linux::abi::{Snd, EAGAIN, EBADFD, EBUSY, EFAULT, EINVAL, ENOENT, ENOMEM, ENOTTY, ENXIO};
use jinxed::linux::alsa::{self, req, After, State, Stream, FRAME};
use jinxed::linux::fds::Fd;
use jinxed::linux::PAGE;
use jinxed::tasks::Slots;

use super::io::{self, Seen, POLLIN, POLLNVAL, POLLOUT};
use super::mem::user;
use super::{memfd, misc, Lx};
use crate::{camera, process, sched, sound};

/// Streams that play, then those that record.
const PLAYS: usize = 8;
const RECORDS: usize = 4;
const ALL: usize = PLAYS + RECORDS;
const POLLERR: i16 = 0x8;
const POLLRDNORM: i16 = 0x40;
const POLLWRNORM: i16 = 0x100;
/// What programs are told of ALSA's version.
const PCM_VERSION: u32 = 0x2000F;
const CTL_VERSION: u32 = 0x20009;

struct Sub {
    used: bool,
    gen: u16,
    s: Stream,
    /// Its ring: a memfd, for programs that map it.
    ring: Option<(u8, u16)>,
}

static mut SUBS: [Sub; ALL] = [const { Sub { used: false, gen: 0, s: Stream::new(false), ring: None } }; ALL];
/// Who waits for each stream, then for the volume to change.
static mut WAITERS: [Slots; ALL + 1] = [Slots::EMPTY; ALL + 1];

fn subs() -> &'static mut [Sub; ALL] {
    // SAFETY: jinxed runs one task at a time, and the timer only while a
    // program or no one runs.
    unsafe { &mut *addr_of_mut!(SUBS) }
}

fn waiters() -> &'static mut [Slots; ALL + 1] {
    // SAFETY: as above.
    unsafe { &mut *addr_of_mut!(WAITERS) }
}

fn sub(id: u8, gen: u16) -> Option<&'static mut Sub> {
    subs().get_mut(id as usize).filter(|s| s.used && s.gen == gen)
}

pub fn gen_of(id: u8) -> Option<u16> {
    subs().get(id as usize).filter(|s| s.used).map(|s| s.gen)
}

/// Is there such a device now? A card, something to play on, a microphone.
pub fn there(what: Snd) -> bool {
    match what {
        Snd::Control => sound::name().is_some() || sound::hears(),
        Snd::Play => sound::name().is_some(),
        Snd::Record => sound::hears(),
    }
}

pub fn open(what: Snd, nonblock: bool) -> Result<Fd, i64> {
    if !there(what) {
        return Err(-ENOENT);
    }
    if what == Snd::Control {
        return Ok(Fd::Ctl { open: jinxed::linux::fds::fresh(), seen: None, nonblock });
    }
    let capture = what == Snd::Record;
    let range = if capture { PLAYS..ALL } else { 0..PLAYS };
    let free = || subs()[range.clone()].iter().position(|s| !s.used);
    let i = free().or_else(|| {
        io::collect();
        free()
    });
    let id = range.start + i.ok_or(-EBUSY)?;
    let s = &mut subs()[id];
    *s = Sub { used: true, gen: s.gen.wrapping_add(1), s: Stream::new(capture), ring: None };
    Ok(Fd::Pcm { id: id as u8, gen: s.gen, nonblock })
}

/// The device `id` is a stream of.
pub fn what(id: u8) -> Snd {
    if (id as usize) < PLAYS { Snd::Play } else { Snd::Record }
}

fn drop_ring(s: &mut Sub) {
    if let Some((mem, gen)) = s.ring.take() {
        memfd::drop(mem, gen);
    }
}

/// The ring of a stream, to be mapped.
pub fn ring(id: u8, gen: u16) -> Option<(u8, u16)> {
    sub(id, gen)?.ring
}

/// Frees the streams nothing holds.
pub fn sweep(seen: &Seen) {
    for (id, s) in subs().iter_mut().enumerate() {
        if s.used && !seen.snd(id) {
            drop_ring(s);
            s.used = false;
            wake(id);
        }
    }
}

fn wake(i: usize) {
    if !waiters()[i].is_empty() {
        for slot in waiters()[i].iter() {
            sched::wake_slot(slot);
        }
    }
    io::changed();
}

pub fn watch(id: u8) {
    waiters()[id as usize].add(sched::current_slot());
}

pub fn watch_volume() {
    waiters()[ALL].add(sched::current_slot());
}

/// The task in `slot` waits for no stream anymore.
pub fn ended(slot: usize) {
    for w in waiters().iter_mut() {
        w.remove(slot);
    }
}

/// The volume changed.
pub fn volume_changed() {
    wake(ALL);
}

pub fn events(id: u8, gen: u16) -> i16 {
    let Some(s) = sub(id, gen) else { return POLLNVAL };
    let ok = if s.s.capture { POLLIN | POLLRDNORM } else { POLLOUT | POLLWRNORM };
    match s.s.ready() {
        Some(true) => ok,
        Some(false) => 0,
        None => ok | POLLERR,
    }
}

/// `seen`: the volume a program that listens to it was last told.
pub fn volume_events(seen: Option<u8>) -> i16 {
    if seen.is_some_and(|v| v != sound::volume()) { POLLIN | POLLRDNORM } else { 0 }
}

/// Copies `n` frames between the ring `mem` from frame `at` on (it does not
/// go round) and memory; `into` the ring or out of it.
fn copy((mem, gen): (u8, u16), at: u64, n: u64, buf: *mut u8, into: bool) {
    let (mut from, end) = (at * FRAME, (at + n) * FRAME);
    let mut buf = buf;
    while from < end {
        let k = (PAGE - from % PAGE).min(end - from) as usize;
        let Some(f) = memfd::frame(mem, gen, from / PAGE, false) else { return };
        // SAFETY: inside a frame of the ring, and `k` bytes of `buf` the
        // caller has. They may be the same frame: a program can write the
        // ring it mapped.
        unsafe {
            let p = process::frame_ptr(f).add((from % PAGE) as usize);
            let (src, to) = if into { (buf as *const u8, p) } else { (p as *const u8, buf) };
            core::ptr::copy(src, to, k);
            buf = buf.add(k);
        }
        from += k as u64;
    }
}

/// Adds what every stream plays to `out` (left, right...), at `volume`
/// percent. From the timer.
pub fn play(out: &mut [i16], volume: u8) {
    let mut block = [0i16; 256];
    for id in 0..PLAYS {
        let sub = &mut subs()[id];
        let Some(ring) = sub.ring.filter(|_| sub.used) else { continue };
        for out in out.chunks_mut(block.len()) {
            if !sub.s.runs() {
                break;
            }
            let all = out.len() as u64 / 2;
            let (at, n) = sub.s.card(all, misc::mono_ns());
            let first = n.min(sub.s.buffer - at);
            copy(ring, at, first, block.as_mut_ptr().cast(), false);
            copy(ring, 0, n - first, block[first as usize * 2..].as_mut_ptr().cast(), false);
            for (o, b) in out.iter_mut().zip(&block[..n as usize * 2]) {
                *o = o.saturating_add((*b as i32 * volume as i32 / 100) as i16);
            }
        }
        if sub.s.ready() != Some(false) {
            wake(id);
        }
    }
}

/// Does a program record?
pub fn listening() -> bool {
    subs()[PLAYS..].iter().any(|s| s.used && s.s.runs())
}

/// Does a program have the microphone, even if it does not listen now?
pub fn held() -> bool {
    subs()[PLAYS..].iter().any(|s| s.used)
}

/// The user took the leave of one that records back: all have to ask again,
/// and those that still have it hear a break only.
pub fn silence() {
    for id in PLAYS..ALL {
        let s = &mut subs()[id];
        s.s.silence();
        wake(id);
    }
}

/// Whether stream `id` may start to record: what `Stream::start` wants to
/// know, at once after this. It may wait for the user's answer.
fn begin(lx: &mut Lx, id: u8, gen: u16) -> Result<(), i64> {
    let heard = sub(id, gen).is_some_and(|s| s.s.heard);
    if !heard || !crate::ui::locked() {
        super::video::allowed(lx, camera::HEAR)?;
        if !heard {
            camera::hears(&lx.exe);
        }
    }
    Ok(())
}

/// Gives every program that records what the microphone heard. From the
/// timer.
pub fn hear(heard: &[i16]) {
    for id in PLAYS..ALL {
        let sub = &mut subs()[id];
        let Some(ring) = sub.ring.filter(|_| sub.used) else { continue };
        for part in heard.chunks(960) {
            if !sub.s.runs() {
                break;
            }
            let (at, n) = sub.s.card(part.len() as u64 / 2, misc::mono_ns());
            let first = n.min(sub.s.buffer - at);
            let p = part.as_ptr().cast::<u8>().cast_mut();
            copy(ring, at, first, p, true);
            copy(ring, 0, n - first, p.wrapping_add((first * FRAME) as usize), true);
        }
        if sub.s.ready() != Some(false) {
            wake(id);
        }
    }
}

/// The `N` bytes a call's argument names, to be read and changed.
fn arg<const N: usize>(lx: &mut Lx, root: u64, at: u64) -> Result<&'static mut [u8; N], i64> {
    user(lx, root, at, N as u64, true).and_then(|b| b.try_into().ok()).ok_or(-EFAULT)
}

fn number(lx: &mut Lx, root: u64, at: u64) -> Result<i32, i64> {
    Ok(i32::from_le_bytes(user(lx, root, at, 4, false).ok_or(-EFAULT)?.try_into().unwrap()))
}

fn put(lx: &mut Lx, root: u64, at: u64, bytes: &[u8]) -> Result<i64, i64> {
    user(lx, root, at, bytes.len() as u64, true).ok_or(-EFAULT)?.copy_from_slice(bytes);
    Ok(0)
}

fn pcm_info(p: &mut [u8; 288], capture: bool, n: u32) {
    let range = if capture { PLAYS..ALL } else { 0..PLAYS };
    let free = subs()[range.clone()].iter().filter(|s| !s.used).count();
    alsa::pcm_info(p, capture, sound::card_name(capture), n, range.len() as u32, free as u32);
}

/// `ioctl` on `controlC0`.
pub fn control(lx: &mut Lx, root: u64, fd: i64, r: u64, at: u64) -> Result<i64, i64> {
    match r {
        req::CTL_VERSION => put(lx, root, at, &CTL_VERSION.to_le_bytes()),
        req::CARD_INFO => {
            alsa::card_info(arg(lx, root, at)?, sound::card_name(false));
            Ok(0)
        }
        // One device; no other kind of thing.
        req::PCM_NEXT => {
            let next = if number(lx, root, at)? < 0 { 0i32 } else { -1 };
            put(lx, root, at, &next.to_le_bytes())
        }
        req::HWDEP_NEXT | req::RAWMIDI_NEXT => put(lx, root, at, &(-1i32).to_le_bytes()),
        req::POWER_STATE => put(lx, root, at, &0i32.to_le_bytes()),
        req::PCM_PREFER => Ok(0),
        req::PCM_INFO => {
            let p = arg(lx, root, at)?;
            let (device, n, capture) = alsa::pcm_asked(p);
            if device != 0 || !there(if capture { Snd::Record } else { Snd::Play }) {
                return Err(-ENOENT);
            }
            if n as usize >= if capture { RECORDS } else { PLAYS } {
                return Err(-ENXIO);
            }
            pcm_info(p, capture, n);
            Ok(0)
        }
        req::ELEM_LIST => {
            let mut id = [0; 64];
            match alsa::elem_list(arg(lx, root, at)?, &mut id) {
                Some(ids) => put(lx, root, ids, &id),
                None => Ok(0),
            }
        }
        req::ELEM_INFO => alsa::elem_info(arg(lx, root, at)?).then_some(0).ok_or(-ENOENT),
        req::ELEM_READ => alsa::elem_read(arg(lx, root, at)?, sound::volume()).then_some(0).ok_or(-ENOENT),
        req::ELEM_WRITE => {
            let v = alsa::elem_write(arg(lx, root, at)?).ok_or(-ENOENT)??;
            let changed = v != sound::volume();
            sound::set_volume(v);
            Ok(changed as i64)
        }
        req::SUBSCRIBE => {
            let on = number(lx, root, at)?;
            let Some(Fd::Ctl { seen, .. }) = lx.fds.get(fd) else { return Err(-EINVAL) };
            if on < 0 {
                let is = seen.is_some() as i32;
                return put(lx, root, at, &is.to_le_bytes());
            }
            *seen = (on != 0).then(sound::volume);
            Ok(0)
        }
        _ => Err(-ENOTTY),
    }
}

/// `read` of `controlC0`: the volume changed.
pub fn read_events(lx: &mut Lx, root: u64, fd: i64, buf: u64, len: u64) -> Result<i64, i64> {
    let event = alsa::volume_event();
    if len < event.len() as u64 {
        return Err(-EINVAL);
    }
    loop {
        let Some(Fd::Ctl { seen, nonblock, .. }) = lx.fds.get(fd) else { return Err(-EBADFD) };
        let nonblock = *nonblock;
        if seen.is_none() {
            return Err(-EBADFD);
        }
        if volume_events(*seen) != 0 {
            *seen = Some(sound::volume());
            put(lx, root, buf, &event)?;
            return Ok(event.len() as i64);
        }
        if nonblock {
            return Err(-EAGAIN);
        }
        watch_volume();
        io::wait(None)?;
    }
}

/// Gives stream `s` the shape a program asks for, and its ring.
fn set_shape(s: &mut Sub, p: &mut [u8; alsa::PARAMS]) -> Result<i64, i64> {
    let shape = alsa::refine(p, true)?;
    let size = (shape.1 as u64 * FRAME).next_multiple_of(PAGE);
    s.s.shape(shape)?;
    // The old one stays as long as a program maps it.
    drop_ring(s);
    let made = memfd::new_unnamed(size).and_then(|(mem, gen)| {
        memfd::keep(mem, gen);
        s.ring = Some((mem, gen));
        // All of it now: the timer cannot wait for memory.
        (0..size / PAGE).all(|n| memfd::frame(mem, gen, n, true).is_some()).then_some(0).ok_or(-ENOMEM)
    });
    if made.is_err() {
        drop_ring(s);
        s.s.free()?;
    }
    made
}

/// `ioctl` on `pcmC0D0p` and `pcmC0D0c`.
pub fn pcm(lx: &mut Lx, root: u64, fd: i64, r: u64, at: u64) -> Result<i64, i64> {
    let Some(&mut Fd::Pcm { id, gen, nonblock }) = lx.fds.get(fd) else { return Err(-EINVAL) };
    let s = sub(id, gen).ok_or(-EBADFD)?;
    let starts = s.s.capture && (r == req::START && s.s.state == State::Prepared || r == req::PAUSE && at == 0 && s.s.state == State::Paused);
    if starts {
        begin(lx, id, gen)?;
    }
    // It may be another's after a wait.
    let s = sub(id, gen).ok_or(-EBADFD)?;
    let now = misc::mono_ns();
    // Its times are the program's clock's: the day's, or since the start.
    let ahead = if s.s.clock == 0 { misc::real_ns() - now } else { 0 };
    let time = |ns| ns + ahead;
    let late = if s.s.runs() && !s.s.capture { sound::late() } else { 0 };
    match r {
        req::VERSION => return put(lx, root, at, &PCM_VERSION.to_le_bytes()),
        req::INFO => pcm_info(arg(lx, root, at)?, s.s.capture, if s.s.capture { id as u32 - PLAYS as u32 } else { id as u32 }),
        req::TSTAMP | req::USER_VERSION => {}
        req::TTSTAMP => s.s.set_clock(number(lx, root, at)? as u32)?,
        req::HW_REFINE => alsa::refine(arg(lx, root, at)?, false).map(|_| ())?,
        req::HW_PARAMS => return set_shape(s, arg(lx, root, at)?),
        req::HW_FREE => {
            s.s.free()?;
            drop_ring(s);
        }
        req::SW_PARAMS => s.s.rules(arg(lx, root, at)?)?,
        req::STATUS | req::STATUS_EXT => s.s.status(arg(lx, root, at)?, late, time),
        req::DELAY => {
            s.s.check()?;
            return put(lx, root, at, &(s.s.waiting() + late).to_le_bytes());
        }
        req::HWSYNC => s.s.check()?,
        req::SYNC_PTR => s.s.sync(arg(lx, root, at)?, time)?,
        req::CHANNEL_INFO => alsa::channel_info(arg(lx, root, at)?)?,
        req::PREPARE => s.s.prepare()?,
        req::RESET => s.s.check()?,
        req::START => s.s.start(now, starts)?,
        req::DROP => s.s.stop()?,
        req::PAUSE => s.s.pause(at != 0, starts)?,
        req::XRUN => s.s.fail()?,
        req::REWIND | req::FORWARD => {
            let n = arg::<8>(lx, root, at)?;
            let moved = s.s.slide(u64::from_le_bytes(*n), r == req::FORWARD)?;
            *n = moved.to_le_bytes();
        }
        req::DRAIN => {
            if s.s.drain(now)? == After::Wait {
                if nonblock {
                    return Err(-EAGAIN);
                }
                while sub(id, gen).is_some_and(|s| s.s.state == State::Draining) {
                    watch(id);
                    io::wait(None)?;
                }
            }
        }
        req::WRITEI | req::READI => {
            let a = arg::<24>(lx, root, at)?;
            let word = |i: usize| u64::from_le_bytes(a[i..i + 8].try_into().unwrap());
            let r = transfer(lx, root, (id, gen), nonblock, word(8), word(16), r == req::READI);
            let done = arg::<24>(lx, root, at)?;
            done[..8].copy_from_slice(&r.unwrap_or_else(|e| e).to_le_bytes());
            return r.map(|_| 0);
        }
        _ => return Err(-ENOTTY),
    }
    // What was changed may be what another thread waits for.
    if !matches!(r, req::STATUS | req::STATUS_EXT | req::SYNC_PTR | req::INFO) {
        wake(id as usize);
    }
    Ok(0)
}

/// Moves `frames` frames between the program's `buf` and stream `id`: how
/// many it did, all of them unless `nonblock` or something went wrong.
fn transfer(lx: &mut Lx, root: u64, (id, gen): (u8, u16), nonblock: bool, buf: u64, frames: u64, reads: bool) -> Result<i64, i64> {
    let mut done = 0;
    let end = loop {
        let Some(s) = sub(id, gen).filter(|s| s.s.capture == reads) else { break -EBADFD };
        let Some(ring) = s.ring else { break -EBADFD };
        if done == frames {
            break 0;
        }
        if let Err(e) = s.s.may_move() {
            break e;
        }
        if s.s.wanted(frames) {
            if let Err(e) = begin(lx, id, gen) {
                break e;
            }
            if let Some(s) = sub(id, gen) {
                let _ = s.s.start(misc::mono_ns(), true);
            }
            continue;
        }
        let (at, n) = s.s.next(frames - done);
        if n == 0 {
            if nonblock {
                break -EAGAIN;
            }
            watch(id);
            if let Err(e) = io::wait(None) {
                break e;
            }
            continue;
        }
        let Some(b) = buf.checked_add(done * FRAME).and_then(|b| user(lx, root, b, n * FRAME, reads)) else { break -EFAULT };
        copy(ring, at, n, b.as_mut_ptr(), !reads);
        s.s.moved_by(n, misc::mono_ns());
        done += n;
    };
    if done > 0 || end == 0 { Ok(done as i64) } else { Err(end) }
}
