//! What a screen says of itself: over the two wires of DDC (GMBUS does the
//! I2C), or over the AUX channel of a DisplayPort, which also has the
//! registers of the screen's end of the link (DPCD).

use crate::device::Regs;

const EDID_AT: u8 = 0x50;
/// The first block, and one more.
pub const EDID: usize = 256;

const GMBUS: u64 = 0xC_5100;
const NAK: u32 = 1 << 10;
const READY: u32 = 1 << 11;
const PHASE: u32 = 1 << 14;
const ACTIVE: u32 = 1 << 9;
const SW_READY: u32 = 1 << 30;

/// `into.len()` bytes from `at` on of the EDID behind pair of pins `pin`.
fn gmbus_read<R: Regs>(r: R, pin: u8, at: u8, into: &mut [u8]) -> bool {
    let (select, command, status, data) = (GMBUS, GMBUS + 4, GMBUS + 8, GMBUS + 12);
    let came = |bit: u32| {
        let mut s = 0;
        r.until(10_000, || {
            s = r.r32(status);
            s & (bit | NAK) != 0
        });
        s & NAK == 0 && s & bit != 0
    };
    // 100 kHz.
    r.w32(select, pin as u32);
    r.w32(command, SW_READY | 1 << 25 | 2 << 25 | (into.len() as u32) << 16 | (at as u32) << 8 | (EDID_AT as u32) << 1 | 1);
    let mut ok = true;
    for four in into.chunks_mut(4) {
        ok = came(READY);
        if !ok {
            break;
        }
        let v = r.r32(data).to_le_bytes();
        four.copy_from_slice(&v[..four.len()]);
    }
    ok = ok && came(PHASE);
    if ok {
        r.w32(command, SW_READY | 4 << 25);
        ok = r.until(10_000, || r.r32(status) & ACTIVE == 0);
    }
    if !ok {
        // It lets go of the wires; not while it still uses them.
        r.until(10_000, || r.r32(status) & ACTIVE == 0);
        r.w32(command, 1 << 31);
        r.w32(command, 0);
    }
    r.w32(select, 0);
    ok
}

/// An AUX channel: its control register, after which come 20 bytes of data.
#[derive(Clone, Copy)]
pub struct Aux<R> {
    r: R,
    ctl: u64,
}

const BUSY: u32 = 1 << 31;
const DONE: u32 = 1 << 30;
const TIMEOUT: u32 = 1 << 28;
const BAD: u32 = 1 << 25;

const NATIVE: u8 = 8;
const MORE: u8 = 4;

impl<R: Regs> Aux<R> {
    pub fn new(r: R, channel: u8) -> Aux<R> {
        Aux { r, ctl: 0x6_4010 + channel as u64 * 0x100 }
    }

    /// Sends `out`; how many bytes came back, the reply's kind first.
    fn once(&self, out: &[u8], back: &mut [u8; 20]) -> Option<usize> {
        let r = self.r;
        if !r.until(5000, || r.r32(self.ctl) & BUSY == 0) {
            return None;
        }
        for (i, four) in out.chunks(4).enumerate() {
            let mut w = [0; 4];
            w[..four.len()].copy_from_slice(four);
            r.w32(self.ctl + 4 + 4 * i as u64, u32::from_be_bytes(w));
        }
        // 18 pulses before it, 32 to agree on the time; the longest wait.
        r.w32(self.ctl, BUSY | DONE | TIMEOUT | 3 << 26 | BAD | (out.len() as u32) << 20 | 17 << 5 | 31);
        let mut s = BUSY;
        r.until(10_000, || {
            s = r.r32(self.ctl);
            s & BUSY == 0
        });
        // What it says is cleared by writing it.
        r.w32(self.ctl, s & !BUSY | DONE | TIMEOUT | BAD);
        if s & (BUSY | TIMEOUT | BAD) != 0 || s & DONE == 0 {
            return None;
        }
        let n = (s >> 20 & 0x1F) as usize;
        if n == 0 || n > 20 {
            return None;
        }
        for (i, four) in back.chunks_mut(4).enumerate() {
            four.copy_from_slice(&r.r32(self.ctl + 4 + 4 * i as u64).to_be_bytes());
        }
        Some(n)
    }

    /// A request until it is taken: `out` written, or `into` filled. How
    /// many bytes came.
    fn ask(&self, kind: u8, at: u32, out: &[u8], into: &mut [u8]) -> Option<usize> {
        let n = out.len().max(into.len());
        let mut m = [0; 20];
        m[..3].copy_from_slice(&[kind << 4 | (at >> 16) as u8 & 0xF, (at >> 8) as u8, at as u8]);
        // No length: only the address.
        m[3] = (n as u8).wrapping_sub(1);
        m[4..4 + out.len()].copy_from_slice(out);
        let long = if n == 0 { 3 } else { 4 + out.len() };
        let mut back = [0; 20];
        for _ in 0..32 {
            let Some(got) = self.once(&m[..long], &mut back) else {
                self.r.delay(500);
                continue;
            };
            let said = back[0] >> 4;
            // "Later", of the channel or of the I2C behind it.
            if said & 3 == 2 || said >> 2 & 3 == 2 {
                self.r.delay(500);
                continue;
            }
            if said != 0 {
                return None;
            }
            let got = (got - 1).min(into.len());
            into[..got].copy_from_slice(&back[1..1 + got]);
            return Some(got);
        }
        None
    }

    pub fn read(&self, at: u32, into: &mut [u8]) -> bool {
        into.chunks_mut(16).enumerate().all(|(i, part)| {
            let len = part.len();
            self.ask(NATIVE | 1, at + 16 * i as u32, &[], part) == Some(len)
        })
    }

    pub fn write(&self, at: u32, bytes: &[u8]) -> bool {
        bytes.len() <= 16 && self.ask(NATIVE, at, bytes, &mut []).is_some()
    }

    fn edid(&self, at: u8, into: &mut [u8]) -> bool {
        if self.ask(MORE, EDID_AT as u32, &[at], &mut []).is_none() {
            return false;
        }
        let mut have = 0;
        // It may give fewer bytes than asked for, but some.
        while have < into.len() {
            let end = (have + 16).min(into.len());
            match self.ask(MORE | 1, EDID_AT as u32, &[], &mut into[have..end]) {
                Some(n) if n > 0 => have += n,
                _ => return false,
            }
        }
        self.ask(1, EDID_AT as u32, &[], &mut []);
        true
    }
}

/// Where a screen's EDID is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    Pins(u8),
    Aux(u8),
}

fn sound(block: &[u8]) -> bool {
    block.iter().fold(0u8, |s, v| s.wrapping_add(*v)) == 0
}

/// The EDID, with its first extension if there is one: how many bytes of
/// `into` it fills. None if no screen answers with a sound one.
pub fn edid<R: Regs>(r: R, way: Way, into: &mut [u8; EDID]) -> Option<usize> {
    fn block<R: Regs>(r: R, way: Way, at: u8, part: &mut [u8]) -> bool {
        // Some screens only answer the second time.
        (0..3).any(|_| {
            let got = match way {
                Way::Pins(pin) => gmbus_read(r, pin, at, part),
                Way::Aux(channel) => Aux::new(r, channel).edid(at, part),
            };
            got && sound(part)
        })
    }
    let (first, more) = into.split_at_mut(128);
    if !block(r, way, 0, first) || first[..8] != [0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0] {
        return None;
    }
    Some(if first[126] != 0 && block(r, way, 128, more) { 256 } else { 128 })
}
