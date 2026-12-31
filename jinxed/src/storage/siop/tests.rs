use core::cell::RefCell;
use std::collections::VecDeque;
use std::vec;
use std::vec::Vec;

use super::spi::disk::{plan, Disk, Give, Leave, Return, Step, Take};
use super::*;
use crate::storage::scsi::{Outcome, SENSE_LEN};
use crate::storage::spi::MEM_LEN;

const AT: u32 = 0x10_0000;
const BUF: u32 = 0x20_0000;

// SIST0: a selection is done, a disk came back (both without a word), the bus
// was reset.
const DONE: u16 = 0x40;
const RESELECTED: u16 = 0x10;
const WAS_RESET: u16 = 0x02;

/// A controller that runs the program, and its disk.
struct Model {
    regs: [u8; 256],
    mem: Vec<u8>,
    buf: Vec<u8>,
    /// What was read from memory and did not go: at the bus, and before it.
    olf: Option<u8>,
    fifo: VecDeque<u8>,
    disk: Disk,
    resets: usize,
    nobody: bool,
    /// Never says anything.
    mute: bool,
    gone: bool,
    /// Runs one instruction more after a mismatch, as QEMU's does.
    runs_on: bool,
}

#[derive(Clone, Copy)]
struct Wires<'a>(&'a RefCell<Model>, bool);

impl Model {
    fn at(&mut self, a: u32) -> &mut u8 {
        if a >= BUF { &mut self.buf[(a - BUF) as usize] } else { &mut self.mem[(a - AT) as usize] }
    }

    fn word(&mut self, a: u32) -> u32 {
        u32::from_le_bytes(core::array::from_fn(|i| *self.at(a + i as u32)))
    }

    fn put(&mut self, at: u64, v: u32) {
        self.regs[at as usize..][..4].copy_from_slice(&v.to_le_bytes());
    }

    fn say(&mut self, dma: u8, bus: u16) {
        // Its buffer is empty, or not; never to be taken for news.
        self.regs[DSTAT as usize] = dma | 0x80;
        self.note(bus);
        self.regs[ISTAT as usize] = (dma != 0) as u8 | ((bus != 0) as u8) << 1;
    }

    /// Notes what happened on the bus, with what is there already.
    fn note(&mut self, bus: u16) {
        self.regs[SIST0 as usize] |= bus as u8;
        self.regs[SIST0 as usize + 1] |= (bus >> 8) as u8;
    }

    /// Moves what the disk wants of `n` bytes: the bytes that did not.
    fn shift(&mut self, phase: u32, n: u32, at: u32) -> u32 {
        let mut i = 0;
        let out = matches!(phase, DATA_OUT | COMMAND | TO_DISK);
        // What nobody dropped goes first.
        while let Some(mut b) = self.olf.or(self.fifo.front().copied()).filter(|_| out) {
            if !self.disk.moves(phase, &mut b) {
                return n;
            }
            if self.olf.take().is_none() {
                self.fifo.pop_front();
            }
        }
        while i < n {
            let mut b = *self.at(at + i);
            if !self.disk.moves(phase, &mut b) {
                if out {
                    self.olf = Some(b);
                    self.fifo = (i + 1..n.min(i + 20)).map(|i| *self.at(at + i)).collect();
                }
                break;
            }
            *self.at(at + i) = b;
            i += 1;
        }
        n - i
    }

