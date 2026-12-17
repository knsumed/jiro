//! The Wayland wire format: how one message looks as bytes.
//!
//! A message is an 8-byte header (the object id, then a word whose low 16
//! bits are the opcode and high 16 bits the size of the whole message in
//! bytes) and its arguments, each a multiple of 4 bytes, little-endian.
//! File descriptors are not in the bytes: they travel beside them and are
//! taken in order.

use super::proto::Ty;

pub const HEADER: usize = 8;
/// Most arguments one message may have (an untyped new_id counts 3).
pub const MAX_ARGS: usize = 20;
/// Most bytes one message may take, header included (as libwayland).
pub const MAX_MESSAGE: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub object: u32,
    pub opcode: u16,
    /// The whole message, header included.
    pub size: usize,
}

/// Reads the header at the start of `buf`; None if `buf` is shorter.
///
/// The size is not checked: one below 8 or not a multiple of 4 still
/// reads, and the caller must reject it (`decode` cannot see it).
pub fn header(buf: &[u8]) -> Option<Header> {
    if buf.len() < HEADER {
        return None;
    }
    let word = u32_at(buf, 4);
    Some(Header { object: u32_at(buf, 0), opcode: word as u16, size: (word >> 16) as usize })
}

/// One argument as read or to be written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arg<'a> {
    Int(i32),
    Uint(u32),
    /// 24.8 fixed point.
    Fixed(i32),
    /// The bytes without their NUL; None is a null string.
    Str(Option<&'a [u8]>),
    /// 0 is the null object.
    Object(u32),
    NewId(u32),
    Array(&'a [u8]),
    /// Which of this message's file descriptors (0 is its first).
    Fd(usize),
}

/// The arguments of one message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Args<'a> {
    pub list: [Arg<'a>; MAX_ARGS],
    pub n: usize,
    /// How many file descriptors the message took.
    pub fds: usize,
}

impl<'a> Args<'a> {
    pub fn get(&self, i: usize) -> Option<Arg<'a>> {
        self.list[..self.n].get(i).copied()
    }

    pub fn as_slice(&self) -> &[Arg<'a>] {
        &self.list[..self.n]
    }

    pub fn int(&self, i: usize) -> Option<i32> {
        match self.get(i)? {
            Arg::Int(v) | Arg::Fixed(v) => Some(v),
            _ => None,
        }
    }

    pub fn uint(&self, i: usize) -> Option<u32> {
        match self.get(i)? {
            Arg::Uint(v) => Some(v),
            _ => None,
        }
    }

    /// An object id (0 if null).
    pub fn object(&self, i: usize) -> Option<u32> {
        match self.get(i)? {
            Arg::Object(v) => Some(v),
            _ => None,
        }
    }

    pub fn new_id(&self, i: usize) -> Option<u32> {
        match self.get(i)? {
            Arg::NewId(v) => Some(v),
            _ => None,
        }
    }

    /// A string; `Some(None)` is a null string.
    pub fn str(&self, i: usize) -> Option<Option<&'a [u8]>> {
        match self.get(i)? {
            Arg::Str(v) => Some(v),
            _ => None,
        }
    }

    pub fn array(&self, i: usize) -> Option<&'a [u8]> {
        match self.get(i)? {
            Arg::Array(v) => Some(v),
            _ => None,
        }
    }

    pub fn fd(&self, i: usize) -> Option<usize> {
        match self.get(i)? {
            Arg::Fd(v) => Some(v),
            _ => None,
        }
    }

    fn push(&mut self, a: Arg<'a>) -> Result<(), WireError> {
        if self.n == MAX_ARGS {
            return Err(WireError::Bad);
        }
        self.list[self.n] = a;
        self.n += 1;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WireError {
    /// The bytes do not match the message's arguments.
    Bad,
    /// The message needs more file descriptors than came with it.
    NoFd,
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn pad4(n: usize) -> usize {
    (n + 3) & !3
}

/// Reads the arguments of a message. `body` is the message without its
/// header (exactly size - 8 bytes); `tys` are its argument types;
/// `fds_available` is how many file descriptors are left for it.
pub fn decode<'a>(body: &'a [u8], tys: &[Ty], fds_available: usize) -> Result<Args<'a>, WireError> {
    let mut args = Args { list: [Arg::Int(0); MAX_ARGS], n: 0, fds: 0 };
    let mut at = 0;
    let word = |at: &mut usize| -> Result<u32, WireError> {
        if body.len() - *at < 4 {
            return Err(WireError::Bad);
        }
        let v = u32_at(body, *at);
        *at += 4;
        Ok(v)
    };
    for ty in tys {
        match *ty {
            Ty::Int => args.push(Arg::Int(word(&mut at)? as i32))?,
            Ty::Uint => args.push(Arg::Uint(word(&mut at)?))?,
            Ty::Fixed => args.push(Arg::Fixed(word(&mut at)? as i32))?,
            Ty::Str { null } => {
                let len = word(&mut at)?;
                let s = string(body, &mut at, len)?;
                if s.is_none() && !null {
                    return Err(WireError::Bad);
                }
                args.push(Arg::Str(s))?;
            }
            Ty::Object { null, .. } => {
                let id = word(&mut at)?;
                if id == 0 && !null {
                    return Err(WireError::Bad);
                }
                args.push(Arg::Object(id))?;
            }
            Ty::NewId { iface } => {
                if iface.is_none() {
                    // wl_registry.bind: interface name and version first.
                    let len = word(&mut at)?;
                    let s = string(body, &mut at, len)?;
                    if s.is_none() {
                        return Err(WireError::Bad);
                    }
                    args.push(Arg::Str(s))?;
                    args.push(Arg::Uint(word(&mut at)?))?;
                }
                let id = word(&mut at)?;
                if id == 0 {
                    return Err(WireError::Bad);
                }
                args.push(Arg::NewId(id))?;
            }
            Ty::Array => {
                let len = word(&mut at)? as usize;
                let a = bytes(body, &mut at, len)?;
                args.push(Arg::Array(a))?;
            }
            Ty::Fd => {
                if args.fds == fds_available {
                    return Err(WireError::NoFd);
                }
                args.push(Arg::Fd(args.fds))?;
                args.fds += 1;
            }
        }
    }
    if at != body.len() {
        return Err(WireError::Bad);
    }
    Ok(args)
}

