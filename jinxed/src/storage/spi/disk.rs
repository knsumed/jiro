//! A disk on a parallel SCSI bus that does as it is told, for the models of
//! the controllers.

use std::collections::VecDeque;
use std::vec;
use std::vec::Vec;

// Phases of the bus.
pub const DATA_OUT: u32 = 0;
pub const DATA_IN: u32 = 1;
pub const COMMAND: u32 = 2;
pub const STATUS_IN: u32 = 3;
pub const TO_DISK: u32 = 6;
pub const FROM_DISK: u32 = 7;

/// What the disk does next on the bus.
#[derive(Clone, Debug)]
pub enum Step {
    /// Takes, or gives, bytes in a phase; none: it leaves the phase as soon
    /// as a move begins.
    Take(u32, usize),
    Give(u32, Vec<u8>),
    /// Lets go of the bus; and comes back, as this target.
    Leave,
    Return(u8),
}
pub use Step::*;

#[derive(Default)]
pub struct Disk {
    pub bus: VecDeque<Step>,
    /// For each command, what the disk will do.
    plans: VecDeque<Vec<Step>>,
    /// What it took, by phase.
    pub taken: Vec<(u32, Vec<u8>)>,
    pub selected: Vec<u8>,
}

impl Disk {
    pub fn new(plans: Vec<Vec<Step>>) -> Disk {
        Disk { plans: plans.into(), ..Disk::default() }
    }

    pub fn select(&mut self, target: u8) {
        self.selected.push(target);
        self.bus = self.plans.pop_front().unwrap_or_default().into();
    }

    pub fn phase(&self) -> Option<u32> {
        match self.bus.front()? {
            Take(p, _) | Give(p, _) => Some(*p),
            _ => None,
        }
    }

    /// Moves a byte, if the disk is in `phase`.
    pub fn moves(&mut self, phase: u32, byte: &mut u8) -> bool {
        if self.phase() != Some(phase) {
            return false;
        }
        // It only seemed to want some.
        if matches!(&self.bus[0], Take(_, 0)) || matches!(&self.bus[0], Give(_, v) if v.is_empty()) {
            self.bus.pop_front();
            return false;
        }
        let over = match &mut self.bus[0] {
            Take(_, n) => {
                if self.taken.last().is_none_or(|t| t.0 != phase) {
                    self.taken.push((phase, vec![]));
                }
                self.taken.last_mut().unwrap().1.push(*byte);
                *n -= 1;
                *n == 0
            }
            Give(_, v) => {
                *byte = v.remove(0);
                v.is_empty()
            }
            _ => unreachable!(),
        };
        if over {
            self.bus.pop_front();
        }
        true
    }

    pub fn sent(&self) -> Vec<u8> {
        self.taken.iter().filter(|t| t.0 == DATA_OUT).flat_map(|t| t.1.clone()).collect()
    }
}

/// The start of every command, and its end.
pub fn plan(cdb: usize, middle: Vec<Step>, status: u8) -> Vec<Step> {
    let mut p = vec![Take(TO_DISK, 1), Take(COMMAND, cdb)];
    p.extend(middle);
    p.extend([Give(STATUS_IN, vec![status]), Give(FROM_DISK, vec![0]), Leave]);
    p
}
