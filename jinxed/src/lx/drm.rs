//! `/dev/dri/renderD128`: the host's GPU for Linux programs, through
//! virtio-gpu's virgl (`jinxed::linux::drm` has the calls' shapes and what
//! they may ask for; `gpu` sends them). Mesa's virgl driver, unmodified,
//! draws with it; there only when the host offers it.
//!
//! Each open file is a context of its own on the host, which lets it name
//! only the resources attached to it. What a resource holds on this side is
//! memory of a memfd: one for each context, cut up among its resources, and
//! one of its own for each picture meant for others (a window's), which
//! goes to them as that memfd. The host reads and writes it, so nothing of
//! it is used again before the host said it is done; that, and what closed
//! files leave, goes on in `poll`.

use core::ptr::addr_of_mut;

use jinxed::linux::abi::{EBADF, EBUSY, EFAULT, EINVAL, EIO, EMFILE, ENODEV, ENOENT, ENOMEM, ENOTTY};
use jinxed::linux::drm::{self, req, Arg, Create, Pages, ARG, COMMANDS_MAX};
use jinxed::linux::fds::Fd;
use jinxed::linux::PAGE;
use jinxed::virtio_gpu::{self as wire, Request};

use super::io::{self, Seen};
use super::mem::user;
use super::{memfd, Lx};
use crate::{gpu, process, sched};

/// Files open at once, and of one program.
const OPENS: usize = 16;
const EACH: usize = 4;
/// Resources of one file.
/// shortcut: a program with more gets "no memory"; raise it (32 bytes each)
/// when one needs it.
const BOS: usize = 2048;
/// Pictures for others, all programs' together (each has a memfd).
const SHARED: usize = 64;
/// Buffers of commands of one file the host is not done with.
const AHEAD: usize = 8;
/// A command waits this long for room, and `WAIT` for a resource.
const PATIENCE_MS: u64 = 15_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Free,
    Live,
    /// Not used any more, which the host was not told yet, or has not done
    /// yet (its ticket is in `last`).
    Unsent,
    Going,
}

/// A resource, as one file knows it: its handle is its place, and one.
#[derive(Clone, Copy)]
struct Bo {
    state: State,
    /// Its place in `shared()` and one; 0: it is this file's alone.
    shared: u8,
    res: u32,
    /// Its pages in the file's memory.
    page: u32,
    pages: u32,
    /// The last command that uses it.
    last: u64,
}

/// What an open file has in frames of its own.
struct Ctx {
    bos: [Bo; BOS],
    pages: Pages,
}

const CTX_PAGES: u64 = (core::mem::size_of::<Ctx>() as u64).div_ceil(PAGE);

#[derive(Clone, Copy)]
struct Open {
    /// `Unsent`: closed, its resources still go; `Going`: they went.
    state: State,
    gen: u16,
    /// The program that opened it.
    leader: u32,
    ctx: u64,
    mem: (u8, u16),
    /// Its last buffers of commands, in turn, and how many it sent.
    ahead: [u64; AHEAD],
    sent: usize,
    last: u64,
}

/// A picture for others.
#[derive(Clone, Copy)]
struct Shared {
    state: State,
    res: u32,
    mem: (u8, u16),
    size: (u32, u32),
    pages: u32,
    /// A window can show it.
    shows: bool,
    /// Files that have a handle to it.
    handles: u16,
    last: u64,
}

static mut OPEN: [Open; OPENS] = [Open { state: State::Free, gen: 0, leader: 0, ctx: 0, mem: (0, 0), ahead: [0; AHEAD], sent: 0, last: 0 }; OPENS];
static mut PICTURES: [Shared; SHARED] = [Shared { state: State::Free, res: 0, mem: (0, 0), size: (0, 0), pages: 0, shows: false, handles: 0, last: 0 }; SHARED];
/// The last resource's number on the host (the screens' are the first ones).
static mut LAST: u32 = 15;

fn opens() -> &'static mut [Open; OPENS] {
    // SAFETY: jinxed runs one task at a time, and no one keeps it across a
    // switch.
    unsafe { &mut *addr_of_mut!(OPEN) }
}

fn shared() -> &'static mut [Shared; SHARED] {
    // SAFETY: as above.
    unsafe { &mut *addr_of_mut!(PICTURES) }
}

