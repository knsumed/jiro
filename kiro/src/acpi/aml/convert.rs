//! Values made into other kinds of values, as the specification says where
//! one is wanted and another is there (19.3.5), and the operations that do
//! it on purpose.

use super::*;

/// The number at the start of `text`: hexadecimal, or as in C (`c`: decimal
/// unless it starts with 0x).
fn number(text: &[u8], c: bool) -> u64 {
    let text = text.trim_ascii_start();
    let (digits, base) = match text {
        [b'0', b'x' | b'X', rest @ ..] if c => (rest, 16),
        t => (t, if c { 10 } else { 16 }),
    };
    let mut v = 0u64;
    for d in digits.iter().map_while(|&b| (b as char).to_digit(base)) {
        v = v.wrapping_mul(base as u64).wrapping_add(d as u64);
    }
    v
}

const HEX: &[u8; 16] = b"0123456789ABCDEF";

/// The digits of `v` in `base`, `least` of them at least, from the end of
/// `out`.
fn digits(mut v: u64, base: u64, least: usize, out: &mut [u8; 20]) -> &[u8] {
    let mut at = out.len();
    while v > 0 || out.len() - at < least {
        at -= 1;
        out[at] = HEX[(v % base) as usize];
        v /= base;
    }
    &out[at..]
}

/// How bytes are written as text.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Text {
    /// "0x12 0xAB"; an integer with all its digits.
    Implicit,
    /// "0x12,0xAB"
    Hex,
    /// "18,171"
    Decimal,
}

