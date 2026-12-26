//! Intel's: 7260 and 7265 take a file of commands with the answers they must
//! get (.bseq); all after them start in a loader that takes a signed one
//! (.sfi), then settings (.ddc). After FreeBSD's iwmbtfw (iwmbt_hw.c,
//! iwmbt_fw.c, main.c):
//!
//! Copyright (c) 2019 Vladimir Kondratyev <wulf@FreeBSD.org>
//! Copyright (c) 2023 Future Crew LLC.
//!
//! Redistribution and use in source and binary forms, with or without
//! modification, are permitted provided that the following conditions
//! are met:
//! 1. Redistributions of source code must retain the above copyright
//!    notice, this list of conditions and the following disclaimer.
//! 2. Redistributions in binary form must reproduce the above copyright
//!    notice, this list of conditions and the following disclaimer in the
//!    documentation and/or other materials provided with the distribution.
//!
//! THIS SOFTWARE IS PROVIDED BY THE AUTHOR AND CONTRIBUTORS ``AS IS'' AND
//! ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
//! IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
//! ARE DISCLAIMED. IN NO EVENT SHALL THE AUTHOR OR CONTRIBUTORS BE LIABLE
//! FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
//! DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS
//! OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION)
//! HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT
//! LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY
//! OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF
//! SUCH DAMAGE.

use super::*;

const RESET: u16 = 0xFC01;
const VERSION: u16 = 0xFC05;
const SECURE_SEND: u16 = 0xFC09;
const BOOT_PARAMETERS: u16 = 0xFC0D;
const WRITE_BOOT: u16 = 0xFC0E;
const MANUFACTURER: u16 = 0xFC11;
const WRITE_DDC: u16 = 0xFC8B;
const PATCH: u16 = 0xFC8E;
/// What a secure send carries.
const HEADER: u8 = 0;
const DATA: u8 = 1;
const SIGNATURE: u8 = 2;
const KEY: u8 = 3;
/// Its own events: it has all of a file, with the result; it starts.
const LOADED: u8 = 6;
const STARTED: u8 = 2;
/// The most data in one.
const PIECE: usize = 252;
const RSA_LEN: usize = 644;
const ECDSA_LEN: usize = 320;
/// No firmware is as long.
const MOST: usize = 4 << 20;
/// How long it may take to check what it was given, or to start it.
const START_MS: u64 = 5_000;

/// What the loader is, and what it needs.
struct Loader {
    /// The kind of hardware, and how the file is signed: not with RSA.
    variant: u8,
    ecdsa: bool,
    /// The file, but for its ending.
    file: FileName,
}

pub(super) async fn run(p: &Port, product: u16) -> Result<(), Fault> {
    // The first ones say nothing before a reset.
    if matches!(product, 0x07DC | 0x0A2A | 0x0AA7) {
        p.ask_for(hci::RESET, &[], ANSWER_MS).await;
    }
    // Those that know the newer way to answer take the parameter, others
    // leave it alone.
    let mut v = p.ask_for(VERSION, &[&[0xFF]], ANSWER_MS).await.ok_or(Fault::Silent)?;
    // 9260 to AX201 may know it too, but their files are named after the
    // older answer.
    if let ([0, rest @ ..], false) = (&v[..], matches!(v[..], [0, 0x37, _, _, _, _, _, _, _, _])) {
        if variant(kinds(rest).find(|k| k.0 == 0x12).map_or(0, |k| four(k.1))) < 0x17 {
            v = p.ask_for(VERSION, &[], ANSWER_MS).await.ok_or(Fault::Silent)?;
        }
    }
    let loader = match &v[..] {
        &[0, 0x37, variant, revision, firmware, minor, build, week, year, patch] => {
            p.log(format_args!("bluetooth: Intel, hardware {:x}.{:x}, firmware {:x}.{:x}", variant, revision, firmware, minor));
            match variant {
                7 | 8 if patch != 0 => return Ok(()),
                7 | 8 => {
                    let one = named(format_args!("ibt-hw-37.{variant:x}.{revision:x}-fw-{firmware:x}.{minor:x}.{build:x}.{week:x}.{year:x}.bseq"));
                    let file = File::open(p, one).or_else(|_| File::open(p, named(format_args!("ibt-hw-37.{variant:x}.bseq"))))?;
                    return sequence(p, file).await;
                }
                _ if firmware == 0x23 => return Ok(()),
                0x0B | 0x0C | 0x11..=0x14 if firmware == 6 => {}
                _ => return Err(Fault::Unknown),
            }
            let b = p.ask(BOOT_PARAMETERS, &[]).await?;
            // After three bytes of its fuses: its revision; at the end
            // whether it answers only the last piece, which none does.
            let (Some(revid), Some(&limited)) = (le16(&b, 3), b.get(20)) else { return Err(Fault::Silent) };
            if limited != 0 {
                return Err(Fault::Unknown);
            }
            let file = if variant < 0x11 { named(format_args!("ibt-{variant}-{revid}")) } else { named(format_args!("ibt-{variant}-{revision}-{minor}")) };
            Loader { variant, ecdsa: false, file }
        }
        [0, rest @ ..] => match told(p, rest)? {
            Some(l) => l,
            None => return Ok(()),
        },
        _ => return Err(Fault::Refused),
    };
    let ending = |e| named(format_args!("{}.{}", core::str::from_utf8(&loader.file).unwrap_or(""), e));
    let boot = secure(p, File::open(p, ending("sfi"))?, &loader).await?;
    if !p.command(RESET, &[&[0, 0, 0, 1], &boot.to_le_bytes()]).await || !vendor(p, STARTED).await {
        return Err(Fault::Silent);
    }
    p.log(format_args!("bluetooth: Intel, started"));
    // It works without its settings too, only not as well.
    if let Ok(f) = File::open(p, ending("ddc")) {
        if settings(p, f).await.is_err() {
            p.log(format_args!("bluetooth: Intel, settings not taken"));
        }
    }
    Ok(())
}

