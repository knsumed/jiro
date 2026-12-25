//! Regions (memory, ports, PCI configuration, the embedded controller, the
//! CMOS memory) and the fields in them: runs of bits read and written in
//! the pieces the table says.

use super::*;

/// A region's values: its space, where it starts, how long it is, the PCI
/// function's address once known, and its node.
pub(super) const REGION: usize = 5;
/// What the fields of one list share: their flags, the region, the field
/// that takes the index or the bank, the one with the data (of an index),
/// the bank.
const LIST: usize = 5;

/// The longest field, in bits: 64 KiB; the pieces one read or write may
/// take, those it goes through counted: nothing else runs meanwhile.
const FIELD_MAX: u32 = 1 << 19;
const PIECES: u32 = 1 << 17;
/// A field reached through another, and so on.
const THROUGH: u8 = 4;

/// The flags of a list of fields.
const LOCK: u64 = 0x10;

/// `n` bits (64 at most) of `from`, from bit `at` on; zeros past its end.
fn bits(from: &[u8], at: usize, n: usize) -> u64 {
    let mut v = 0;
    let mut k = 0;
    while k < n {
        let (byte, bit) = ((at + k) / 8, (at + k) % 8);
        let part = (8 - bit).min(n - k);
        let b = from.get(byte).copied().unwrap_or(0) as u64 >> bit & ((1 << part) - 1);
        v |= b << k;
        k += part;
    }
    v
}

/// Puts the `n` lowest bits of `v` in `to`, from bit `at` on.
fn set_bits(to: &mut [u8], at: usize, n: usize, v: u64) {
    let mut k = 0;
    while k < n {
        let (byte, bit) = ((at + k) / 8, (at + k) % 8);
        let part = (8 - bit).min(n - k);
        let mask = ((1u32 << part) - 1) as u8;
        if let Some(b) = to.get_mut(byte) {
            *b = *b & !(mask << bit) | ((v >> k) as u8 & mask) << bit;
        }
        k += part;
    }
}

/// The number an id like "PNP0C0A" is in the tables.
fn eisa(id: &[u8]) -> Option<u64> {
    let [a, b, c, digits @ ..] = id else { return None };
    let v = u16::from_str_radix(core::str::from_utf8(digits).ok()?, 16).ok()? as u32;
    let maker = [a, b, c].iter().fold(0, |m, &&l| m << 5 | (l & 0x1F) as u32);
    Some((maker << 16 | v).swap_bytes() as u64)
}