fn ctx(o: &Open) -> &'static mut Ctx {
    // SAFETY: frames taken for it in `open`, zeroed (all free), until
    // `poll` gives them back.
    unsafe { &mut *(process::frame_ptr(o.ctx) as *mut Ctx) }
}

/// The open file, still open: again after each wait, as another thread may
/// have closed it.
fn get(id: u8, gen: u16) -> Result<&'static mut Open, i64> {
    opens().get_mut(id as usize).filter(|o| o.state == State::Live && o.gen == gen).ok_or(-EBADF)
}

fn bo(o: &Open, handle: u32) -> Result<&'static mut Bo, i64> {
    let i = (handle as usize).wrapping_sub(1);
    ctx(o).bos.get_mut(i).filter(|b| b.state == State::Live).ok_or(-ENOENT)
}

pub fn gen_of(id: u8) -> Option<u16> {
    opens().get(id as usize).filter(|o| o.state == State::Live).map(|o| o.gen)
}

/// Is there such a device, for this program? Not for one kept apart: the
/// host's GPU is a lot of code to hand it.
pub fn there(lx: Option<&Lx>) -> bool {
    gpu::draws() && lx.is_none_or(|lx| lx.view.is_none())
}

/// The context of file `id` on the host.
fn number(id: usize) -> u32 {
    id as u32 + 1
}

/// Lets others run a little. Err: a signal came, or it is `late`.
fn pause(since: u64, late: i64) -> Result<(), i64> {
    let now = sched::now_ms();
    if !gpu::alive() {
        return Err(-EIO);
    }
    if now > since + PATIENCE_MS {
        return Err(late);
    }
    // shortcut: looked at every ms, for the device's interrupt is not used;
    // use it when many programs wait at once.
    io::wait(Some(now + 1))
}

/// Waits until the device takes `n` commands, `len` bytes following one.
fn room(n: usize, len: usize) -> Result<(), i64> {
    let since = sched::now_ms();
    while !gpu::room(n, len) {
        pause(since, -EBUSY)?;
    }
    Ok(())
}

fn send(ctx: u32, kind: u32, fields: &[u32]) -> Result<u64, i64> {
    gpu::submit(Request::new(kind, ctx, fields), 0, |_| {}).ok_or(-EIO)
}

pub fn open(lx: &Lx, nonblock: bool) -> Result<Fd, i64> {
    if !there(Some(lx)) {
        return Err(-ENOENT);
    }
    let since = sched::now_ms();
    // Nothing waits after this.
    let id = loop {
        if opens().iter().filter(|o| o.state == State::Live && o.leader == lx.leader).count() >= EACH {
            return Err(-EMFILE);
        }
        // What closed ones leave takes the host a moment.
        poll();
        if let Some(id) = opens().iter().position(|o| o.state == State::Free).filter(|_| gpu::room(1, 0)) {
            break id;
        }
        pause(since, -EBUSY)?;
    };
    let (mem, mgen) = memfd::new_or_collect(Pages::N as u64 * PAGE)?;
    let frames = process::frames().alloc_contiguous(CTX_PAGES).ok_or(-ENOMEM)?;
    // SAFETY: frames just taken; all zero is a `Ctx` with nothing in it.
    unsafe { core::ptr::write_bytes(process::frame_ptr(frames), 0, (CTX_PAGES * PAGE) as usize) };
    // The rest is the name the host may show: none.
    let sent = send(number(id), wire::CTX_CREATE, &[0; 18]).inspect_err(|_| process::frames().free_contiguous(frames, CTX_PAGES))?;
    memfd::keep(mem, mgen);
    let o = &mut opens()[id];
    let gen = o.gen.wrapping_add(1);
    *o = Open { state: State::Live, gen, leader: lx.leader, ctx: frames, mem: (mem, mgen), ahead: [0; AHEAD], sent: 0, last: sent };
    Ok(Fd::Drm { id: id as u8, gen, nonblock })
}

