use core::cell::RefCell;
use std::collections::VecDeque;
use std::vec;
use std::vec::Vec;

use super::super::spi::disk::{plan, Disk, Give, Step, Take};
use super::*;
use crate::storage::scsi::{Outcome, SENSE_LEN};
use crate::storage::spi::MEM_LEN;

const AT: u32 = 0x10_0000;
const BUF: u32 = AT + MEM_LEN as u32;

/// Both halves of the controller, and its disk.
struct Model {
    regs: [u8; 0x80],
    mem: Vec<u8>,
    fifo: VecDeque<u8>,
    disk: Disk,
    count: u32,
    /// Where in memory the transfer is.
    at: usize,
    /// A command that waits for the memory half to start.
    waits: Option<u8>,
    resets: usize,
    nobody: bool,
    mute: bool,
    /// Says that all went when it did not, and only its memory half knows.
    fibs: bool,
}

#[derive(Clone, Copy)]
struct Wires<'a>(&'a RefCell<Model>, bool);

impl Model {
    fn say(&mut self, happened: u8, all_went: bool) {
        // Between commands the disk is seen to want what it wants next.
        let phase = self.disk.phase().unwrap_or(0) as u8;
        self.regs[STATUS as usize] = SAID | phase | if all_went { ALL_WENT } else { 0 };
        self.regs[HAPPENED as usize] = happened;
    }

    /// Moves bytes of memory in `phase`: how many.
    fn shift(&mut self, phase: u32) -> usize {
        let mut n = 0;
        // What nobody dropped goes first.
        while let Some(mut b) = self.fifo.front().copied().filter(|_| phase != 1) {
            if !self.disk.moves(phase, &mut b) {
                return 0;
            }
            self.fifo.pop_front();
        }
        while self.count > 0 {
            let mut b = self.mem[self.at];
            if !self.disk.moves(phase, &mut b) {
                break;
            }
            self.mem[self.at] = b;
            self.at += 1;
            n += 1;
            self.count -= 1;
        }
        n
    }

    /// A transfer in `phase` of `n` bytes is over. If it was cut short, the
    /// last of an odd number read is in the FIFO, or the next ones to write.
    fn over(&mut self, phase: u32, n: usize) {
        if phase == 1 && self.count > 0 && n % 2 == 1 {
            self.fifo.push_back(core::mem::replace(&mut self.mem[self.at - 1], 0xEE));
        }
        if phase != 1 && self.fifo.is_empty() {
            let more = self.count.min(16) as usize;
            self.fifo.extend(&self.mem[self.at..self.at + more]);
            self.count -= more as u32;
        }
        self.regs[DMA_LEFT as usize..][..4].copy_from_slice(&self.count.to_le_bytes());
        self.regs[DMA_STATUS as usize] = if self.count == 0 { DMA_DONE as u8 } else { 0 };
        if self.fibs {
            self.count = 0;
        }
        for (r, i) in [(COUNT_LOW, 0), (COUNT_MID, 1), (COUNT_HIGH, 2)] {
            self.regs[r as usize] = self.count.to_le_bytes()[i];
        }
    }

    fn command(&mut self, c: u8) {
        let c = c & !BY_DMA;
        match c {
            SELECT => {
                if self.nobody {
                    return self.say(LET_GO, false);
                }
                let target = self.regs[0x7F];
                self.disk.select(target);
                let told = self.shift(6);
                let took = self.shift(2);
                self.regs[STEP as usize] = match (told, took) {
                    _ if self.count == 0 => 4,
                    (0, _) => 0,
                    (_, 0) => 2,
                    _ => 3,
                };
                self.over(2, took);
                self.say(0x18, self.count == 0);
            }
            MOVE if self.waits.is_some() => {
                let phase = self.disk.phase().unwrap_or(9);
                let n = self.shift(phase);
                self.over(phase, n);
                self.say(0x10, self.count == 0);
            }
            MOVE => {
                let mut b = 0;
                assert!(self.disk.moves(7, &mut b));
                self.fifo.push_back(b);
                self.say(DONE, false);
            }
            FINISH => {
                for phase in [3, 7] {
                    let mut b = 0;
                    if self.disk.moves(phase, &mut b) {
                        self.fifo.push_back(b);
                    }
                }
                self.say(DONE, false);
            }
            ACCEPT if self.disk.phase().is_none() => self.say(LET_GO, false),
            ACCEPT => self.say(0x10, false),
            RESET_BUS => self.resets += 1,
            FLUSH => self.fifo.clear(),
            _ => {}
        }
        self.waits = None;
    }
}

