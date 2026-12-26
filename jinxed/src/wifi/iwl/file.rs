//! Intel's files: the program of a card, and the data for its radio. Both
//! are parts with a kind and a length; the card reads them from memory
//! itself, once told where they lie.

use super::*;
use crate::image::inflate::zlib;
use core::fmt::Write;

/// What a file says of the card, and its parts are in place.
#[derive(Clone, Copy)]
pub(super) struct Image {
    /// The radio's kind (bits 0 to 5) and antennas.
    pub radio: u32,
    /// The calibrations it starts with.
    pub calibration: (u32, u32),
    /// 5 GHz has a radio of its own.
    pub two: bool,
    /// The length of the AX210's first loader.
    pub loader: u32,
    /// Of the cards before Wi-Fi 6: the calibrations of the first run, how
    /// much stays in the PC's memory, what the program can do, and the parts
    /// of both runs.
    pub measuring: (u32, u32),
    pub fetched: u32,
    pub regions: bool,
    pub heat: bool,
    pub parts: [[Part; 16]; 2],
}

/// A part of a program: where in the card it goes, and where it lies here.
#[derive(Clone, Copy)]
pub(super) struct Part {
    pub to: u32,
    pub from: u64,
    pub len: u32,
}

impl Image {
    pub fn new() -> Image {
        Image { radio: 0, calibration: (0, 0), two: false, loader: 0, measuring: (0, 0), fetched: 0, regions: false, heat: false, parts: [[Part { to: 0, from: 0, len: 0 }; 16]; 2] }
    }
}

pub(super) const DAMAGED: Stop = Stop::Fault("its file is damaged");
pub(super) const OTHER: Stop = Stop::Fault("its file is of another version");

/// The versions of the messages this driver speaks: command, its version, and
/// that of what comes back (0: any).
const VERSIONS: [(u16, u8, u8); 25] = [
    (id(1, SCAN), 15, 0),
    (id(1, SCAN_CONFIG), 5, 0),
    (id(1, PHY), 4, 0),
    (id(1, STATION), 12, 0),
    (id(1, NO_STATION), 2, 0),
    (id(1, MAC), 5, 0),
    (id(1, BINDING), 2, 0),
    (id(1, PHY_CONFIG), 3, 0),
    (id(1, POWER), 6, 0),
    (id(1, ANTENNAS), 1, 0),
    (id(1, BLUETOOTH), 6, 0),
    (id(1, MAC_POWER), 1, 0),
    (id(1, COUNTRY), 1, 0),
    (id(1, BUFFERS), 3, 0),
    (id(1, BEACONS), 4, 0),
    (id(1, LTR), 3, 0),
    (id(1, SEND), 0, 7),
    (NVM, 1, 4),
    (SOC, 2, 0),
    (GUARD, 1, 0),
    (GUARDED, 0, 2),
    (CHAINS, 2, 0),
    (RATES, 4, 0),
    (QUEUES, 3, 0),
    (ALIVE, 0, 6),
];

/// Pieces a list of the card takes.
const PIECES: u64 = 64;

impl<H: Host> Card<H> {
    /// As `Host::file`, or from the file that was unpacked.
    fn read(&self, name: &str, at: u32, to: &mut [u8]) -> Option<usize> {
        let (own, len) = self.unpacked.get();
        if own != name {
            return self.h.file(name, at, to);
        }
        // SAFETY: `unpack` filled as much of the driver's own pages.
        let all = unsafe { core::slice::from_raw_parts(self.room[2].get().0 as *const u8, len as usize) };
        let b = all.get(at as usize..).unwrap_or(&[]);
        let n = b.len().min(to.len());
        to[..n].copy_from_slice(&b[..n]);
        Some(n)
    }

    /// The file as tools/make-wifi-intel.sh packs it, if it is there: its
    /// length, then a zlib stream.
    /// shortcut: the pages stay the driver's (2.4 MiB at most), give them
    /// back once `Host` can.
    fn unpack(&self, name: &'static str) -> Did {
        self.unpacked.set(("", 0));
        let mut z = crate::settings::draw::Buf::<64>::new();
        let _ = write!(z, "{}.z", name);
        let packed = z.as_str();
        let mut b = [0; 1024];
        match self.h.file(packed, 0, &mut b[..4]) {
            None => return Ok(()),
            Some(4) => {}
            _ => return Err(DAMAGED),
        }
        let len = le32(&b, 0).unwrap_or(0);
        if len == 0 || len > 1 << 23 {
            return Err(DAMAGED);
        }
        let to = self.room(2, len as u64)?;
        // SAFETY: the driver's own pages, which the card is never told of.
        let out = unsafe { core::slice::from_raw_parts_mut(to as *mut u8, len as usize) };
        let (mut at, mut n, mut i) = (4u32, 0, 0);
        let bytes = core::iter::from_fn(|| {
            if i == n {
                n = self.h.file(packed, at, &mut b)?;
                (at, i) = (at.checked_add(n as u32)?, 0);
            }
            i += 1;
            b[..n].get(i - 1).copied()
        });
        if zlib(bytes, out) != Ok(len as usize) {
            return Err(DAMAGED);
        }
        self.unpacked.set((name, len));
        Ok(())
    }

