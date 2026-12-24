//! USB Attached SCSI, how fast USB disks speak: commands, status and data
//! each have a pipe of their own. At USB 3 speeds the pipes have streams (the
//! device moves a command's data when it likes, on the stream numbered as
//! the command); at USB 2 the device says when it is ready for the data.
//! jinxed sends one command at a time, always numbered `TAG`.

use super::hub::{HIGH, SUPER};
use crate::storage::scsi::{self, Outcome, SENSE_LEN};

pub const TAG: u16 = 1;
pub const COMMAND_LEN: usize = 32;
/// The longest thing the status pipe says: a status with its sense data.
pub const STATUS_LEN: usize = 16 + SENSE_LEN;

/// A pipe: its device context index, packet size, and how many packets it
/// takes in a row.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pipe {
    pub dci: u32,
    pub mps: u32,
    pub burst: u32,
}

/// How a disk is spoken to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Uas {
    pub interface: u8,
    /// The setting of the interface that has these pipes.
    pub setting: u8,
    pub command: Pipe,
    pub status: Pipe,
    pub data_in: Pipe,
    pub data_out: Pipe,
    pub streams: bool,
}

/// The first UAS interface in the configuration descriptor `desc` with all
/// its pipes, for a device at `speed`, behind a controller that has streams
/// or not.
pub fn find(desc: &[u8], speed: u32, streams: bool) -> Option<Uas> {
    if speed < HIGH || desc.len() < 9 || desc[1] != 2 {
        return None;
    }
    let total = (desc[2] as usize | (desc[3] as usize) << 8).min(desc.len());
    let mut at = 0;
    let mut u: Option<Uas> = None;
    // The endpoint the descriptors after it tell more of, whether it has
    // streams, and which pipes were found.
    let (mut pipe, mut many) = (Pipe::default(), false);
    let mut found = 0;
    while at + 2 <= total {
        let len = desc[at] as usize;
        if len < 2 || at + len > total {
            break;
        }
        let d = &desc[at..at + len];
        match (d[1], u.as_mut()) {
            (4, _) if len >= 9 => {
                let mine = (d[5], d[6], d[7]) == (8, 6, 0x62);
                u = mine.then(|| Uas { interface: d[2], setting: d[3], streams: speed >= SUPER, ..Uas::default() });
                found = 0;
            }
            (5, Some(_)) if len >= 7 => {
                let (addr, kind) = (d[2] as u32, d[3] & 3);
                let mps = (d[4] as u32 | (d[5] as u32) << 8) & 0x7FF;
                let dci = (addr & 0xF) * 2 + (addr >> 7);
                // Bulk, and never endpoint 0.
                pipe = Pipe { dci: if kind == 2 && dci > 1 { dci } else { 0 }, mps, burst: 0 };
                many = false;
            }
            (0x30, Some(_)) if len >= 6 => {
                pipe.burst = d[2].min(15) as u32;
                many = d[3] & 0x1F > 0;
            }
            (0x24, Some(u)) if len >= 4 && pipe.dci != 0 => {
                let into = pipe.dci & 1 == 1;
                let (which, wants) = match (d[2], into) {
                    (1, false) => (&mut u.command, false),
                    (2, true) => (&mut u.status, true),
                    (3, true) => (&mut u.data_in, true),
                    (4, false) => (&mut u.data_out, true),
                    _ => return None,
                };
                *which = pipe;
                found |= 1 << d[2];
                if u.streams && wants && !(many && streams) {
                    return None;
                }
                if found == 0b11110 {
                    let p = [u.command.dci, u.status.dci, u.data_in.dci, u.data_out.dci];
                    let apart = (0..4).all(|i| !p[..i].contains(&p[i]));
                    return apart.then_some(*u);
                }
            }
            _ => {}
        }
        at += len;
    }
    None
}

/// The wrapper of command `cdb`.
pub fn command(cdb: &[u8]) -> [u8; COMMAND_LEN] {
    let mut b = [0u8; COMMAND_LEN];
    b[0] = 1;
    b[2..4].copy_from_slice(&TAG.to_be_bytes());
    let n = cdb.len().min(16);
    b[16..16 + n].copy_from_slice(&cdb[..n]);
    b
}

