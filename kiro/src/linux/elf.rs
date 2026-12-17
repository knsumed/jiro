//! ELF images: which Linux programs kiro can load.
//!
//! Only static position-independent programs (ET_DYN, no interpreter):
//! they go at `BASE` and relocate themselves. Programs linked at a fixed
//! address want the low memory kiro lives in.

use super::{BASE, IMAGE_MAX};

pub const MAX_LOADS: usize = 8;
const MAX_PHNUM: usize = 32;
const PHENT: usize = 56;

const ET_EXEC: u16 = 2;
const ET_DYN: u16 = 3;
const EM_X86_64: u16 = 62;
const PT_LOAD: u32 = 1;
const PT_INTERP: u32 = 3;
const PT_PHDR: u32 = 6;

/// Linux `PROT_*` bits.
pub const PROT_READ: u8 = 1;
pub const PROT_WRITE: u8 = 2;
pub const PROT_EXEC: u8 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElfError {
    NotElf,
    NotX86_64,
    FixedAddress,
    Dynamic,
    Bad,
}

impl ElfError {
    pub fn message(&self) -> &'static str {
        match self {
            ElfError::NotElf => "not a Linux program",
            ElfError::NotX86_64 => "this Linux program is not for x86_64",
            ElfError::FixedAddress => "this program wants a fixed address (build it with -static-pie)",
            ElfError::Dynamic => "the loader this program needs is not on jiro",
            ElfError::Bad => "this Linux program is damaged",
        }
    }
}

/// One piece of the file to put in memory. Addresses are where it goes
/// (with `BASE` added).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Load {
    pub offset: u64,
    pub vaddr: u64,
    pub filesz: u64,
    pub memsz: u64,
    pub prot: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Image {
    pub entry: u64,
    /// Where the program headers are in memory (for `AT_PHDR`).
    pub phdr: u64,
    pub phnum: u64,
    pub loads: [Load; MAX_LOADS],
    pub nloads: usize,
    /// The end of the highest load (unrounded).
    pub end: u64,
    /// Where the path of its loader (`PT_INTERP`) is in the file, and its
    /// length (with the final zero): a dynamically linked program.
    pub interp: Option<(u64, u64)>,
}

impl Image {
    pub fn loads(&self) -> &[Load] {
        &self.loads[..self.nloads]
    }
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

/// Is this the start of an ELF file?
pub fn is_elf(head: &[u8]) -> bool {
    head.len() >= 4 && &head[..4] == b"\x7fELF"
}

/// Reads the image from the first bytes of the file (`head`, which must
/// hold the program headers) and the file's size.
/// Longest loader path a program may name.
pub const INTERP_MAX: u64 = 128;

/// Reads a program's headers; its image goes at `BASE`.
pub fn parse(head: &[u8], file_size: u64) -> Result<Image, ElfError> {
    parse_at(head, file_size, BASE)
}

/// Reads the headers of a program or shared library whose address 0
/// goes at `base`.
pub fn parse_at(head: &[u8], file_size: u64, base: u64) -> Result<Image, ElfError> {
    if !is_elf(head) || head.len() < 64 {
        return Err(ElfError::NotElf);
    }
    if head[4] != 2 || head[5] != 1 {
        return Err(ElfError::NotX86_64);
    }
    if u16_at(head, 18) != EM_X86_64 {
        return Err(ElfError::NotX86_64);
    }
    match u16_at(head, 16) {
        ET_EXEC => return Err(ElfError::FixedAddress),
        ET_DYN => {}
        _ => return Err(ElfError::Bad),
    }
    let entry = u64_at(head, 24);
    let phoff = u64_at(head, 32);
    let phentsize = u16_at(head, 54) as usize;
    let phnum = u16_at(head, 56) as usize;
    if phentsize != PHENT || phnum == 0 || phnum > MAX_PHNUM {
        return Err(ElfError::Bad);
    }
    let table_end = phoff.checked_add((phnum * PHENT) as u64).ok_or(ElfError::Bad)?;
    if table_end > head.len() as u64 {
        return Err(ElfError::Bad);
    }

    let mut img = Image { entry: 0, phdr: 0, phnum: phnum as u64, loads: [Load::default(); MAX_LOADS], nloads: 0, end: 0, interp: None };
    let mut phdr_vaddr = None;
    for i in 0..phnum {
        let p = &head[phoff as usize + i * PHENT..][..PHENT];
        let kind = u32_at(p, 0);
        if kind == PT_INTERP {
            let (offset, len) = (u64_at(p, 8), u64_at(p, 32));
            if len < 2 || len > INTERP_MAX || offset.checked_add(len).is_none_or(|e| e > file_size) {
                return Err(ElfError::Bad);
            }
            img.interp = Some((offset, len));
        }
        if kind == PT_PHDR {
            phdr_vaddr = Some(u64_at(p, 16));
        }
        if kind != PT_LOAD {
            continue;
        }
        let flags = u32_at(p, 4);
        let l = Load {
            offset: u64_at(p, 8),
            vaddr: u64_at(p, 16),
            filesz: u64_at(p, 32),
            memsz: u64_at(p, 40),
            prot: (if flags & 4 != 0 { PROT_READ } else { 0 })
                | (if flags & 2 != 0 { PROT_WRITE } else { 0 })
                | (if flags & 1 != 0 { PROT_EXEC } else { 0 }),
        };
        if l.memsz == 0 {
            continue;
        }
        let file_end = l.offset.checked_add(l.filesz).ok_or(ElfError::Bad)?;
        let mem_end = l.vaddr.checked_add(l.memsz).ok_or(ElfError::Bad)?;
        if l.filesz > l.memsz || file_end > file_size || mem_end > IMAGE_MAX {
            return Err(ElfError::Bad);
        }
        // In order, and apart.
        if img.nloads > 0 && l.vaddr < img.end {
            return Err(ElfError::Bad);
        }
        if img.nloads == MAX_LOADS {
            return Err(ElfError::Bad);
        }
        img.loads[img.nloads] = l;
        img.nloads += 1;
        img.end = mem_end;
    }
    if img.nloads == 0 || entry >= img.end {
        return Err(ElfError::Bad);
    }
    // The program headers in memory: where PT_PHDR says, or inside the
    // load that holds them in the file.
    let phdr = match phdr_vaddr {
        Some(v) => v,
        None => img
            .loads()
            .iter()
            .find(|l| l.offset <= phoff && table_end <= l.offset + l.filesz)
            .map(|l| l.vaddr + (phoff - l.offset))
            .ok_or(ElfError::Bad)?,
    };
    if phdr >= img.end {
        return Err(ElfError::Bad);
    }
    for l in img.loads[..img.nloads].iter_mut() {
        l.vaddr += base;
    }
    img.entry = entry + base;
    img.phdr = phdr + base;
    img.end += base;
    Ok(img)
}
