//! ELF images: which Linux programs jinxed can load.
//!
//! Position-independent programs (ET_DYN), for x86_64 or for i386 (32-bit,
//! run in compatibility mode): they go at `BASE` and relocate themselves,
//! or their loader does. Programs linked at a fixed address (ET_EXEC) go
//! there, if a program may have memory there: most want 0x400000 on, which
//! `memory::WINDOW` holds.

use super::{in_user, page_down, BASE, BASE32, IMAGE_MAX, MMAP32_BASE, MMAP_BASE, PAGE};

pub const MAX_LOADS: usize = 8;
const MAX_PHNUM: usize = 32;
const PHENT: usize = 56;
const PHENT32: usize = 32;

const ET_EXEC: u16 = 2;
const ET_DYN: u16 = 3;
const EM_X86_64: u16 = 62;
const EM_386: u16 = 3;
const PT_LOAD: u32 = 1;
const PT_INTERP: u32 = 3;
const PT_PHDR: u32 = 6;
const PT_GNU_STACK: u32 = 0x6474_E551;

/// Linux `PROT_*` bits.
pub const PROT_READ: u8 = 1;
pub const PROT_WRITE: u8 = 2;
pub const PROT_EXEC: u8 = 4;

/// May a program touch a page with rights `prot` (to write if `write`)?
/// As on x86 Linux, any right lets it read: Wine's server maps memory
/// with PROT_WRITE alone and reads it back.
pub fn may_touch(prot: u8, write: bool) -> bool {
    if write { prot & PROT_WRITE != 0 } else { prot & (PROT_READ | PROT_WRITE | PROT_EXEC) != 0 }
}

/// The same for a page fault with the CPU's `error` bits: 2, it wrote, 16, it
/// wanted to run what is there.
pub fn may_fault(prot: u8, error: u64) -> bool {
    may_touch(prot, error & 2 != 0) && (error & 16 == 0 || prot & PROT_EXEC != 0)
}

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
            ElfError::NotElf => lang::t!("not a Linux program"),
            ElfError::NotX86_64 => lang::t!("this Linux program is not for x86_64 or i386"),
            ElfError::FixedAddress => lang::t!("this program wants a fixed address arcane does not have (build it with -static-pie)"),
            ElfError::Dynamic => lang::t!("the loader this program needs is not on arcane"),
            ElfError::Bad => lang::t!("this Linux program is damaged"),
        }
    }
}

/// One piece of the file to put in memory. Addresses are where it goes
/// (with `BASE` added, unless the program is linked at its address).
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
    /// An i386 program (32-bit), which runs in compatibility mode.
    pub bits32: bool,
    /// Linked at no address (ET_DYN): it can go anywhere.
    pub moves: bool,
    /// Its stack is run too: `PT_GNU_STACK` says so.
    pub exec_stack: bool,
    /// All it can read, it can run: an i386 program from before
    /// `PT_GNU_STACK` (as Linux; an x86_64 one never needed it).
    pub exec_all: bool,
}

impl Image {
    pub fn loads(&self) -> &[Load] {
        &self.loads[..self.nloads]
    }

