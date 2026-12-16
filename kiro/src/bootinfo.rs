//! The extra block jiro-boot leaves at boot info + 0x800: the screen the
//! firmware set up, the files image it loaded, and the ACPI table. The
//! BIOS stage 2 writes no block (a zero magic); the UEFI one does.

pub const OFFSET: u64 = 0x800;
pub const MAGIC: u32 = 0x3258_494A; // "JIX2"
pub const SIZE: usize = 56;

const HAS_SCREEN: u32 = 1;
const HAS_FILES: u32 = 2;
pub const UEFI: u32 = 4;

/// A linear framebuffer, 32 bits a pixel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Framebuffer {
    pub phys: u64,
    pub w: u32,
    pub h: u32,
    /// Pixels from one line to the next.
    pub stride: u32,
    /// Red in the low byte (otherwise blue, as kiro draws).
    pub rgb: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Extra {
    pub flags: u32,
    pub fb: Option<Framebuffer>,
    /// The jfs image in memory: physical address and length.
    pub files: Option<(u64, u64)>,
    pub rsdp: u64,
}

fn u32_at(b: &[u8; SIZE], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn u64_at(b: &[u8; SIZE], at: usize) -> u64 {
    u32_at(b, at) as u64 | (u32_at(b, at + 4) as u64) << 32
}

/// Reads the block. A wrong magic, or a framebuffer with a stride under
/// its width or a format other than 0 or 1, gives what can be trusted.
pub fn parse(b: &[u8; SIZE]) -> Extra {
    if u32_at(b, 0) != MAGIC {
        return Extra::default();
    }
    let flags = u32_at(b, 4);
    let (w, h, stride, format) = (u32_at(b, 16), u32_at(b, 20), u32_at(b, 24), u32_at(b, 28));
    let fb = (flags & HAS_SCREEN != 0 && w > 0 && h > 0 && stride >= w && format <= 1)
        .then(|| Framebuffer { phys: u64_at(b, 8), w, h, stride, rgb: format == 1 });
    let len = u64_at(b, 40);
    let files = (flags & HAS_FILES != 0 && len > 0).then(|| (u64_at(b, 32), len));
    Extra { flags, fb, files, rsdp: u64_at(b, 48) }
}

#[cfg(test)]
mod tests;