/// Tells the host of resources that go, and takes back what it is done with.
/// True: all of them are gone.
fn reclaim(id: usize) -> bool {
    let o = &opens()[id];
    let c = ctx(o);
    let mut all = true;
    for b in c.bos.iter_mut() {
        if b.state == State::Unsent && gpu::room(1, 0) {
            if let Some(s) = shared().get_mut((b.shared as usize).wrapping_sub(1)) {
                // Only this file's hold on it.
                if send(number(id), wire::CTX_DETACH, &[b.res, 0]).is_ok() {
                    s.handles -= 1;
                    b.state = State::Free;
                    io::dirty();
                }
            } else if let Ok(t) = send(0, wire::UNREF, &[b.res, 0]) {
                (b.state, b.last) = (State::Going, t);
            }
        }
        if b.state == State::Going && !gpu::busy(b.last) {
            c.pages.give(b.page, b.pages);
            b.state = State::Free;
        }
        all &= matches!(b.state, State::Free | State::Live);
    }
    all
}

/// Goes on with what is closed.
pub fn poll() {
    if !dying() {
        return;
    }
    for id in 0..OPENS {
        let o = &mut opens()[id];
        match o.state {
            State::Unsent if reclaim(id) && gpu::room(1, 0) => {
                if let Ok(t) = send(number(id), wire::CTX_DESTROY, &[]) {
                    (o.state, o.last) = (State::Going, t);
                }
            }
            State::Going if !gpu::busy(o.last) => {
                process::frames().free_contiguous(o.ctx, CTX_PAGES);
                memfd::drop(o.mem.0, o.mem.1);
                o.state = State::Free;
                io::dirty();
            }
            _ => {}
        }
    }
    for s in shared().iter_mut() {
        if s.state == State::Unsent && gpu::room(1, 0) {
            if let Ok(t) = send(0, wire::UNREF, &[s.res, 0]) {
                (s.state, s.last) = (State::Going, t);
            }
        }
        if s.state == State::Going && !gpu::busy(s.last) {
            memfd::drop(s.mem.0, s.mem.1);
            s.state = State::Free;
            io::dirty();
        }
    }
    io::collect_if_needed();
}

/// The machine slept: the host knows nothing of what the files had. They
/// are as if closed; a program that draws has to open the device again.
// shortcut: such a program's window stops until it is started again; keep a
// copy of each resource to give it back if that is ever missed.
pub fn slept() {
    for o in opens().iter_mut() {
        if o.state == State::Live {
            crate::serial::write_str("drm: a program lost what it had on the GPU\n");
            for b in ctx(o).bos.iter_mut().filter(|b| b.state == State::Live) {
                b.state = State::Unsent;
            }
            o.state = State::Unsent;
        }
    }
}

/// Has `poll` something to go on with? (Never again with a device that does
/// not answer: what it was given stays its own.)
pub fn dying() -> bool {
    let goes = |s: State| matches!(s, State::Unsent | State::Going);
    gpu::alive() && (opens().iter().any(|o| goes(o.state)) || shared().iter().any(|s| goes(s.state)))
}

/// What nothing holds goes.
pub fn sweep(seen: &Seen) {
    for (id, o) in opens().iter_mut().enumerate() {
        if o.state == State::Live && !seen.drm(id) {
            for b in ctx(o).bos.iter_mut().filter(|b| b.state == State::Live) {
                b.state = State::Unsent;
            }
            o.state = State::Unsent;
        }
    }
    for s in shared().iter_mut() {
        // Its one hold is the one here.
        if s.state == State::Live && s.handles == 0 && !seen.mem(s.mem.0 as usize) && memfd::kept(s.mem.0, s.mem.1) == 1 {
            s.state = State::Unsent;
        }
    }
}

/// What `mmap` of the file at `off` (as `MAP` told) shows: a memfd, and
/// where in it.
pub fn mapping(id: u8, gen: u16, off: u64, len: u64) -> Result<(u8, u16, u64), i64> {
    let o = get(id, gen)?;
    let b = bo(o, (off >> 32) as u32).map_err(|_| -EINVAL)?;
    let at = off & 0xFFFF_FFFF;
    if at.checked_add(len).is_none_or(|end| end > b.pages as u64 * PAGE) {
        return Err(-EINVAL);
    }
    let (mem, mgen) = match b.shared {
        0 => o.mem,
        n => shared()[n as usize - 1].mem,
    };
    Ok((mem, mgen, b.page as u64 * PAGE + at))
}

/// The commands of `res` that come last.
fn last(b: &mut Bo) -> &mut u64 {
    match b.shared {
        0 => &mut b.last,
        n => &mut shared()[n as usize - 1].last,
    }
}

