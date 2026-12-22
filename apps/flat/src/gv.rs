//! GVariant, the binary format OSTree writes everything in, read in place:
//! a value is its type and its bytes. What does not hold together is None.

/// A value. Its type is always one of ours: a type found in the data is
/// only compared with the one we expect (`Value::get`).
#[derive(Clone, Copy)]
pub struct Value<'a> {
    ty: &'static str,
    pub bytes: &'a [u8],
}

/// How long the first type of `ty` is.
fn one(ty: &str) -> usize {
    match ty.as_bytes()[0] {
        b'a' => 1 + one(&ty[1..]),
        b'(' | b'{' => {
            let mut at = 1;
            while !matches!(ty.as_bytes()[at], b')' | b'}') {
                at += one(&ty[at..]);
            }
            at + 1
        }
        _ => 1,
    }
}

/// The types in a tuple.
fn members(ty: &'static str) -> impl Iterator<Item = &'static str> {
    let mut rest = &ty[1..ty.len() - 1];
    core::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let (first, more) = rest.split_at(one(rest));
        rest = more;
        Some(first)
    })
}

fn align(ty: &'static str) -> usize {
    match ty.as_bytes()[0] {
        b'a' => align(&ty[1..]),
        b'(' | b'{' => members(ty).map(align).max().unwrap_or(1),
        b'u' => 4,
        b't' | b'v' => 8,
        _ => 1,
    }
}

/// The size of a type whose values all have the same.
fn size(ty: &'static str) -> Option<usize> {
    match ty.as_bytes()[0] {
        b'y' => Some(1),
        b'u' => Some(4),
        b't' => Some(8),
        b'(' | b'{' => {
            let mut at = 0usize;
            for m in members(ty) {
                at = at.next_multiple_of(align(m)) + size(m)?;
            }
            Some(at.next_multiple_of(align(ty)))
        }
        _ => None,
    }
}

/// The size of the offsets in a container of `n` bytes.
fn offset_size(n: usize) -> usize {
    match n {
        0..=0xFF => 1,
        0x100..=0xFFFF => 2,
        _ => 4,
    }
}

impl<'a> Value<'a> {
    pub fn new(ty: &'static str, bytes: &'a [u8]) -> Value<'a> {
        Value { ty, bytes }
    }

    /// The `back`th offset before the end (from 1).
    fn offset(&self, back: usize) -> Option<usize> {
        let z = offset_size(self.bytes.len());
        let at = self.bytes.len().checked_sub(back.checked_mul(z)?)?;
        let mut b = [0; 8];
        b[..z].copy_from_slice(&self.bytes[at..at + z]);
        Some(u64::from_le_bytes(b) as usize)
    }

    /// How many things an array holds.
    pub fn len(&self) -> usize {
        let n = self.bytes.len();
        match size(&self.ty[1..]) {
            Some(z) => n / z,
            None if n == 0 => 0,
            None => self.offset(1).and_then(|last| n.checked_sub(last)).map_or(0, |b| b / offset_size(n)),
        }
    }

    /// Thing `i` of an array or a tuple.
    pub fn at(&self, i: usize) -> Option<Value<'a>> {
        if self.ty.starts_with('a') {
            let ty = &self.ty[1..];
            let (from, to) = match size(ty) {
                Some(z) => (i.checked_mul(z)?, i.checked_mul(z)?.checked_add(z)?),
                None => {
                    let n = self.len();
                    if i >= n {
                        return None;
                    }
                    let from = if i == 0 { 0 } else { self.offset(n - i + 1)? };
                    (from.next_multiple_of(align(ty)), self.offset(n - i)?)
                }
            };
            return Some(Value { ty, bytes: self.bytes.get(from..to)? });
        }
        let (mut from, mut offsets) = (0usize, 0);
        let mut all = members(self.ty).enumerate().peekable();
        while let Some((k, ty)) = all.next() {
            from = from.next_multiple_of(align(ty));
            let to = match size(ty) {
                Some(z) => from + z,
                None if all.peek().is_none() => self.bytes.len().checked_sub(offsets * offset_size(self.bytes.len()))?,
                None => {
                    offsets += 1;
                    self.offset(offsets)?
                }
            };
            if k == i {
                return Some(Value { ty, bytes: self.bytes.get(from..to)? });
            }
            from = to;
        }
        None
    }

    pub fn iter(self) -> impl Iterator<Item = Value<'a>> {
        (0..self.len()).map_while(move |i| self.at(i))
    }

    pub fn str(&self) -> Option<&'a str> {
        core::str::from_utf8(self.bytes.strip_suffix(&[0])?).ok()
    }

    pub fn u64(&self) -> Option<u64> {
        Some(u64::from_le_bytes(self.bytes.try_into().ok()?))
    }

    /// What a dictionary (`a{sv}`) has under `key`, if it is a `ty`.
    pub fn get(self, key: &str, ty: &'static str) -> Option<Value<'a>> {
        let v = self.iter().find(|e| e.at(0).and_then(|k| k.str()) == Some(key))?.at(1)?;
        let at = v.bytes.iter().rposition(|&b| b == 0)?;
        (&v.bytes[at + 1..] == ty.as_bytes()).then(|| Value { ty, bytes: &v.bytes[..at] })
    }
}
