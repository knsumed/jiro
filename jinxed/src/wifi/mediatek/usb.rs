//! MediaTek's MT7921 on USB: which adapters have one, how its registers are
//! asked for, how it wakes, and what goes around the bytes of a transfer.
//! After Linux' mt76 (mt7921/usb.c, mt792x_usb.c, usb.c); its notice is in
//! `super`.

use super::super::ath9k::{endpoints, End};
use super::{load, Bus, Model, Op};

/// Vendor and product of the adapters made with it: MediaTek's own number,
/// Comfast's CF-952AX, Netgear's A8000 and A7500, TP-Link's TXE50UH.
pub fn usb(vendor: u16, product: u16) -> Option<Model> {
    matches!((vendor, product), (0x0E8D, 0x7961) | (0x3574, 0x6211) | (0x0846, 0x9060 | 0x9065) | (0x35BC, 0x0107)).then_some(Model::Mt7921)
}

/// Its pipes in configuration `desc`: events and frames in; then out those
/// for commands, for data and the program, and for management. Bluetooth may
/// be there too, with pipes of its own.
pub fn ends(desc: &[u8]) -> Option<(End, [End; 3])> {
    let (mut from, mut d) = (None, desc);
    while let Some(len) = d.first().map(|n| *n as usize).filter(|n| *n >= 2 && *n <= d.len()) {
        if d[1] == 4 {
            if from.is_some() {
                break;
            }
            from = (d.get(5..8) == Some(&[0xFF; 3])).then_some(desc.len() - d.len());
        }
        d = &d[len..];
    }
    let own = &desc[from?..desc.len() - d.len()];
    let bulk = |into: bool| endpoints(own).filter(move |(a, e)| e.every.is_none() && (a & 0x80 != 0) == into).map(|e| e.1);
    let mut out = bulk(false);
    Some((bulk(true).next()?, [out.next()?, out.next()?, out.nth(3)?]))
}

/// Which of those three out is for a frame of which the chip has to know `d`.
pub fn lane(d: &[u32; 9]) -> usize {
    if d[0] >> 25 == 0x10 { 2 } else { 1 }
}

/// The request for a register: how, which, its value and its index; 4 bytes
/// go with it. Those of the adapter itself have a request of their own.
pub fn request(reg: u32, write: bool) -> (u8, u8, u16, u16) {
    let own = matches!(reg, SOFT_RESET | DONE | WHICH | PIPES);
    let (way, r) = match (own, write) {
        (false, false) => (0xDF, 0x63),
        (false, true) => (0x5F, 0x66),
        (true, false) => (0xDE, 0x01),
        (true, true) => (0x5E, 0x02),
    };
    (way, r, (reg >> 16) as u16, reg as u16)
}

/// The request that gives the chip power.
pub const POWER: (u8, u8, u16, u16) = (0x5F, 0x04, 0, 1);

/// Bytes around those of a transfer out, at most: its length before them,
/// zeros up to a whole word and one more behind.
pub const AROUND: usize = 11;

/// A transfer out in `to`: the frame `f`, of which the chip has to know `d`,
/// or something else. Its length.
pub fn pack(d: Option<&[u32; 9]>, f: &[u8], to: &mut [u8]) -> Option<usize> {
    let head = if d.is_some() { 4 + 64 } else { 4 };
    let len = (head + f.len()).next_multiple_of(4) + 4;
    let to = to.get_mut(..len)?;
    to.fill(0);
    to[..2].copy_from_slice(&((head - 4 + f.len()) as u16).to_le_bytes());
    if let Some(d) = d {
        to[4..].chunks_exact_mut(4).zip(d).for_each(|(b, d)| b.copy_from_slice(&d.to_le_bytes()));
    }
    to[head..head + f.len()].copy_from_slice(f);
    Some(len)
}

const SOFT_RESET: u32 = 0x7000_2600;
const DONE: u32 = 0x7400_0A20;
const WHICH: u32 = 0x7400_0A24;
const PIPES: u32 = 0x7401_1890;
/// Its pipes 4 to 9 out, and 4 to 6 in.
const ALL_PIPES: u32 = 0x3F << 4 | 7 << 20;
/// Which pipe is for the program.
const PROGRAM: u32 = 0x7400_0008;
const RUN: u32 = 0x7C02_4208;
const SHARE: u32 = 0x7C02_6000;

/// From whatever state it was left in, to the loader that waits.
pub(super) async fn start(b: &Bus) -> bool {
    b.at("it does not wake");
    let id = b.r(0x7001_0200).await;
    let revision = b.r(0x7001_0204).await;
    b.chip.set(id << 16 | revision & 0xFF);
    if b.r(load::STATE).await & load::RUNS != 0 {
        b.at("its reset");
        b.m(PIPES, ALL_PIPES, 0).await;
        b.m(SOFT_RESET, 0, 1).await;
        b.wait(20).await;
        b.m(SOFT_RESET, 1, 0).await;
        b.w(WHICH, 0).await;
        if !b.sure(b.until(DONE, 1 << 22, 1 << 22, 200).await) {
            return false;
        }
    }
    b.at("its power");
    b.ask(Op::Power).await;
    if !b.sure(b.until(load::STATE, 1, 1, 500).await) {
        return false;
    }
    b.at("its pipes");
    for (ring, at) in [(0, 0x80), (1, 0xC0), (2, 0x100), (3, 0x140), (4, 0x180), (16, 0x280), (17, 0x2C0)] {
        b.m(0x7C02_4600 + 4 * ring, 0xFFFF_00FF, at << 16 | 4).await;
    }
    b.m(RUN, 1 << 27, 0).await;
    b.m(RUN, 0, 1 << 28 | 1 << 21 | 1 << 9 | 1 | 1 << 2).await;
    // How the chip's memory is shared between them.
    b.m(SHARE + 0x10, 0xFFFF_0000, 0xFFE0_0000).await;
    b.m(SHARE + 0x0C, 1 << 16, 0).await;
    b.m(SHARE + 0x1C, 0x0FFF_0FFF, 1).await;
    for i in 0..16 {
        b.w(SHARE + 0x20 + 4 * i, if i < 5 { 3 | 0xFFF << 16 } else { 0 }).await;
    }
    for (i, v) in [0x3201_3201, 0x3201_3201, 0x5555_5444, 0x5555_5444, 0x7654_0132, 0xFEDC_BA98].into_iter().enumerate() {
        b.w(SHARE + 0x60 + 4 * i as u32, v).await;
    }
    b.m(0x5400_0120, 0, 1 << 1).await;
    // One thing in each transfer in.
    b.m(0x7400_0018, 1 << 19, 0).await;
    b.m(0x7400_0018, 0, 1 << 22 | 1 << 23 | 1 << 18 | 1 << 20).await;
    b.m(0x7400_0018, 0xFFFF, 0).await;
    b.m(0x7400_000C, 0xFF, 0).await;
    // Events come through the pipe of the frames.
    if !b.sure(b.until(RUN, 1 << 3, 0, 1000).await) {
        return false;
    }
    b.m(RUN, 1 << 2, 0).await;
    b.m(0x7C02_7030, 0, 1 << 6).await;
    b.m(RUN, 0, 1 << 2).await;
    b.m(PIPES, ALL_PIPES, 0).await;
    b.w(0x41_F23C, 0).await;
    b.m(PROGRAM, 0, 1 << 3).await;
    b.good()
}

/// The pipe of the program is for frames from now on.
pub(super) async fn loaded(b: &Bus) {
    b.m(PROGRAM, 1 << 3, 0).await;
}
