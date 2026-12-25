//! The start stack of a Linux program: argc, the arguments, the
//! environment and the auxiliary vector (what the program learns about
//! itself and the machine), with their strings above.

/// Most arguments, and most environment lines.
pub const MAX_STRINGS: usize = 2048;

pub const AT_NULL: u64 = 0;
pub const AT_PHDR: u64 = 3;
pub const AT_PHENT: u64 = 4;
pub const AT_PHNUM: u64 = 5;
pub const AT_PAGESZ: u64 = 6;
pub const AT_BASE: u64 = 7;
pub const AT_FLAGS: u64 = 8;
pub const AT_ENTRY: u64 = 9;
pub const AT_UID: u64 = 11;
pub const AT_EUID: u64 = 12;
pub const AT_GID: u64 = 13;
pub const AT_EGID: u64 = 14;
pub const AT_HWCAP: u64 = 16;
pub const AT_CLKTCK: u64 = 17;
pub const AT_SECURE: u64 = 23;
pub const AT_RANDOM: u64 = 25;
pub const AT_HWCAP2: u64 = 26;
pub const AT_EXECFN: u64 = 31;
pub const AT_MINSIGSTKSZ: u64 = 51;

/// Bytes that hold the start stack of a program with these, surely (its
/// auxiliary vector has fewer than 32 pairs).
pub fn size(args: &[&[u8]], env: &[&[u8]]) -> u64 {
    args.iter().chain(env).map(|s| s.len() as u64 + 1 + 8).sum::<u64>() + 1024
}

/// Writes the start stack into `out`, which stands for the memory
/// `[top - out.len(), top)`. `aux` gets `AT_RANDOM` (pointing at
/// `random`), `AT_EXECFN` (the first argument) and `AT_NULL` added.
/// Returns the start `rsp` (16-aligned, argc there), or `None` if `out`
/// is too small.
pub fn build(top: u64, args: &[&[u8]], env: &[&[u8]], aux: &[(u64, u64)], random: &[u8; 16], out: &mut [u8]) -> Option<u64> {
    build_sized(top, args, env, aux, random, out, 8)
}

/// `build` with words (pointers, counts, auxiliary values) of `word`
/// bytes: 8, or 4 for an i386 program.
pub fn build_sized(top: u64, args: &[&[u8]], env: &[&[u8]], aux: &[(u64, u64)], random: &[u8; 16], out: &mut [u8], word: u64) -> Option<u64> {
    let bottom = top.checked_sub(out.len() as u64)?;
    let mut at = top;
    // Copies bytes just below `at`; returns their address.
    let mut put = |at: &mut u64, bytes: &[u8], nul: bool| -> Option<u64> {
        let n = bytes.len() as u64 + nul as u64;
        let a = at.checked_sub(n).filter(|a| *a >= bottom)?;
        let i = (a - bottom) as usize;
        out[i..i + bytes.len()].copy_from_slice(bytes);
        if nul {
            out[i + bytes.len()] = 0;
        }
        *at = a;
        Some(a)
    };
    // A word of nothing on top, then the random bytes and the strings.
    at -= 16;
    let random_at = put(&mut at, random, false)?;
    if args.len() > MAX_STRINGS || env.len() > MAX_STRINGS {
        return None;
    }
    // The strings one after another, as Linux lays them out: the
    // arguments from the first, then the environment (Wine's preloader
    // moves them as one block).
    let total = args.iter().chain(env).try_fold(0u64, |t, s| t.checked_add(s.len() as u64 + 1))?;
    let mut next = at.checked_sub(total).filter(|a| *a >= bottom)?;
    at = next;
    let first = next;
    for s in args.iter().chain(env) {
        let i_out = (next - bottom) as usize;
        out[i_out..i_out + s.len()].copy_from_slice(s);
        out[i_out + s.len()] = 0;
        next += s.len() as u64 + 1;
    }
    let execfn = if args.is_empty() { 0 } else { first };

    let words = 1 + args.len() + 1 + env.len() + 1 + 2 * (aux.len() + 3);
    let size = word;
    let rsp = (at.checked_sub(words as u64 * size)?) & !15;
    if rsp < bottom {
        return None;
    }
    let mut w = rsp;
    let mut word = |v: u64| {
        let i = (w - bottom) as usize;
        out[i..i + size as usize].copy_from_slice(&v.to_le_bytes()[..size as usize]);
        w += size;
    };
    word(args.len() as u64);
    next = first;
    for list in [args, env] {
        for s in list {
            word(next);
            next += s.len() as u64 + 1;
        }
        word(0);
    }
    for (k, v) in aux {
        word(*k);
        word(*v);
    }
    word(AT_RANDOM);
    word(random_at);
    word(AT_EXECFN);
    word(execfn);
    word(AT_NULL);
    word(0);
    Some(rsp)
}