impl Regs for Wires<'_> {
    fn r8(&self, at: u64) -> u8 {
        let mut m = self.0.borrow_mut();
        if self.1 {
            return m.mem[at as usize];
        }
        match at {
            FIFO => m.fifo.pop_front().unwrap_or(0),
            FIFO_COUNT => m.fifo.len() as u8,
            HAPPENED => {
                m.regs[STATUS as usize] &= PHASE;
                m.regs[STEP as usize] = 0;
                core::mem::take(&mut m.regs[HAPPENED as usize])
            }
            _ => m.regs[at as usize],
        }
    }

    fn w8(&self, at: u64, v: u8) {
        let mut m = self.0.borrow_mut();
        if self.1 {
            m.mem[at as usize] = v;
            return;
        }
        match at {
            COMMAND if m.mute && v != RESET_BUS => {}
            COMMAND if v == BY_DMA | NOTHING => {
                m.count = m.regs[COUNT_LOW as usize] as u32 | (m.regs[COUNT_MID as usize] as u32) << 8 | (m.regs[COUNT_HIGH as usize] as u32) << 16;
            }
            COMMAND if v & BY_DMA != 0 => m.waits = Some(v),
            COMMAND => m.command(v),
            SELECT_ID => m.regs[0x7F] = v,
            TIMEOUT | SYNC_OFFSET => {}
            _ => m.regs[at as usize] = v,
        }
    }

    fn r16(&self, _: u64) -> u16 {
        unreachable!()
    }

    fn w16(&self, _: u64, _: u16) {
        unreachable!()
    }

    fn r32(&self, at: u64) -> u32 {
        let m = self.0.borrow();
        let from = if self.1 { &m.mem[..] } else { &m.regs[..] };
        u32::from_le_bytes(from[at as usize..][..4].try_into().unwrap())
    }

    fn w32(&self, at: u64, v: u32) {
        let mut m = self.0.borrow_mut();
        if self.1 {
            m.mem[at as usize..][..4].copy_from_slice(&v.to_le_bytes());
            return;
        }
        m.regs[at as usize..][..4].copy_from_slice(&v.to_le_bytes());
        match (at, v & 3, m.waits) {
            (DMA_COMMAND, DMA_START, Some(c)) => {
                m.at = (u32::from_le_bytes(m.regs[DMA_AT as usize..][..4].try_into().unwrap()) - AT) as usize;
                m.command(c);
            }
            (DMA_COMMAND, DMA_BLAST, _) => m.regs[DMA_STATUS as usize] |= DMA_BLASTED as u8,
            _ => {}
        }
    }

    fn delay(&self, _: u32) {}

    fn until(&self, _: u32, mut done: impl FnMut() -> bool) -> bool {
        (0..10).any(|_| done())
    }
}

fn model(plans: Vec<Vec<Step>>) -> RefCell<Model> {
    let mut mem = vec![0; MEM_LEN as usize];
    mem.extend((0..4096).map(|i| i as u8));
    RefCell::new(Model {
        regs: [0; 0x80],
        mem,
        fifo: VecDeque::new(),
        disk: Disk::new(plans),
        count: 0,
        at: 0,
        waits: None,
        resets: 0,
        nobody: false,
        mute: false,
        fibs: false,
    })
}

fn esp(m: &RefCell<Model>) -> Esp<Wires<'_>, Wires<'_>> {
    Esp::new(Wires(m, false), Wires(m, true), AT).unwrap()
}

fn buf(m: &RefCell<Model>, n: usize) -> Vec<u8> {
    m.borrow().mem[MEM_LEN as usize..][..n].to_vec()
}

#[test]
fn it_reads() {
    let m = model(vec![plan(16, vec![Give(1, vec![7; 36])], 0)]);
    assert_eq!(esp(&m).command(3, 2, &[0x9E; 16], BUF, 36, false), Ok((Some(Outcome::Good), 36)));
    assert_eq!(m.borrow().disk.selected, [3]);
    assert_eq!(m.borrow().disk.taken, [(6, vec![0x82]), (2, vec![0x9E; 16])]);
    assert_eq!(buf(&m, 36), [7; 36]);
}

/// Fewer bytes than there is room for, and the last of them waits in the
/// controller.
#[test]
fn it_reads_less() {
    let m = model(vec![plan(6, vec![Give(1, vec![7; 5])], 0)]);
    assert_eq!(esp(&m).command(0, 0, &[8; 6], BUF, 100, false), Ok((Some(Outcome::Good), 5)));
    assert_eq!(buf(&m, 6), [7, 7, 7, 7, 7, 5]);
}

