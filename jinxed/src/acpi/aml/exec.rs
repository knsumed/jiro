//! The operations: what each takes, and what it does.

use core::cmp::Ordering;

use super::convert::Text;
use super::*;

/// What an operation takes, in order. `P`: it is a package, its length
/// first. `n`: a name; `b`, `w`, `D`: a number of 1, 2, 4 bytes as it is;
/// `t`: a value; `s`: a thing (its reference); `d`: the same, or none.
/// What follows them (a block, a list of fields) is up to `exec`.
pub(super) fn signature(op: u16) -> Option<&'static [u8]> {
    Some(match op {
        0x06 => b"nn",
        0x08 => b"nt",
        0x10 | 0x5B82 | 0x5B85 => b"Pn",
        0x11 | 0x13 | 0xA0 | 0xA2 => b"Pt",
        0x12 => b"Pb",
        0x14 | 0x5B81 => b"Pnb",
        0x15 => b"nbb",
        0x70 | 0x9D => b"ts",
        0x71 | 0x75 | 0x76 | 0x87 | 0x8E | 0x5B24 | 0x5B26 | 0x5B27 | 0x5B2A => b"s",
        0x72..=0x74 | 0x77 | 0x79..=0x7F | 0x84 | 0x85 | 0x88 | 0x9C => b"ttd",
        0x78 => b"ttdd",
        0x80..=0x82 | 0x96..=0x99 | 0x5B28 | 0x5B29 => b"td",
        0x83 | 0x92 | 0xA4 | 0x5B21 | 0x5B22 => b"t",
        0x86 | 0x5B25 => b"st",
        0x89 => b"tbtbtt",
        0x8A..=0x8D | 0x8F => b"ttn",
        0x90 | 0x91 | 0x93..=0x95 => b"tt",
        0x9E => b"tttd",
        0x9F | 0xA3 | 0xA5 | 0xCC | 0x5B33 => b"",
        0xA1 => b"P",
        0x5B01 => b"nb",
        0x5B02 => b"n",
        0x5B12 => b"sd",
        0x5B13 => b"tttn",
        0x5B1F => b"tttttt",
        0x5B20 => b"ns",
        0x5B23 => b"sw",
        0x5B32 => b"bDt",
        0x5B80 => b"nbtt",
        0x5B83 => b"PnbDb",
        0x5B84 => b"Pnbw",
        0x5B86 => b"Pnnb",
        0x5B87 => b"Pnntb",
        0x5B88 => b"nttt",
        _ => return None,
    })
}

/// How many values `op` takes.
pub(super) fn operands(op: u16) -> usize {
    signature(op).unwrap_or(b"").iter().filter(|&&w| w != b'P').count()
}

/// Is `name` a system arcane says it is? Firmware asks for Windows' names and
/// turns features off for one it does not know: every one up to now, as
/// Linux does.
pub(super) fn osi(name: &[u8]) -> bool {
    const YES: [&[u8]; 28] = [
        b"Windows 2000", b"Windows 2001", b"Windows 2001 SP1", b"Windows 2001 SP2", b"Windows 2001.1", b"Windows 2001.1 SP1",
        b"Windows 2006", b"Windows 2006.1", b"Windows 2006 SP1", b"Windows 2006 SP2", b"Windows 2009", b"Windows 2012",
        b"Windows 2013", b"Windows 2015", b"Windows 2016", b"Windows 2017", b"Windows 2017.2", b"Windows 2018", b"Windows 2018.2",
        b"Windows 2019", b"Windows 2020", b"Windows 2021", b"Windows 2022", b"Module Device", b"Processor Device",
        b"3.0 Thermal Model", b"Extended Address Space Descriptor", b"3.0 _SCP Extensions",
    ];
    YES.contains(&name)
}

