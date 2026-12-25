//! Moving bytes from one file to another without the program's help:
//! `sendfile`, `copy_file_range`, `splice`, `tee`, `vmsplice`.
//!
//! They go through a piece of memory the program has only meanwhile, so
//! that each kind of file is read and written as `read` and `write` do.

use jinxed::fs::Path;
use jinxed::linux::abi::*;
use jinxed::linux::fds::Fd;

use super::mem::{self, user};
use super::{files, io, opens, pipe, Lx, IO_MAX};
use crate::process::Space;

const PIECE: u64 = 64 << 10;

/// Calls `f` with where `PIECE` bytes of the program's memory are.
fn through(s: &mut Space, lx: &mut Lx, f: impl FnOnce(&mut Space, &mut Lx, u64) -> Result<i64, i64>) -> Result<i64, i64> {
    const PRIVATE_ANONYMOUS: u64 = 0x22;
    let at = mem::mmap(lx, s.root, [0, PIECE, 3, PRIVATE_ANONYMOUS, u64::MAX, 0])? as u64;
    let r = f(s, lx, at);
    let _ = mem::munmap(lx, s.root, at, PIECE);
    r
}

/// The offset at `ptr` (0: none).
fn offset(lx: &mut Lx, root: u64, ptr: u64) -> Result<Option<u64>, i64> {
    if ptr == 0 {
        return Ok(None);
    }
    let v = i64::from_le_bytes(user(lx, root, ptr, 8, true).ok_or(-EFAULT)?.try_into().unwrap());
    if v < 0 { Err(-EINVAL) } else { Ok(Some(v as u64)) }
}

/// The offset is `to` now: at `ptr`, or (0) the file's own.
fn moved(lx: &mut Lx, root: u64, ptr: u64, fd: i64, to: u64) -> Result<(), i64> {
    if ptr == 0 {
        files::set_pos(lx, fd, to);
    } else {
        user(lx, root, ptr, 8, true).ok_or(-EFAULT)?.copy_from_slice(&to.to_le_bytes());
    }
    Ok(())
}

/// Where the next byte of `fd`, a file one can seek in, is read or written,
/// and whether it only appends. `None`: another kind.
fn place(lx: &mut Lx, fd: i64) -> Result<Option<(u64, bool)>, i64> {
    Ok(match *lx.fds.get(fd).ok_or(-EBADF)? {
        Fd::File { open } => {
            let o = opens::get(open);
            Some((o.pos, o.flags & O_APPEND != 0))
        }
        Fd::Mem { pos, .. } => Some((pos, false)),
        _ => None,
    })
}

/// Up to `len` bytes of `from` at `at` go to `to` (at `to_at`, or where it
/// goes on). Returns how many did.
fn copy(s: &mut Space, lx: &mut Lx, from: i64, at: u64, to: i64, to_at: Option<u64>, len: u64) -> Result<i64, i64> {
    let len = len.min(IO_MAX);
    through(s, lx, |s, lx, buf| {
        let mut done = 0;
        while done < len {
            let r = files::read(s, lx, from, buf, (len - done).min(PIECE), Some(at + done));
            let got = match r {
                Ok(n) => n as u64,
                Err(_) if done > 0 => break,
                Err(e) => return Err(e),
            };
            if got == 0 {
                break;
            }
            match files::write(lx, s.root, to, buf, got, to_at.map(|t| t + done)) {
                Ok(n) => {
                    done += n as u64;
                    if (n as u64) < got {
                        break;
                    }
                }
                Err(_) if done > 0 => break,
                Err(e) => return Err(e),
            }
        }
        Ok(done as i64)
    })
}

/// `sendfile(out, in, offset, count)`.
pub fn sendfile(s: &mut Space, lx: &mut Lx, to: i64, from: i64, ptr: u64, len: u64) -> Result<i64, i64> {
    let at = offset(lx, s.root, ptr)?;
    let (pos, _) = place(lx, from)?.ok_or(-EINVAL)?;
    if place(lx, to)?.is_some_and(|(_, append)| append) {
        return Err(-EINVAL);
    }
    if len == 0 && files::open_flags(*lx.fds.get(to).ok_or(-EBADF)?) & O_ACCMODE == O_RDONLY {
        return Err(-EBADF);
    }
    let at = at.unwrap_or(pos);
    let n = copy(s, lx, from, at, to, None, len)?;
    moved(lx, s.root, ptr, from, at + n as u64)?;
    Ok(n)
}

/// What a file is, to know one opened twice.
fn same(lx: &mut Lx, a: i64, b: i64) -> bool {
    let mut what = |fd| match lx.fds.get(fd) {
        Some(Fd::File { open }) => (Some(opens::get(*open).path), None),
        Some(Fd::Mem { id, gen, .. }) => (None::<Path>, Some((*id, *gen))),
        _ => (None, None),
    };
    what(a) == what(b)
}

