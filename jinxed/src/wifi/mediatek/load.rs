//! The program of the chip, from its two files: a patch for what is in the
//! chip's own memory, then the rest. After mt76_connac_mcu.c, as `super`.

use super::*;

pub(super) const DAMAGED: &str = "its program's file is damaged";

const PATCHES: [&str; 3] = [
    "/arcane/system/firmware/WIFI_MT7961_patch_mcu_1a_2_hdr.bin.z",
    "/arcane/system/firmware/WIFI_MT7961_patch_mcu_1_2_hdr.bin.z",
    "/arcane/system/firmware/WIFI_MT7922_patch_mcu_1_1_hdr.bin.z",
];
const PROGRAMS: [&str; 3] = [
    "/arcane/system/firmware/WIFI_RAM_CODE_MT7961_1a.bin.z",
    "/arcane/system/firmware/WIFI_RAM_CODE_MT7961_1.bin.z",
    "/arcane/system/firmware/WIFI_RAM_CODE_MT7922_1.bin.z",
];

pub(super) fn files(model: Model) -> (&'static str, &'static str) {
    let i = match model {
        Model::Mt7920 => 0,
        Model::Mt7921 => 1,
        Model::Mt7922 => 2,
    };
    (PATCHES[i], PROGRAMS[i])
}

const START: Cmd = Cmd::Plain(0x02);
/// No file has more parts; both have less than 10.
const PARTS: u32 = 32;
/// The chip answers after each part.
const ANSWERS: u32 = 1 << 31;

/// Which of the chip's programs the power on left there.
pub(super) const STATE: u32 = 0x7C06_00F0;
pub(super) const RUNS: u32 = 3;

fn be32(b: &[u8], at: usize) -> u32 {
    le32(b, at).swap_bytes()
}

/// The length of a file; without one, that is the fault.
async fn length(b: &Bus, name: &'static str) -> Option<u32> {
    if !b.ask(Op::Length(name)).await {
        return None;
    }
    let (there, len) = {
        let io = b.io.borrow();
        (io.len == 4, le32(&io.b, 0))
    };
    if !there {
        b.lacks.set(Some(name));
        b.fail("its program is not on the disk");
    } else if len == 0 {
        b.fail(DAMAGED);
    }
    b.good().then_some(len)
}

pub(super) async fn load(b: &Bus) -> bool {
    let (patch, program) = files(b.model());
    b.at("its files");
    let (Some(a), Some(z)) = (length(b, patch).await, length(b, program).await) else { return false };
    // On USB the power alone shows there.
    if b.wires == Wires::Pci && b.r(STATE).await & RUNS == RUNS {
        // The reset left it there. The lower bit alone is the power.
        return b.good();
    }
    b.at("the patch");
    if !b.call(PATCH_LOCK, |w| {
        w.w32(1);
    })
    .await
    {
        return false;
    }
    match b.verdict() {
        // It has it.
        1 => {}
        2 => {
            let done = mend(b, patch, a).await;
            if !done || !b.call(PATCH_LOCK, |w| { w.w32(0); }).await || !b.sure(b.verdict() == 3) {
                return false;
            }
        }
        _ => return b.sure(false),
    }
    b.at("its program");
    fill(b, program, z).await && {
        b.at("its program's start");
        b.sure(b.until(STATE, RUNS, RUNS, 1500).await)
    }
}

/// The patch: its numbers are the other way round.
async fn mend(b: &Bus, name: &'static str, len: u32) -> bool {
    let mut h = [0; 96];
    if !b.file(name, 0, &mut h).await {
        return false;
    }
    let n = be32(&h, 44);
    if n == 0 || n > PARTS {
        b.fail(DAMAGED);
        return false;
    }
    for i in 0..n {
        let mut s = [0; 64];
        if !b.file(name, 96 + 64 * i as usize, &mut s).await {
            return false;
        }
        let (kind, from, to, size, lock) = (be32(&s, 0), be32(&s, 4), be32(&s, 12), be32(&s, 16), be32(&s, 20));
        if kind & 0xFFFF != 2 {
            b.fail(DAMAGED);
            return false;
        }
        let how = match lock {
            u32::MAX => ANSWERS,
            _ => match lock >> 24 {
                1 => ANSWERS | 1 | (lock & 3) << 1 | 1 << 3,
                2 => ANSWERS | 1 | 1 << 6 | 1 << 3,
                _ => ANSWERS,
            },
        };
        if !piece(b, name, len, from, to, size, how).await {
            return false;
        }
    }
    b.wait(5000).await;
    b.call(PATCH_DONE, |w| {
        w.put(&[0; 4]);
    })
    .await
}

/// The program: what is where is said at the end of its file.
async fn fill(b: &Bus, name: &'static str, len: u32) -> bool {
    let mut t = [0; 36];
    if len < 36 || !b.file(name, len as usize - 36, &mut t).await {
        b.fail(DAMAGED);
        return false;
    }
    let mut built = [0; 14];
    built.copy_from_slice(&t[17..31]);
    b.built.set(built);
    let n = t[2] as u32;
    let Some(list) = (len - 36).checked_sub(40 * n).filter(|_| n > 0 && n <= PARTS) else {
        b.fail(DAMAGED);
        return false;
    };
    let (mut from, mut start) = (0u32, None);
    for i in 0..n {
        let mut r = [0; 40];
        if !b.file(name, (list + 40 * i) as usize, &mut r).await {
            return false;
        }
        let (to, size, what) = (le32(&r, 16), le32(&r, 20), r[24] as u32);
        // Not for the chip: tables of what countries allow.
        if what & 1 << 6 == 0 {
            if what & 1 << 5 != 0 {
                start = Some(to);
            }
            let how = ANSWERS | if what & 1 != 0 { 1 | 1 << 3 } else { 0 } | (what & 1 << 4) << 2 | what & 6;
            if !piece(b, name, list, from, to, size, how).await {
                return false;
            }
        }
        match from.checked_add(size).filter(|f| *f <= list) {
            Some(f) => from = f,
            None => {
                b.fail(DAMAGED);
                return false;
            }
        }
    }
    b.call(START, |w| {
        w.w32(start.is_some() as u32).w32(start.unwrap_or(0));
    })
    .await
}

/// `size` bytes of the file from `from` on, to the chip's `to`. Nothing after
/// `end` is taken.
async fn piece(b: &Bus, name: &'static str, end: u32, from: u32, to: u32, size: u32, how: u32) -> bool {
    if from.checked_add(size).is_none_or(|e| e > end) || size == 0 {
        b.fail(DAMAGED);
        return false;
    }
    // Those of the patch have a command of their own.
    let cmd = if matches!(to, 0x90_0000 | 0x20_0000) { 0x05 } else { 0x01 };
    if !b.call(Cmd::Plain(cmd), |w| {
        w.w32(to).w32(size).w32(how);
    })
    .await
    {
        return false;
    }
    let mut at = 0;
    while at < size {
        let n = (size - at).min(CHUNK as u32);
        if !b.ask(Op::File(name, from + at)).await {
            return false;
        }
        let got = b.io.borrow().len;
        if got < n as usize {
            b.fail(DAMAGED);
            return false;
        }
        if !b.give(Pipe::Program, n as usize).await {
            return false;
        }
        at += n;
    }
    true
}
