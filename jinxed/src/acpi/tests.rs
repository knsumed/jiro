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

#[test]
fn the_code_and_the_events() {
    let mut m = machine(244, DSDT);
    let mut f = fadt_body(244);
    let mut set = |at: usize, b: &[u8]| f[at - 36..at - 36 + b.len()].copy_from_slice(b);
    set(36, &0x13_0000u32.to_le_bytes());
    set(56, &0x1800u32.to_le_bytes());
    // The second GPE block only by its generic address; no second PM1.
    set(80, &0x1820u32.to_le_bytes());
    set(232, &[IN_PORTS, 32, 0, 0]);
    set(236, &0x1880u64.to_le_bytes());
    set(88, &[4, 2, 0, 4, 16, 8, 0x10]);
    put(&mut m, 0x11_0000, &sealed(b"FACP", &f));
    let mut ecdt = vec![0; 30];
    (ecdt[0], ecdt[12]) = (IN_PORTS, IN_PORTS);
    ecdt[4..12].copy_from_slice(&0x66u64.to_le_bytes());
    ecdt[16..24].copy_from_slice(&0x62u64.to_le_bytes());
    put(&mut m, 0x14_0000, &sealed(b"SSDT", b"one"));
    put(&mut m, 0x14_1000, &sealed(b"SSDT", b"two"));
    put(&mut m, 0x14_2000, &sealed(b"ECDT", &ecdt));
    let list = |m: &mut Mem, at: &[u64]| put(m, 0x10_0000, &sealed(b"XSDT", &at.iter().flat_map(|a| a.to_le_bytes()).collect::<Vec<u8>>()));
    // One of them listed twice, and one that is not there.
    list(&mut m, &[0x14_0000, 0x11_0000, 0x14_1000, 0x14_0000, 0x15_0000, 0x14_2000]);
    let mut code = [0; CODE_TABLES];
    let (n, e) = find_code(&mut m, 0xF_5AD0, &mut code).unwrap();
    assert_eq!(code[..n], [0x12_0000, 0x14_0000, 0x14_1000]);
    let b = |port, len| Block { port, len };
    assert_eq!(e, Events { pm1: [b(0x1800, 2), b(0, 0)], gpe: [b(0x1820, 8), b(0x1880, 4)], gpe1_base: 16, button: true, facs: 0x13_0000, ec: Some((0x62, 0x66)) });
    assert_eq!(code_table(&mut m, code[1], |t| t[36..].to_vec()), Some(b"one".to_vec()));
    assert_eq!(code_table(&mut m, 0x11_0000, |_| ()), None, "a FADT has no code");
    // More than there is room for, all of them there.
    for i in 0..100 {
        put(&mut m, 0x15_0000 + i * 64, &sealed(b"SSDT", &[i as u8]));
    }
    let many: Vec<u64> = (0..100).map(|i| 0x15_0000 + i * 64).chain([0x11_0000]).collect();
    list(&mut m, &many);
    assert_eq!(find_code(&mut m, 0xF_5AD0, &mut code).unwrap().0, CODE_TABLES);
    // Without a FADT there is nothing to load.
    list(&mut m, &[0x14_0000]);
    assert_eq!(find_code(&mut m, 0xF_5AD0, &mut code), None);
}

mod platforms {
    use super::*;
    use crate::acpi::platform::{MAX_CPUS, names, read, IoApic, Platform, Route};

    fn madt(flags: u32, entries: &[&[u8]]) -> Vec<u8> {
        let mut b = 0xFEE0_0000u32.to_le_bytes().to_vec();
        b.extend_from_slice(&flags.to_le_bytes());
        entries.iter().for_each(|e| b.extend_from_slice(e));
        sealed(b"APIC", &b)
    }

    /// The machine above with these tables too.
    fn with(tables: &[Vec<u8>]) -> Mem {
        let mut m = machine(244, DSDT);
        let mut list = 0x11_0000u64.to_le_bytes().to_vec();
        for (i, t) in tables.iter().enumerate() {
            let at = 0x13_0000 + i * 0x1000;
            put(&mut m, at, t);
            list.extend_from_slice(&(at as u64).to_le_bytes());
        }
        put(&mut m, 0x10_0000, &sealed(b"XSDT", &list));
        m
    }

