//! What a disk says of its own health: SMART on SATA and IDE disks, the
//! health log on NVMe ones.

use lang::{say, sayln, t};
use core::fmt::{self, Write};

/// What jinxed tells of it; None: the disk does not say.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Health {
    /// The disk expects to go on working.
    pub good: bool,
    pub celsius: Option<i16>,
    pub hours: Option<u32>,
    /// Of an SSD's life, in percent.
    pub left: Option<u8>,
    /// Sectors that went bad: replaced, or that cannot be read.
    pub bad: Option<u64>,
    /// Written since it was made.
    pub mib: Option<u64>,
}

/// The attribute table of a SMART DATA sector, or of the thresholds': 30
/// entries of 12 bytes. The sector's bytes must add up to 0.
fn table(s: &[u8; 512]) -> Option<impl Iterator<Item = &[u8]>> {
    let sum = s.iter().fold(0u8, |a, &b| a.wrapping_add(b));
    (sum == 0).then(|| s[2..362].chunks_exact(12).filter(|e| e[0] != 0))
}

/// From SMART READ DATA, READ THRESHOLDS (if the disk has them) and what
/// RETURN STATUS said (`good`). None if the data is damaged.
pub fn ata(data: &[u8; 512], limits: Option<&[u8; 512]>, good: bool) -> Option<Health> {
    let mut h = Health { good, ..Health::default() };
    let limit = |id: u8| {
        let mut t = table(limits?)?;
        t.find(|e| e[0] == id).map(|e| e[1])
    };
    let mut bad = None;
    for e in table(data)? {
        let raw = e[5..11].iter().rev().fold(0u64, |n, &b| n << 8 | b as u64);
        // One the disk is not to go under, and has.
        if e[1] & 1 != 0 && limit(e[0]).is_some_and(|l| l > 0 && l < 0xFE && e[3] <= l) {
            h.good = false;
        }
        match e[0] {
            // Replaced, waiting to be, and unreadable sectors.
            5 | 197 | 198 => bad = Some(bad.unwrap_or(0) + (raw & 0xFFFF_FFFF)),
            9 => h.hours = Some(raw as u32),
            // 190: some disks have only that one.
            194 | 190 if h.celsius.is_none() || e[0] == 194 => h.celsius = Some(e[5] as i8 as i16),
            // The names makers give to an SSD's life left.
            169 | 177 | 202 | 231 | 233 if h.left.is_none() => h.left = (e[3] <= 100).then_some(e[3]),
            241 => h.mib = Some(raw / 2048),
            _ => {}
        }
    }
    h.bad = bad;
    Some(h)
}

/// From the first 512 bytes of NVMe's SMART / Health Information log.
pub fn nvme(b: &[u8; 512]) -> Health {
    let word = |at: usize| u64::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3], b[at + 4], b[at + 5], b[at + 6], b[at + 7]]);
    let kelvin = b[1] as i16 | (b[2] as i16 & 0x7F) << 8;
    Health {
        // Bit 1, too hot (or too cold), is not for ever.
        good: b[0] & !(1 << 1) == 0,
        celsius: (kelvin > 0).then_some(kelvin.saturating_sub(273)),
        hours: Some(word(128).min(u32::MAX as u64) as u32),
        left: Some(100u8.saturating_sub(b[5])),
        bad: Some(word(160)),
        // In units of 1000 sectors.
        mib: Some(word(48).saturating_mul(1000) / 2048),
    }
}

impl Health {
    /// One line: "good · 35 °C · 1200 hours".
    pub fn line(&self, out: &mut impl Write) -> fmt::Result {
        out.write_str(if self.good { t!("good") } else { t!("failing: copy your files now") })?;
        if let Some(c) = self.celsius {
            say!(out, " · {} °C", c)?;
        }
        if let Some(h) = self.hours {
            say!(out, " · {} hours", h)?;
        }
        if let Some(l) = self.left {
            say!(out, " · {}% life left", l)?;
        }
        Ok(())
    }