/// The host's pieces of memory that are pages `from..from + n` of `mem`,
/// all there already: `add` gets each.
fn pieces(mem: (u8, u16), from: u32, n: u32, mut add: impl FnMut(u64, u32)) {
    let mut run = (0, 0);
    for i in from..from + n {
        let f = memfd::frame(mem.0, mem.1, i as u64, false).unwrap_or(0);
        if run.1 > 0 && run.0 + run.1 as u64 == f {
            run.1 += PAGE as u32;
            continue;
        }
        if run.1 > 0 {
            add(run.0, run.1);
        }
        run = (f, PAGE as u32);
    }
    if run.1 > 0 {
        add(run.0, run.1);
    }
}

/// A new resource: its handle and its number on the host.
fn create(id: u8, gen: u16, c: Create) -> Result<(u32, u32), i64> {
    let since = sched::now_ms();
    // Nothing waits after this. Each piece of its memory takes 16 bytes, a
    // page of its own at worst.
    let o = loop {
        let o = get(id, gen)?;
        reclaim(id as usize);
        if gpu::room(3, c.pages as usize * 16) {
            break o;
        }
        pause(since, -EBUSY)?;
    };
    let all = ctx(o);
    let h = all.bos.iter().position(|b| b.state == State::Free).ok_or(-ENOMEM)?;
    let place = if c.shared { Some(shared().iter().position(|s| s.state == State::Free).ok_or(-ENOMEM)?) } else { None };
    let (mem, page) = match c.shared {
        true => (memfd::new_or_collect(c.pages as u64 * PAGE)?, 0),
        false => (o.mem, all.pages.take(c.pages).ok_or(-ENOMEM)?),
    };
    if (page..page + c.pages).any(|i| memfd::frame(mem.0, mem.1, i as u64, true).is_none()) {
        if !c.shared {
            all.pages.give(page, c.pages);
        }
        io::dirty();
        return Err(-ENOMEM);
    }
    // SAFETY: as in `opens`. (Four billion are not made while arcane runs.)
    let res = unsafe {
        LAST = LAST.wrapping_add(1).max(16);
        LAST
    };
    let mut fields = [0; 12];
    fields[0] = res;
    fields[1..11].copy_from_slice(&c.words);
    send(0, wire::CREATE_3D, &fields)?;
    let mut n = 0;
    pieces(mem, page, c.pages, |_, _| n += 1);
    gpu::submit(wire::attach_backing(res, n), n as usize * 16, |to| {
        let mut to = to.chunks_exact_mut(16);
        pieces(mem, page, c.pages, |at, len| {
            if let Some(t) = to.next() {
                t[..8].copy_from_slice(&at.to_le_bytes());
                t[8..].copy_from_slice(&(len as u64).to_le_bytes());
            }
        });
    })
    .ok_or(-EIO)?;
    let last = send(number(id as usize), wire::CTX_ATTACH, &[res, 0])?;
    if let Some(p) = place {
        // It keeps its size: what the host writes, and the desktop reads,
        // stays inside it.
        let _ = memfd::add_seals(mem.0, mem.1, memfd::SEAL_SHRINK | memfd::SEAL_GROW | memfd::SEAL_SEAL, false);
        memfd::keep(mem.0, mem.1);
        shared()[p] = Shared { state: State::Live, res, mem, size: (c.words[3], c.words[4]), pages: c.pages, shows: drm::shows(&c), handles: 1, last };
    }
    all.bos[h] = Bo { state: State::Live, shared: place.map_or(0, |p| p as u8 + 1), res, page, pages: c.pages, last };
    Ok((h as u32 + 1, res))
}

/// The handle of the picture memfd `mem` is.
fn import(id: u8, gen: u16, mem: (u8, u16)) -> Result<u32, i64> {
    room(1, 0)?;
    let p = shared().iter().position(|s| s.state == State::Live && s.mem == mem).ok_or(-EINVAL)?;
    let all = ctx(get(id, gen)?);
    let which = p as u8 + 1;
    if let Some(h) = all.bos.iter().position(|b| b.state == State::Live && b.shared == which) {
        return Ok(h as u32 + 1);
    }
    let h = all.bos.iter().position(|b| b.state == State::Free).ok_or(-ENOMEM)?;
    let s = &mut shared()[p];
    s.last = send(number(id as usize), wire::CTX_ATTACH, &[s.res, 0])?;
    s.handles += 1;
    all.bos[h] = Bo { state: State::Live, shared: which, res: s.res, page: 0, pages: s.pages, last: 0 };
    Ok(h as u32 + 1)
}