    fn run(&mut self) {
        let mut pc = u32::from_le_bytes(self.regs[DSP as usize..][..4].try_into().unwrap());
        while !self.mute {
            let (a, b) = (self.word(pc), self.word(pc + 4));
            pc += 8;
            self.put(DSP, pc);
            match a >> 24 {
                0x41 => {
                    self.note(DONE);
                    if self.nobody {
                        return self.say(0, NOBODY);
                    }
                    self.disk.select((a >> 16) as u8 & 0xF);
                }
                0x08..=0x0F => {
                    let rest = self.shift(a >> 24 & 7, a & 0xFF_FFFF, b);
                    if rest > 0 {
                        // Counted down as they leave memory; the buffer's
                        // counter as they go to the bus.
                        let at_bus = self.olf.is_some() as u32;
                        let left = rest - at_bus - self.fifo.len() as u32;
                        self.put(DBC, left);
                        self.regs[DFIFO as usize] = (rest - at_bus) as u8 & 0x7F;
                        self.regs[SSTAT0 as usize] = (at_bus as u8) << 5;
                        if self.runs_on {
                            let (a, b) = (self.word(pc), self.word(pc + 4));
                            assert_eq!(a, STOP);
                            self.put(DBC, a & 0xFF_FFFF);
                            self.put(DSP, pc + 8);
                            self.put(DSPS, b);
                            return self.say(SCRIPT_SAID, MISMATCH);
                        }
                        return self.say(0, MISMATCH);
                    }
                }
                0x80 if a == JUMP => pc = b,
                0x98 => {
                    self.put(DSPS, b);
                    return self.say(SCRIPT_SAID, 0);
                }
                0x80..=0x87 => {
                    if self.disk.phase() == Some(a >> 24 & 7) {
                        pc = b;
                    }
                }
                0x48 => match self.disk.bus.pop_front() {
                    None | Some(Leave) => {}
                    _ => return self.say(0, 0x08),
                },
                0x50 => match self.disk.bus.pop_front() {
                    Some(Return(id)) => {
                        self.note(RESELECTED);
                        self.regs[SSID as usize] = 0x80 | id;
                    }
                    _ => return,
                },
                0x58 | 0x60 | 0x7C => {}
                _ => return self.say(1, 0),
            }
        }
    }
}

impl Regs for Wires<'_> {
    fn r8(&self, at: u64) -> u8 {
        let mut m = self.0.borrow_mut();
        match (self.1, at) {
            (true, _) => m.mem[at as usize],
            _ if m.gone => 0xFF,
            // To look at them is to clear them.
            (_, SIST0 | 0x43 | DSTAT) => core::mem::take(&mut m.regs[at as usize]),
            _ => m.regs[at as usize],
        }
    }

    fn w8(&self, at: u64, v: u8) {
        let mut m = self.0.borrow_mut();
        if self.1 {
            m.mem[at as usize] = v;
            return;
        }
        m.regs[at as usize] = if at == CTEST3 { v & !CLEAR_FIFO } else { v };
        if at == CTEST3 && v & CLEAR_FIFO != 0 {
            m.fifo.clear();
        }
        if at == STEST3 && v & CLEAR_BUS_FIFO != 0 {
            m.olf = None;
        }
        if at == SCNTL1 && v & RESET_BUS != 0 {
            m.resets += 1;
            m.say(0, WAS_RESET);
        }
    }

    fn r16(&self, at: u64) -> u16 {
        self.r8(at) as u16 | (self.r8(at + 1) as u16) << 8
    }

    fn w16(&self, _: u64, _: u16) {
        unreachable!()
    }

    fn r32(&self, at: u64) -> u32 {
        self.r16(at) as u32 | (self.r16(at + 2) as u32) << 16
    }

    fn w32(&self, at: u64, v: u32) {
        for (i, b) in v.to_le_bytes().into_iter().enumerate() {
            self.w8(at + i as u64, b);
        }
        if !self.1 && at == DSP {
            let mut m = self.0.borrow_mut();
            m.say(0, 0);
            m.run();
        }
    }

    fn delay(&self, _: u32) {}

    fn until(&self, _: u32, mut done: impl FnMut() -> bool) -> bool {
        (0..10).any(|_| done())
    }
}

fn model(plans: Vec<Vec<Step>>) -> RefCell<Model> {
    RefCell::new(Model {
        regs: [0; 256],
        olf: None,
        fifo: VecDeque::new(),
        mem: vec![0; MEM_LEN as usize],
        buf: (0..4096).map(|i| i as u8).collect(),
        disk: Disk::new(plans),
        resets: 0,
        nobody: false,
        mute: false,
        gone: false,
        runs_on: false,
    })
}

fn siop(m: &RefCell<Model>) -> Siop<Wires<'_>> {
    Siop::new(Wires(m, false), Chip::of((VENDOR, 0x12), 0).unwrap(), Wires(m, true), AT).unwrap()
}

#[test]
fn which_chip() {
    let of = |d, r| Chip::of((VENDOR, d), r);
    assert_eq!(of(1, 0).map(|c| c.targets), Some(8));
    assert_eq!(of(0x12, 0).map(|c| (c.targets, c.divide)), Some((16, 3)));
    assert_eq!(of(0xF, 0).map(|c| c.divide), Some(5));
    assert_eq!(of(0xF, 0x14).map(|c| c.divide), Some(3));
    // MPT, MegaRAID, the 1010.
    for d in [0x30, 0x54, 0x60, 0x14, 0x20] {
        assert_eq!(of(d, 0), None);
    }
    assert_eq!(Chip::of((0x8086, 1), 0), None);
}

