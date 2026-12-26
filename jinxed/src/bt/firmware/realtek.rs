//! Realtek's: their file has patches for each version of the chip's own
//! program, in one of two forms; the right ones are sent, then the settings
//! that a second file has. After FreeBSD's rtlbtfw (rtlbt_fw.c, rtlbt_hw.c,
//! main.c), but for the security header: it is sent here when its key is the
//! chip's.
//!
//! Copyright (c) 2013 Adrian Chadd <adrian@freebsd.org>
//! Copyright (c) 2019 Vladimir Kondratyev <wulf@FreeBSD.org>
//! Copyright (c) 2023 Future Crew LLC.
//! BSD-2-Clause: the terms are those in intel.rs.

use super::*;

const DOWNLOAD: u16 = 0xFC20;
const READ_REGISTER: u16 = 0xFC61;
const ROM_VERSION: u16 = 0xFC6D;
/// Where the number of the key is that its patches are signed with.
const KEY: [u8; 5] = [0x10, 0xA4, 0x0D, 0x00, 0xB0];
/// The most data in one command.
const PIECE: usize = 252;
const MOST: usize = 1 << 20;
/// Patches for one chip.
const PATCHES: usize = 32;

/// LMP subversion, HCI revision and version of a chip without its patches;
/// the name of its files; whether it cannot do without the settings.
pub(super) const CHIPS: [(u16, u16, u8, &str, bool); 15] = [
    (0x8723, 0xB, 6, "rtl8723b", false),
    (0x8723, 0xD, 8, "rtl8723d", true),
    (0x8821, 0xA, 6, "rtl8821a", false),
    (0x8821, 0xC, 8, "rtl8821c", false),
    (0x8761, 0xA, 6, "rtl8761a", false),
    (0x8761, 0xB, 10, "rtl8761bu", false),
    (0x8822, 0xC, 10, "rtl8822cu", false),
    (0x8822, 0xB, 7, "rtl8822b", true),
    (0x8852, 0xA, 11, "rtl8852au", false),
    (0x8852, 0xB, 11, "rtl8852bu", false),
    (0x8852, 0xC, 12, "rtl8852cu", false),
    (0x8851, 0xB, 12, "rtl8851bu", false),
    (0x8922, 0xA, 12, "rtl8922au", false),
    (0x8852, 0x87, 12, "rtl8852btu", false),
    // The first one has patches without any form.
    (0x1200, 0xB, 6, "rtl8723a", false),
];

/// The chips (LMP subversion) that a file says it is for by a number.
fn project(n: u8) -> u16 {
    match n {
        0 => 0x1200,
        1 | 9 | 19 => 0x8723,
        2 | 10 => 0x8821,
        3 | 14 => 0x8761,
        8 | 13 | 33 => 0x8822,
        18 | 20 | 25 | 47 => 0x8852,
        36 => 0x8851,
        44 => 0x8922,
        _ => 0,
    }
}

/// What is sent: parts of the file, in turn.
struct Parts {
    /// How soon each goes, where it is, how long.
    all: [(u8, usize, usize); PATCHES],
    n: usize,
}

impl Parts {
    /// Before those that go as soon or later.
    fn add(&mut self, prio: u8, at: usize, len: usize) -> Option<()> {
        let place = self.all[..self.n].iter().position(|p| p.0 >= prio).unwrap_or(self.n);
        *self.all.get_mut(self.n)? = (prio, at, len);
        self.n += 1;
        self.all[place..self.n].rotate_right(1);
        Some(())
    }
}

pub(super) async fn run(p: &Port, v: Version) -> Result<(), Fault> {
    p.log(format_args!("bluetooth: Realtek, chip {:04x}, revision {:x}, version {}", v.lmp, v.revision, v.hci));
    let Some(&(lmp, _, _, name, needs)) = CHIPS.iter().find(|c| (c.0, c.1, c.2) == (v.lmp, v.revision, v.hci)) else {
        // With its patches it says another number: they are there since
        // before arcane started. A chip that is not known works a little.
        p.log(format_args!("bluetooth: Realtek, runs already, or is not known"));
        return Ok(());
    };
    let v2 = if name == "rtl8852cu" { "_v2" } else { "" };
    let mut f = File::open(p, named(format_args!("{name}_fw{v2}.bin")))?;
    let len = f.len(MOST)?;
    let mut parts = Parts { all: [(0, 0, 0); PATCHES], n: 0 };
    let start: [u8; 8] = f.get(0)?;
    if &start == b"Realtech" || &start == b"RTBTCore" {
        if made_for(&mut f, len)? != lmp {
            return Err(f.damaged());
        }
        let rom = *p.ask(ROM_VERSION, &[]).await?.first().ok_or(Fault::Silent)?;
        let key = if start[1] == b'T' { *p.ask(READ_REGISTER, &[&KEY]).await?.first().ok_or(Fault::Silent)? } else { 0 };
        p.log(format_args!("bluetooth: Realtek, ROM {}, key {}", rom, key));
        if start[1] == b'T' {
            second(&mut f, len, rom, key, &mut parts)?;
        } else {
            first(&mut f, len, rom, &mut parts)?;
        }
        if parts.n == 0 {
            p.log(format_args!("bluetooth: Realtek, no patch for this ROM in {}", f.text()));
            return Err(Fault::Unknown);
        }
    } else if lmp == 0x1200 {
        parts.add(0, 0, len);
    } else {
        return Err(f.damaged());
    }
    let mut config = File::open(p, named(format_args!("{name}_config.bin")));
    let config_len = match &mut config {
        Ok(c) => c.len(OUT)?,
        Err(e) if needs => return Err(*e),
        Err(_) => 0,
    };
    send(p, &mut f, &parts, config.as_mut().ok(), config_len).await?;
    let v = version(p, ANSWER_MS).await.ok_or(Fault::Silent)?;
    p.log(format_args!("bluetooth: Realtek, started: chip {:04x}, revision {:x}", v.lmp, v.revision));
    Ok(())
}

