//! SD cards (standard, SDHC, SDXC) and eMMC, the flash soldered in small
//! laptops, but for the controller: how a card is started, what its
//! registers say, and the commands jinxed sends (SD physical layer 2.00 to
//! 3.01 without the 1.8 V modes, JEDEC eMMC 4.41 to 5.1 at high speed).

use super::wide;

/// The answer a command has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    None,
    /// 48 bits, checked.
    Short,
    /// The same, and the card may be busy for a while.
    Busy,
    /// 136 bits.
    Long,
    /// 48 bits with nothing to check them by.
    Plain,
}

/// A command: its number, its argument, and its answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cmd(pub u8, pub u32, pub Answer);

/// The controller a card is behind.
#[allow(clippy::result_unit_err)]
pub trait Host {
    /// Sends `c`; the card then sends `out.len()` bytes, if any. The answer,
    /// as the controller's four registers have it (a long one without its
    /// last 8 bits, the check).
    fn send(&mut self, c: Cmd, out: &mut [u8]) -> Result<[u32; 4], ()>;
    /// Sets the clock, at most `khz`; `fast`: the high-speed timing.
    fn clock(&mut self, khz: u32, fast: bool);
    /// Data lines from now on: 4 or 8.
    fn width(&mut self, lines: u8);
    /// The most lines it has, and whether it knows the high-speed timing.
    fn best(&self) -> (u8, bool);
    fn pause(&mut self, ms: u32);
}

/// How an eMMC is told that blocks are free: the argument of its ERASE.
const TRIM: u32 = 1;
const DISCARD: u32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Card {
    pub emmc: bool,
    pub sectors: u64,
    /// It counts in blocks, not in bytes.
    by_block: bool,
    /// Its address, in the top 16 bits.
    rca: u32,
    free: Option<u32>,
    name: [u8; 6],
}

/// `n` bits from bit `at` on of a long answer, numbered as the
/// specifications do.
fn bits(r: &[u32; 4], at: u32, n: u32) -> u32 {
    let v = r.iter().rev().fold(0u128, |v, &w| v << 32 | w as u128) << 8;
    (v >> at) as u32 & ((1u64 << n) - 1) as u32
}

/// The sectors of a card, from its CSD register.
fn capacity(csd: &[u32; 4], emmc: bool) -> Option<u64> {
    if emmc || bits(csd, 126, 2) == 0 {
        let len = bits(csd, 80, 4);
        // Blocks of 512, 1024 or 2048 bytes.
        let len = (9..=11).contains(&len).then(|| len - 9)?;
        return Some((bits(csd, 62, 12) as u64 + 1) << (bits(csd, 47, 3) + 2 + len));
    }
    Some((bits(csd, 48, 22) as u64 + 1) * 1024)
}

/// The errors a short answer tells of the command it answers.
const ERRORS: u32 = 0xFD38_0000;

#[allow(clippy::result_unit_err)]
pub fn good(r: [u32; 4]) -> Result<[u32; 4], ()> {
    if r[0] & ERRORS != 0 { Err(()) } else { Ok(r) }
}

/// Voltages jinxed says it gives: 2.7 to 3.6 V.
const VOLTS: u32 = 0x00FF_8000;
/// "I count in blocks": what jinxed says, and what a large card answers.
const LARGE: u32 = 1 << 30;
/// The card has started.
const STARTED: u32 = 1 << 31;