/// As QEMU's does.
#[test]
fn it_is_told_that_all_went() {
    let m = model(vec![plan(6, vec![Give(1, vec![7; 6])], 0)]);
    m.borrow_mut().fibs = true;
    assert_eq!(esp(&m).command(0, 0, &[8; 6], BUF, 100, false), Ok((Some(Outcome::Good), 6)));
}

#[test]
fn it_writes_in_parts() {
    let m = model(vec![plan(10, vec![Take(0, 1000), Give(7, vec![2]), Take(0, 1048)], 0)]);
    assert_eq!(esp(&m).command(5, 0, &[0x2A; 10], BUF, 2048, true), Ok((Some(Outcome::Good), 2048)));
    assert_eq!(m.borrow().disk.sent(), buf(&m, 2048));
}

#[test]
fn it_asks_what_was_wrong() {
    let mut sense = vec![0x70, 0, 5];
    sense.resize(18, 0);
    let m = model(vec![plan(6, vec![], 2), plan(6, vec![Give(1, sense)], 0)]);
    assert_eq!(esp(&m).command(1, 0, &[0; 6], BUF, 0, false), Ok((Some(Outcome::Refused), 0)));
    assert_eq!(m.borrow().disk.taken.last().unwrap().1, [3, 0, 0, 0, SENSE_LEN as u8, 0]);
}

/// The disk ends a write, and a command, before their time: it is not reset,
/// and is asked what was wrong.
#[test]
fn it_is_cut_short() {
    let sense = vec![0x70, 0, 0xB, 0, 0, 0, 0, 10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    let busy = |took: Vec<Step>| [vec![Take(6, 1)], took, vec![Give(3, vec![8]), Give(7, vec![0])]].concat();
    let m = model(vec![plan(10, vec![Take(0, 1000)], 2), plan(6, vec![Give(1, sense)], 0), busy(vec![]), busy(vec![Take(2, 3)])]);
    let c = esp(&m);
    assert_eq!(c.command(1, 0, &[0x2A; 10], BUF, 2048, true), Ok((Some(Outcome::Again), 1000)));
    assert_eq!(m.borrow().disk.taken.last().unwrap().1, [3, 0, 0, 0, SENSE_LEN as u8, 0]);
    for _ in 0..2 {
        assert_eq!(c.command(1, 0, &[0; 10], BUF, 0, false), Ok((Some(Outcome::Again), 0)));
    }
    assert_eq!(m.borrow().resets, 1);
}

#[test]
fn it_bargains_over_nothing() {
    // SDTR, before the command is taken; the answer: message reject.
    let p = vec![Take(6, 1), Give(7, vec![1, 3, 1, 25, 8]), Take(6, 1), Take(2, 6), Give(3, vec![0]), Give(7, vec![0])];
    let m = model(vec![p]);
    assert_eq!(esp(&m).command(1, 0, &[0; 6], BUF, 0, false), Ok((Some(Outcome::Good), 0)));
    assert_eq!(m.borrow().disk.taken, [(6, vec![0x80, 7]), (2, vec![0; 6])]);
}

#[test]
fn nobody_there() {
    let m = model(vec![]);
    m.borrow_mut().nobody = true;
    let c = esp(&m);
    for (target, lun) in [(0, 0), (7, 0), (8, 0), (1, 8)] {
        assert_eq!(c.command(target, lun, &[0; 6], BUF, 0, false), Ok((None, 0)));
    }
}

#[test]
fn a_disk_that_does_as_it_likes() {
    let bad = [
        // More data than there is room for; data the wrong way.
        plan(6, vec![Give(1, vec![9; 65])], 0),
        plan(6, vec![Take(0, 1)], 0),
        // It leaves though told not to; a message of no sense; no last one.
        plan(6, vec![Give(7, vec![4])], 0),
        plan(6, vec![Give(7, vec![0x15])], 0),
        vec![Take(6, 1), Take(2, 6), Give(3, vec![0])],
    ];
    for p in bad {
        let m = model(vec![p.clone()]);
        assert!(esp(&m).command(1, 0, &[0; 6], BUF, 64, false).is_err(), "{p:?}");
        assert_eq!(m.borrow().resets, 2, "{p:?}");
        assert_eq!(m.borrow().mem[BUF as usize - AT as usize + 64], 64);
    }
}

#[test]
fn one_that_stops_answering_is_reset() {
    let m = model(vec![]);
    let c = esp(&m);
    m.borrow_mut().mute = true;
    assert!(c.command(1, 0, &[0; 6], BUF, 0, false).is_err());
    assert_eq!(m.borrow().resets, 2);
    // Its memory half is told to stop.
    assert_eq!(m.borrow().regs[DMA_COMMAND as usize], 0);
}
