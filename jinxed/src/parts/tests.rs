use super::*;

struct Disk(Vec<u8>, u32);

impl Sectors for Disk {
    fn read(&mut self, lba: u32, buf: &mut [u8]) -> Result<(), ()> {
        self.1 += 1;
        buf.copy_from_slice(self.0.get(lba as usize * SECTOR..(lba as usize + 1) * SECTOR).ok_or(())?);
        Ok(())
    }

    fn write(&mut self, _: u32, _: &[u8]) -> Result<(), ()> {
        Err(())
    }

    fn count(&self) -> u32 {
        (self.0.len() / SECTOR) as u32
    }
}

impl Disk {
    fn new(sectors: usize) -> Disk {
        Disk(vec![0; sectors * SECTOR], 0)
    }

    /// An entry of the table (or the logical one) at `lba`.
    fn entry(&mut self, lba: usize, i: usize, kind: u8, start: u32, n: u32) {
        let s = &mut self.0[lba * SECTOR..][..SECTOR];
        s[446 + 16 * i + 4] = kind;
        s[446 + 16 * i + 8..][..4].copy_from_slice(&start.to_le_bytes());
        s[446 + 16 * i + 12..][..4].copy_from_slice(&n.to_le_bytes());
        s[510..].copy_from_slice(&[0x55, 0xAA]);
    }

    fn all(&mut self) -> Vec<(u32, u32, u32)> {
        let mut v = Vec::new();
        each(self, &mut |p| {
            v.push((p.number, p.start, p.sectors));
            true
        })
        .unwrap();
        v
    }
}

#[test]
fn mbr_and_logical_partitions() {
    let mut d = Disk::new(1000);
    assert_eq!(d.all(), []);
    d.entry(0, 0, 0x83, 10, 90);
    d.entry(0, 1, 0x05, 200, 700);
    d.entry(0, 3, 0x83, 900, 100);
    // Two logical ones: the second table is 300 after the first.
    d.entry(200, 0, 0x83, 1, 50);
    d.entry(200, 1, 0x05, 300, 200);
    d.entry(500, 0, 0x07, 2, 60);
    assert_eq!(d.all(), [(1, 10, 90), (5, 201, 50), (6, 502, 60), (4, 900, 100)]);
    // Past the end of the disk, at its start, or empty: not one.
    d.entry(0, 0, 0x83, 990, 11);
    d.entry(0, 3, 0x83, 0, 5);
    d.entry(500, 0, 0x07, 1, u32::MAX);
    assert_eq!(d.all(), [(5, 201, 50)]);
    // Stops when asked.
    let mut n = 0;
    d.entry(0, 0, 0x83, 10, 90);
    each(&mut d, &mut |_| {
        n += 1;
        false
    })
    .unwrap();
    assert_eq!(n, 1);
}

#[test]
fn a_chain_that_loops_ends() {
    let mut d = Disk::new(1000);
    d.entry(0, 0, 0x0F, 200, 700);
    d.entry(200, 0, 0x83, 1, 50);
    d.entry(200, 1, 0x05, 300, 200);
    d.entry(500, 0, 0x83, 1, 50);
    d.entry(500, 1, 0x05, 300, 200);
    assert_eq!(d.all().len(), 60);
    assert!(d.1 < 70);
}

#[test]
fn gpt_partitions() {
    let mut d = Disk::new(1000);
    d.entry(0, 0, 0xEE, 1, 999);
    assert_eq!(d.all(), [], "no header");
    d.0[SECTOR..SECTOR + 8].copy_from_slice(b"EFI PART");
    d.0[SECTOR + 72] = 2;
    d.0[SECTOR + 80] = 128;
    d.0[SECTOR + 84] = 128;
    let mut put = |i: usize, first: u64, last: u64| {
        let e = &mut d.0[2 * SECTOR + 128 * i..][..128];
        e[..16].fill(7);
        e[32..40].copy_from_slice(&first.to_le_bytes());
        e[40..48].copy_from_slice(&last.to_le_bytes());
    };
    put(0, 40, 99);
    put(1, 100, 1000);
    put(2, 9, 8);
    put(3, 0, u64::MAX);
    put(5, 100, 999);
    assert_eq!(d.all(), [(1, 40, 60), (6, 100, 900)]);
    // Entries of no size, or past the disk.
    d.0[SECTOR + 84] = 0;
    assert_eq!(d.all(), []);
    d.0[SECTOR + 84] = 128;
    d.0[SECTOR + 72..SECTOR + 80].fill(0xFF);
    assert_eq!(d.all(), []);
}
