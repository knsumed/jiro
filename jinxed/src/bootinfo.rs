//! The extra block arcane-boot leaves at boot info + 0x800: the screen the
//! firmware set up, the files image it loaded, the ACPI and SMBIOS tables. The
//! BIOS stage 2 writes no block (a zero magic), but from arcane.iso; the UEFI
//! one does.
//!
//! Both write the kumi block at boot info + 0x840: the entry chosen in
//! kumi, the boot menu ("KUMI", then the start option).

pub const OFFSET: u64 = 0x800;
pub const MAGIC: u32 = 0x3258_494A; // "JIX2"
pub const SIZE: usize = 64;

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
    /// Red in the low byte (otherwise blue, as jinxed draws).
    pub rgb: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Extra {
    pub flags: u32,
    pub fb: Option<Framebuffer>,
    /// The jfs image in memory: physical address and length.
    pub files: Option<(u64, u64)>,
    pub rsdp: u64,
    /// Where the SMBIOS tables start (0: not told).
    pub smbios: u64,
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
    Extra { flags, fb, files, rsdp: u64_at(b, 48), smbios: u64_at(b, 56) }
}

pub const KUMI_OFFSET: u64 = 0x840;
pub const KUMI_MAGIC: u32 = 0x494D_554B; // "KUMI"

/// How kumi asks jinxed to start.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Start {
    #[default]
    Normal,
    /// jyu in 80x25 text, no desktop.
    Text,
    /// hajime starts no service at boot.
    Safe,
    /// The disk is checked, then arcane starts.
    Check,
    /// Text, no service, none of the machine's own code; then the hardware
    /// report is written on a USB stick.
    Report,
}

/// Reads the kumi block (magic, option). No block, or an option jinxed does
/// not know: a normal start.
pub fn start(b: &[u8; 8]) -> Start {
    if u32::from_le_bytes([b[0], b[1], b[2], b[3]]) != KUMI_MAGIC {
        return Start::Normal;
    }
    match u32::from_le_bytes([b[4], b[5], b[6], b[7]]) {
        1 => Start::Text,
        2 => Start::Safe,
        3 => Start::Check,
        4 => Start::Report,
        _ => Start::Normal,
    }
}

#[cfg(test)]
mod tests;