impl Machine<'_> {
    /// Bytes of an integer: 8, or 4 on old tables.
    pub(super) fn width(&self) -> usize {
        if self.mask == u64::MAX { 8 } else { 4 }
    }

    /// What a reference leads to (one step).
    pub(super) fn follow(&mut self, v: Val, h: &mut impl Host) -> Result<Val, Error> {
        match v {
            Val::Node(n, gen) => {
                if self.names.get(n).gen != gen {
                    return Err(Error::NotFound);
                }
                self.load_node(n, h)
            }
            Val::Slot(..) => self.slot(v).map(|v| *v),
            Val::Byte(b, i) => self.mem.bytes(b).get(i as usize).map(|&v| Val::Int(v as u64)).ok_or(Error::Bounds),
            Val::Cell(b, i) => {
                let v = *self.mem.cells(b).get(i as usize).ok_or(Error::Bounds)?;
                self.known(v, h)
            }
            Val::Name(..) => self.known(v, h),
            v => Ok(v),
        }
    }

    /// A name in a package: the value it has, or a reference to the thing.
    fn known(&mut self, v: Val, h: &mut impl Host) -> Result<Val, Error> {
        let Val::Name(at, scope) = v else { return Ok(v) };
        let node = self.find_path(scope, &names::path(&self.code[..self.code_len], at as usize)?)?;
        match self.names.get(node).val {
            Val::Int(_) | Val::Str(_) | Val::Buf(_) | Val::Pkg(_) => self.load_node(node, h),
            _ => Ok(Val::Node(node, self.names.get(node).gen)),
        }
    }

    /// The local or argument a `Val::Slot` stands for, if its method still
    /// runs.
    pub(super) fn slot(&mut self, v: Val) -> Result<&mut Val, Error> {
        let Val::Slot(serial, i) = v else { return Err(Error::Type) };
        let f = self.frames[..self.nf].iter_mut().rev().find(|f| f.serial == serial).ok_or(Error::NotFound)?;
        f.slots.get_mut(i as usize).ok_or(Error::Bounds)
    }

    /// The value of a node: read from the machine if it is a field; a
    /// reference to it if it is a thing and not a value.
    pub(super) fn load_node(&mut self, node: u32, h: &mut impl Host) -> Result<Val, Error> {
        let n = self.names.get(node);
        match n.val {
            v @ (Val::Field { .. } | Val::Bits { .. }) => self.read_bits(v, h),
            v @ (Val::None | Val::Int(_) | Val::Str(_) | Val::Buf(_) | Val::Pkg(_)) => Ok(v),
            v if v.is_ref() => Ok(v),
            _ => Ok(Val::Node(node, n.gen)),
        }
    }

    /// `v`, or what is at the end of the references it starts.
    pub(super) fn data(&mut self, mut v: Val, h: &mut impl Host) -> Result<Val, Error> {
        for _ in 0..8 {
            if !v.is_ref() {
                return Ok(v);
            }
            let next = self.follow(v, h)?;
            if next == v {
                return Ok(v);
            }
            v = next;
        }
        Err(Error::Deep)
    }

    pub(super) fn int(&mut self, v: Val, h: &mut impl Host) -> Result<u64, Error> {
        let v = match self.data(v, h)? {
            Val::Int(v) => v,
            Val::Str(s) => number(self.mem.bytes(s), false),
            Val::Buf(b) => self.mem.bytes(b).iter().take(self.width()).rev().fold(0, |v, &b| v << 8 | b as u64),
            // Never given a value: zero, as other systems have it.
            Val::None => 0,
            _ => return Err(Error::Type),
        };
        Ok(v & self.mask)
    }

    /// The integer a `ToInteger` gives.
    pub(super) fn to_integer(&mut self, v: Val, h: &mut impl Host) -> Result<Val, Error> {
        match self.data(v, h)? {
            Val::Str(s) => Ok(Val::Int(number(self.mem.bytes(s), true) & self.mask)),
            v => self.int(v, h).map(Val::Int),
        }
    }

    /// The bytes of `v`, in a block (its own, if it has one).
    pub(super) fn buffer(&mut self, v: Val, h: &mut impl Host) -> Result<u32, Error> {
        match self.data(v, h)? {
            Val::Buf(b) => Ok(b),
            Val::Str(s) => {
                let nul = self.mem.new_bytes(1)?;
                self.mem.join(s, nul)
            }
            v => {
                let v = self.int(v, h)?.to_le_bytes();
                self.mem.bytes_of(&v[..self.width()])
            }
        }
    }

    /// `v` as text, in a block (its own, if it is a string).
    pub(super) fn text(&mut self, v: Val, how: Text, h: &mut impl Host) -> Result<u32, Error> {
        let mut out = [0u8; 20];
        match self.data(v, h)? {
            Val::Str(s) => Ok(s),
            Val::Buf(b) => {
                let n = self.mem.len(b);
                // "0xAB," at most.
                let s = self.mem.new_bytes(5 * n)?;
                let mut at = 0;
                for i in 0..n {
                    let v = self.mem.bytes(b)[i] as u64;
                    let to = &mut self.mem.bytes_mut(s)[at..];
                    let mut k = 0;
                    if i > 0 {
                        to[0] = if how == Text::Implicit { b' ' } else { b',' };
                        k = 1;
                    }
                    if how != Text::Decimal {
                        to[k..k + 2].copy_from_slice(b"0x");
                        k += 2;
                    }
                    let d = if how == Text::Decimal { digits(v, 10, 1, &mut out) } else { digits(v, 16, 2, &mut out) };
                    to[k..k + d.len()].copy_from_slice(d);
                    at += k + d.len();
                }
                self.mem.cut(s, at);
                Ok(s)
            }
            v => {
                let v = self.int(v, h)?;
                let d = match how {
                    Text::Decimal => digits(v, 10, 1, &mut out),
                    _ => digits(v, 16, 2 * self.width(), &mut out),
                };
                self.mem.bytes_of(d)
            }
        }
    }

    /// Two values one after the other: integers as a buffer, or what the
    /// first one is.
    pub(super) fn concat(&mut self, a: Val, b: Val, h: &mut impl Host) -> Result<Val, Error> {
        match self.data(a, h)? {
            Val::Str(s) => {
                let more = self.text(b, Text::Implicit, h)?;
                self.mem.join(s, more).map(Val::Str)
            }
            v @ (Val::Buf(_) | Val::Int(_) | Val::None) => {
                // Next to an integer, `b` is one too.
                let b = if matches!(v, Val::Buf(_)) { b } else { Val::Int(self.int(b, h)?) };
                let (a, b) = (self.buffer(v, h)?, self.buffer(b, h)?);
                self.mem.join(a, b).map(Val::Buf)
            }
            _ => Err(Error::Type),
        }
    }

    /// Two resource templates in one: what is before their end tags, and a
    /// new end tag.
    pub(super) fn concat_resources(&mut self, a: Val, b: Val, h: &mut impl Host) -> Result<Val, Error> {
        let (a, b) = (self.buffer(a, h)?, self.buffer(b, h)?);
        let (n, m) = (templates_len(self.mem.bytes(a)), templates_len(self.mem.bytes(b)));
        let out = self.mem.new_bytes(n + m + 2)?;
        for (from, len, at) in [(a, n, 0), (b, m, n)] {
            for i in 0..len {
                let v = self.mem.bytes(from)[i];
                self.mem.bytes_mut(out)[at + i] = v;
            }
        }
        // A checksum of zero is taken as right.
        self.mem.bytes_mut(out)[n + m] = 0x79;
        Ok(Val::Buf(out))
    }

    /// -1, 0 or 1: how `a` compares to `b`, which becomes what `a` is.
    pub(super) fn compare(&mut self, a: Val, b: Val, h: &mut impl Host) -> Result<core::cmp::Ordering, Error> {
        let (x, y) = match self.data(a, h)? {
            Val::Str(s) => (s, self.text(b, Text::Implicit, h)?),
            Val::Buf(s) => (s, self.buffer(b, h)?),
            v => return Ok(self.int(v, h)?.cmp(&self.int(b, h)?)),
        };
        Ok(self.mem.bytes(x).cmp(self.mem.bytes(y)))
    }
}

/// How long the resources of a template are, without their end tag.
fn templates_len(t: &[u8]) -> usize {
    let mut at = 0;
    while let Some(&tag) = t.get(at) {
        let len = match tag {
            // The end tag, small items, large items.
            0x78..=0x7F => return at,
            0..=0x7F => 1 + (tag & 7) as usize,
            _ => 3 + super::super::bytes::<2>(t, at + 1).iter().rev().fold(0, |v, &b| v << 8 | b as usize),
        };
        at += len;
    }
    t.len()
}
