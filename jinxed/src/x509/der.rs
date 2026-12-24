//! A small, strict DER reader: one-byte tags, definite lengths in their
//! shortest form, nothing longer than the input. It reads one level at a
//! time and never recurses, so nesting costs nothing: the certificate parser
//! goes only as deep as the fields it knows. Every read is checked; bad
//! input gives None.

/// Reads the elements of one level, one after another.
#[derive(Clone, Copy)]
pub struct Reader<'a> {
    rest: &'a [u8],
}

impl<'a> Reader<'a> {
    pub fn new(der: &'a [u8]) -> Reader<'a> {
        Reader { rest: der }
    }

    pub fn is_empty(&self) -> bool {
        self.rest.is_empty()
    }

    /// The tag of the next element, if there is one.
    pub fn peek(&self) -> Option<u8> {
        self.rest.first().copied()
    }

    /// The next element: its tag, its contents and its whole encoding.
    pub fn read(&mut self) -> Option<(u8, &'a [u8], &'a [u8])> {
        let b = self.rest;
        let tag = *b.first()?;
        // High tag numbers (more tag bytes): nothing in a certificate.
        if tag & 0x1f == 0x1f {
            return None;
        }
        let first = *b.get(1)? as usize;
        let (len, head) = if first < 0x80 {
            (first, 2)
        } else {
            // 0x80 is the indefinite length, not DER. Four length bytes are
            // already 4 GiB: more is never real.
            let k = first & 0x7f;
            if k == 0 || k > 4 {
                return None;
            }
            let bytes = b.get(2..2 + k)?;
            if bytes[0] == 0 {
                return None;
            }
            let len = bytes.iter().fold(0usize, |n, &x| n << 8 | x as usize);
            if len < 0x80 {
                return None;
            }
            (len, 2 + k)
        };
        let whole = b.get(..head.checked_add(len)?)?;
        self.rest = &b[whole.len()..];
        Some((tag, &whole[head..], whole))
    }

    /// The contents of the next element, which must have this tag.
    pub fn get(&mut self, tag: u8) -> Option<&'a [u8]> {
        match self.read()? {
            (t, body, _) if t == tag => Some(body),
            _ => None,
        }
    }

    /// The contents of the next element if it has this tag; otherwise
    /// nothing is read.
    pub fn optional(&mut self, tag: u8) -> Option<&'a [u8]> {
        if self.peek() == Some(tag) {
            self.get(tag)
        } else {
            None
        }
    }
}

/// The contents of `der` when it is exactly one element with this tag.
pub fn one(der: &[u8], tag: u8) -> Option<&[u8]> {
    let mut r = Reader::new(der);
    let body = r.get(tag)?;
    r.is_empty().then_some(body)
}

/// A BOOLEAN's contents: one byte, 0 or 0xff.
pub fn boolean(b: &[u8]) -> Option<bool> {
    match b {
        [0] => Some(false),
        [0xff] => Some(true),
        _ => None,
    }
}

/// A BIT STRING's contents with no unused bits: its bytes.
pub fn bits(b: &[u8]) -> Option<&[u8]> {
    match b {
        [0, rest @ ..] => Some(rest),
        _ => None,
    }
}

/// A non-negative INTEGER in its shortest form: its big-endian bytes, without
/// the zero byte that keeps a high bit from being a sign.
pub fn uint(b: &[u8]) -> Option<&[u8]> {
    match b {
        [] => None,
        [x, ..] if *x >= 0x80 => None,
        [0, y, ..] if *y < 0x80 => None,
        [0, rest @ ..] if !rest.is_empty() => Some(rest),
        _ => Some(b),
    }
}