/// The newer answer: kinds, each with its value.
fn kinds(mut b: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    core::iter::from_fn(move || {
        let [kind, n, rest @ ..] = b else { return None };
        let v = rest.get(..*n as usize)?;
        b = &rest[v.len()..];
        Some((*kind, v))
    })
}

fn four(v: &[u8]) -> u32 {
    v.try_into().map_or(0, u32::from_le_bytes)
}

/// The kind of hardware that `chip` is.
fn variant(chip: u32) -> u8 {
    (chip >> 16 & 0x3F) as u8
}

/// The newer answer. None: its firmware runs already.
fn told(p: &Port, b: &[u8]) -> Result<Option<Loader>, Fault> {
    let (mut top, mut chip, mut image, mut limited, mut sign) = ([0u32; 2], 0u32, 0, 0, 0);
    for (kind, v) in kinds(b) {
        match (kind, v) {
            (0x10, _) => top[0] = four(v),
            (0x11, _) => top[1] = four(v),
            (0x12, _) => chip = four(v),
            (0x1C, [i]) => image = *i,
            (0x2E, [l]) => limited = *l,
            (0x2F, [s]) => sign = *s,
            _ => {}
        }
    }
    let variant = variant(chip);
    p.log(format_args!("bluetooth: Intel, chip {:08x}, image {}, signed {}", chip, image, sign));
    if chip >> 8 & 0xFF != 0x37 || !matches!(image, 1 | 3) || limited != 0 || sign > 1 || !matches!(variant, 0x17..=0x1D) {
        return Err(Fault::Unknown);
    }
    // Two chips, the radio's and the PC's, each with its step.
    let half = |t: u32| (t >> 16 & 0xF00) | (t & 0xF) << 12 | (t >> 4 & 0xFF);
    let file = named(format_args!("ibt-{:04x}-{:04x}", half(top[0]), half(top[1])));
    Ok((image == 1).then_some(Loader { variant, ecdsa: sign == 1, file }))
}

/// Waits for event `what` of its own; false too if it says that it failed.
async fn vendor(p: &Port, what: u8) -> bool {
    match p.until(START_MS, || p.own.get().filter(|o| o.0 == what)).await {
        Some((_, result)) => what != LOADED || result == 0,
        None => false,
    }
}

/// One secure send: over the bulk endpoint, answered as a command.
async fn send(p: &Port, kind: u8, data: &[u8]) -> Result<(), Fault> {
    let [a, b] = SECURE_SEND.to_le_bytes();
    if !p.bulk(&[&[a, b, data.len() as u8 + 1, kind], data]).await {
        return Err(Fault::Silent);
    }
    match p.answer(SECURE_SEND, ANSWER_MS).await.as_deref() {
        Some([0, ..]) => Ok(()),
        Some(_) => Err(Fault::Refused),
        None => Err(Fault::Silent),
    }
}