/// Looks for a card, and starts it: what it is, or None.
pub fn start(h: &mut impl Host) -> Option<Card> {
    h.clock(400, false);
    h.width(1);
    h.send(Cmd(0, 0, Answer::None), &mut []).ok()?;
    h.pause(2);
    // A card of version 2 says the voltage and the pattern back.
    let v2 = h.send(Cmd(8, 0x1AA, Answer::Short), &mut []).is_ok_and(|r| r[0] & 0xFFF == 0x1AA);
    let ocr = match card_ocr(h, v2) {
        Ocr::Started(v) => Some(v),
        Ocr::Stuck => return None,
        Ocr::NotSd => None,
    };
    let (emmc, ocr) = match ocr {
        Some(v) => (false, v),
        None => {
            h.send(Cmd(0, 0, Answer::None), &mut []).ok()?;
            h.pause(2);
            (true, (0..150).find_map(|_| {
                let v = h.send(Cmd(1, LARGE | VOLTS, Answer::Plain), &mut []);
                if !v.is_ok_and(|r| r[0] & STARTED != 0) {
                    h.pause(10);
                }
                // One that does not answer at all is not there.
                Some(v.map(|r| r[0])).filter(|v| v.is_err() || v.is_ok_and(|v| v & STARTED != 0))
            })?.ok()?)
        }
    };
    let cid = h.send(Cmd(2, 0, Answer::Long), &mut []).ok()?;
    // An SD card says its address, an eMMC is given one.
    let r = h.send(Cmd(3, if emmc { 1 << 16 } else { 0 }, Answer::Short), &mut []).ok()?;
    let rca = if emmc { 1 << 16 } else { r[0] & 0xFFFF_0000 };
    let csd = h.send(Cmd(9, rca, Answer::Long), &mut []).ok()?;
    let mut c = Card { emmc, sectors: 0, by_block: ocr & LARGE != 0, rca, free: None, name: [b' '; 6] };
    for (i, b) in c.name.iter_mut().enumerate().take(if emmc { 6 } else { 5 }) {
        *b = super::printable(bits(&cid, 96 - 8 * i as u32, 8) as u8);
    }
    h.clock(if emmc { 20_000 } else { 25_000 }, false);
    h.send(Cmd(7, rca, Answer::Busy), &mut []).ok().and_then(|r| good(r).ok())?;
    if !c.by_block {
        h.send(Cmd(16, 512, Answer::Short), &mut []).ok().and_then(|r| good(r).ok())?;
    }
    let mut sectors = capacity(&csd, emmc);
    if emmc {
        let mut ext = [0u8; 512];
        // Before version 4 there is no such register: small and slow.
        if bits(&csd, 122, 4) >= 4 && h.send(Cmd(8, 0, Answer::Short), &mut ext).is_ok() {
            sectors = tune_emmc(h, &mut c, &ext).or(sectors);
        }
    } else {
        tune_sd(h, &c);
    }
    c.sectors = wide::sectors(sectors?, 0);
    (c.sectors > 0).then_some(c)
}

enum Ocr {
    Started(u32),
    /// It does not know the command: an eMMC, or nothing.
    NotSd,
    Stuck,
}

/// Has an SD card start: up to 1 s, as the specification allows, and more.
fn card_ocr(h: &mut impl Host, v2: bool) -> Ocr {
    for i in 0..150 {
        let ask = Cmd(41, VOLTS | if v2 { LARGE } else { 0 }, Answer::Plain);
        let r = h.send(Cmd(55, 0, Answer::Short), &mut []).and_then(|_| h.send(ask, &mut []));
        match r {
            Ok(r) if r[0] & STARTED != 0 => return Ocr::Started(if v2 { r[0] } else { 0 }),
            Ok(_) => h.pause(10),
            Err(()) if i == 0 => return Ocr::NotSd,
            Err(()) => return Ocr::Stuck,
        }
    }
    Ocr::Stuck
}

/// Four data lines and the high speed, when the card and the controller
/// have them. A card that does not do it goes on as it was.
fn tune_sd(h: &mut impl Host, c: &Card) {
    let (lines, fast) = h.best();
    let mut scr = [0u8; 8];
    if h.send(Cmd(55, c.rca, Answer::Short), &mut []).and_then(|_| h.send(Cmd(51, 0, Answer::Short), &mut scr)).is_err() {
        return;
    }
    if lines >= 4 && scr[1] & 4 != 0 {
        let r = h.send(Cmd(55, c.rca, Answer::Short), &mut []).and_then(|_| h.send(Cmd(6, 2, Answer::Short), &mut []));
        if r.and_then(good).is_ok() {
            h.width(4);
        }
    }
    // Cards from version 1.10 on say which speeds they have.
    let mut s = [0u8; 64];
    if fast
        && scr[0] & 0xF >= 1
        && h.send(Cmd(6, 0x00FF_FFF1, Answer::Short), &mut s).is_ok()
        && s[13] & 2 != 0
        && h.send(Cmd(6, 0x80FF_FFF1, Answer::Short), &mut s).is_ok()
        && s[16] & 0xF == 1
    {
        h.clock(50_000, true);
    }
}

