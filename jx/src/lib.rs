//! `.jx` — the arcane program format, version 1.
//!
//! A 32-byte header followed by the image. The image is loaded at [`BASE`],
//! followed by `zero_size` zeroed bytes; execution starts at `BASE + entry`
//! with the stack pointer a little below [`STACK_TOP`]. The first `code_size`
//! bytes of the image are its code: run and read, never written; nothing
//! else is run. (0, in programs older than that field: the file does not say
//! what is code, and all of the image may be run and written.)
#![cfg_attr(not(test), no_std)]

pub const MAGIC: [u8; 4] = *b"JX\x01\x00";
pub const HEADER_SIZE: usize = 32;
pub const BASE: u64 = 0x4000_0000;
pub const STACK_TOP: u64 = 0x4100_0000;
/// Image and zeroed bytes together (Rust programs such as tabi are big).
pub const MAX_IMAGE: u32 = 8 << 20;
pub const MAX_STACK: u32 = 1 << 20;
pub const DEFAULT_STACK: u32 = 64 << 10;

// The largest image and the largest stack never meet.
const _: () = assert!(BASE + MAX_IMAGE as u64 + MAX_STACK as u64 <= STACK_TOP);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub entry: u32,
    pub image_size: u32,
    pub zero_size: u32,
    pub stack_size: u32,
    /// Whole pages.
    pub code_size: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JxError {
    BadMagic,
    Truncated,
    BadEntry,
    BadCode,
    TooBig,
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// Checks a whole program file and returns its header.
pub fn parse(bytes: &[u8]) -> Result<Header, JxError> {
    parse_header(bytes, bytes.len())
}

/// Checks the first bytes of a program file (at least the header) against
/// the length of the whole file, and returns the header.
pub fn parse_header(bytes: &[u8], file_len: usize) -> Result<Header, JxError> {
    if bytes.len() < 4 || bytes[..4] != MAGIC {
        return Err(JxError::BadMagic);
    }
    if bytes.len() < HEADER_SIZE || file_len < HEADER_SIZE {
        return Err(JxError::Truncated);
    }
    let mut h = Header {
        entry: u32_at(bytes, 4),
        image_size: u32_at(bytes, 8),
        zero_size: u32_at(bytes, 12),
        stack_size: u32_at(bytes, 16),
        code_size: u32_at(bytes, 20),
    };
    let loaded = h.image_size as u64 + h.zero_size as u64;
    if loaded > MAX_IMAGE as u64 || h.stack_size > MAX_STACK {
        return Err(JxError::TooBig);
    }
    if file_len - HEADER_SIZE < h.image_size as usize {
        return Err(JxError::Truncated);
    }
    if h.entry >= h.image_size {
        return Err(JxError::BadEntry);
    }
    if h.code_size % 4096 != 0 || h.code_size > h.image_size || (h.code_size > 0 && h.entry >= h.code_size) {
        return Err(JxError::BadCode);
    }
    if h.stack_size == 0 {
        h.stack_size = DEFAULT_STACK;
    }
    Ok(h)
}

impl Header {
    pub fn to_bytes(&self) -> [u8; HEADER_SIZE] {
        let mut b = [0u8; HEADER_SIZE];
        b[..4].copy_from_slice(&MAGIC);
        b[4..8].copy_from_slice(&self.entry.to_le_bytes());
        b[8..12].copy_from_slice(&self.image_size.to_le_bytes());
        b[12..16].copy_from_slice(&self.zero_size.to_le_bytes());
        b[16..20].copy_from_slice(&self.stack_size.to_le_bytes());
        b[20..24].copy_from_slice(&self.code_size.to_le_bytes());
        b
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_checked_against_file_length() {
        let h = Header { entry: 0, image_size: 100, zero_size: 0, stack_size: 0, code_size: 0 };
        let b = h.to_bytes();
        assert!(parse_header(&b, HEADER_SIZE + 100).is_ok());
        assert_eq!(parse_header(&b, HEADER_SIZE + 99), Err(JxError::Truncated));
        assert_eq!(parse_header(&b[..20], 1000), Err(JxError::Truncated));
    }

    fn program(h: Header, image: &[u8]) -> Vec<u8> {
        let mut v = h.to_bytes().to_vec();
        v.extend_from_slice(image);
        v
    }

    const H: Header = Header { entry: 2, image_size: 4, zero_size: 100, stack_size: 8192, code_size: 0 };

    #[test]
    fn round_trip() {
        let bytes = program(H, &[1, 2, 3, 4]);
        assert_eq!(&bytes[..4], b"JX\x01\x00");
        assert_eq!(parse(&bytes), Ok(H));
    }

    #[test]
    fn bad_magic() {
        let mut bytes = program(H, &[1, 2, 3, 4]);
        bytes[0] = b'X';
        assert_eq!(parse(&bytes), Err(JxError::BadMagic));
        let mut bytes = program(H, &[1, 2, 3, 4]);
        bytes[2] = 2; // version 2
        assert_eq!(parse(&bytes), Err(JxError::BadMagic));
        assert_eq!(parse(b"hello"), Err(JxError::BadMagic));
    }

    #[test]
    fn truncated() {
        let bytes = program(H, &[1, 2, 3]);
        assert_eq!(parse(&bytes), Err(JxError::Truncated));
        assert_eq!(parse(&H.to_bytes()[..20]), Err(JxError::Truncated));
    }

    #[test]
    fn entry_outside_image() {
        let h = Header { entry: 4, ..H };
        assert_eq!(parse(&program(h, &[1, 2, 3, 4])), Err(JxError::BadEntry));
    }

    #[test]
    fn code_is_whole_pages_with_the_entry_inside() {
        let image = [0; 8192];
        let of = |entry, code_size| parse(&program(Header { entry, image_size: 8192, code_size, ..H }, &image));
        assert_eq!(of(4095, 4096).map(|h| h.code_size), Ok(4096));
        assert_eq!(of(4096, 4096), Err(JxError::BadCode), "starts in its data");
        assert_eq!(of(0, 100), Err(JxError::BadCode));
        assert_eq!(of(0, 12288), Err(JxError::BadCode), "past the image");
    }

    #[test]
    fn too_big() {
        let h = Header { zero_size: MAX_IMAGE, ..H };
        assert_eq!(parse(&program(h, &[1, 2, 3, 4])), Err(JxError::TooBig));
        let h = Header { stack_size: MAX_STACK + 1, ..H };
        assert_eq!(parse(&program(h, &[1, 2, 3, 4])), Err(JxError::TooBig));
    }

    #[test]
    fn zero_stack_means_default() {
        let h = Header { stack_size: 0, ..H };
        assert_eq!(parse(&program(h, &[1, 2, 3, 4])).unwrap().stack_size, DEFAULT_STACK);
    }
}
