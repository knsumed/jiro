//! MediaTek's MT7921 (which calls itself 7961) and MT7922: reset through
//! registers that endpoint 0 reads and writes, then their file, section by
//! section, in commands of their own whose answers are asked for over
//! endpoint 0 too. After Linux' btmtk.c and btmtk.h (ISC):
//!
//! Copyright (C) 2021 MediaTek Inc.
//!
//! Permission to use, copy, modify, and/or distribute this software for any
//! purpose with or without fee is hereby granted, provided that the above
//! copyright notice and this permission notice appear in all copies.
//!
//! THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
//! WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
//! MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR
//! ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
//! WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN
//! ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF
//! OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.

use super::*;

/// The chip, its version, and which of two kinds it is.
const DEVICE: u32 = 0x7001_0200;
const FIRMWARE: u32 = 0x8002_1004;
const FLAVOUR: u32 = 0x7001_0020;
/// Registers for a reset.
const MISC: u32 = 0x7000_2510;
const RESET_DONE: u32 = 0x100;
const SUBSYSTEM_RESET: u32 = 0x7000_2610;
const INTERRUPTS: [u32; 2] = [0x7400_0024, 0x7400_0308];
const WATCHDOG: u32 = 0x7400_03A0;
const ENDPOINT_RESET: u32 = 0x7401_1890;
const ENDPOINTS: u32 = 0x0001_0001;

const COMMAND: u16 = 0xFC6F;
/// What a command of its own is about.
const PATCH: u8 = 1;
const FUNCTION: u8 = 6;
/// The most data in one.
const PIECE: usize = 250;
const MOST: u32 = 4 << 20;
/// How long an answer may take, and how long it is left alone (us) before it
/// is asked for again: else it may never come.
const TOLD_MS: u64 = 10_000;
const ALONE_US: u64 = 500;

async fn chip(p: &Port, register: u32) -> Option<u32> {
    p.get(0xC0, 0x63, (register >> 16) as u16, register as u16).await.map(u32::from_le_bytes)
}

async fn read(p: &Port, register: u32) -> Option<u32> {
    p.get(0xDE, 1, (register >> 16) as u16, register as u16).await.map(u32::from_le_bytes)
}

async fn write(p: &Port, register: u32, v: u32) -> Option<()> {
    p.put(0x5E, 2, (register >> 16) as u16, register as u16, &[&v.to_le_bytes()]).await.then_some(())
}

fn known(chip: Option<u32>) -> bool {
    matches!(chip, Some(0x7961 | 0x7922))
}

/// Whether an adapter that says nothing is one of theirs.
pub(super) async fn is_it(p: &Port) -> bool {
    known(chip(p, DEVICE).await)
}

async fn reset(p: &Port, id: u32) -> Option<()> {
    if id == 0x7922 {
        let v = read(p, SUBSYSTEM_RESET).await?;
        write(p, SUBSYSTEM_RESET, v | 0x2020).await?;
        write(p, ENDPOINT_RESET, ENDPOINTS).await?;
        let v = read(p, SUBSYSTEM_RESET).await?;
        write(p, SUBSYSTEM_RESET, v | 1).await?;
        p.sleep(100).await;
    } else {
        write(p, ENDPOINT_RESET, ENDPOINTS).await?;
        read(p, WATCHDOG).await?;
        write(p, SUBSYSTEM_RESET, 1).await?;
        for r in INTERRUPTS {
            write(p, r, 0xFF).await?;
            read(p, r).await?;
        }
        p.sleep(20).await;
        write(p, SUBSYSTEM_RESET, 0).await?;
        read(p, SUBSYSTEM_RESET).await?;
    }
    for _ in 0..50 {
        if read(p, MISC).await.is_some_and(|v| v & RESET_DONE != 0) {
            if id == 0x7922 {
                write(p, INTERRUPTS[0], 0xFF).await?;
            }
            return chip(p, DEVICE).await.filter(|&v| v != 0).map(|_| ());
        }
        p.sleep(20).await;
    }
    None
}