/// `copy_file_range(in, offset, out, offset, len, flags)`.
pub fn copy_file_range(s: &mut Space, lx: &mut Lx, a: [u64; 6]) -> Result<i64, i64> {
    let (from, to, len) = (a[0] as i32 as i64, a[2] as i32 as i64, a[4]);
    for fd in [from, to] {
        if matches!(lx.fds.get(fd), Some(Fd::Dir { .. })) {
            return Err(-EISDIR);
        }
    }
    let (pos, _) = place(lx, from)?.ok_or(-EINVAL)?;
    let (to_pos, append) = place(lx, to)?.ok_or(-EINVAL)?;
    let at = offset(lx, s.root, a[1])?.unwrap_or(pos);
    let to_at = offset(lx, s.root, a[3])?.unwrap_or(to_pos);
    if a[5] != 0 {
        return Err(-EINVAL);
    }
    if append {
        return Err(-EBADF);
    }
    if at.max(to_at).checked_add(len).is_none_or(|e| e > i64::MAX as u64) {
        return Err(-EOVERFLOW);
    }
    if same(lx, from, to) && at < to_at + len && to_at < at + len {
        return Err(-EINVAL);
    }
    let n = copy(s, lx, from, at, to, Some(to_at), len)?;
    moved(lx, s.root, a[1], from, at + n as u64)?;
    moved(lx, s.root, a[3], to, to_at + n as u64)?;
    Ok(n)
}

const NONBLOCK: u64 = 2;
/// SPLICE_F_MOVE, NONBLOCK, MORE, GIFT: only the second changes anything.
const FLAGS: u64 = 15;

/// The pipe `fd` is, if it is one: its id, whether it is the writing end
/// (`both` if it is both), and whether not to wait.
fn pipe_of(lx: &mut Lx, fd: i64, flags: u64, both: bool) -> Result<Option<(u8, u16, bool, bool)>, i64> {
    Ok(match *lx.fds.get(fd).ok_or(-EBADF)? {
        Fd::Pipe { id, gen, write, nonblock } => Some((id, gen, write, nonblock || flags & NONBLOCK != 0)),
        Fd::Fifo { id, gen, nonblock } => Some((id, gen, both, nonblock || flags & NONBLOCK != 0)),
        _ => None,
    })
}

/// `splice(in, offset, out, offset, len, flags)`: one of them is a pipe.
pub fn splice(s: &mut Space, lx: &mut Lx, a: [u64; 6]) -> Result<i64, i64> {
    let (from, to, len, flags) = (a[0] as i32 as i64, a[2] as i32 as i64, a[4].min(IO_MAX), a[5]);
    if flags & !FLAGS != 0 {
        return Err(-EINVAL);
    }
    if len == 0 {
        return Ok(0);
    }
    let (inp, out) = (pipe_of(lx, from, flags, false)?, pipe_of(lx, to, flags, true)?);
    if inp.is_none() && out.is_none() {
        return Err(-EINVAL);
    }
    if inp.is_some_and(|p| p.2) || out.is_some_and(|p| !p.2) {
        return Err(-EBADF);
    }
    if inp.is_some() && a[1] != 0 || out.is_some() && a[3] != 0 {
        return Err(-ESPIPE);
    }
    if let (Some(i), Some(o)) = (inp, out) {
        if (i.0, i.1) == (o.0, o.1) {
            return Err(-EINVAL);
        }
    }
    if out.is_none() && place(lx, to)?.is_some_and(|(_, append)| append) {
        return Err(-EINVAL);
    }
    let (at, to_at) = (offset(lx, s.root, a[1])?, offset(lx, s.root, a[3])?);
    let done = through(s, lx, |s, lx, buf| {
        let mut done = 0;
        while done < len {
            // Waits only while nothing went.
            let r = piece(s, lx, buf, (len - done).min(PIECE), (from, inp, at.map(|x| x + done)), (to, out, to_at.map(|x| x + done)), done > 0);
            match r {
                Ok(0) => break,
                Ok(n) => done += n,
                Err(_) if done > 0 => break,
                Err(e) => return Err(e),
            }
            // What else a socket or a device has is for the next call.
            if inp.is_none() && place(lx, from)?.is_none() {
                break;
            }
        }
        Ok(done as i64)
    })?;
    if let Some(x) = at {
        moved(lx, s.root, a[1], from, x + done as u64)?;
    }
    if let Some(x) = to_at {
        moved(lx, s.root, a[3], to, x + done as u64)?;
    }
    Ok(done)
}

type End = (i64, Option<(u8, u16, bool, bool)>, Option<u64>);

