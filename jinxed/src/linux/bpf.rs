//! Seccomp filters: small programs (classic BPF) that say for each system
//! call of a program whether it may be made. A browser gives them to jinxed
//! for its helpers, and they come from the program: every one is checked
//! before it is kept (jumps go forward and stay inside, memory slots exist,
//! it ends with an answer), so it always ends and touches nothing else.

use super::abi::{EFAULT, EINVAL};

/// Bytes of an instruction (`struct sock_filter`), and most of them in a
/// filter.
pub const INSN: usize = 8;
pub const MAX: usize = 4096;
/// `struct seccomp_data`: the call's number, the architecture, where it was
/// made and its arguments.
pub const DATA: usize = 64;

pub const ARCH_X86_64: u32 = 0xC000_003E;
pub const ARCH_I386: u32 = 0x4000_0003;

pub const KILL_PROCESS: u32 = 0x8000_0000;
pub const KILL_THREAD: u32 = 0;
pub const TRAP: u32 = 0x0003_0000;
pub const ERRNO: u32 = 0x0005_0000;
pub const TRACE: u32 = 0x7ff0_0000;
pub const LOG: u32 = 0x7ffc_0000;
pub const ALLOW: u32 = 0x7fff_0000;
/// What a filter's answer asks for, and the number that comes with it.
pub const ACTION: u32 = 0xffff_0000;
pub const VALUE: u32 = 0xffff;

const SLOTS: usize = 16;

// Classes, and what is loaded from where.
const LD: u16 = 0;
const LDX: u16 = 1;
const ST: u16 = 2;
const STX: u16 = 3;
const ALU: u16 = 4;
const JMP: u16 = 5;
const RET: u16 = 6;
const MISC: u16 = 7;
const LD_ABS: u16 = 0x20;
const LD_MEM: u16 = 0x60;
const LD_LEN: u16 = 0x80;
const X: u16 = 8;
const DIV: u16 = 0x30;
const LSH: u16 = 0x60;
const RSH: u16 = 0x70;
const NEG: u16 = 0x80;

#[derive(Clone, Copy)]
struct Insn {
    code: u16,
    jt: usize,
    jf: usize,
    k: u32,
}

fn insn(prog: &[u8], i: usize) -> Option<Insn> {
    let b = prog.get(i * INSN..(i + 1) * INSN)?;
    Some(Insn { code: u16::from_le_bytes([b[0], b[1]]), jt: b[2] as usize, jf: b[3] as usize, k: u32::from_le_bytes([b[4], b[5], b[6], b[7]]) })
}

/// May `prog` be kept as a filter?
pub fn check(prog: &[u8]) -> Result<(), i64> {
    let n = prog.len() / INSN;
    if n == 0 || n > MAX || prog.len() % INSN != 0 {
        return Err(-EINVAL);
    }
    for i in 0..n {
        let Insn { code, jt, jf, k } = insn(prog, i).ok_or(-EFAULT)?;
        let inside = |by: usize| i + 1 + by < n;
        let fine = match code & 7 {
            // Only whole words of what tells of the call.
            LD if code == LD | LD_ABS => k % 4 == 0 && (k as usize) < DATA,
            LD | LDX if code & !7 == 0 || code & !7 == LD_LEN => true,
            LD | LDX if code & !7 == LD_MEM => (k as usize) < SLOTS,
            ST | STX if code & !7 == 0 => (k as usize) < SLOTS,
            ALU => match code & 0xf0 {
                NEG => code & !7 == NEG,
                DIV if code & X == 0 => k != 0,
                LSH | RSH if code & X == 0 => k < 32,
                0..=0x70 | 0xa0 => code & 0xff00 == 0,
                _ => false,
            },
            JMP => match code & !7 {
                0 => usize::try_from(k).is_ok_and(|k| k < n && inside(k)),
                0x10 | 0x18 | 0x20 | 0x28 | 0x30 | 0x38 | 0x40 | 0x48 => inside(jt) && inside(jf),
                _ => false,
            },
            RET => matches!(code & !7, 0 | 0x10),
            MISC => matches!(code & !7, 0 | 0x80),
            _ => false,
        };
        if !fine {
            return Err(-EINVAL);
        }
    }
    // It must not run past its end.
    match insn(prog, n - 1) {
        Some(last) if last.code & 7 == RET => Ok(()),
        _ => Err(-EINVAL),
    }
}