    /// The image `by` bytes (whole pages) higher.
    pub fn moved(mut self, by: u64) -> Image {
        for l in self.loads[..self.nloads].iter_mut() {
            l.vaddr += by;
        }
        self.entry += by;
        self.phdr += by;
        self.end += by;
        self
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

/// Reads a program's headers; its image goes at `BASE` (`BASE32` for an
/// i386 one, below 4 GiB), or where it was linked.
pub fn parse(head: &[u8], file_size: u64) -> Result<Image, ElfError> {
    parse_at(head, file_size, if head.get(4) == Some(&1) { BASE32 } else { BASE })
}

/// Reads the headers of a program or shared library whose address 0
/// goes at `base`.
pub fn parse_at(head: &[u8], file_size: u64, base: u64) -> Result<Image, ElfError> {
    if !is_elf(head) || head.len() < 52 {
        return Err(ElfError::NotElf);
    }
    // Class (2: 64-bit, 1: 32-bit), little-endian, machine.
    let bits32 = match (head[4], head[5]) {
        (2, 1) if head.len() >= 64 && u16_at(head, 18) == EM_X86_64 => false,
        (1, 1) if u16_at(head, 18) == EM_386 => true,
        _ => return Err(ElfError::NotX86_64),
    };
    let (base, most) = match u16_at(head, 16) {
        ET_EXEC => (0, if bits32 { MMAP32_BASE } else { MMAP_BASE }),
        ET_DYN => (base, IMAGE_MAX),
        _ => return Err(ElfError::Bad),
    };
    // The header's fields: where each is in either class.
    let (entry, phoff, phentsize, phnum, phent) = if bits32 {
        (u32_at(head, 24) as u64, u32_at(head, 28) as u64, u16_at(head, 42) as usize, u16_at(head, 44) as usize, PHENT32)
    } else {
        (u64_at(head, 24), u64_at(head, 32), u16_at(head, 54) as usize, u16_at(head, 56) as usize, PHENT)
    };
    if phentsize != phent || phnum == 0 || phnum > MAX_PHNUM {
        return Err(ElfError::Bad);
    }
    let table_end = phoff.checked_add((phnum * phent) as u64).ok_or(ElfError::Bad)?;
    if table_end > head.len() as u64 {
        return Err(ElfError::Bad);
    }

    let mut img = Image { entry: 0, phdr: 0, phnum: phnum as u64, loads: [Load::default(); MAX_LOADS], nloads: 0, end: 0, interp: None, bits32, moves: base != 0, exec_stack: false, exec_all: bits32 };
    let mut phdr_vaddr = None;
    // The loads are apart in the file too, but for a page: it is read once.
    let mut room = file_size.saturating_add((MAX_LOADS * 4096) as u64);
    // A program header's type, flags, offset, address, sizes in the file
    // and in memory.
    let field = |p: &[u8], f: usize| -> u64 {
        if bits32 {
            u32_at(p, [0, 24, 4, 8, 16, 20][f]) as u64
        } else {
            [u32_at(p, 0) as u64, u32_at(p, 4) as u64, u64_at(p, 8), u64_at(p, 16), u64_at(p, 32), u64_at(p, 40)][f]
        }
    };
    for i in 0..phnum {
        let p = &head[phoff as usize + i * phent..][..phent];
        let kind = field(p, 0) as u32;
        if kind == PT_INTERP {
            let (offset, len) = (field(p, 2), field(p, 4));
            if len < 2 || len > INTERP_MAX || offset.checked_add(len).is_none_or(|e| e > file_size) {
                return Err(ElfError::Bad);
            }
            img.interp = Some((offset, len));
        }
        if kind == PT_PHDR {
            phdr_vaddr = Some(field(p, 3));
        }
        if kind == PT_GNU_STACK {
            (img.exec_stack, img.exec_all) = (field(p, 1) & 1 != 0, false);
        }
        if kind != PT_LOAD {
            continue;
        }
        let flags = field(p, 1) as u32;
        let l = Load {
            offset: field(p, 2),
            vaddr: field(p, 3),
            filesz: field(p, 4),
            memsz: field(p, 5),
            prot: (if flags & 4 != 0 { PROT_READ } else { 0 })
                | (if flags & 2 != 0 { PROT_WRITE } else { 0 })
                | (if flags & 1 != 0 { PROT_EXEC } else { 0 }),
        };
        if l.memsz == 0 {
            continue;
        }
        let file_end = l.offset.checked_add(l.filesz).ok_or(ElfError::Bad)?;
        let mem_end = l.vaddr.checked_add(l.memsz).ok_or(ElfError::Bad)?;
        if l.filesz > l.memsz || file_end > file_size || mem_end > most || l.filesz > room {
            return Err(ElfError::Bad);
        }
        room -= l.filesz;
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
        if base == 0 {
            let start = page_down(l.vaddr);
            if !in_user(start, mem_end.next_multiple_of(PAGE) - start) {
                return Err(ElfError::FixedAddress);
            }
            if mem_end - img.loads[0].vaddr > IMAGE_MAX {
                return Err(ElfError::Bad);
            }
        }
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
    (img.entry, img.phdr) = (entry, phdr);
    Ok(img.moved(base))
}
