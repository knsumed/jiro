//! What the firmware says of the PC it is in (SMBIOS): who made it and which
//! one it is, for a report of what works on it. Its serial numbers and its
//! UUID are never read. Written from DMTF's DSP0134.

use crate::acpi::Phys;

/// Most bytes of its tables looked at, and most of them.
const TABLES: u64 = 64 << 10;
const STRUCTURES: usize = 1024;

/// Where the entry point is, for a BIOS (UEFI says).
pub fn find(mem: &mut impl Phys) -> Option<u64> {
    (0xF_0000..0x10_0000).step_by(16).find(|&at| tables(mem, at).is_some())
}

/// The tables' place and length, from the entry point at `at`.
fn tables(mem: &mut impl Phys, at: u64) -> Option<(u64, u64)> {
    mem.peek(at, 0x1F, |b| {
        let sum = |n: usize| b.get(..n).is_some_and(|b| b.iter().fold(0u8, |s, v| s.wrapping_add(*v)) == 0);
        let u32_at = |at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap()) as u64;
        if b.len() < 0x1F {
            None
        } else if b.starts_with(b"_SM3_") && (0x18..=0x1F).contains(&b[6]) && sum(b[6] as usize) {
            Some((u32_at(0x10) | u32_at(0x14) << 32, u32_at(0x0C)))
        } else if b.starts_with(b"_SM_") && (0x1E..=0x1F).contains(&b[5]) && sum(b[5] as usize) {
            Some((u32_at(0x18), u16::from_le_bytes([b[0x16], b[0x17]]) as u64))
        } else {
            None
        }
    })?
    .map(|(at, len)| (at, len.min(TABLES)))
}

/// What is told of it: a structure's type, a string's place in it, and what
/// that is.
const TOLD: [(u8, usize, &str); 8] = [
    (0, 0x04, "firmware by"),
    (0, 0x05, "firmware version"),
    (0, 0x08, "firmware date"),
    (1, 0x04, "made by"),
    (1, 0x05, "model"),
    (1, 0x06, "version"),
    (2, 0x04, "board by"),
    (2, 0x05, "board"),
];

/// `f` with each thing told, and its text (as the firmware has it: any bytes).
pub fn read(mem: &mut impl Phys, entry: u64, mut f: impl FnMut(&'static str, &[u8])) {
    let Some((at, len)) = tables(mem, entry) else { return };
    let _ = mem.peek(at, len, |all| {
        let mut b = all;
        for _ in 0..STRUCTURES {
            let Some(&[kind, size, ..]) = b.first_chunk::<4>() else { return };
            let size = size as usize;
            if size < 4 || size > b.len() || kind == 127 {
                return;
            }
            let (head, text) = b.split_at(size);
            for (_, place, what) in TOLD.iter().filter(|t| t.0 == kind) {
                let n = head.get(*place).copied().unwrap_or(0) as usize;
                if n > 0 {
                    if let Some(s) = text.split(|&c| c == 0).take_while(|s| !s.is_empty()).nth(n - 1) {
                        f(what, s);
                    }
                }
            }
            // The strings end with an empty one.
            let Some(end) = text.windows(2).position(|w| w == [0, 0]) else { return };
            b = &text[end + 2..];
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Mem(u64, Vec<u8>);

    impl Phys for Mem {
        fn peek<R>(&mut self, at: u64, len: u64, f: impl FnOnce(&[u8]) -> R) -> Option<R> {
            let from = at.checked_sub(self.0)? as usize;
            self.1.get(from..from + len as usize).map(f)
        }
    }

    /// An old entry point at 0xF0020, and its tables at 0xF0100.
    fn pc() -> Mem {
        let mut t = vec![0u8, 0x18, 0, 0, 1, 2, 0, 0, 3];
        t.resize(0x18, 0);
        t.extend(b"Maker Inc.\x001.23\x0001/02/2016\0\0");
        let mut system = vec![1u8, 0x1B, 1, 0, 1, 2, 0, 3];
        system.resize(0x1B, 0x55);
        t.extend(system);
        t.extend(b"Maker\0Laptop 13\0SECRET-SERIAL\0\0");
        t.extend([127, 4, 2, 0, 0, 0]);
        let mut m = vec![0u8; 0x1_0000];
        m[0x100..0x100 + t.len()].copy_from_slice(&t);
        let mut e = vec![0u8; 0x1F];
        e[..4].copy_from_slice(b"_SM_");
        e[5] = 0x1F;
        e[0x16..0x18].copy_from_slice(&(t.len() as u16).to_le_bytes());
        e[0x18..0x1C].copy_from_slice(&0xF_0100u32.to_le_bytes());
        e[4] = 0u8.wrapping_sub(e.iter().fold(0u8, |s, v| s.wrapping_add(*v)));
        m[0x20..0x3F].copy_from_slice(&e);
        Mem(0xF_0000, m)
    }

    fn said(m: &mut Mem) -> Vec<(String, String)> {
        let mut v = Vec::new();
        if let Some(at) = find(m) {
            read(m, at, |what, s| v.push((what.into(), String::from_utf8_lossy(s).into())));
        }
        v
    }

    #[test]
    fn the_model_is_read_and_no_serial_number() {
        let v = said(&mut pc());
        let has = |a: &str, b: &str| assert!(v.contains(&(a.into(), b.into())), "{a} {b}: {v:?}");
        has("firmware by", "Maker Inc.");
        has("firmware version", "1.23");
        has("firmware date", "01/02/2016");
        has("made by", "Maker");
        has("model", "Laptop 13");
        assert!(!v.iter().any(|(_, s)| s.contains("SECRET")));
    }

    #[test]
    fn tables_that_lie_end() {
        for at in 0x100..0x180 {
            for v in [0, 1, 4, 0x7F, 0xFF] {
                let mut m = pc();
                m.1[at] = v;
                said(&mut m);
            }
        }
        let mut m = pc();
        m.1[0x25] = 0;
        assert_eq!(said(&mut m), []);
        assert_eq!(said(&mut Mem(0xF_0000, vec![0; 0x1_0000])), []);
        assert_eq!(said(&mut Mem(0, vec![])), []);
    }
}