async fn part(p: &Port, f: &mut File<'_>, kind: u8, at: usize, len: usize) -> Result<(), Fault> {
    let mut b = [0; PIECE];
    f.read(at, &mut b[..len])?;
    send(p, kind, &b[..len]).await
}

/// Sends the signed file, and says where it starts.
async fn secure(p: &Port, mut f: File<'_>, l: &Loader) -> Result<u32, Fault> {
    let len = f.len(MOST)?;
    let mut at = RSA_LEN;
    if l.variant >= 0x17 {
        // Both signatures are there.
        if f.get(at)? != [6] || f.le32(at + 8)? != 0x2_0000 {
            return Err(f.damaged());
        }
        at += ECDSA_LEN;
    } else if f.le32(8)? != 0x1_0000 || l.ecdsa {
        return Err(f.damaged());
    }
    if l.ecdsa {
        part(p, &mut f, HEADER, RSA_LEN, 128).await?;
        part(p, &mut f, KEY, RSA_LEN + 128, 96).await?;
        part(p, &mut f, SIGNATURE, RSA_LEN + 224, 96).await?;
    } else {
        // Four bytes after the key are its exponent.
        for (kind, at) in [(HEADER, 0), (KEY, 128), (KEY, 256), (SIGNATURE, 388), (SIGNATURE, 516)] {
            part(p, &mut f, kind, at, 128).await?;
        }
    }
    // Commands, one after the other: they go in pieces of whole words.
    let (mut boot, mut ready) = (0, 0);
    while at + ready < len {
        let [a, b, n] = f.get(at + ready)?;
        if u16::from_le_bytes([a, b]) == WRITE_BOOT && n >= 4 {
            boot = f.le32(at + ready + 3)?;
        }
        ready += 3 + n as usize;
        while ready >= PIECE || ready > 0 && ready % 4 == 0 {
            let n = ready.min(PIECE);
            part(p, &mut f, DATA, at, n).await?;
            (at, ready) = (at + n, ready - n);
        }
    }
    if ready > 0 {
        return Err(f.damaged());
    }
    p.log(format_args!("bluetooth: Intel, {} bytes sent", len));
    if vendor(p, LOADED).await { Ok(boot) } else { Err(Fault::Refused) }
}

/// Settings: each a length, and that many bytes.
async fn settings(p: &Port, mut f: File<'_>) -> Result<(), Fault> {
    let len = f.len(OUT)?;
    let mut at = 0;
    while at < len {
        let [n] = f.get(at)?;
        let mut b = [0; 256];
        let one = &mut b[..1 + n as usize];
        if one.len() > 255 {
            return Err(f.damaged());
        }
        f.read(at, one)?;
        p.ask(WRITE_DDC, &[one]).await?;
        at += one.len();
    }
    Ok(())
}

/// Commands, each with the events that must answer it.
async fn sequence(p: &Port, mut f: File<'_>) -> Result<(), Fault> {
    p.ask(MANUFACTURER, &[&[1, 0]]).await?;
    let done = commands(p, &mut f).await;
    // Out of that mode: with a reset if there is something new to start, or
    // to get rid of.
    let how = match done {
        Ok(false) => 0,
        Ok(true) => 2,
        Err(_) => 1,
    };
    let out = p.ask(MANUFACTURER, &[&[0, how]]).await;
    done.and(out.map(|_| ()))
}

/// True if there was a patch in it.
async fn commands(p: &Port, f: &mut File<'_>) -> Result<bool, Fault> {
    let len = f.len(MOST)?;
    let (mut at, mut patched) = (0, false);
    while at < len {
        let [kind, a, b, n] = f.get(at)?;
        if kind != 1 {
            return Err(f.damaged());
        }
        let mut data = [0; 255];
        f.read(at + 4, &mut data[..n as usize])?;
        at += 4 + n as usize;
        let opcode = u16::from_le_bytes([a, b]);
        patched |= opcode == PATCH;
        if !p.command(opcode, &[&data[..n as usize]]).await {
            return Err(Fault::Silent);
        }
        while at < len && f.get(at)? == [2] {
            let [_, code, n] = f.get(at)?;
            f.read(at + 3, &mut data[..n as usize])?;
            at += 3 + n as usize;
            let e = p.next(ANSWER_MS).await.ok_or(Fault::Silent)?;
            if e[..2] != [code, n] || e[2..] != data[..n as usize] {
                return Err(Fault::Refused);
            }
        }
    }
    Ok(patched)
}