    /// The file `name`, unpacked as for a card: for the boot tests.
    #[cfg(feature = "iwl-files")]
    pub fn whole(&self, name: &'static str) -> Option<&[u8]> {
        self.unpack(name).ok()?;
        let (own, len) = self.unpacked.get();
        // SAFETY: `unpack` filled as much of the driver's own pages.
        (own == name).then(|| unsafe { core::slice::from_raw_parts(self.room[2].get().0 as *const u8, len as usize) })
    }

    /// All of `to`, from `at` on in the file.
    pub(super) fn exact(&self, name: &str, at: u32, to: &mut [u8]) -> Did {
        if self.read(name, at, to) == Some(to.len()) { Ok(()) } else { Err(DAMAGED) }
    }

    /// The part at `at`: its kind, where its text starts, and its length.
    /// None at the end.
    pub(super) fn part(&self, name: &str, at: u32) -> Did<Option<(u32, u32, u32)>> {
        let mut b = [0; 8];
        match self.read(name, at, &mut b) {
            Some(8) => {}
            Some(0) => return Ok(None),
            _ => return Err(DAMAGED),
        }
        let len = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
        if len > 1 << 20 {
            return Err(DAMAGED);
        }
        Ok(Some((u32::from_le_bytes([b[0], b[1], b[2], b[3]]), at + 8, len)))
    }

    /// Pages for one of the two files: the same ones after each start.
    pub(super) fn room(&self, which: usize, bytes: u64) -> Did<u64> {
        let pages = bytes.div_ceil(PAGE);
        if self.room[which].get().1 < pages {
            self.room[which].set((self.h.pages(pages).ok_or(Stop::Fault("no memory"))?, pages));
        }
        Ok(self.room[which].get().0)
    }

    /// The bytes of the file into memory that is the card's.
    pub(super) fn lay(&self, name: &str, at: u32, to: u64, len: u32) -> Did {
        // SAFETY: the callers have the room, and the card is off or does not
        // know of it yet.
        self.exact(name, at, unsafe { core::slice::from_raw_parts_mut(to as *mut u8, len as usize) })
    }

    /// Whether it is there, and one of Intel's programs.
    pub(super) fn opens(&self, name: &'static str) -> Did {
        self.unpack(name)?;
        let mut b = [0; 88];
        match self.read(name, 0, &mut b) {
            None => Err(Stop::NoFile(name)),
            Some(88) if b[..8] == [0, 0, 0, 0, 0x49, 0x57, 0x4C, 0x0A] => Ok(()),
            _ => Err(DAMAGED),
        }
    }