    const CPU: &[u8] = &[0, 8, 0, 0, 1, 0, 0, 0];
    const IO: &[u8] = &[1, 12, 0, 0, 0, 0, 0xC0, 0xFE, 0, 0, 0, 0];
    const IO2: &[u8] = &[1, 12, 9, 0, 0, 0x10, 0xC0, 0xFE, 24, 0, 0, 0];
    /// IRQ 0 comes in at 2; IRQ 9 is level, active low.
    const TIMER: &[u8] = &[2, 10, 0, 0, 2, 0, 0, 0, 0, 0];
    const SCI: &[u8] = &[2, 10, 0, 9, 9, 0, 0, 0, 0x0F, 0];
    const NMI: &[u8] = &[4, 6, 0xFF, 0, 0, 1];

    #[test]
    fn a_pc_of_today() {
        let hpet = sealed(b"HPET", &[1, 0xA2, 0x86, 0x80, 0, 64, 0, 0, 0, 0, 0xD0, 0xFE, 0, 0, 0, 0, 0, 0, 0, 0]);
        let mut m = with(&[madt(1, &[CPU, IO, IO2, TIMER, SCI, NMI]), hpet]);
        let p = read(&mut m, 0xF_5AD0);
        assert_eq!(p.lapic, 0xFEE0_0000);
        assert_eq!(p.io_apics[..3], [IoApic { at: 0xFEC0_0000, base: 0 }, IoApic { at: 0xFEC0_1000, base: 24 }, IoApic::default()]);
        assert_eq!(p.irqs[0], Route { gsi: 2, low: false, level: false });
        assert_eq!(p.irqs[1], Route { gsi: 1, low: false, level: false });
        assert_eq!(p.irqs[9], Route { gsi: 9, low: true, level: true });
        assert_eq!(p.nmi, Some((1, false)));
        assert_eq!(p.hpet, 0xFED0_0000);
        assert!(p.old_pics && !p.reduced);
        assert_eq!(p.cpus.ids(), [0]);
        let mut n = Vec::new();
        names(&mut m, 0xF_5AD0, |name, _, len, _| n.push((*name, len)));
        assert_eq!(n[0].0, *b"FACP");
        assert_eq!((n[1].0, n[2]), (*b"APIC", (*b"HPET", 56)));
    }

    #[test]
    fn a_new_one_without_the_old_parts() {
        // A 64-bit address for the local APIC, and an NMI entry of x2APIC.
        let at: &[u8] = &[5, 12, 0, 0, 0, 0, 0xE0, 0xFE, 1, 0, 0, 0];
        let nmi: &[u8] = &[10, 12, 0x0F, 0, 0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0];
        let p = read(&mut with(&[madt(0, &[at, nmi])]), 0xF_5AD0);
        assert_eq!(p.lapic, 0x1_FEE0_0000);
        assert_eq!(p.nmi, Some((0, true)));
        assert!(!p.old_pics);
    }

    #[test]
    fn the_cpus_that_can_be_started() {
        let cpu = |id: u8, flags: u8| vec![0, 8, 9, id, flags, 0, 0, 0];
        let x2 = |id: u32, flags: u8| {
            let mut b = vec![9, 16, 0, 0];
            b.extend_from_slice(&id.to_le_bytes());
            b.extend_from_slice(&[flags, 0, 0, 0, 9, 0, 0, 0]);
            b
        };
        // Not there, "online capable" only, no number, and one told twice.
        let all = [cpu(0, 1), cpu(2, 1), cpu(4, 0), cpu(6, 2), cpu(255, 1), x2(2, 1), x2(0x1_0004, 1), x2(u32::MAX, 1)];
        let list: Vec<&[u8]> = all.iter().map(|e| &e[..]).collect();
        assert_eq!(read(&mut with(&[madt(1, &list)]), 0xF_5AD0).cpus.ids(), [0, 2, 0x1_0004]);
        let many: Vec<Vec<u8>> = (0..200).map(|i| x2(i, 1)).collect();
        let list: Vec<&[u8]> = many.iter().map(|e| &e[..]).collect();
        assert_eq!(read(&mut with(&[madt(1, &list)]), 0xF_5AD0).cpus.ids().len(), MAX_CPUS);
    }