/// `len` bytes at `at`, then padding to 4.
fn bytes<'a>(body: &'a [u8], at: &mut usize, len: usize) -> Result<&'a [u8], WireError> {
    let left = body.len() - *at;
    if len > left || pad4(len) > left {
        return Err(WireError::Bad);
    }
    let b = &body[*at..*at + len];
    *at += pad4(len);
    Ok(b)
}

/// A string whose length word (NUL included) was `len`.
fn string<'a>(body: &'a [u8], at: &mut usize, len: u32) -> Result<Option<&'a [u8]>, WireError> {
    if len == 0 {
        return Ok(None);
    }
    let b = bytes(body, at, len as usize)?;
    let (last, text) = b.split_last().unwrap();
    if *last != 0 || text.contains(&0) {
        return Err(WireError::Bad);
    }
    Ok(Some(text))
}

/// Writes one message into `out`: its bytes, as many as returned. None
/// if it does not fit in `out` or would pass `MAX_MESSAGE` bytes.
/// `Arg::Fd` writes nothing: the caller sends the descriptors itself.
pub fn encode(out: &mut [u8], object: u32, opcode: u16, args: &[Arg]) -> Option<usize> {
    let mut size = HEADER;
    for a in args {
        size += match a {
            Arg::Str(Some(b)) => 4 + pad4(b.len() + 1),
            Arg::Array(b) => 4 + pad4(b.len()),
            Arg::Fd(_) => 0,
            _ => 4,
        };
        if size > MAX_MESSAGE {
            return None;
        }
    }
    if size > out.len() {
        return None;
    }
    let out = &mut out[..size];
    let mut at = 0;
    let put = |out: &mut [u8], at: &mut usize, v: u32| {
        out[*at..*at + 4].copy_from_slice(&v.to_le_bytes());
        *at += 4;
    };
    let put_bytes = |out: &mut [u8], at: &mut usize, b: &[u8], extra: usize| {
        out[*at..*at + b.len()].copy_from_slice(b);
        let end = *at + pad4(b.len() + extra);
        out[*at + b.len()..end].fill(0);
        *at = end;
    };
    put(out, &mut at, object);
    put(out, &mut at, (size as u32) << 16 | opcode as u32);
    for a in args {
        match *a {
            Arg::Int(v) | Arg::Fixed(v) => put(out, &mut at, v as u32),
            Arg::Uint(v) | Arg::Object(v) | Arg::NewId(v) => put(out, &mut at, v),
            Arg::Str(None) => put(out, &mut at, 0),
            Arg::Str(Some(b)) => {
                put(out, &mut at, b.len() as u32 + 1);
                put_bytes(out, &mut at, b, 1);
            }
            Arg::Array(b) => {
                put(out, &mut at, b.len() as u32);
                put_bytes(out, &mut at, b, 0);
            }
            Arg::Fd(_) => {}
        }
    }
    Some(size)
}

/// An integer as 24.8 fixed point.
pub fn fixed_from_int(i: i32) -> i32 {
    i.wrapping_mul(256)
}