/// What the status pipe says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Said {
    /// It waits to send, or take, the data (without streams).
    Ready,
    Done(Outcome),
    /// Nothing about the command: the device is lost.
    Nonsense,
}

pub fn said(b: &[u8]) -> Said {
    if b.len() < 4 || u16::from_be_bytes([b[2], b[3]]) != TAG {
        return Said::Nonsense;
    }
    match b[0] {
        3 if b.len() >= 16 => {
            let n = u16::from_be_bytes([b[14], b[15]]) as usize;
            let sense = &b[16..];
            Said::Done(scsi::outcome(b[6], &sense[..n.min(sense.len())]))
        }
        // It did not like the wrapper.
        4 => Said::Done(Outcome::Failed),
        6 | 7 => Said::Ready,
        _ => Said::Nonsense,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A disk's descriptors: the old way in setting 0, UAS in setting 1.
    fn descriptors(streams: u8) -> Vec<u8> {
        let mut d = vec![9, 2, 0, 0, 1, 1, 0, 0xC0, 0];
        d.extend([9, 4, 0, 0, 2, 8, 6, 0x50, 0]);
        for ep in [0x81, 0x02] {
            d.extend([7, 5, ep, 2, 0, 4, 0, 6, 0x30, 15, 0, 0, 0]);
        }
        d.extend([9, 4, 0, 1, 4, 8, 6, 0x62, 0]);
        for (id, ep) in [(1, 0x04), (2, 0x83), (3, 0x81), (4, 0x02)] {
            d.extend([7, 5, ep, 2, 0, 4, 0, 6, 0x30, 15, if id == 1 { 0 } else { streams }, 0, 0, 4, 0x24, id, 0]);
        }
        d[2] = d.len() as u8;
        d
    }

    #[test]
    fn the_pipes_are_found_past_the_old_way() {
        let d = descriptors(5);
        let u = find(&d, SUPER, true).unwrap();
        assert_eq!((u.interface, u.setting, u.streams), (0, 1, true));
        assert_eq!([u.command.dci, u.status.dci, u.data_in.dci, u.data_out.dci], [8, 7, 3, 4]);
        assert_eq!((u.data_in.mps, u.data_in.burst), (1024, 15));
        assert!(!find(&d, HIGH, false).unwrap().streams, "USB 2 has none");
        assert_eq!(find(&d, SUPER, false), None, "the controller has no streams");
        assert_eq!(find(&descriptors(0), SUPER, true), None, "the disk has none");
        assert_eq!(find(&d, super::super::hub::FULL, true), None);
    }

    #[test]
    fn descriptors_that_lie() {
        let d = descriptors(5);
        for n in 0..d.len() {
            assert_eq!(find(&d[..n], SUPER, true), None, "cut at {n}");
        }
        for i in 0..d.len() {
            for v in [0, 1, 0x7F, 0xFF] {
                let mut d = d.clone();
                d[i] = v;
                if let Some(u) = find(&d, SUPER, true) {
                    let p = [u.command.dci, u.status.dci, u.data_in.dci, u.data_out.dci];
                    assert!(p.iter().all(|p| (2..32).contains(p)));
                }
            }
        }
    }

    #[test]
    fn what_it_says() {
        let c = command(&[0x28, 0, 0, 0, 0, 5, 0, 0, 1, 0]);
        assert_eq!((c[0], c[3], c[16], c[21], c[24]), (1, 1, 0x28, 5, 1));
        let mut s = vec![3, 0, 0, 1, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 18];
        s.extend([0x70, 0, 6, 0, 0, 0, 0, 10, 0, 0, 0, 0, 0x29, 0, 0, 0, 0, 0]);
        assert_eq!(said(&s), Said::Done(Outcome::Again));
        s[18] = 3;
        assert_eq!(said(&s), Said::Done(Outcome::Failed));
        (s[14], s[15]) = (0xFF, 0xFF);
        assert_eq!(said(&s), Said::Done(Outcome::Failed), "more sense than there is");
        s[3] = 2;
        assert_eq!(said(&s), Said::Nonsense);
        assert_eq!(said(&[6, 0, 0, 1]), Said::Ready);
        assert_eq!(said(&[3, 0, 0, 1, 0, 0, 0]), Said::Nonsense);
        assert_eq!(said(&[]), Said::Nonsense);
    }
}