    #[test]
    fn a_madt_that_lies_ends_where_it_does() {
        // An entry of length 0 would never end; one longer than the table;
        // an old interrupt that is none; short entries.
        for bad in [&[1u8, 0, 0, 0][..], &[1, 200, 0, 0], &[2, 10, 0, 77, 2, 0, 0, 0, 0, 0], &[1, 4, 0, 0], &[2, 2], &[0, 4, 1, 1], &[9, 8, 0, 0, 1, 0, 0, 0], &[4, 6, 0, 0, 0, 9], &[1]] {
            let p = read(&mut with(&[madt(1, &[bad])]), 0xF_5AD0);
            assert_eq!(p, Platform { lapic: 0xFEE0_0000, ..Platform::OLD });
        }
        // More I/O APICs than there is room for.
        let many: Vec<&[u8]> = std::iter::repeat_n(IO, 40).collect();
        assert_eq!(read(&mut with(&[madt(1, &many)]), 0xF_5AD0).io_apics[7].at, 0xFEC0_0000);
        // No table at all.
        assert_eq!(read(&mut Mem(vec![0; SIZE]), 0xF_5AD0), Platform::OLD);
    }

    #[test]
    fn the_devices_reach_the_memory() {
        use crate::device::Regs;
        use super::super::platform::remap_off;
        use core::cell::Cell;
        // Two units as a ThinkPad T480s has them, and a reserved region.
        let mut t = vec![38, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        t.extend([0, 0, 24, 0, 0, 0, 0, 0, 0, 0, 0xD9, 0xFE, 0, 0, 0, 0, 1, 8, 0, 0, 0, 0, 2, 0]);
        t.extend([1, 0, 8, 0, 0, 0, 0, 0]);
        t.extend([0, 0, 16, 0, 1, 0, 0, 0, 0, 0x10, 0xD9, 0xFE, 0, 0, 0, 0]);
        let whole = t.len();
        t.extend([0, 0, 0, 0]);
        for cut in [t.len(), whole] {
            let p = read(&mut with(&[sealed(b"DMAR", &t[..cut])]), 0xF_5AD0);
            assert_eq!(p.remap[..3], [0xFED9_0000, 0xFED9_1000, 0]);
        }
        assert_eq!(read(&mut with(&[sealed(b"DMAR", &t[..30])]), 0xF_5AD0).remap[0], 0);

        /// Status, "protected", and whether it does as told.
        #[derive(Clone, Copy)]
        struct Unit<'a>(&'a Cell<(u32, u32)>, bool);
        impl Regs for Unit<'_> {
            fn r8(&self, _: u64) -> u8 {
                unreachable!()
            }
            fn w8(&self, _: u64, _: u8) {
                unreachable!()
            }
            fn r16(&self, _: u64) -> u16 {
                unreachable!()
            }
            fn w16(&self, _: u64, _: u16) {
                unreachable!()
            }
            fn r32(&self, at: u64) -> u32 {
                if at == 0x1C { self.0.get().0 } else { self.0.get().1 }
            }
            fn w32(&self, at: u64, v: u32) {
                let (s, p) = self.0.get();
                match at {
                    _ if !self.1 => {}
                    // Interrupts are still translated, no table is set again.
                    0x18 => (assert_eq!(v, 1 << 25), self.0.set((s & !(1 << 31), p))).1,
                    0x64 => self.0.set((s, (v >> 31) * 0x8000_0001)),
                    _ => panic!("{at:x}"),
                }
            }
            fn delay(&self, _: u32) {}
        }
        let off = |was, does| remap_off(&Unit(&Cell::new(was), does));
        let on = 1 << 31 | 1 << 30 | 1 << 25;
        assert_eq!([off((0, 0), true), off((!0, !0), true)], [Some(false); 2]);
        assert_eq!([off((on, 0), true), off((0, 0x8000_0001), true)], [Some(true); 2]);
        assert_eq!(off((on, 0), false), None);
    }
}