/// One piece of a `splice`, of up to `len` bytes.
fn piece(s: &mut Space, lx: &mut Lx, buf: u64, len: u64, (from, inp, at): End, (to, out, to_at): End, no_wait: bool) -> Result<u64, i64> {
    let room = |len: u64| match out {
        Some((id, gen, _, nonblock)) => pipe::room(id, gen, nonblock || no_wait).map(|r| len.min(r as u64)),
        None => Ok(len),
    };
    let Some((id, gen, _, nonblock)) = inp else {
        let n = files::read(s, lx, from, buf, room(len)?, at)? as u64;
        return files::write(lx, s.root, to, buf, n, None).map(|n| n as u64);
    };
    let n = pipe::take(lx, s.root, id, gen, nonblock || no_wait, buf, len)? as u64;
    // shortcut: two that splice from one pipe may both send the same bytes;
    // hold the pipe meanwhile if a program does that.
    let gone = pipe::gone(id, gen);
    let n = files::write(lx, s.root, to, buf, room(n)?, to_at)?;
    pipe::consume(id, gen, n as usize, gone);
    Ok(n as u64)
}

/// `tee(in, out, len, flags)`: what is in one pipe goes to another too.
pub fn tee(s: &mut Space, lx: &mut Lx, from: i64, to: i64, len: u64, flags: u64) -> Result<i64, i64> {
    let (inp, out) = (pipe_of(lx, from, flags, false)?.ok_or(-EINVAL)?, pipe_of(lx, to, flags, true)?.ok_or(-EINVAL)?);
    if flags & !FLAGS != 0 || (inp.0, inp.1) == (out.0, out.1) {
        return Err(-EINVAL);
    }
    if inp.2 || !out.2 {
        return Err(-EBADF);
    }
    through(s, lx, |s, lx, buf| {
        let n = pipe::take(lx, s.root, inp.0, inp.1, inp.3, buf, len.min(PIECE))? as u64;
        let n = n.min(pipe::room(out.0, out.1, out.3)? as u64);
        files::write(lx, s.root, to, buf, n, None)
    })
}

/// `vmsplice(fd, iov, count, flags)`: `writev` to a pipe, or `readv` from
/// one.
pub fn vmsplice(s: &mut Space, lx: &mut Lx, fd: i64, iov: u64, count: u64, flags: u64) -> Result<i64, i64> {
    let (.., write, _) = pipe_of(lx, fd, flags, true)?.ok_or(-EBADF)?;
    if flags & !FLAGS != 0 {
        return Err(-EINVAL);
    }
    let f = *lx.fds.get(fd).ok_or(-EBADF)?;
    if flags & NONBLOCK != 0 && io::of(lx, &f, 0) == 0 {
        return Err(-EAGAIN);
    }
    let Fd::Pipe { id, gen, .. } = f else { return files::vector(s, lx, fd, iov, count, write, None, false) };
    if !write {
        return files::vector(s, lx, fd, iov, count, write, None, false);
    }
    // As much as the pipe holds now: it waits only while that is nothing.
    let mut done = 0;
    for i in 0..if count > 1024 { return Err(-EINVAL) } else { count } {
        let e = user(lx, s.root, iov.saturating_add(i * 16), 16, false).ok_or(-EFAULT)?;
        let (base, len) = (u64::from_le_bytes(e[..8].try_into().unwrap()), u64::from_le_bytes(e[8..].try_into().unwrap()));
        if len == 0 {
            continue;
        }
        let n = match pipe::room(id, gen, flags & NONBLOCK != 0 || done > 0) {
            Ok(room) => files::write(lx, s.root, fd, base, len.min(room as u64), None),
            Err(e) => Err(e),
        };
        match n {
            Ok(n) => done += n,
            Err(_) if done > 0 => break,
            Err(e) => return Err(e),
        }
        if (n.unwrap_or(0) as u64) < len {
            break;
        }
    }
    Ok(done)
}

/// `sync_file_range`, `readahead` and `fadvise64`: `flags` is a set for
/// the first, one advice for the last.
pub fn hint(lx: &mut Lx, n: u64, a: [u64; 6]) -> Result<i64, i64> {
    match lx.fds.get(a[0] as i32 as i64).ok_or(-EBADF)? {
        Fd::File { .. } | Fd::Mem { .. } | Fd::Dir { .. } => {}
        _ if n == nr::READAHEAD => return Err(-EINVAL),
        _ => return Err(-ESPIPE),
    }
    let (off, len) = (a[1] as i64, a[2] as i64);
    let bad = match n {
        nr::SYNC_FILE_RANGE => off < 0 || len < 0 || off.checked_add(len).is_none() || a[3] > 7,
        nr::FADVISE64 => len < 0 || a[3] > 5,
        _ => false,
    };
    if bad {
        return Err(-EINVAL);
    }
    if n == nr::SYNC_FILE_RANGE && a[3] != 0 { files::sync(lx, Some(a[0] as i32 as i64)) } else { Ok(0) }
}