#[test]
fn it_reads() {
    let m = model(vec![plan(6, vec![Give(DATA_IN, vec![7; 36])], 0)]);
    let r = siop(&m).command(3, 2, &[0x12, 0, 0, 0, 36, 0], BUF, 36, false);
    assert_eq!(r.unwrap(), (Some(Outcome::Good), 36));
    let m = m.borrow();
    assert_eq!(m.disk.selected, [3]);
    assert_eq!(m.disk.taken, [(TO_DISK, vec![0x82]), (COMMAND, vec![0x12, 0, 0, 0, 36, 0])]);
    assert_eq!(m.buf[..36], [7; 36]);
    assert_eq!(m.buf[36], 36);
}

/// The disk takes a part, says to keep that, leaves, comes back.
#[test]
fn it_writes_in_parts() {
    let middle = vec![
        Take(DATA_OUT, 700),
        Give(FROM_DISK, vec![2, 4]),
        Leave,
        Return(5),
        Give(FROM_DISK, vec![0x80]),
        Take(DATA_OUT, 1348),
    ];
    let m = model(vec![plan(10, middle, 0)]);
    assert_eq!(siop(&m).command(5, 0, &[0x2A; 10], BUF, 2048, true), Ok((Some(Outcome::Good), 2048)));
    assert_eq!(m.borrow().disk.sent(), m.borrow().buf[..2048]);
}

/// What it did not say to keep, it sends again.
#[test]
fn it_goes_back_to_what_was_kept() {
    let middle = vec![
        Give(DATA_IN, vec![1; 10]),
        Give(FROM_DISK, vec![2]),
        Give(DATA_IN, vec![2; 10]),
        Give(FROM_DISK, vec![4]),
        Leave,
        Return(0),
        Give(FROM_DISK, vec![0x80]),
        Give(DATA_IN, vec![3; 5]),
    ];
    let m = model(vec![plan(6, middle, 0)]);
    // Less than was asked for.
    assert_eq!(siop(&m).command(0, 0, &[8; 6], BUF, 100, false), Ok((Some(Outcome::Good), 15)));
    assert_eq!(m.borrow().buf[..15], [1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 3, 3, 3, 3, 3]);
}

#[test]
fn it_asks_what_was_wrong() {
    let mut sense = vec![0x70, 0, 5];
    sense.resize(18, 0);
    let m = model(vec![plan(6, vec![], 2), plan(6, vec![Give(DATA_IN, sense)], 0), plan(6, vec![], 8)]);
    let c = siop(&m);
    assert_eq!(c.command(1, 0, &[0; 6], BUF, 0, false), Ok((Some(Outcome::Refused), 0)));
    assert_eq!(m.borrow().disk.taken.last().unwrap().1, [3, 0, 0, 0, SENSE_LEN as u8, 0]);
    assert_eq!(c.command(1, 0, &[0; 6], BUF, 0, false), Ok((Some(Outcome::Again), 0)));
}

