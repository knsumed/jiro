//! The five instructions that tell where the CPU's descriptor tables are, and
//! CR0's low half, to programs too: SGDT, SIDT, SLDT, SMSW and STR. With UMIP
//! they fault in a program. Old Windows programs and a few copy protections
//! use them, so they get an answer, the one Linux gives: the same on every
//! machine, and nothing of jinxed's.

use super::signal::{Context, R10, R11, R12, R13, R14, R15, R8, R9, RAX, RBP, RBX, RCX, RDI, RDX, RIP, RSI, RSP};

/// The registers as instructions number them.
const ORDER: [usize; 16] = [RAX, RCX, RDX, RBX, RSP, RBP, RSI, RDI, R8, R9, R10, R11, R12, R13, R14, R15];

const GDT: u64 = 0xFFFF_FFFF_FFFE_0000;
const IDT: u64 = 0xFFFF_FFFF_FFFF_0000;
/// PE, MP, ET, NE, WP, AM and PG.
const CR0: u64 = 0x8005_0033;
/// The selector of Linux's task state segment.
const TR: u64 = 0x40;

/// What such an instruction does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Told {
    pub what: [u8; 10],
    /// How many bytes of it.
    pub len: usize,
    pub to: To,
    /// Length of the instruction.
    pub size: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum To {
    Memory(u64),
    /// A register of `Context::gregs`, all of it with this value.
    Register(usize, u64),
}