impl Machine<'_> {
    /// `op` with the values from `base`: they go, and what it gives (or
    /// `None`) comes in their place.
    pub(super) fn exec(&mut self, op: u16, base: usize, start: usize, end: usize, h: &mut impl Host) -> Result<(), Error> {
        let a = |m: &Self, i: usize| m.vals[base + i];
        let given = match op {
            // Things with a name.
            0x06 => {
                let to = self.node_of(a(self, 0))?;
                let alias = Val::Alias(to, self.names.get(to).gen);
                self.define(a(self, 1), alias)?;
                Val::None
            }
            0x08 => {
                let v = self.mem.copy(a(self, 1))?;
                self.define(a(self, 0), v)?;
                Val::None
            }
            0x10 | 0x5B82..=0x5B85 => {
                let node = match op {
                    0x10 => self.node_of(a(self, 0))?,
                    0x5B82 => self.define(a(self, 0), Val::Device)?,
                    0x5B83 => self.define(a(self, 0), Val::Cpu)?,
                    0x5B84 => self.define(a(self, 0), Val::Power)?,
                    _ => self.define(a(self, 0), Val::Zone)?,
                };
                self.nv = base;
                self.begin(Ctl::Body { kind: Body::Scope(self.scope), base: base as u32, end: end as u32 })?;
                self.scope = node;
                return Ok(());
            }
            0x14 => {
                let flags = self.raw(base + 1) as u8;
                self.define(a(self, 0), Val::Method { flags, at: self.pc as u32, len: (end - self.pc) as u32 })?;
                self.pc = end;
                Val::None
            }
            // `External`: for disassemblers.
            0x15 | 0xA3 | 0xCC => Val::None,
            0x5B01 => {
                self.define(a(self, 0), Val::Mutex)?;
                Val::None
            }
            0x5B02 => {
                self.define(a(self, 0), Val::Event(0))?;
                Val::None
            }
            0x5B80 => {
                let (offset, len) = (self.int(a(self, 2), h)?, self.int(a(self, 3), h)?);
                let cells = self.mem.new_cells(field::REGION)?;
                let space = a(self, 1);
                let node = self.define(a(self, 0), Val::Region(cells))?;
                // Its node says whose bus and slot a PCI region is about.
                let of = Val::Node(node, self.names.get(node).gen);
                self.mem.cells_mut(cells).copy_from_slice(&[space, Val::Int(offset), Val::Int(len), Val::None, of]);
                Val::None
            }
            // A table as a region: the name is there, and cannot be read.
            0x5B88 => {
                let cells = self.mem.new_cells(field::REGION)?;
                self.mem.cells_mut(cells)[0] = Val::Int(u8::MAX as u64);
                self.define(a(self, 0), Val::Region(cells))?;
                Val::None
            }
            0x5B81 | 0x5B86 | 0x5B87 => {
                self.define_fields(op, base, end, h)?;
                Val::None
            }
            0x8A..=0x8D | 0x8F | 0x5B13 => {
                let Val::Buf(buf) = self.data(a(self, 0), h)? else { return Err(Error::Type) };
                let first = self.int(a(self, 1), h)?;
                let (scale, len) = match op {
                    0x8A => (8, 32),
                    0x8B => (8, 16),
                    0x8C => (8, 8),
                    0x8D => (1, 1),
                    0x8F => (8, 64),
                    _ => (1, self.int(a(self, 2), h)?),
                };
                let at = first.checked_mul(scale).ok_or(Error::Bounds)?;
                if len == 0 || at.checked_add(len).is_none_or(|e| e > self.mem.len(buf) as u64 * 8) {
                    return Err(Error::Bounds);
                }
                let name = a(self, operands(op) - 1);
                self.define(name, Val::Bits { long: op == 0x5B13, buf, at: at as u32, len: len as u32 })?;
                Val::None
            }

            // Data.
            0x11 => {
                let size = self.int(a(self, 0), h)?;
                let n = end - self.pc;
                let size = usize::try_from(size).map_err(|_| Error::Memory)?.max(n);
                let b = self.mem.new_bytes(size)?;
                self.mem.bytes_mut(b)[..n].copy_from_slice(&self.code[self.pc..end]);
                self.pc = end;
                Val::Buf(b)
            }
            0x12 | 0x13 => {
                let n = self.int(a(self, 0), h)?;
                let p = Val::Pkg(self.mem.new_cells(usize::try_from(n).map_err(|_| Error::Memory)?)?);
                self.vals[base] = p;
                self.nv = base + 1;
                return self.begin(Ctl::Fill { next: 0, base: self.nv as u32, end: end as u32 });
            }

            // The course of things.
            0xA0 => {
                let yes = self.int(a(self, 0), h)? != 0;
                self.nv = base;
                let mut end = end;
                if !yes {
                    self.pc = end;
                    if end >= self.limit() || self.code[end] != 0xA1 {
                        return Ok(());
                    }
                    self.pc += 1;
                    end = self.package()?;
                }
                return self.begin(Ctl::Body { kind: Body::Plain, base: base as u32, end: end as u32 });
            }
            // An `Else` met in the course of things: its `If` was done.
            0xA1 => {
                self.pc = end;
                Val::None
            }
            0xA2 => {
                let yes = self.int(a(self, 0), h)? != 0;
                self.nv = base;
                if yes {
                    return self.begin(Ctl::Body { kind: Body::While(start as u32), base: base as u32, end: end as u32 });
                }
                self.pc = end;
                return Ok(());
            }
            0x9F | 0xA5 => return self.leave_loop(op == 0x9F),
            0xA4 => return self.leave(a(self, 0)),

            // Values and where they go.
            0x70 => {
                self.store(a(self, 0), a(self, 1), h)?;
                a(self, 0)
            }
            0x9D => {
                let v = self.mem.copy(a(self, 0))?;
                match a(self, 1) {
                    to @ Val::Slot(..) => *self.slot(to)? = v,
                    Val::Node(n, _) if !matches!(self.names.get(n).val, Val::Field { .. } | Val::Bits { .. }) => self.names.set(n, v),
                    to => self.store(v, to, h)?,
                }
                a(self, 0)
            }
            0x71 => match a(self, 0) {
                v if v.is_ref() => v,
                _ => return Err(Error::Type),
            },
            0x5B12 => {
                let there = a(self, 0) != Val::None;
                if there {
                    self.store(a(self, 0), a(self, 1), h)?;
                }
                self.truth(there)
            }
            0x83 => match a(self, 0) {
                Val::Str(s) => {
                    let mut at = [0u8; 64];
                    let name = self.mem.bytes(s);
                    let name = at.get_mut(..name.len()).map(|to| {
                        to.copy_from_slice(name);
                        &*to
                    });
                    let node = name.and_then(|n| core::str::from_utf8(n).ok()).and_then(|n| self.find(n));
                    self.load_node(node.ok_or(Error::NotFound)?, h)?
                }
                v => self.follow(v, h)?,
            },
            0x88 => {
                let i = self.int(a(self, 1), h)?;
                let (len, to) = match self.data(a(self, 0), h)? {
                    Val::Str(b) | Val::Buf(b) => (self.mem.len(b), Val::Byte(b, i as u32)),
                    Val::Pkg(b) => (self.mem.len(b), Val::Cell(b, i as u32)),
                    _ => return Err(Error::Type),
                };
                if i >= len as u64 {
                    return Err(Error::Bounds);
                }
                self.store(to, a(self, 2), h)?;
                to
            }

            // Arithmetic.
            0x72 | 0x74 | 0x77 | 0x79..=0x7F | 0x85 => {
                let (x, y) = (self.int(a(self, 0), h)?, self.int(a(self, 1), h)?);
                let v = match op {
                    0x72 => x.wrapping_add(y),
                    0x74 => x.wrapping_sub(y),
                    0x77 => x.wrapping_mul(y),
                    0x79 => u32::try_from(y).ok().and_then(|y| x.checked_shl(y)).unwrap_or(0),
                    0x7A => u32::try_from(y).ok().and_then(|y| x.checked_shr(y)).unwrap_or(0),
                    0x7B => x & y,
                    0x7C => !(x & y),
                    0x7D => x | y,
                    0x7E => !(x | y),
                    0x7F => x ^ y,
                    _ => x.checked_rem(y).ok_or(Error::DivideByZero)?,
                };
                self.give(Val::Int(v & self.mask), a(self, 2), h)?
            }
            0x78 => {
                let (x, y) = (self.int(a(self, 0), h)?, self.int(a(self, 1), h)?);
                if y == 0 {
                    return Err(Error::DivideByZero);
                }
                self.store(Val::Int(x % y), a(self, 2), h)?;
                self.give(Val::Int(x / y), a(self, 3), h)?
            }
            0x75 | 0x76 => {
                let v = self.int(a(self, 0), h)?;
                let v = if op == 0x75 { v.wrapping_add(1) } else { v.wrapping_sub(1) };
                self.give(Val::Int(v & self.mask), a(self, 0), h)?
            }
            0x80..=0x82 | 0x5B28 | 0x5B29 => {
                let x = self.int(a(self, 0), h)?;
                let v = match op {
                    0x80 => !x,
                    0x81 => 64 - x.leading_zeros() as u64,
                    0x82 if x == 0 => 0,
                    0x82 => x.trailing_zeros() as u64 + 1,
                    0x5B28 => (0..16).rev().fold(0u64, |v, i| v.wrapping_mul(10).wrapping_add(x >> (4 * i) & 15)),
                    _ => {
                        let (mut v, mut x) = (0, x);
                        for i in 0..16 {
                            v |= x % 10 << (4 * i);
                            x /= 10;
                        }
                        v
                    }
                };
                self.give(Val::Int(v & self.mask), a(self, 1), h)?
            }

            // Yes or no.
            0x90 | 0x91 => {
                let (x, y) = (self.int(a(self, 0), h)? != 0, self.int(a(self, 1), h)? != 0);
                self.truth(if op == 0x90 { x && y } else { x || y })
            }
            0x92 => {
                let no = self.int(a(self, 0), h)? == 0;
                self.truth(no)
            }
            0x93..=0x95 => {
                let want = [Ordering::Equal, Ordering::Greater, Ordering::Less][op as usize - 0x93];
                let is = self.compare(a(self, 0), a(self, 1), h)? == want;
                self.truth(is)
            }

            // Strings, buffers and packages.
            0x73 => {
                let v = self.concat(a(self, 0), a(self, 1), h)?;
                self.give(v, a(self, 2), h)?
            }
            0x84 => {
                let v = self.concat_resources(a(self, 0), a(self, 1), h)?;
                self.give(v, a(self, 2), h)?
            }
            0x96 => {
                let v = Val::Buf(self.buffer(a(self, 0), h)?);
                self.give(v, a(self, 1), h)?
            }
            0x97 | 0x98 => {
                let how = if op == 0x97 { Text::Decimal } else { Text::Hex };
                let v = Val::Str(self.text(a(self, 0), how, h)?);
                self.give(v, a(self, 1), h)?
            }
            0x99 => {
                let v = self.to_integer(a(self, 0), h)?;
                self.give(v, a(self, 1), h)?
            }
            0x9C => {
                let b = self.buffer(a(self, 0), h)?;
                let most = self.int(a(self, 1), h)?;
                let n = self.mem.bytes(b).iter().position(|&c| c == 0).unwrap_or(self.mem.len(b));
                let v = Val::Str(self.part(b, 0, most.min(n as u64))?);
                self.give(v, a(self, 2), h)?
            }
            0x9E => {
                let (from, n) = (self.int(a(self, 1), h)?, self.int(a(self, 2), h)?);
                let v = match self.data(a(self, 0), h)? {
                    Val::Str(s) => Val::Str(self.part(s, from, n)?),
                    v => {
                        let b = self.buffer(v, h)?;
                        Val::Buf(self.part(b, from, n)?)
                    }
                };
                self.give(v, a(self, 3), h)?
            }
            0x87 => match self.data(a(self, 0), h)? {
                Val::Str(b) | Val::Buf(b) | Val::Pkg(b) => Val::Int(self.mem.len(b) as u64),
                _ => return Err(Error::Type),
            },
            0x89 => self.find_match(base, h)?,
            0x8E => Val::Int(self.kind(a(self, 0), h)?),

            // Other code and devices.
            0x86 => {
                let value = self.int(a(self, 1), h)? as u32;
                let node = self.node_of(a(self, 0))?;
                self.notify(node, value);
                Val::None
            }
            // One call runs at a time: a mutex is always free, but for the
            // one the firmware takes too.
            0x5B23 | 0x5B27 => {
                let shared = Some(self.node_of(a(self, 0))?) == self.names.child(ROOT, b"_GL_");
                // What `Acquire` gives: true if the wait was in vain.
                let late = shared && !self.global_lock(op == 0x5B23, h);
                self.truth(late)
            }
            0x5B24 | 0x5B25 | 0x5B26 => {
                let node = self.node_of(a(self, 0))?;
                let Val::Event(n) = self.names.get(node).val else { return Err(Error::Type) };
                let (left, given) = match op {
                    0x5B24 => (n.saturating_add(1), Val::None),
                    0x5B26 => (0, Val::None),
                    // No one else runs, so no signal comes while it waits.
                    _ => (n.saturating_sub(1), self.truth(n == 0)),
                };
                self.names.set(node, Val::Event(left));
                given
            }
            0x5B21 => {
                let us = self.int(a(self, 0), h)?.min(1000) as u32;
                self.waited += us;
                h.delay(us);
                Val::None
            }
            0x5B22 => {
                let ms = self.int(a(self, 0), h)?.min(WAIT as u64 / 1000) as u32;
                self.waited += ms * 1000;
                self.sleep = ms;
                Val::None
            }
            0x5B33 => Val::Int(h.ticks() & self.mask),
            0x5B32 => return Err(Error::Fatal),
            // Tables that come later: they are for the processors' power.
            _ => return Err(Error::Unsupported),
        };
        self.nv = base;
        self.push(given)
    }

    fn truth(&self, yes: bool) -> Val {
        Val::Int(if yes { self.mask } else { 0 })
    }

    /// A number read as it is in the code.
    fn raw(&self, i: usize) -> u64 {
        if let Val::Int(v) = self.vals[i] { v } else { 0 }
    }

    /// Stores what an operation gives, and gives it.
    fn give(&mut self, v: Val, to: Val, h: &mut impl Host) -> Result<Val, Error> {
        self.store(v, to, h).map(|()| v)
    }

    /// `n` bytes of block `b` from `at` on, or as many as there are.
    fn part(&mut self, b: u32, at: u64, n: u64) -> Result<u32, Error> {
        let len = self.mem.len(b) as u64;
        let at = at.min(len);
        let n = n.min(len - at);
        let to = self.mem.new_bytes(n as usize)?;
        for i in 0..n as usize {
            let v = self.mem.bytes(b)[at as usize + i];
            self.mem.bytes_mut(to)[i] = v;
        }
        Ok(to)
    }

    /// The node a name or a reference means.
    pub(super) fn node_of(&mut self, mut v: Val) -> Result<u32, Error> {
        for _ in 0..8 {
            match v {
                Val::Node(n, gen) if self.names.get(n).gen == gen => return Ok(n),
                Val::Name(at, scope) => {
                    return self.find_path(scope, &names::path(&self.code[..self.code_len], at as usize)?);
                }
                Val::Slot(..) => v = *self.slot(v)?,
                Val::Cell(b, i) => v = *self.mem.cells(b).get(i as usize).ok_or(Error::Bounds)?,
                _ => return Err(Error::Type),
            }
        }
        Err(Error::Deep)
    }

    /// Makes the node `name`. In a table, one that is there already stays
    /// as it is: the first says it.
    pub(super) fn define(&mut self, name: Val, val: Val) -> Result<u32, Error> {
        let Val::Name(at, scope) = name else { return Err(Error::Type) };
        let code = &self.code[..self.code_len];
        let (node, new) = self.names.make(code, scope, &names::path(code, at as usize)?)?;
        if new {
            self.names.set(node, val);
            if let Some(f) = self.frames[..self.nf].last_mut() {
                f.owned = self.names.own(node, f.owned);
            }
        } else if !self.loading {
            return Err(Error::Exists);
        }
        Ok(node)
    }

    /// `v` goes where `to` says, made into what is there already: a local
    /// takes anything, an argument that is a reference stands for what it
    /// refers to.
    pub(super) fn store(&mut self, v: Val, mut to: Val, h: &mut impl Host) -> Result<(), Error> {
        for _ in 0..8 {
            match to {
                Val::None | Val::Debug => return Ok(()),
                Val::Slot(_, i) => {
                    let now = *self.slot(to)?;
                    if (i as usize) < ARGS && now.is_ref() {
                        to = now;
                        continue;
                    }
                    let v = self.mem.copy(v)?;
                    *self.slot(to)? = v;
                    return Ok(());
                }
                Val::Node(n, gen) => {
                    if self.names.get(n).gen != gen {
                        return Err(Error::NotFound);
                    }
                    return self.store_node(v, n, h);
                }
                Val::Byte(b, i) => {
                    let v = self.int(v, h)? as u8;
                    *self.mem.bytes_mut(b).get_mut(i as usize).ok_or(Error::Bounds)? = v;
                    return Ok(());
                }
                Val::Cell(b, i) => {
                    let v = self.mem.copy(v)?;
                    *self.mem.cells_mut(b).get_mut(i as usize).ok_or(Error::Bounds)? = v;
                    return Ok(());
                }
                _ => return Err(Error::Type),
            }
        }
        Err(Error::Deep)
    }

    fn store_node(&mut self, v: Val, n: u32, h: &mut impl Host) -> Result<(), Error> {
        let new = match self.names.get(n).val {
            Val::Int(_) => Val::Int(self.int(v, h)?),
            Val::Str(_) => {
                let s = Val::Str(self.text(v, Text::Implicit, h)?);
                self.mem.copy(s)?
            }
            Val::Buf(to) if self.mem.len(to) > 0 => {
                // The buffer keeps its length, and the fields in it their
                // place.
                let from = self.buffer(v, h)?;
                for i in 0..self.mem.len(to) {
                    let b = self.mem.bytes(from).get(i).copied().unwrap_or(0);
                    self.mem.bytes_mut(to)[i] = b;
                }
                return Ok(());
            }
            Val::Buf(_) => {
                let b = Val::Buf(self.buffer(v, h)?);
                self.mem.copy(b)?
            }
            to @ (Val::Field { .. } | Val::Bits { .. }) => return self.write_bits(to, v, h),
            old if matches!(old, Val::None | Val::Pkg(_)) || old.is_ref() => self.mem.copy(v)?,
            _ => return Err(Error::Type),
        };
        self.names.set(n, new);
        Ok(())
    }

    /// `ObjectType`: the number of the kind of thing `v` refers to.
    fn kind(&mut self, v: Val, h: &mut impl Host) -> Result<u64, Error> {
        let mut v = v;
        for _ in 0..8 {
            v = match v {
                // What the node is, not what it holds: no field is read.
                Val::Node(n, _) => self.names.get(n).val,
                v if v.is_ref() => self.follow(v, h)?,
                _ => break,
            };
        }
        Ok(match v {
            Val::Int(_) => 1,
            Val::Str(_) => 2,
            Val::Buf(_) => 3,
            Val::Pkg(_) => 4,
            Val::Field { .. } => 5,
            Val::Device => 6,
            Val::Event(_) => 7,
            Val::Method { .. } | Val::Osi => 8,
            Val::Mutex => 9,
            Val::Region(_) => 10,
            Val::Power => 11,
            Val::Cpu => 12,
            Val::Zone => 13,
            Val::Bits { .. } => 14,
            Val::Debug => 16,
            _ => 0,
        })
    }

    /// `Match`: the first element from the last operand on that is as both
    /// comparisons say, or all ones.
    fn find_match(&mut self, base: usize, h: &mut impl Host) -> Result<Val, Error> {
        let Val::Pkg(p) = self.data(self.vals[base], h)? else { return Err(Error::Type) };
        let tests = [(self.raw(base + 1), self.vals[base + 2]), (self.raw(base + 3), self.vals[base + 4])];
        let from = usize::try_from(self.int(self.vals[base + 5], h)?).unwrap_or(usize::MAX);
        for i in from..self.mem.len(p) {
            let v = self.follow(Val::Cell(p, i as u32), h)?;
            let mut all = true;
            for (op, with) in tests {
                // Not the same kind of thing: not a match.
                let is = |m: &mut Self, h: &mut _| m.compare(with, v, h).map(Ordering::reverse);
                all &= match op {
                    0 => true,
                    _ if matches!(v, Val::None | Val::Pkg(_)) || v.is_ref() => false,
                    1 => is(self, h)?.is_eq(),
                    2 => is(self, h)?.is_le(),
                    3 => is(self, h)?.is_lt(),
                    4 => is(self, h)?.is_ge(),
                    5 => is(self, h)?.is_gt(),
                    _ => return Err(Error::Code),
                };
            }
            if all {
                return Ok(Val::Int(i as u64));
            }
        }
        Ok(Val::Int(self.mask))
    }

    /// The lock the firmware takes too, once for all who want it. False if
    /// it did not come: then there is nothing to give back.
    pub(super) fn global_lock(&mut self, take: bool, h: &mut impl Host) -> bool {
        let after = if take { self.locked.saturating_add(1) } else { self.locked.saturating_sub(1) };
        if (self.locked == 0) != (after == 0) && !h.lock(take) {
            return false;
        }
        self.locked = after;
        true
    }
}