/// The chip the file is for: in notes at its end, read backwards, each with
/// its kind and length after it.
fn made_for(f: &mut File, len: usize) -> Result<u16, Fault> {
    let mut at = len.checked_sub(4).ok_or(f.damaged())?;
    if f.get(at)? != [0x51, 0x04, 0xFD, 0x77] {
        return Err(f.damaged());
    }
    for _ in 0..64 {
        let [n, kind] = f.get(at.checked_sub(2).ok_or(f.damaged())?)?;
        at = at.checked_sub(2 + n as usize).ok_or(f.damaged())?;
        match kind {
            0 if n == 1 => return f.get(at).map(|[n]| project(n)),
            0 | 0xFF => break,
            _ => {}
        }
    }
    Err(f.damaged())
}

/// A table: for which ROM each patch is, how long, and where. Its last four
/// bytes are the file's version instead.
fn first(f: &mut File, len: usize, rom: u8, parts: &mut Parts) -> Result<(), Fault> {
    const TABLE: usize = 14;
    let n = u16::from_le_bytes(f.get(12)?) as usize;
    for i in 0..n {
        if u16::from_le_bytes(f.get(TABLE + 2 * i)?) != rom as u16 + 1 {
            continue;
        }
        let long = u16::from_le_bytes(f.get(TABLE + 2 * (n + i))?) as usize;
        let at = f.le32(TABLE + 4 * (n + i))? as usize;
        if long < 4 || at.checked_add(long).is_none_or(|e| e > len) {
            return Err(f.damaged());
        }
        parts.add(0, at, long - 4);
        parts.add(1, 8, 4);
        break;
    }
    Ok(())
}

/// Sections of patches: those for this ROM go by their priority.
fn second(f: &mut File, len: usize, rom: u8, key: u8, parts: &mut Parts) -> Result<(), Fault> {
    const SECURITY: u32 = 3;
    // The notes at the end are not a part of it.
    let end = len - 7;
    let sections = f.le32(16)?;
    let mut at = 20;
    for _ in 0..sections.min(256) {
        if at + 8 > end {
            break;
        }
        let (kind, long) = (f.le32(at)?, f.le32(at + 4)? as usize);
        let start = at + 8;
        let Some(stop) = start.checked_add(long).filter(|&e| e <= end) else { break };
        at = stop;
        // Snippets, the header of those that are not signed, that of those
        // that are.
        if !matches!(kind, 1..=SECURITY) || kind == SECURITY && key == 0 || long < 4 {
            continue;
        }
        let n = u16::from_le_bytes(f.get(start)?);
        let mut one = start + 4;
        for _ in 0..n {
            if one + 8 > stop {
                break;
            }
            let [eco, prio, id, _] = f.get(one)?;
            let size = f.le32(one + 4)? as usize;
            let data = one + 8;
            let Some(next) = data.checked_add(size).filter(|&e| e <= stop) else { break };
            if eco as u16 == rom as u16 + 1 && (kind != SECURITY || id == key) {
                parts.add(prio, data, size).ok_or(f.damaged())?;
            }
            one = next;
        }
    }
    Ok(())
}

/// Sends the patches and the settings as one, in numbered pieces.
async fn send(p: &Port, f: &mut File<'_>, parts: &Parts, mut config: Option<&mut File<'_>>, config_len: usize) -> Result<(), Fault> {
    let patch: usize = parts.all[..parts.n].iter().map(|a| a.2).sum();
    let all = patch + config_len;
    let (mut part, mut within) = (0, 0);
    let last = all / PIECE;
    for i in 0..=last {
        let mut b = [0; PIECE];
        let mut n = 0;
        let want = if i == last { all % PIECE } else { PIECE };
        while n < want {
            if part < parts.n {
                let (_, at, len) = parts.all[part];
                let k = (len - within).min(want - n);
                f.read(at + within, &mut b[n..n + k])?;
                (n, within) = (n + k, within + k);
                if within == len {
                    (part, within) = (part + 1, 0);
                }
            } else {
                let c = config.as_mut().ok_or(f.damaged())?;
                c.read(within, &mut b[n..want])?;
                within += want - n;
                n = want;
            }
        }
        // 0, then 1 to 127 for ever; the last one says so.
        let number = if i == 0 { 0 } else { ((i - 1) % 127 + 1) as u8 };
        p.ask(DOWNLOAD, &[&[number | if i == last { 0x80 } else { 0 }], &b[..n]]).await?;
    }
    p.log(format_args!("bluetooth: Realtek, {} and {} bytes sent", patch, config_len));
    Ok(())
}
