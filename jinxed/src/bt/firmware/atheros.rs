//! Atheros' and Qualcomm's: a patch and settings, over the bulk endpoint,
//! each begun by a request of the maker's. AR3012 after FreeBSD's ath3kfw
//! (ath3k_hw.c, main.c):
//!
//! Copyright (c) 2013 Adrian Chadd <adrian@freebsd.org>
//!
//! Redistribution and use in source and binary forms, with or without
//! modification, are permitted provided that the following conditions
//! are met:
//! 1. Redistributions of source code must retain the above copyright
//!    notice, this list of conditions and the following disclaimer,
//!    without modification.
//! 2. Redistributions in binary form must reproduce at minimum a disclaimer
//!    similar to the "NO WARRANTY" disclaimer below ("Disclaimer") and any
//!    redistribution must be conditioned upon including a substantially
//!    similar Disclaimer requirement for further binary redistribution.
//!
//! NO WARRANTY
//! THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
//! ``AS IS'' AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
//! LIMITED TO, THE IMPLIED WARRANTIES OF NONINFRINGEMENT, MERCHANTIBILITY
//! AND FITNESS FOR A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL
//! THE COPYRIGHT HOLDERS OR CONTRIBUTORS BE LIABLE FOR SPECIAL, EXEMPLARY,
//! OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF
//! SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS
//! INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER
//! IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE)
//! ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF
//! THE POSSIBILITY OF SUCH DAMAGES.
//!
//! QCA6174 and its kind ("ROME") take the same requests; how long the head
//! of each file is, and where its version is, was seen in the files.

use super::*;

const DOWNLOAD: u8 = 1;
const STATE: u8 = 5;
const NORMAL_MODE: u8 = 7;
const VERSION: u8 = 9;
const SWITCH: u8 = 10;
/// Bits of the state: settings and patch are there; the mode.
const HAS_SETTINGS: u8 = 0x40;
const HAS_PATCH: u8 = 0x80;
const MODE: u8 = 0x3F;
const NORMAL: u8 = 0x0E;
const MOST: usize = 1 << 20;

/// AR3012 as they start; with their patch they say version 2.
pub(super) fn is_ar3012(id: Id) -> bool {
    id.version <= 1
        && match id.vendor {
            0x0489 => matches!(id.product, 0xE036 | 0xE03C | 0xE04D | 0xE04E | 0xE056 | 0xE057 | 0xE05F),
            0x04C5 => id.product == 0x1330,
            0x04CA => matches!(id.product, 0x3004 | 0x3005 | 0x3006 | 0x3008 | 0x300B),
            0x0930 => matches!(id.product, 0x0219 | 0x0220),
            0x0B05 => id.product == 0x17D0,
            0x0CF3 => matches!(id.product, 0x0036 | 0x3004 | 0x3005 | 0x3008 | 0x311D..=0x311F | 0x3121 | 0x817A | 0xE003..=0xE006),
            0x13D3 => matches!(id.product, 0x3362 | 0x3375 | 0x3393 | 0x3402),
            _ => false,
        }
}

/// The chip's own version, its patch's, and its clock.
async fn versions(p: &Port) -> Result<(u32, u32, u8), Fault> {
    let v: [u8; 20] = p.get(0x40, VERSION, 0, 0).await.ok_or(Fault::Silent)?;
    let [a, b] = [0, 4].map(|at| u32::from_le_bytes([v[at], v[at + 1], v[at + 2], v[at + 3]]));
    Ok((a, b, v[12]))
}

async fn state(p: &Port) -> Result<u8, Fault> {
    p.get(0x40, STATE, 0, 0).await.map(|[s]| s).ok_or(Fault::Silent)
}

/// A whole file: its head with the request, the rest as data.
async fn download(p: &Port, f: &mut File<'_>, head: usize) -> Result<(), Fault> {
    let len = f.len(MOST)?;
    let mut b = [0; OUT];
    f.read(0, &mut b[..head])?;
    if !p.put(0x40, DOWNLOAD, 0, 0, &[&b[..head]]).await {
        return Err(Fault::Refused);
    }
    // Its data endpoint has to change what it does.
    p.sleep(20).await;
    let mut at = head;
    while at < len {
        let n = OUT.min(len - at);
        f.read(at, &mut b[..n])?;
        if !p.bulk(&[&b[..n]]).await {
            return Err(Fault::Silent);
        }
        at += n;
    }
    p.log(format_args!("bluetooth: Atheros, {} bytes sent", len));
    // Until the last of it is there.
    p.sleep(100).await;
    Ok(())
}

pub(super) async fn ar3012(p: &Port) -> Result<(), Fault> {
    const HEAD: usize = 20;
    let (rom, build, clock) = versions(p).await?;
    p.log(format_args!("bluetooth: AR3012, chip {:08x}, build {:x}, clock {}", rom, build, clock));
    if state(p).await? & HAS_PATCH == 0 {
        let mut f = File::open(p, named(format_args!("AthrBT_0x{rom:08x}.dfu")))?;
        let len = f.len(MOST)?;
        let end = len.checked_sub(8).ok_or(f.damaged())?;
        if f.le32(end)? != rom || f.le32(end + 4)? <= build {
            return Err(f.damaged());
        }
        download(p, &mut f, HEAD).await?;
    }
    let mhz = match clock {
        0 => 26,
        1 => 40,
        2 => 19,
        _ => 0,
    };
    download(p, &mut File::open(p, named(format_args!("ramps_0x{rom:08x}_{mhz}.dfu")))?, HEAD).await?;
    if state(p).await? & MODE != NORMAL {
        p.put(0x40, NORMAL_MODE, 0, 0, &[]).await;
    }
    // It leaves, and comes back as another version, whose driver starts
    // then: this one ends here.
    p.put(0x40, SWITCH, 0, 0, &[]).await;
    p.sleep(5_000).await;
    Err(Fault::Silent)
}

pub(super) async fn qca(p: &Port) -> Result<(), Fault> {
    // Those that need nothing do not know the request.
    let Ok((rom, patch, _)) = versions(p).await else { return Ok(()) };
    p.log(format_args!("bluetooth: Qualcomm, chip {:08x}, patch {:x}", rom, patch));
    let head = match rom {
        0x100 | 0x101 => 20,
        0x200 | 0x201 | 0x300 | 0x302 => 28,
        // An AR3012 that has its patch; or a newer one, which has other files
        // for each board: it goes on with its own program.
        _ => return Ok(()),
    };
    let has = state(p).await?;
    if has & HAS_PATCH == 0 {
        let mut f = File::open(p, named(format_args!("rampatch_usb_{rom:08x}.bin")))?;
        let at = if head == 20 { 10 } else { 18 };
        let [a, b, c, d] = f.get(at)?;
        if u16::from_le_bytes([a, b]) as u32 != rom || u16::from_le_bytes([c, d]) as u32 <= patch {
            return Err(f.damaged());
        }
        download(p, &mut f, head).await?;
    }
    if has & HAS_SETTINGS == 0 {
        download(p, &mut File::open(p, named(format_args!("nvm_usb_{rom:08x}.bin")))?, 4).await?;
    }
    Ok(())
}
