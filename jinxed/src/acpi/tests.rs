use super::*;

/// 1.5 MiB of memory at 0.
struct Mem(Vec<u8>);
const SIZE: usize = 0x18_0000;

impl Phys for Mem {
    fn peek<R>(&mut self, at: u64, len: u64, f: impl FnOnce(&[u8]) -> R) -> Option<R> {
        let end = at.checked_add(len).filter(|&e| e <= SIZE as u64)?;
        Some(f(&self.0[at as usize..end as usize]))
    }
}

fn put(m: &mut Mem, at: usize, b: &[u8]) {
    m.0[at..at + b.len()].copy_from_slice(b);
}

/// A table with its length and checksum.
fn sealed(name: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut t = vec![0u8; 36];
    t[..4].copy_from_slice(name);
    t.extend_from_slice(body);
    let n = t.len() as u32;
    t[4..8].copy_from_slice(&n.to_le_bytes());
    t[9] = t.iter().fold(0u8, |s, &b| s.wrapping_sub(b));
    t
}

fn rsdp(rsdt: u32, xsdt: u64) -> Vec<u8> {
    let mut r = b"RSD PTR \0QEMU  \x02".to_vec();
    r.extend_from_slice(&rsdt.to_le_bytes());
    r[8] = r.iter().fold(0u8, |s, &b| s.wrapping_sub(b));
    r.extend_from_slice(&36u32.to_le_bytes());
    r.extend_from_slice(&xsdt.to_le_bytes());
    r.extend_from_slice(&[0; 4]);
    r[32] = r.iter().fold(0u8, |s, &b| s.wrapping_sub(b));
    r
}

const DSDT: &[u8] = b"\x10\x05_SB_junk\x08_S5_\x12\x08\x04\x0A\x05\x0A\x07\x00\x00tail";

fn fadt_body(len: usize) -> Vec<u8> {
    let mut f = vec![0u8; 244 - 36];
    let mut set = |at: usize, b: &[u8]| f[at - 36..at - 36 + b.len()].copy_from_slice(b);
    set(40, &0x12_0000u32.to_le_bytes());
    set(48, &0xB2u32.to_le_bytes());
    set(52, &[0xA0]);
    set(64, &0x1804u32.to_le_bytes());
    set(112, &(1u32 << 10).to_le_bytes());
    set(116, &[1, 8, 0, 1]);
    set(120, &0xCF9u64.to_le_bytes());
    set(128, &[6]);
    f.truncate(len - 36);
    f
}

fn machine(fadt_len: usize, dsdt: &[u8]) -> Mem {
    let mut m = Mem(vec![0; SIZE]);
    put(&mut m, 0x12_0000, &sealed(b"DSDT", dsdt));
    put(&mut m, 0x11_0000, &sealed(b"FACP", &fadt_body(fadt_len)));
    put(&mut m, 0x10_0000, &sealed(b"XSDT", &0x11_0000u64.to_le_bytes()));
    put(&mut m, 0x10_1000, &sealed(b"RSDT", &0x11_0000u32.to_le_bytes()));
    put(&mut m, 0xF_5AD0, &rsdp(0x10_1000, 0x10_0000));
    m
}

#[test]
fn finds_the_tables_and_reads_them() {
    let mut m = machine(244, DSDT);
    let at = find_rsdp(&mut m).unwrap();
    assert_eq!(at, 0xF_5AD0);
    let want = Power { pm1a: 0x1804, pm1b: 0, off: Some((5, 7)), smi_cmd: 0xB2, enable: 0xA0, reset: Some((Reset::Port(0xCF9), 6)) };
    assert_eq!(read(&mut m, at), Some(want));
    // Through the RSDT when the XSDT is bad; and an ACPI 1 FADT (116
    // bytes) has no reset register.
    m.0[0x10_0000 + 20] ^= 1;
    assert_eq!(read(&mut m, at), Some(want));
    let mut m = machine(116, DSDT);
    assert_eq!(read(&mut m, 0xF_5AD0), Some(Power { reset: None, ..want }));
    // The EBDA comes first.
    put(&mut m, 0x40E, &0x9FC0u16.to_le_bytes());
    put(&mut m, 0x9_FC40, &rsdp(0x10_1000, 0));
    assert_eq!(find_rsdp(&mut m), Some(0x9_FC40));
}

#[test]
fn soft_off_in_its_spellings() {
    assert_eq!(soft_off(b"\x08_S5_\x12\x06\x04\x00\x00\x00\x00"), Some((0, 0)), "QEMU's");
    assert_eq!(soft_off(b"\x08\\_S5_\x12\x0A\x04\x0A\x07\x01\x00\x00"), Some((7, 1)), "from the root");
    assert_eq!(soft_off(b"\x08_S5_\x12\x47\x01\x02\x0B\x05\x00\x01"), Some((5, 1)), "a two-byte length, a word");
    assert_eq!(soft_off(b"\x08_S5_\x12\x05\x01\x0A\x05"), Some((5, 5)), "one for both");
    assert_eq!(soft_off(b"_S5_ in a string \x08_S5_\x12\x06\x02\x01\x01"), Some((1, 1)), "not the first _S5_");
    for bad in [&b""[..], b"_S5_", b"\x08_S5_", b"\x08_S5_\x12", b"\x08_S5_\x12\xFF", b"\x08_S5_\x12\x06\x02\x0A", b"\x08_S5_\x12\x06\x02\x0A\x05", b"x_S5_\x12\x06\x02\x01\x01", b"\x08_S5_\x14\x06\x02\x01\x01"] {
        assert_eq!(soft_off(bad), None, "{bad:?}");
    }
}

#[test]
fn hostile_tables_are_refused() {
    let at = 0xF_5AD0;
    assert_eq!(read(&mut Mem(vec![0; SIZE]), at), None);
    assert_eq!(find_rsdp(&mut Mem(vec![0; SIZE])), None);
    assert_eq!(read(&mut machine(244, DSDT), u64::MAX - 8), None);
    // Lengths that lie, in every table, and wrong checksums.
    for t in [0x11_0000usize, 0x12_0000] {
        for len in [0u32, 4, 35, 37, 0x7_0000, u32::MAX] {
            let mut m = machine(244, DSDT);
            put(&mut m, t + 4, &len.to_le_bytes());
            assert!(read(&mut m, at).is_none_or(|p| p.off.is_none()), "{t:x} {len}");
        }
        let mut m = machine(244, DSDT);
        m.0[t + 30] ^= 1;
        assert!(read(&mut m, at).is_none_or(|p| p.off.is_none()));
    }
    // A table that lists itself; pointers to nowhere.
    let mut m = machine(244, DSDT);
    let list: Vec<u8> = [0x10_0000u64, u64::MAX - 3, 0, 0x11_0000].iter().flat_map(|a| a.to_le_bytes()).collect();
    put(&mut m, 0x10_0000, &sealed(b"XSDT", &list));
    assert_eq!(read(&mut m, at).unwrap().pm1a, 0x1804);
}