/// Sends a buffer of commands.
fn commands(lx: &mut Lx, root: u64, id: u8, gen: u16, a: &Arg) -> Result<(), i64> {
    let (flags, len, at, handles, n) = (a.u32(0), a.u32(4), a.u64(8), a.u64(16), a.u32(24));
    // No fences that are files: the version told has none.
    if flags != 0 || len == 0 || len % 4 != 0 || len > COMMANDS_MAX || n as usize > BOS {
        return Err(-EINVAL);
    }
    let since = sched::now_ms();
    loop {
        let o = get(id, gen)?;
        if !gpu::busy(o.ahead[o.sent % AHEAD]) && gpu::room(1, len as usize) {
            break;
        }
        pause(since, -EBUSY)?;
    }
    let used = user(lx, root, handles, n as u64 * 4, false).ok_or(-EFAULT)?;
    let handle = |h: &[u8]| u32::from_le_bytes([h[0], h[1], h[2], h[3]]);
    let bytes = user(lx, root, at, len as u64, false).ok_or(-EFAULT)?;
    let o = get(id, gen)?;
    for h in used.chunks_exact(4) {
        bo(o, handle(h))?;
    }
    let t = gpu::submit(Request::new(wire::SUBMIT_3D, number(id as usize), &[len, 0]), len as usize, |to| to.copy_from_slice(bytes)).ok_or(-EIO)?;
    o.ahead[o.sent % AHEAD] = t;
    o.sent = o.sent.wrapping_add(1);
    for h in used.chunks_exact(4) {
        if let Ok(b) = bo(o, handle(h)) {
            *last(b) = t;
        }
    }
    Ok(())
}

/// A box of a resource goes from memory to the host, or back.
fn transfer(id: u8, gen: u16, a: &Arg, kind: u32) -> Result<(), i64> {
    room(1, 0)?;
    let b = bo(get(id, gen)?, a.u32(0))?;
    let w = |i: usize| a.u32(4 * i);
    // The box, where it is in memory, the resource, its level and rows. The
    // host checks them against what the resource has.
    *last(b) = send(number(id as usize), kind, &[w(1), w(2), w(3), w(4), w(5), w(6), w(8), 0, b.res, w(7), w(9), w(10)])?;
    Ok(())
}

/// Waits for what the host does with a resource, or only asks (`now`).
fn wait(id: u8, gen: u16, handle: u32, now: bool) -> Result<(), i64> {
    let since = sched::now_ms();
    while gpu::busy(*last(bo(get(id, gen)?, handle)?)) {
        if now {
            return Err(-EBUSY);
        }
        pause(since, -EBUSY)?;
    }
    Ok(())
}