/// What `prog` (that `check` let through) answers for `data`.
pub fn run(prog: &[u8], data: &[u8; DATA]) -> u32 {
    let (mut a, mut x) = (0u32, 0u32);
    let mut mem = [0u32; SLOTS];
    let mut at = 0;
    // A jump only goes forward: each instruction runs once at most.
    while let Some(Insn { code, jt, jf, k }) = insn(prog, at) {
        at += 1;
        let by = if code & X != 0 { x } else { k };
        match code & 7 {
            LD | LDX => {
                let v = match code & !7 {
                    0 => k,
                    LD_ABS => data.get(k as usize..k as usize + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])),
                    LD_MEM => mem[k as usize % SLOTS],
                    _ => DATA as u32,
                };
                if code & 7 == LD { a = v } else { x = v }
            }
            ST => mem[k as usize % SLOTS] = a,
            STX => mem[k as usize % SLOTS] = x,
            ALU => {
                a = match code & 0xf0 {
                    0 => a.wrapping_add(by),
                    0x10 => a.wrapping_sub(by),
                    0x20 => a.wrapping_mul(by),
                    // Divided by 0: the program ends, as on Linux.
                    DIV => match a.checked_div(by) {
                        Some(q) => q,
                        None => return KILL_THREAD,
                    },
                    0x40 => a | by,
                    0x50 => a & by,
                    LSH => a.wrapping_shl(by),
                    RSH => a.wrapping_shr(by),
                    NEG => a.wrapping_neg(),
                    _ => a ^ by,
                }
            }
            JMP => {
                let yes = match code & 0xf0 {
                    0 => {
                        at += k as usize;
                        continue;
                    }
                    0x10 => a == by,
                    0x20 => a > by,
                    0x30 => a >= by,
                    _ => a & by != 0,
                };
                at += if yes { jt } else { jf };
            }
            RET => return if code & 0x10 != 0 { a } else { k },
            _ if code & 0x80 != 0 => a = x,
            _ => x = a,
        }
    }
    KILL_PROCESS
}

/// Of two filters' answers, the one that lets less through (`a`, the newer
/// one's, if they ask for the same).
pub fn stricter(a: u32, b: u32) -> u32 {
    if ((b & ACTION) as i32) < (a & ACTION) as i32 { b } else { a }
}

/// Does jinxed do what `action` asks for?
pub fn known(action: u32) -> bool {
    matches!(action, KILL_PROCESS | KILL_THREAD | TRAP | ERRNO | TRACE | LOG | ALLOW)
}