    /// What `smart` shows under the disk's name, a fact a line.
    pub fn write(&self, out: &mut dyn Write) -> fmt::Result {
        sayln!(out, "  health:       {}", if self.good { t!("good") } else { t!("failing: copy your files now") })?;
        if let Some(c) = self.celsius {
            sayln!(out, "  temperature:  {} °C", c)?;
        }
        if let Some(h) = self.hours {
            sayln!(out, "  on for:       {} hours", h)?;
        }
        if let Some(l) = self.left {
            sayln!(out, "  life left:    {}%", l)?;
        }
        if let Some(b) = self.bad {
            sayln!(out, "  bad sectors:  {}", b)?;
        }
        if let Some(m) = self.mib {
            sayln!(out, "  written:      {} MiB", m)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A SMART sector with `entries` (id, flags, value, raw), summed right.
    fn sector(entries: &[(u8, u8, u8, u64)]) -> [u8; 512] {
        let mut s = [0u8; 512];
        for (e, &(id, flags, value, raw)) in s[2..362].chunks_exact_mut(12).zip(entries) {
            (e[0], e[1], e[3], e[4]) = (id, flags, value, value);
            e[5..11].copy_from_slice(&raw.to_le_bytes()[..6]);
        }
        fix(s)
    }

    fn fix(mut s: [u8; 512]) -> [u8; 512] {
        s[511] = 0;
        s[511] = s.iter().fold(0u8, |a, &b| a.wrapping_sub(b));
        s
    }

    fn limits(e: &[(u8, u8)]) -> [u8; 512] {
        let mut s = [0u8; 512];
        for (t, &(id, l)) in s[2..362].chunks_exact_mut(12).zip(e) {
            (t[0], t[1]) = (id, l);
        }
        fix(s)
    }

    #[test]
    fn a_sata_disk() {
        // The temperature's upper bytes are its lowest and highest.
        let d = sector(&[(5, 3, 100, 2), (9, 3, 99, 1234), (194, 2, 65, 0x0012_002D_0023), (197, 2, 100, 1), (241, 2, 99, 4096), (177, 3, 98, 40)]);
        let h = ata(&d, Some(&limits(&[(5, 36)])), true).unwrap();
        assert_eq!(h, Health { good: true, celsius: Some(35), hours: Some(1234), left: Some(98), bad: Some(3), mib: Some(2) });
        let mut s = String::new();
        h.line(&mut s).unwrap();
        assert_eq!(s, "good · 35 °C · 1234 hours · 98% life left");
    }

    #[test]
    fn a_failing_disk() {
        let d = sector(&[(5, 3, 36, 4000), (190, 2, 60, 40)]);
        assert!(ata(&d, None, true).unwrap().good);
        assert!(!ata(&d, None, false).unwrap().good);
        let h = ata(&d, Some(&limits(&[(5, 36)])), true).unwrap();
        assert!(!h.good, "under its limit");
        assert_eq!(h.celsius, Some(40));
        // Only a mark for the disk's age: no failure to come.
        assert!(ata(&sector(&[(9, 2, 1, 9)]), Some(&limits(&[(9, 20)])), true).unwrap().good);
    }

    #[test]
    fn damaged_data_is_not_shown() {
        let mut d = sector(&[(9, 3, 99, 1234)]);
        d[20] ^= 1;
        assert_eq!(ata(&d, None, true), None);
        let all = fix([0xFF; 512]);
        assert!(ata(&all, Some(&all), true).is_some());
        assert_eq!(ata(&[0; 512], None, true), Some(Health { good: true, ..Health::default() }));
    }

    #[test]
    fn an_nvme_disk() {
        let mut b = [0u8; 512];
        b[1..3].copy_from_slice(&(273 + 41u16).to_le_bytes());
        b[5] = 3;
        b[48] = 4;
        b[128] = 77;
        let h = nvme(&b);
        assert_eq!(h, Health { good: true, celsius: Some(41), hours: Some(77), left: Some(97), bad: Some(0), mib: Some(1) });
        b[0] = 4;
        assert!(!nvme(&b).good);
        let h = nvme(&[0xFF; 512]);
        assert_eq!((h.good, h.left, h.hours, h.bad), (false, Some(0), Some(u32::MAX), Some(u64::MAX)));
        let mut s = String::new();
        h.write(&mut s).unwrap();
        assert!(s.starts_with("  health:       failing"), "{s}");
    }
}