/// The same for an eMMC, from its extended register `ext`: the sectors it
/// says it has, if it does.
fn tune_emmc(h: &mut impl Host, c: &mut Card, ext: &[u8; 512]) -> Option<u64> {
    let (lines, fast) = h.best();
    let rca = c.rca;
    let set = |h: &mut _, index: u32, v: u32| {
        // Writes one byte of the register; the status then says if it could.
        Host::send(h, Cmd(6, 3 << 24 | index << 16 | v << 8, Answer::Busy), &mut [])
            .and_then(|_| Host::send(h, Cmd(13, rca, Answer::Short), &mut []))
            .is_ok_and(|r| r[0] & (ERRORS | 1 << 7) == 0)
    };
    if fast && ext[196] & 3 != 0 && set(h, 185, 1) {
        h.clock(if ext[196] & 2 != 0 { 52_000 } else { 26_000 }, true);
    }
    if lines >= 8 && set(h, 183, 2) {
        h.width(8);
    } else if lines >= 4 && set(h, 183, 1) {
        h.width(4);
    }
    // DISCARD from version 4.5 on, TRIM on those that have it.
    c.free = match (ext[192] >= 6, ext[231] & 1 << 4 != 0) {
        (true, _) => Some(DISCARD),
        (_, true) => Some(TRIM),
        _ => None,
    };
    let n = u32::from_le_bytes([ext[212], ext[213], ext[214], ext[215]]);
    (c.by_block && n > 0).then_some(n as u64)
}

impl Card {
    /// "SD card SU32G", "eMMC DF4064".
    pub fn name(&self) -> &str {
        core::str::from_utf8(&self.name).unwrap_or("").trim()
    }

    fn at(&self, lba: u32) -> u32 {
        if self.by_block { lba } else { lba.wrapping_mul(512) }
    }

    /// Reads or writes `n` sectors from `lba` on (inside the card).
    pub fn rw(&self, write: bool, lba: u32, n: usize) -> Cmd {
        let op = match (write, n) {
            (false, 1) => 17,
            (false, _) => 18,
            (true, 1) => 24,
            (true, _) => 25,
        };
        Cmd(op, self.at(lba), Answer::Short)
    }

    /// Asks how it is.
    pub fn status(&self) -> Cmd {
        Cmd(13, self.rca, Answer::Short)
    }

    pub fn frees(&self) -> bool {
        self.free.is_some()
    }

    /// The commands that free the `n` sectors from `lba` on.
    pub fn discard(&self, lba: u32, n: u32) -> [Cmd; 3] {
        [
            Cmd(35, self.at(lba), Answer::Short),
            Cmd(36, self.at(lba + n - 1), Answer::Short),
            Cmd(38, self.free.unwrap_or(TRIM), Answer::Busy),
        ]
    }
}

/// Ends what a card was sending or taking when it went wrong.
pub const STOP: Cmd = Cmd(12, 0, Answer::Busy);