/// Reads the instruction in `code` (as many bytes as are there, 15 at most)
/// where the program with registers `c` is. `bits32`: in compatibility mode.
/// `fs`, `gs`: what those segments add to an address. `None`: it is another one.
pub fn read(code: &[u8], c: &Context, bits32: bool, fs: u64, gs: u64) -> Option<Told> {
    let mut at = 0;
    let mut byte = || {
        at += 1;
        code.get(at - 1).copied()
    };
    let (mut segment, mut word, mut small, mut rex) = (0, false, false, 0);
    let mut b = byte()?;
    loop {
        match b {
            0x64 => segment = fs,
            0x65 => segment = gs,
            0x26 | 0x2E | 0x36 | 0x3E => {}
            0x66 => word = true,
            0x67 => small = true,
            0xF2 | 0xF3 => {}
            0x40..=0x4F if !bits32 => rex = b,
            _ => break,
        }
        // REX counts just before the instruction only.
        if !(0x40..=0x4F).contains(&b) {
            rex = 0;
        }
        b = byte()?;
    }
    // 16-bit addresses: nobody's.
    if b != 0x0F || (bits32 && small) {
        return None;
    }
    let group = byte()?;
    let modrm = byte()?;
    let (mode, reg, rm) = (modrm >> 6, modrm >> 3 & 7, (modrm & 7) as usize);
    let (value, table) = match (group, reg) {
        (0, 0) => (0, false),
        (0, 1) => (TR, false),
        (1, 0) if mode != 3 => (GDT, true),
        (1, 1) if mode != 3 => (IDT, true),
        (1, 4) => (CR0, false),
        _ => return None,
    };
    let bit = |n: u8, v: usize| if rex >> n & 1 != 0 { v + 8 } else { v };
    let mut what = [0; 10];
    let len = if table {
        // The limit (0), then the address.
        what[2..].copy_from_slice(&value.to_le_bytes());
        if bits32 { 6 } else { 10 }
    } else {
        what[..2].copy_from_slice(&(value as u16).to_le_bytes());
        2
    };
    if mode == 3 {
        let r = ORDER[bit(0, rm)];
        // SMSW gives all of CR0; the two others 16 bits, and zeros above.
        let full = if word { (c.gregs[r] & !0xFFFF) | value & 0xFFFF } else { value };
        return Some(Told { what, len, to: To::Register(r, full), size: at as u64 });
    }
    let (mut base, mut from_rip) = (0u64, false);
    if rm == 4 {
        let sib = byte()?;
        let (scale, index, b) = (sib >> 6, bit(1, (sib >> 3 & 7) as usize), (sib & 7) as usize);
        if index != 4 {
            base = c.gregs[ORDER[index]] << scale;
        }
        if b == 5 && mode == 0 {
            let d = i32::from_le_bytes([byte()?, byte()?, byte()?, byte()?]);
            base = base.wrapping_add(d as u64);
        } else {
            base = base.wrapping_add(c.gregs[ORDER[bit(0, b)]]);
        }
    } else if rm == 5 && mode == 0 {
        let d = i32::from_le_bytes([byte()?, byte()?, byte()?, byte()?]);
        (base, from_rip) = (d as u64, !bits32);
    } else {
        base = c.gregs[ORDER[bit(0, rm)]];
    }
    match mode {
        1 => base = base.wrapping_add(byte()? as i8 as u64),
        2 => base = base.wrapping_add(i32::from_le_bytes([byte()?, byte()?, byte()?, byte()?]) as u64),
        _ => {}
    }
    if from_rip {
        base = base.wrapping_add(c.gregs[RIP]).wrapping_add(at as u64);
    }
    if small || bits32 {
        base &= 0xFFFF_FFFF;
    }
    base = base.wrapping_add(segment);
    if bits32 {
        base &= 0xFFFF_FFFF;
    }
    Some(Told { what, len, to: To::Memory(base), size: at as u64 })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(code: &[u8], bits32: bool) -> Option<Told> {
        let mut c = Context::default();
        for (i, r) in ORDER.iter().enumerate() {
            c.gregs[*r] = 0x1_0000_1000 * (i as u64 + 1);
        }
        c.gregs[RIP] = 0x40_0000;
        read(code, &c, bits32, 0x7000_0000_0000, 5)
    }

    #[test]
    fn finds_where_the_answer_goes() {
        let to = |code: &[u8]| at(code, false).map(|t| (t.to, t.len, t.size));
        let r = |n: u64| 0x1_0000_1000 * (n + 1);
        assert_eq!(to(&[0x0F, 0x01, 0x04, 0x24]), Some((To::Memory(r(4)), 10, 4)), "sgdt [rsp]");
        assert_eq!(to(&[0x0F, 0x01, 0x4D, 0xF0]), Some((To::Memory(r(5) - 16), 10, 4)), "sidt [rbp-16]");
        assert_eq!(to(&[0x0F, 0x01, 0x05, 0x10, 0, 0, 0]), Some((To::Memory(0x40_0017), 10, 7)), "sgdt [rip+16]");
        assert_eq!(to(&[0x64, 0x0F, 0x01, 0x04, 0x25, 8, 0, 0, 0]), Some((To::Memory(0x7000_0000_0008), 10, 9)), "sgdt fs:[8]");
        assert_eq!(to(&[0x41, 0x0F, 0x01, 0x44, 0xD0, 1]), Some((To::Memory(r(8) + 8 * r(2) + 1), 10, 6)), "sgdt [r8+rdx*8+1]");
        assert_eq!(to(&[0x67, 0x0F, 0x01, 0x03]), Some((To::Memory(r(3) & 0xFFFF_FFFF), 10, 4)), "sgdt [ebx]");
        assert_eq!(to(&[0x0F, 0x01, 0xE1]), Some((To::Register(RCX, 0x8005_0033), 2, 3)), "smsw ecx");
        assert_eq!(to(&[0x41, 0x0F, 0x00, 0xCF]), Some((To::Register(R15, 0x40), 2, 4)), "str r15d");
        assert_eq!(to(&[0x66, 0x0F, 0x00, 0xC0]), Some((To::Register(RAX, r(0) & !0xFFFF), 2, 4)), "sldt ax");
        let t = at(&[0x0F, 0x01, 0x08], true).unwrap();
        assert_eq!((t.to, t.len, &t.what[..6]), (To::Memory(0x1000), 6, &[0, 0, 0, 0, 0xFF, 0xFF][..]), "i386 sidt [eax]");
    }

    #[test]
    fn leaves_the_others_alone() {
        for code in [&[0x0Fu8, 0x01][..], &[0xF4], &[0x0F, 0x01, 0x10], &[0x0F, 0x00, 0xD0], &[0x0F, 0x01, 0xC1], &[0x0F, 0x01, 0x04], &[0x66; 15], &[]] {
            assert_eq!(at(code, false), None, "{code:x?}");
        }
        assert_eq!(at(&[0x67, 0x0F, 0x01, 0x00], true), None);
    }
}