    /// The card's program, in memory and in the card's list.
    pub(super) async fn load(&self, chip: &Chip) -> Did<Image> {
        let name = chip.program;
        self.opens(name)?;
        let mut image = Image::new();
        let (mut at, mut size, mut known) = (88, 0, 0u32);
        // Two passes: how much room, then the parts themselves.
        while let Some((kind, from, len)) = self.part(name, at)? {
            let mut w = [0; 12];
            match (kind, len) {
                (19, 5..) => size += (len as u64 - 4).next_multiple_of(PAGE),
                (22, 12) => {
                    self.exact(name, from, &mut w)?;
                    if w[..4] == [0; 4] {
                        image.calibration = (le32(&w, 4).unwrap_or(0), le32(&w, 8).unwrap_or(0));
                    }
                }
                (23, 4) => {
                    self.exact(name, from, &mut w[..4])?;
                    image.radio = le32(&w, 0).unwrap_or(0);
                }
                (30, 8) => {
                    self.exact(name, from, &mut w[..8])?;
                    image.two |= le32(&w, 0) == Some(1) && w[5] & 1 != 0;
                }
                (48, 1..=4096) => {
                    let mut v = [0; 4096];
                    self.exact(name, from, &mut v[..len as usize])?;
                    for (i, (cmd, asks, answers)) in VERSIONS.iter().enumerate() {
                        let own = v[..len as usize].as_chunks::<4>().0.iter().find(|v| id(v[1] as u16, v[0] as u16) == *cmd);
                        let good = own.is_some_and(|v| (*asks == 0 || v[2] == *asks) && (*answers == 0 || v[3] == *answers));
                        known |= (good as u32) << i;
                    }
                }
                (52, _) => image.loader = len,
                _ => {}
            }
            at = from + len.next_multiple_of(4);
            if at > 1 << 23 {
                return Err(DAMAGED);
            }
        }
        if known != (1 << VERSIONS.len()) - 1 {
            self.h.say(format_args!("{}: messages {:x} of {:x} are as they should be", name, known, (1u32 << VERSIONS.len()) - 1));
            return Err(OTHER);
        }
        if size == 0 || chip.third != (image.loader != 0) || image.loader as u64 > LOADER_PAGES * PAGE {
            return Err(DAMAGED);
        }
        let mut to = self.room(0, size)?;
        clear(self.at(CONTEXT), 2 * PAGE as usize);
        // Upper half, lower half, and what the card fetches when it needs it.
        let lists = if chip.third { self.at(SCRATCH) + 124 } else { self.at(CONTEXT) + 192 };
        let (mut list, mut n) = (1, 0);
        at = 88;
        while let Some((kind, from, len)) = self.part(name, at)? {
            if kind == 52 && chip.third {
                if len != image.loader {
                    return Err(DAMAGED);
                }
                self.lay(name, from, self.at(LOADER), len)?;
            }
            if kind == 19 && len > 4 {
                let mut offset = [0; 4];
                self.exact(name, from, &mut offset)?;
                match u32::from_le_bytes(offset) {
                    // What separates the halves, and those from the rest.
                    0xFFFF_CCCC if list == 1 => (list, n) = (0, 0),
                    0xAAAA_BBBB if list == 0 => (list, n) = (2, 0),
                    0xFFFF_CCCC | 0xAAAA_BBBB => return Err(DAMAGED),
                    _ => {
                        if n == PIECES || to + len as u64 - 4 > self.room[0].get().0 + self.room[0].get().1 * PAGE {
                            return Err(DAMAGED);
                        }
                        self.lay(name, from + 4, to, len - 4)?;
                        put(lists + 8 * (PIECES * list + n), &to.to_le_bytes());
                        n += 1;
                        to += (len as u64 - 4).next_multiple_of(PAGE);
                        // The screen goes on meanwhile.
                        rest().await;
                    }
                }
            }
            at = from + len.next_multiple_of(4);
        }
        if list != 2 {
            return Err(DAMAGED);
        }
        self.h.say(format_args!("{} read, {} KiB", name, size >> 10));
        Ok(image)
    }

    /// The data for the radio with these numbers: where it lies, its length.
    pub(super) async fn load_pnvm(&self, chip: &Chip, sku: [u32; 3]) -> Did<Option<(u64, u32)>> {
        let name = chip.pnvm;
        let (mac, rf) = ((chip.rev >> 4 & 0xFFFF) as u16, (chip.rf >> 12 & 0xFFF) as u16);
        let mut b = [0; 12];
        if self.h.file(name, 0, &mut b[..8]).is_none() {
            self.h.say(format_args!("{} is not on the disk", name));
            return Ok(None);
        }
        // Blocks of parts, one for each radio; the kinds of cards a block is
        // for come before its text.
        let (mut at, mut ours, mut fits, mut len) = (0, false, false, 0u32);
        let to = self.room(1, PNVM_MAX as u64)?;
        while let Some((kind, from, n)) = self.part(name, at)? {
            match kind {
                64 if len != 0 => break,
                64 if n >= 12 => {
                    self.exact(name, from, &mut b)?;
                    ours = (0..3).all(|i| le32(&b, 4 * i) == Some(sku[i]));
                    fits = false;
                }
                58 if ours && n >= 4 => {
                    self.exact(name, from, &mut b[..4])?;
                    fits |= le16(&b, 0) == Some(mac) && le16(&b, 2) == Some(rf);
                }
                19 if ours && fits && n > 8 => {
                    self.exact(name, from + 4, &mut b[..4])?;
                    if le32(&b, 0) != Some(0xDDDD_EEEE) {
                        if len + n - 4 > PNVM_MAX {
                            return Err(DAMAGED);
                        }
                        self.lay(name, from + 4, to + len as u64, n - 4)?;
                        len += n - 4;
                    }
                }
                _ => {}
            }
            at = from + n.next_multiple_of(4);
            if at > 1 << 23 {
                return Err(DAMAGED);
            }
        }
        Ok((len != 0).then_some((to, len)))
    }
}

/// More than any of them has.
const PNVM_MAX: u32 = 65_536;