impl Machine<'_> {
    /// `Field`, `IndexField` and `BankField`: their list, up to `end`.
    pub(super) fn define_fields(&mut self, op: u16, base: usize, end: usize, h: &mut impl Host) -> Result<(), Error> {
        let mut list = [Val::None; LIST];
        let at = |m: &mut Self, i: usize| -> Result<Val, Error> {
            let node = m.node_of(m.vals[base + i])?;
            Ok(m.names.get(node).val)
        };
        let flags = self.vals[self.nv - 1];
        let Val::Int(mut access) = flags else { return Err(Error::Type) };
        list[0] = flags;
        let first = at(self, 0)?;
        match op {
            0x5B86 => (list[2], list[3]) = (first, at(self, 1)?),
            _ => list[1] = first,
        }
        if op == 0x5B87 {
            (list[2], list[4]) = (at(self, 1)?, Val::Int(self.int(self.vals[base + 2], h)?));
        }
        let good = match op {
            0x5B86 => matches!((list[2], list[3]), (Val::Field { .. }, Val::Field { .. })),
            _ => matches!(list[1], Val::Region(_)) && (op == 0x5B81 || matches!(list[2], Val::Field { .. })),
        };
        // What chooses is a number: a longer one is written again for each
        // piece of what it chooses for.
        if !good || matches!(list[2], Val::Field { len: 65.., .. }) {
            return Err(Error::Type);
        }
        let cells = self.mem.new_cells(LIST)?;
        self.mem.cells_mut(cells).copy_from_slice(&list);
        let mut bit = 0u32;
        while self.pc < end {
            let start = self.pc;
            match self.byte()? {
                // Bits no one named.
                0 => bit = bit.checked_add(self.length()? as u32).ok_or(Error::Bounds)?,
                // Another access from here on, with an attribute that is for
                // buses jinxed does not reach (and its length).
                1 => access = self.word(2)?,
                3 => access = self.word(3)?,
                // The pin or the bus behind what comes: a name or a buffer.
                2 if self.code.get(self.pc) == Some(&0x11) => {
                    self.pc += 1;
                    self.pc = self.package()?;
                }
                2 => {
                    self.path()?;
                }
                _ => {
                    self.pc = start + 4;
                    let len = self.length()? as u32;
                    let val = Val::Field { access: access as u8 & 15, list: cells, at: bit, len };
                    // One segment: `path` reads just that.
                    if names::path(&self.code[..self.code_len], start)?.end != start + 4 {
                        return Err(Error::Code);
                    }
                    self.define(Val::Name(start as u32, self.scope), val)?;
                    bit = bit.checked_add(len).ok_or(Error::Bounds)?;
                }
            }
        }
        if self.pc > end { Err(Error::Code) } else { Ok(()) }
    }

    /// The value of a field: an integer, or a buffer if it is longer than
    /// one (and always for what `CreateField` makes).
    pub(super) fn read_bits(&mut self, v: Val, h: &mut impl Host) -> Result<Val, Error> {
        let (Val::Field { at, len, .. } | Val::Bits { at, len, .. }) = v else { return Err(Error::Type) };
        let (at, n) = (at as usize, len as usize);
        let long = if n > 8 * self.width() || matches!(v, Val::Bits { long: true, .. }) { Some(self.mem.new_bytes(n.div_ceil(8))?) } else { None };
        let mut out = 0;
        self.pieces(v, h, &mut |m, list, size, unit, h| {
            let lo = at.max(unit);
            let k = (at + n).min(unit + 8 * size) - lo;
            let got = match v {
                Val::Bits { buf, .. } => bits(m.mem.bytes(buf), unit, 8),
                _ => m.unit(list, unit / 8, size, None, h)?,
            };
            let got = bits(&got.to_le_bytes(), lo - unit, k);
            match long {
                Some(b) => set_bits(m.mem.bytes_mut(b), lo - at, k, got),
                None => out |= got << (lo - at),
            }
            Ok(())
        })?;
        Ok(long.map_or(Val::Int(out), Val::Buf))
    }

    pub(super) fn write_bits(&mut self, to: Val, v: Val, h: &mut impl Host) -> Result<(), Error> {
        let (Val::Field { at, len, .. } | Val::Bits { at, len, .. }) = to else { return Err(Error::Type) };
        let (at, n) = (at as usize, len as usize);
        let (int, block) = match self.data(v, h)? {
            v @ (Val::Str(_) | Val::Buf(_)) => (0, Some(self.buffer(v, h)?)),
            v => (self.int(v, h)?, None),
        };
        let flags = if let Val::Field { list, .. } = to { self.cell(list, 0)? } else { 0 };
        self.pieces(to, h, &mut |m, list, size, unit, h| {
            let lo = at.max(unit);
            let k = (at + n).min(unit + 8 * size) - lo;
            let part = match block {
                Some(b) => bits(m.mem.bytes(b), lo - at, k),
                None => bits(&int.to_le_bytes(), lo - at, k),
            };
            if let Val::Bits { buf, .. } = to {
                set_bits(m.mem.bytes_mut(buf), lo, k, part);
                return Ok(());
            }
            // The bits beside it in the piece: as they are, ones or zeros.
            let mut whole = match flags >> 5 & 3 {
                _ if k == 8 * size => 0,
                0 => m.unit(list, unit / 8, size, None, h)?,
                1 => u64::MAX,
                _ => 0,
            }
            .to_le_bytes();
            set_bits(&mut whole, lo - unit, k, part);
            m.unit(list, unit / 8, size, Some(u64::from_le_bytes(whole)), h).map(|_| ())
        })
    }

    fn cell(&self, block: u32, i: usize) -> Result<u64, Error> {
        match self.mem.cells(block).get(i) {
            Some(&Val::Int(v)) => Ok(v),
            _ => Err(Error::Type),
        }
    }

    /// `f` on each piece of a field: its list, how many bytes a piece has,
    /// and the piece's first bit. Takes the firmware's lock if the field
    /// wants it.
    #[allow(clippy::type_complexity)]
    fn pieces<H: Host>(&mut self, v: Val, h: &mut H, f: &mut dyn FnMut(&mut Self, u32, usize, usize, &mut H) -> Result<(), Error>) -> Result<(), Error> {
        let (list, size, at, len) = match v {
            Val::Field { access, list, at, len } => (list, [1, 1, 2, 4, 8].get(access as usize).copied().unwrap_or(1), at as usize, len),
            Val::Bits { at, len, .. } => (NONE, 1, at as usize, len),
            _ => return Err(Error::Type),
        };
        if len > FIELD_MAX || self.through == THROUGH {
            return Err(Error::Deep);
        }
        let lock = list != NONE && self.cell(list, 0)? & LOCK != 0;
        if lock {
            self.global_lock(true, h).then_some(()).ok_or(Error::Region)?;
        }
        if self.through == 0 {
            self.pieces = 0;
        }
        self.through += 1;
        let mut r = Ok(());
        let mut unit = at / (8 * size) * (8 * size);
        while r.is_ok() && unit < at + len as usize {
            self.steps = self.steps.saturating_add(1);
            self.pieces += 1;
            if self.steps > STEPS || self.pieces > PIECES {
                r = Err(if self.steps > STEPS { Error::TooLong } else { Error::Bounds });
                break;
            }
            if self.pieces % 512 == 0 {
                // The clock goes on.
                h.ticks();
            }
            r = f(self, list, size, unit, h);
            unit += 8 * size;
        }
        self.through -= 1;
        if lock {
            self.global_lock(false, h);
        }
        r
    }

    /// Reads (or writes) `size` bytes at `at` of what a list is about.
    fn unit(&mut self, list: u32, at: usize, size: usize, write: Option<u64>, h: &mut impl Host) -> Result<u64, Error> {
        let l: [Val; LIST] = self.mem.cells(list).try_into().map_err(|_| Error::Type)?;
        match l {
            // Through an index: where, then what.
            [_, Val::None, index, data, _] => {
                self.write_bits(index, Val::Int(at as u64), h)?;
                match write {
                    Some(v) => self.write_bits(data, Val::Int(v), h).map(|()| 0),
                    None => {
                        let v = self.read_bits(data, h)?;
                        self.int(v, h)
                    }
                }
            }
            [_, Val::Region(r), select, _, bank] => {
                if select != Val::None {
                    self.write_bits(select, bank, h)?;
                }
                self.region(r, at as u64, size, write, h)
            }
            _ => Err(Error::Type),
        }
    }

    fn region(&mut self, region: u32, at: u64, size: usize, write: Option<u64>, h: &mut impl Host) -> Result<u64, Error> {
        let (space, start, len) = (self.cell(region, 0)?, self.cell(region, 1)?, self.cell(region, 2)?);
        // A last piece may be a little longer than what the region says.
        if at + size as u64 > len.div_ceil(size as u64).saturating_mul(size as u64) {
            return Err(Error::Bounds);
        }
        let at = start.checked_add(at).ok_or(Error::Bounds)?;
        if space == 0 {
            return h.memory(at, size, write).ok_or(Error::Region);
        }
        // The others in pieces of 4 bytes at most, or one by one.
        let step = match space {
            1 | 2 => size.min(4),
            3 | 5 => 1,
            _ => return Err(Error::Unsupported),
        };
        let mut v = 0u64;
        for k in (0..size).step_by(step) {
            let at = at + k as u64;
            let write = write.map(|w| (w >> (8 * k)) as u32);
            let got = match space {
                1 => h.port(u16::try_from(at).map_err(|_| Error::Bounds)?, step, write).ok_or(Error::Region)?,
                2 => {
                    let of = self.function(region, h)?;
                    let at = u8::try_from(at).map_err(|_| Error::Bounds)?;
                    pci(of, at, step, write, h)?
                }
                3 => {
                    let ec = self.ec.as_mut().ok_or(Error::Region)?;
                    let at = u8::try_from(at).map_err(|_| Error::Bounds)?;
                    match write {
                        Some(w) => ec.write(at, w as u8, h).map(|()| 0),
                        None => ec.read(at, h).map(|v| v as u32),
                    }
                    .ok_or(Error::Region)?
                }
                _ => {
                    let at = u8::try_from(at).map_err(|_| Error::Bounds)?;
                    let port = if at < 128 { 0x70 } else { 0x72 };
                    h.port(port, 1, Some(at as u32 & 0x7F)).ok_or(Error::Region)?;
                    h.port(port + 1, 1, write).ok_or(Error::Region)?
                }
            };
            v |= (got as u64) << (8 * k);
        }
        Ok(v)
    }

    /// The address of the PCI function a region is in: found once, from the
    /// `_ADR` of the devices above it and the bus their bridges lead to.
    fn function(&mut self, region: u32, h: &mut impl Host) -> Result<u32, Error> {
        if let Ok(known) = self.cell(region, 3) {
            return Ok(known as u32);
        }
        let node = self.node_of(self.mem.cells(region)[4])?;
        let of = self.pci_function(self.names.device_of(node), h)?;
        self.mem.cells_mut(region)[3] = Val::Int(of as u64);
        Ok(of)
    }

    /// The same for the device `at`.
    pub fn pci_function(&mut self, mut at: u32, h: &mut impl Host) -> Result<u32, Error> {
        // The devices above it, up to the one that starts a PCI bus.
        let mut above = [0; 16];
        let mut n = 0;
        let mut bus = 0;
        while at != ROOT {
            *above.get_mut(n).ok_or(Error::Deep)? = at;
            n += 1;
            if self.is(at, &["PNP0A03", "PNP0A08"], h) {
                bus = self.child_int(at, b"_BBN", h).unwrap_or(0) as u32 & 0xFF;
                break;
            }
            at = self.names.device_of(at);
        }
        let mut of = bus << 16;
        for i in (0..n).rev() {
            let Some(adr) = self.child_int(above[i], b"_ADR", h) else { continue };
            of = bus << 16 | (adr >> 16 & 31) as u32 * 8 << 8 | (adr & 7) as u32 * 256;
            let bridge = |h: &mut _| pci(of, 0x0E, 1, None, h).is_ok_and(|v| v & 0x7F == 1);
            // The device that starts the bus is not a bridge from another.
            if i > 0 && i + 1 < n && bridge(h) {
                bus = pci(of, 0x19, 1, None, h)?;
            }
        }
        Ok(of)
    }

    /// What a region is in (0 is memory, 3 the embedded controller...).
    pub fn space(&self, node: u32) -> Option<u64> {
        if let Val::Region(r) = self.names.get(node).val { self.cell(r, 0).ok() } else { None }
    }

    /// The integer that `name` right under `node` holds or gives.
    pub fn child_int(&mut self, node: u32, name: &[u8; 4], h: &mut impl Host) -> Option<u64> {
        let v = self.now(self.child(node, name)?, h).ok()?;
        if v == Val::None { None } else { self.int(v, h).ok() }
    }

    /// Does `node` say it is one of these kinds of device (`_HID`, `_CID`)?
    pub fn is(&mut self, node: u32, ids: &[&str], h: &mut impl Host) -> bool {
        for name in [b"_HID", b"_CID"] {
            let Some(v) = self.child(node, name).and_then(|n| self.now(n, h).ok()) else { continue };
            let n = if let Val::Pkg(p) = v { self.mem.len(p) } else { 1 };
            for i in 0..n {
                let one = if let Val::Pkg(p) = v { self.follow(Val::Cell(p, i as u32), h).unwrap_or(Val::None) } else { v };
                if ids.iter().any(|id| match one {
                    Val::Int(v) => Some(v) == eisa(id.as_bytes()),
                    Val::Str(s) => self.mem.bytes(s) == id.as_bytes(),
                    _ => false,
                }) {
                    return true;
                }
            }
        }
        false
    }

    /// How many elements a package has (0: not one).
    pub fn count(&self, v: Val) -> usize {
        if let Val::Pkg(p) = v { self.mem.len(p) } else { 0 }
    }

    /// Element `i` of a package; what it names, if it is a name.
    pub fn item(&mut self, v: Val, i: usize, h: &mut impl Host) -> Val {
        let Val::Pkg(p) = v else { return Val::None };
        self.data(Val::Cell(p, i as u32), h).unwrap_or(Val::None)
    }

    /// The node element `i` of a package names.
    pub fn node_at(&mut self, v: Val, i: usize) -> Option<u32> {
        let Val::Pkg(p) = v else { return None };
        self.node_of(Val::Cell(p, i as u32)).ok()
    }

    pub fn int_at(&mut self, v: Val, i: usize, h: &mut impl Host) -> Option<u64> {
        let v = self.item(v, i, h);
        self.as_int(v, h)
    }

    pub fn text_at(&mut self, v: Val, i: usize, h: &mut impl Host) -> &str {
        // Many tables have their texts in buffers, with zeros after them.
        let v = self.item(v, i, h);
        let b = self.bytes(v);
        core::str::from_utf8(b.split(|&b| b == 0).next().unwrap_or(b)).unwrap_or("").trim()
    }

    /// `v` as an integer, for who called.
    pub fn as_int(&mut self, v: Val, h: &mut impl Host) -> Option<u64> {
        if v == Val::None { None } else { self.int(v, h).ok() }
    }
}

/// PCI configuration space through its two ports: `size` bytes at `at` of
/// the function `of` (bus, slot and function where the address port has
/// them).
fn pci(of: u32, at: u8, size: usize, write: Option<u32>, h: &mut impl Host) -> Result<u32, Error> {
    let low = at as u16 & 3;
    if low as usize + size > 4 {
        return Err(Error::Bounds);
    }
    h.port(0xCF8, 4, Some(0x8000_0000 | of | at as u32 & 0xFC)).ok_or(Error::Region)?;
    h.port(0xCFC + low, size, write).ok_or(Error::Region)
}