/// `struct seccomp_data` of call `n`.
pub fn data(n: u32, arch: u32, ip: u64, args: &[u64; 6]) -> [u8; DATA] {
    let mut d = [0; DATA];
    d[..4].copy_from_slice(&n.to_le_bytes());
    d[4..8].copy_from_slice(&arch.to_le_bytes());
    d[8..16].copy_from_slice(&ip.to_le_bytes());
    for (b, a) in d[16..].chunks_exact_mut(8).zip(args) {
        b.copy_from_slice(&a.to_le_bytes());
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prog(insns: &[(u16, u8, u8, u32)]) -> std::vec::Vec<u8> {
        insns.iter().flat_map(|&(c, t, f, k)| {
            let (c, k) = (c.to_le_bytes(), k.to_le_bytes());
            [c[0], c[1], t, f, k[0], k[1], k[2], k[3]]
        }).collect()
    }

    fn call(n: u32) -> [u8; DATA] {
        data(n, ARCH_X86_64, 0x40_0000, &[1, 0x1_0000_0002, 3, 4, 5, 6])
    }

    #[test]
    fn a_filter_as_browsers_write_them() {
        let p = prog(&[
            (0x20, 0, 0, 4),                   // the architecture
            (0x15, 1, 0, ARCH_X86_64),
            (0x06, 0, 0, KILL_PROCESS),
            (0x20, 0, 0, 0),                   // the number
            (0x15, 0, 1, 39),
            (0x06, 0, 0, ERRNO | 1),
            (0x35, 0, 1, 400),
            (0x06, 0, 0, TRAP),
            (0x20, 0, 0, 24),                  // the second argument, its low half
            (0x54, 0, 0, 2),
            (0x15, 0, 1, 2),
            (0x06, 0, 0, ALLOW),
            (0x06, 0, 0, KILL_THREAD),
        ]);
        check(&p).unwrap();
        assert_eq!(run(&p, &call(39)), ERRNO | 1);
        assert_eq!(run(&p, &call(401)), TRAP);
        assert_eq!(run(&p, &call(1)), ALLOW);
        assert_eq!(run(&p, &data(1, ARCH_I386, 0, &[0; 6])), KILL_PROCESS);
        assert_eq!(run(&p, &data(1, ARCH_X86_64, 0, &[0; 6])), KILL_THREAD);
    }

    #[test]
    fn it_counts() {
        // ((7 + 5) * 3 - 6) / 4 = 7; stored, taken back, negated.
        let p = prog(&[
            (0x00, 0, 0, 7), (0x04, 0, 0, 5), (0x24, 0, 0, 3), (0x14, 0, 0, 6), (0x34, 0, 0, 4),
            (0x02, 0, 0, 15), (0x61, 0, 0, 15), (0x00, 0, 0, 1), (0x6c, 0, 0, 0), (0x84, 0, 0, 0), (0x16, 0, 0, 0),
        ]);
        check(&p).unwrap();
        assert_eq!(run(&p, &call(0)), 128u32.wrapping_neg());
        let zero = prog(&[(0x00, 0, 0, 7), (0x3c, 0, 0, 0), (0x06, 0, 0, ALLOW)]);
        check(&zero).unwrap();
        assert_eq!(run(&zero, &call(0)), KILL_THREAD, "divided by X, which is 0");
        let len = prog(&[(0x80, 0, 0, 0), (0x16, 0, 0, 0)]);
        assert_eq!(run(&len, &call(0)), 64);
    }

    #[test]
    fn hostile_filters_are_refused() {
        const END: (u16, u8, u8, u32) = (0x06, 0, 0, ALLOW);
        for (why, p) in [
            ("nothing", prog(&[])),
            ("no answer", prog(&[(0x20, 0, 0, 0)])),
            ("past the data", prog(&[(0x20, 0, 0, 64), END])),
            ("between words", prog(&[(0x20, 0, 0, 2), END])),
            ("far past it", prog(&[(0x20, 0, 0, u32::MAX - 3), END])),
            ("half a word", prog(&[(0x28, 0, 0, 0), END])),
            ("a jump out", prog(&[(0x05, 0, 0, 1), END])),
            ("a jump back", prog(&[(0x05, 0, 0, u32::MAX), END])),
            ("a branch out", prog(&[(0x15, 0, 1, 0), END])),
            ("no such slot", prog(&[(0x02, 0, 0, 16), END])),
            ("read from none", prog(&[(0x60, 0, 0, 16), END])),
            ("divide by 0", prog(&[(0x34, 0, 0, 0), END])),
            ("shift too far", prog(&[(0x64, 0, 0, 32), END])),
            ("no such code", prog(&[(0xffff, 0, 0, 0), END])),
            ("modulo, which seccomp has not", prog(&[(0x94, 0, 0, 3), END])),
            ("too long", prog(&[END; MAX + 1])),
            ("cut", prog(&[END])[..7].to_vec()),
        ] {
            assert_eq!(check(&p), Err(-EINVAL), "{why}");
        }
        check(&prog(&[END; MAX])).unwrap();
    }

    #[test]
    fn every_program_let_through_ends() {
        // Random programs: those that pass run to an answer.
        let mut seed = 0x1234_5678_9abc_def1u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let mut passed = 0;
        for _ in 0..200_000 {
            let mut p: std::vec::Vec<_> = (0..next() % 6).map(|_| {
                let r = next();
                (r as u16 & 0xff, (r >> 16) as u8 & 3, (r >> 24) as u8 & 3, (r >> 32) as u32 & 31)
            }).collect();
            p.push((0x16, 0, 0, 0));
            let p = prog(&p);
            if check(&p).is_ok() {
                passed += 1;
                run(&p, &call(next() as u32));
            }
        }
        assert!(passed > 100, "{passed}");
    }

    #[test]
    fn the_strictest_answer_counts() {
        assert_eq!(stricter(ALLOW, ERRNO | 5), ERRNO | 5);
        assert_eq!(stricter(ERRNO | 1, ERRNO | 5), ERRNO | 1);
        assert_eq!(stricter(KILL_THREAD, KILL_PROCESS), KILL_PROCESS);
        assert_eq!(stricter(TRAP, KILL_THREAD), KILL_THREAD);
    }
}