pub fn ioctl(lx: &mut Lx, root: u64, fd: i64, r: u64, at: u64) -> Result<i64, i64> {
    let Some(&mut Fd::Drm { id, gen, .. }) = lx.fds.get(fd) else { return Err(-EBADF) };
    if r >> 8 & 0xFF != b'd' as u64 {
        return Err(-ENOTTY);
    }
    let (nr, len) = drm::call(r).ok_or(-EINVAL)?;
    let mut a = Arg([0; ARG]);
    a.0[..len].copy_from_slice(user(lx, root, at, len as u64, true).ok_or(-EFAULT)?);
    if !gpu::alive() {
        return Err(-ENODEV);
    }
    match nr {
        req::VERSION => {
            // 0.0: the first one, without fences that are files.
            a.0[..12].fill(0);
            for (at, text) in [(16, "virtio_gpu"), (32, "0"), (48, "virtio GPU")] {
                let n = a.u64(at).min(text.len() as u64);
                if a.u64(at + 8) != 0 {
                    user(lx, root, a.u64(at + 8), n, true).ok_or(-EFAULT)?.copy_from_slice(&text.as_bytes()[..n as usize]);
                }
                a.put64(at, text.len() as u64);
            }
        }
        req::GET_CAP => {
            let v = match a.u64(0) {
                // Pictures travel as files, both ways.
                5 => 3,
                // No synchronization objects.
                0x13 | 0x14 => 0,
                _ => return Err(-EINVAL),
            };
            a.put64(8, v);
        }
        req::GETPARAM => {
            let v: u32 = match a.u64(0) {
                // It draws in 3D, and tells its sets of capabilities apart.
                1 | 2 => 1,
                // No memory of the host's to map, nor contexts of other kinds.
                3..=6 => 0,
                7 => wire::VIRGL_SETS.iter().filter(|s| gpu::caps(**s).is_some()).map(|s| 1 << s).sum(),
                _ => return Err(-EINVAL),
            };
            user(lx, root, a.u64(8), 4, true).ok_or(-EFAULT)?.copy_from_slice(&v.to_le_bytes());
        }
        req::GET_CAPS => {
            let (version, caps) = gpu::caps(a.u32(0)).ok_or(-EINVAL)?;
            if a.u32(4) > version {
                return Err(-EINVAL);
            }
            let n = (a.u32(16) as usize).min(caps.len());
            user(lx, root, a.u64(8), n as u64, true).ok_or(-EFAULT)?.copy_from_slice(&caps[..n]);
        }
        req::CREATE => {
            let (handle, res) = create(id, gen, drm::create(&a).ok_or(-EINVAL)?)?;
            a.put(40, handle);
            a.put(44, res);
        }
        req::INFO => {
            let b = bo(get(id, gen)?, a.u32(0))?;
            a.put(4, b.res);
            a.put(8, b.pages * PAGE as u32);
            a.put(12, 0);
        }
        req::MAP => {
            bo(get(id, gen)?, a.u32(8))?;
            a.put64(0, (a.u32(8) as u64) << 32);
        }
        req::TO_HOST => transfer(id, gen, &a, wire::TO_HOST_3D)?,
        req::FROM_HOST => transfer(id, gen, &a, wire::FROM_HOST_3D)?,
        req::EXECBUFFER => commands(lx, root, id, gen, &a)?,
        req::WAIT => wait(id, gen, a.u32(0), a.u32(4) & 1 != 0)?,
        req::GEM_CLOSE => {
            bo(get(id, gen)?, a.u32(0)).map_err(|_| -EINVAL)?.state = State::Unsent;
            reclaim(id as usize);
            io::collect_if_needed();
        }
        req::HANDLE_TO_FD => {
            const CLOEXEC: u32 = 0o2000000;
            let n = bo(get(id, gen)?, a.u32(0))?.shared;
            // The others' memory is with the rest of the program's.
            let (mem, mgen) = shared().get((n as usize).wrapping_sub(1)).ok_or(-EINVAL)?.mem;
            let f = lx.fds.open(Fd::Mem { id: mem, gen: mgen, pos: 0, ro: false }, a.u32(4) & CLOEXEC != 0).ok_or(-EMFILE)?;
            a.put(8, f as u32);
        }
        req::FD_TO_HANDLE => {
            let Some(&mut Fd::Mem { id: mem, gen: mgen, .. }) = lx.fds.get(a.u32(8) as i32 as i64) else { return Err(-EBADF) };
            let handle = import(id, gen, (mem, mgen))?;
            a.put(0, handle);
        }
        _ => return Err(-EINVAL),
    }
    user(lx, root, at, len as u64, true).ok_or(-EFAULT)?.copy_from_slice(&a.0[..len]);
    Ok(0)
}

/// Is memfd `mem` a picture a window of `w` x `h` can show, its rows
/// `stride` bytes apart from byte `offset` on?
pub fn picture(mem: (u8, u16), w: i32, h: i32, offset: u32, stride: u32) -> bool {
    let s = shared().iter().find(|s| s.state == State::Live && s.mem == mem && s.shows);
    s.is_some_and(|s| drm::holds(s.size, s.pages, (w, h), offset, stride))
}

/// Is memfd `mem` a program's picture on the host?
pub fn is_picture(mem: (u8, u16)) -> bool {
    shared().iter().any(|s| s.state == State::Live && s.mem == mem)
}

/// Asks the host to write picture `mem`, as the commands before drew it, in
/// its memory: the ticket to wait for. None: no room now.
pub fn fetch(mem: (u8, u16), w: u32, h: u32, stride: u32) -> Option<u64> {
    let s = shared().iter_mut().find(|s| s.state == State::Live && s.mem == mem)?;
    if !gpu::room(1, 0) {
        return None;
    }
    s.last = send(0, wire::FROM_HOST_3D, &[0, 0, 0, w, h, 1, 0, 0, s.res, 0, stride, 0]).ok()?;
    Some(s.last)
}