/// What `status` answers: Err: the command before it failed; whether the
/// card can take the next one.
#[allow(clippy::result_unit_err)]
pub fn ready(r: [u32; 4]) -> Result<bool, ()> {
    // Ready for data, and not still writing (state "transfer").
    good(r).map(|r| r[0] & 1 << 8 != 0 && r[0] >> 9 & 0xF == 4)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Copy, PartialEq)]
    enum Kind {
        /// Version 1, no high speed; version 2 of 1 GB; SDHC.
        V1,
        V2,
        Hc,
        Emmc,
        Empty,
        /// Answers all ones to everything.
        Noise,
    }

    struct Fake {
        kind: Kind,
        app: bool,
        wait: u32,
        now: (u32, bool, u8),
        lines: u8,
        sent: Vec<u8>,
    }

    /// A long answer with `v` at bit `at`, as the controller has it.
    fn long(fields: &[(u32, u128)]) -> [u32; 4] {
        let v = fields.iter().fold(0u128, |a, &(at, v)| a | v << at) >> 8;
        core::array::from_fn(|i| (v >> (32 * i)) as u32)
    }

    impl Host for Fake {
        fn send(&mut self, Cmd(n, arg, _): Cmd, out: &mut [u8]) -> Result<[u32; 4], ()> {
            use Kind::*;
            self.sent.push(n);
            let app = core::mem::replace(&mut self.app, n == 55);
            if self.kind == Noise {
                out.fill(0xFF);
                return Ok([u32::MAX; 4]);
            }
            if self.kind == Empty {
                return if n == 0 { Ok([0; 4]) } else { Err(()) };
            }
            let ok = Ok([0x900, 0, 0, 0]);
            let ocr = if matches!(self.kind, Hc | Emmc) { LARGE } else { 0 };
            match (n, app, self.kind) {
                (55, _, Emmc) => Err(()),
                (8, _, Emmc) if out.is_empty() => Err(()),
                (8, _, Emmc) => {
                    out[212..216].copy_from_slice(&15_269_888u32.to_le_bytes());
                    (out[196], out[192]) = (3, 7);
                    ok
                }
                (8, _, V1) => Err(()),
                (8, _, _) => Ok([arg, 0, 0, 0]),
                (41, true, _) | (1, _, Emmc) => {
                    self.wait = self.wait.saturating_sub(1);
                    Ok([VOLTS | ocr | if self.wait == 0 { STARTED } else { 0 }, 0, 0, 0])
                }
                (2, _, _) => Ok(long(&[(56, 0x51_454D_5521_FF)])),
                (3, _, Emmc) => ok,
                (3, _, _) => Ok([0xB368_0500, 0, 0, 0]),
                (9, _, V1 | V2) => Ok(long(&[(80, 10), (62, 3903), (47, 7)])),
                (9, _, Hc) => Ok(long(&[(126, 1), (48, 15159)])),
                (9, _, _) => Ok(long(&[(126, 3), (122, 4), (80, 9), (62, 4095), (47, 7)])),
                (51, true, _) => {
                    (out[0], out[1]) = (if self.kind == V1 { 0 } else { 2 }, 5);
                    ok
                }
                (6, false, V2 | Hc) => {
                    (out[13], out[16]) = (3, 1);
                    ok
                }
                (7 | 16 | 6 | 13 | 0 | 55, _, _) => ok,
                _ => panic!("command {n}"),
            }
        }

        fn clock(&mut self, khz: u32, fast: bool) {
            (self.now.0, self.now.1) = (khz, fast);
        }

        fn width(&mut self, lines: u8) {
            self.now.2 = lines;
        }

        fn best(&self) -> (u8, bool) {
            (self.lines, true)
        }

        fn pause(&mut self, _: u32) {}
    }

    fn run(kind: Kind, wait: u32, lines: u8) -> (Option<Card>, Fake) {
        let mut f = Fake { kind, app: false, wait, now: (0, false, 0), lines, sent: vec![] };
        (start(&mut f), f)
    }

    #[test]
    fn the_three_kinds_of_sd_card() {
        let (c, f) = run(Kind::V1, 3, 8);
        let c = c.unwrap();
        assert_eq!((c.sectors, c.emmc, f.now), (3904 * 1024, false, (25_000, false, 4)));
        assert_eq!(c.rw(false, 3, 1), Cmd(17, 1536, Answer::Short), "counts in bytes");
        assert!(f.sent.contains(&16));
        let (c, f) = run(Kind::V2, 0, 4);
        assert_eq!((c.unwrap().by_block, f.now), (false, (50_000, true, 4)));
        let (c, f) = run(Kind::Hc, 100, 1);
        let c = c.unwrap();
        assert_eq!((c.sectors, c.name(), f.now), (15160 * 1024, "QEMU!", (50_000, true, 1)));
        assert_eq!((c.rca, c.frees()), (0xB368_0000, false));
        assert_eq!(c.rw(true, 3, 8), Cmd(25, 3, Answer::Short));
        assert!(!f.sent.contains(&16));
    }

    #[test]
    fn an_emmc() {
        let (c, f) = run(Kind::Emmc, 5, 8);
        let c = c.unwrap();
        assert_eq!((c.sectors, c.emmc, f.now), (15_269_888, true, (52_000, true, 8)));
        assert_eq!(c.discard(8, 8), [Cmd(35, 8, Answer::Short), Cmd(36, 15, Answer::Short), Cmd(38, 3, Answer::Busy)]);
        assert_eq!(run(Kind::Emmc, 0, 4).1.now.2, 4);
    }

    #[test]
    fn no_card_and_cards_that_answer_nonsense() {
        let (c, f) = run(Kind::Empty, 0, 4);
        assert_eq!((c, f.sent.len() < 10), (None, true));
        // It must only end, without a panic.
        assert_eq!(run(Kind::Noise, 0, 4).0, None);
        for k in [Kind::V1, Kind::Hc, Kind::Emmc] {
            let (c, f) = run(k, 10_000, 4);
            assert!(c.is_none() && f.sent.len() < 1000, "never starts");
        }
    }

    #[test]
    fn sizes_and_status() {
        assert_eq!(capacity(&long(&[(80, 8)]), false), None, "blocks of 256 bytes");
        assert_eq!(capacity(&[u32::MAX; 4], false), Some(4096 * 1024 * 1024 / 1024 * 1024));
        assert_eq!(capacity(&[u32::MAX; 4], true), None);
        assert_eq!(ready([0x900, 0, 0, 0]), Ok(true));
        assert_eq!(ready([0xE00, 0, 0, 0]), Ok(false), "still writing");
        assert_eq!(ready([0x900 | 1 << 21, 0, 0, 0]), Err(()));
    }
}