/// The disk ends a write, and a command, before their time.
#[test]
fn it_is_cut_short() {
    let sense = vec![0x70, 0, 0xB, 0, 0, 0, 0, 10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    let short = vec![Take(TO_DISK, 1), Take(COMMAND, 3), Give(STATUS_IN, vec![8]), Give(FROM_DISK, vec![0]), Leave];
    let m = model(vec![plan(10, vec![Take(DATA_OUT, 700)], 2), plan(6, vec![Give(DATA_IN, sense)], 0), short]);
    let c = siop(&m);
    assert_eq!(c.command(1, 0, &[0x2A; 10], BUF, 2048, true), Ok((Some(Outcome::Again), 700)));
    assert_eq!(m.borrow().disk.taken.last().unwrap(), &(COMMAND, vec![3, 0, 0, 0, SENSE_LEN as u8, 0]));
    assert_eq!(c.command(1, 0, &[0; 6], BUF, 0, false), Ok((Some(Outcome::Again), 0)));
    assert_eq!(m.borrow().resets, 1);
}

/// A phase of data without any, as QEMU's disks have: for a command that has
/// none (SYNCHRONIZE CACHE), and one that fails.
#[test]
fn a_mismatch_and_a_word_of_the_program() {
    for runs_on in [false, true] {
        let m = model(vec![
            plan(10, vec![Give(DATA_IN, vec![])], 0),
            plan(10, vec![Take(DATA_OUT, 0)], 8),
            plan(10, vec![Take(DATA_OUT, 0), Take(DATA_OUT, 64)], 0),
        ]);
        m.borrow_mut().runs_on = runs_on;
        let c = siop(&m);
        assert_eq!(c.command(1, 0, &[0x35; 10], BUF, 0, false), Ok((Some(Outcome::Good), 0)));
        assert_eq!(c.command(1, 0, &[0x2A; 10], BUF, 64, true), Ok((Some(Outcome::Again), 0)));
        assert_eq!(m.borrow().resets, 1);
        // Where it goes on from is known, or it does not go on.
        let r = c.command(1, 0, &[0x2A; 10], BUF, 64, true);
        assert_eq!(r, if runs_on { Err(Astray) } else { Ok((Some(Outcome::Good), 64)) });
    }
}

#[test]
fn it_bargains_over_nothing() {
    // SDTR, with a byte that would be "I leave", before the command; the
    // answer: message reject.
    let p = vec![Give(FROM_DISK, vec![1, 3, 1, 4, 8]), Take(TO_DISK, 1)];
    let m = model(vec![plan(6, p, 0)]);
    assert_eq!(siop(&m).command(1, 0, &[0; 6], BUF, 0, false), Ok((Some(Outcome::Good), 0)));
    assert_eq!(m.borrow().disk.taken.last(), Some(&(TO_DISK, vec![7])));
}

#[test]
fn nobody_there() {
    let m = model(vec![]);
    m.borrow_mut().nobody = true;
    let c = siop(&m);
    for (target, lun) in [(0, 0), (7, 0), (16, 0), (1, 8)] {
        assert_eq!(c.command(target, lun, &[0; 6], BUF, 0, false), Ok((None, 0)));
    }
}

#[test]
fn a_disk_that_does_as_it_likes() {
    let bad = [
        // More data than there is room for; data the wrong way; none asked.
        plan(6, vec![Give(DATA_IN, vec![9; 65])], 0),
        plan(6, vec![Take(DATA_OUT, 1)], 0),
        // Another one comes back; one that never does; a message of no sense.
        plan(6, vec![Give(FROM_DISK, vec![4]), Leave, Return(2)], 0),
        vec![Give(FROM_DISK, vec![4]), Leave],
        plan(6, vec![Give(FROM_DISK, vec![0x15])], 0),
        // The command again, once it is on its way (QEMU's, if a read fails).
        plan(6, vec![Give(FROM_DISK, vec![2]), Take(COMMAND, 6)], 0),
        vec![],
    ];
    for p in bad {
        let m = model(vec![p.clone()]);
        let c = siop(&m);
        assert!(c.command(1, 0, &[0; 6], BUF, 64, false).is_err(), "{p:?}");
        assert_eq!(m.borrow().resets, 2, "{p:?}");
        assert_eq!(m.borrow().buf[64], 64);
    }
    // One with no status failed.
    let m = model(vec![vec![Take(TO_DISK, 1), Give(FROM_DISK, vec![0]), Leave]]);
    assert_eq!(siop(&m).command(1, 0, &[0; 6], BUF, 64, false), Ok((Some(Outcome::Failed), 0)));
}

#[test]
fn one_that_stops_answering_is_used_no_more() {
    let m = model(vec![plan(6, vec![], 0)]);
    let c = siop(&m);
    m.borrow_mut().mute = true;
    assert!(c.command(1, 0, &[0; 6], BUF, 0, false).is_err());
    assert_eq!(m.borrow().resets, 2);
    // Not even the reset helped.
    m.borrow_mut().gone = true;
    assert!(c.command(1, 0, &[0; 6], BUF, 0, false).is_err());
    let mut n = m.borrow_mut();
    (n.mute, n.gone, n.resets) = (false, false, 0);
    drop(n);
    assert!(c.command(1, 0, &[0; 6], BUF, 0, false).is_err());
    assert_eq!(m.borrow().resets, 0);
}