/// A command of its own; what the answer has in place of `flag`.
async fn tell(p: &Port, what: u8, flag: u8, data: &[&[u8]]) -> Result<u8, Fault> {
    let n = data.iter().map(|d| d.len()).sum::<usize>() as u16 + 1;
    let [low, high] = n.to_le_bytes();
    let head = [1, what, low, high, flag];
    let mut b = Packet::<255>::of(&[&head]);
    data.iter().for_each(|d| b.put(d));
    if !p.command(COMMAND, &[&b]).await {
        return Err(Fault::Silent);
    }
    // It has no answer yet, or one: event E4, its own head as above.
    let end = p.now.get() + TOLD_MS;
    while p.now.get() <= end {
        match p.get::<64>(0xC0, 1, 0x30, 0).await {
            Some([0xE4, _, _, w, _, _, flag, ..]) => return if w == what { Ok(flag) } else { Err(Fault::Refused) },
            Some(_) => {
                for _ in 0..ALONE_US.div_ceil(REST_US) {
                    rest().await;
                }
            }
            None => return Err(Fault::Silent),
        }
    }
    Err(Fault::Silent)
}

pub(super) async fn run(p: &Port) -> Result<(), Fault> {
    let id = chip(p, DEVICE).await;
    let (firmware, flavour) = (chip(p, FIRMWARE).await.unwrap_or(0), chip(p, FLAVOUR).await.unwrap_or(0));
    let id = id.ok_or(Fault::Silent)?;
    p.log(format_args!("bluetooth: MediaTek, chip {:04x}, firmware {:08x}, flavour {:08x}", id, firmware, flavour));
    if !known(Some(id)) {
        return Err(Fault::Unknown);
    }
    let a = if id == 0x7961 && flavour & 0x80 != 0 { "a" } else { "" };
    let mut f = File::open(p, named(format_args!("BT_RAM_CODE_MT{:04x}_1{}_{:x}_hdr.bin", id, a, (firmware & 0xFF) + 1)))?;
    if reset(p, id).await.is_none() {
        p.log(format_args!("bluetooth: MediaTek, did not end its reset"));
    }
    sections(p, &mut f).await?;
    p.sleep(100).await;
    write(p, ENDPOINT_RESET, ENDPOINTS).await.ok_or(Fault::Silent)?;
    tell(p, FUNCTION, 0, &[&[1]]).await?;
    p.log(format_args!("bluetooth: MediaTek, started"));
    Ok(())
}

async fn sections(p: &Port, f: &mut File<'_>) -> Result<(), Fault> {
    /// The file's first words, the count of its sections in them; then 64
    /// bytes of each: 12, and 52 that the chip wants to know.
    const COUNT: usize = 32 + 12;
    const TABLE: usize = 32 + 64;
    const EACH: usize = 64;
    let n = f.le32(COUNT)?;
    if n > 32 {
        return Err(f.damaged());
    }
    let mut sent = 0;
    for i in 0..n as usize {
        let at = TABLE + EACH * i;
        let (from, len) = (f.le32(at + 4)?, f.le32(at + 16)?);
        if from > MOST || len > MOST {
            return Err(f.damaged());
        }
        if len == 0 {
            continue;
        }
        let about: [u8; 52] = f.get(at + 12)?;
        let mut tries = 0;
        let has = loop {
            // It is busy (1), has it (2), or wants it.
            match tell(p, PATCH, 0, &[&[0], &about]).await? {
                1 if tries < 20 => p.sleep(100).await,
                1 => return Err(Fault::Refused),
                f => break f == 2,
            }
            tries += 1;
        };
        if has {
            continue;
        }
        let (from, len) = (from as usize, len as usize);
        for k in (0..len).step_by(PIECE) {
            let mut b = [0; PIECE];
            let b = &mut b[..PIECE.min(len - k)];
            f.read(from + k, b)?;
            // The first, one between, the last.
            let flag = if k == 0 { 1 } else if k + b.len() == len { 3 } else { 2 };
            tell(p, PATCH, flag, &[b]).await?;
        }
        sent += len;
    }
    p.log(format_args!("bluetooth: MediaTek, {} bytes sent", sent));
    Ok(())
}
