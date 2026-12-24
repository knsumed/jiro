//! A command on a disk that speaks USB Attached SCSI (`jinxed::usb::uas`).

use jinxed::storage::scsi::{self, Outcome, TRIES};
use jinxed::usb::msc;
use jinxed::usb::ring::{self, Ring, Trb};
use jinxed::usb::uas::{self, Said, Uas, COMMAND_LEN, STATUS_LEN, TAG};

use super::{delay, wr, Disk, Pipe, Xhci, CBW_AT, CSW_AT, DATA_PAGES};

/// Where in a disk's page the lists of streams are, one after the other:
/// four each, the fewest there can be, of 16 bytes.
const STREAMS_AT: u64 = 0x400;
const STREAMS_LEN: u64 = 64;

/// The pipes such a disk has besides those of its data.
pub struct Wire {
    u: Uas,
    command: Ring,
    status: Ring,
}

impl Wire {
    pub fn new(u: Uas, command: Ring, status: Ring) -> Wire {
        Wire { u, command, status }
    }

    /// The four pipes, for the controller; what lists their streams is made
    /// in the disk's page `page`.
    pub fn pipes(&self, page: u64, data_in: &Ring, data_out: &Ring) -> [Pipe; 4] {
        let u = &self.u;
        let mut at = page + STREAMS_AT;
        [(u.command, &self.command, false), (u.status, &self.status, true), (u.data_in, data_in, true), (u.data_out, data_out, true)].map(
            |(p, ring, many)| {
                let mut start = ring.phys() | 1;
                let many = many && u.streams;
                if many {
                    // Only the stream numbered `TAG` is used: a ring of its
                    // own (type 1).
                    unsafe { core::ptr::write_volatile((at + 16 * TAG as u64) as *mut u64, start | 1 << 1) };
                    start = at;
                    at += STREAMS_LEN;
                }
                Pipe { dci: p.dci, mps: p.mps, burst: p.burst, start, streams: many }
            },
        )
    }

    /// What wakes pipe `dci` at the doorbell, with its stream.
    fn bell(&self, dci: u32) -> u32 {
        dci | if self.u.streams && dci != self.u.command.dci { (TAG as u32) << 16 } else { 0 }
    }
}

impl Xhci {
    /// SCSI command `cdb` on disk `d`, as `scsi`, asked again if the disk
    /// was not ready for it: the bytes moved.
    pub(super) fn uas(&mut self, d: &mut Disk, cdb: &[u8], data: Option<(bool, u32)>) -> Result<u32, Outcome> {
        for _ in 0..TRIES {
            if d.failed {
                return Err(Outcome::Failed);
            }
            match self.uas_once(d, cdb, data) {
                Some((Outcome::Good, n)) => return Ok(n),
                Some((Outcome::Again, _)) => delay(100),
                Some((o, _)) => return Err(o),
                None => d.failed = true,
            }
        }
        Err(if d.failed { Outcome::Failed } else { Outcome::Again })
    }

    /// One try. None: the disk is lost.
    fn uas_once(&mut self, d: &mut Disk, cdb: &[u8], data: Option<(bool, u32)>) -> Option<(Outcome, u32)> {
        let ms = self.how_long(d, cdb);
        let (into, len) = data.unwrap_or((false, 0));
        let (slot, status, page, bufs) = (d.slot, d.page + CSW_AT, d.page, d.data);
        let w = d.uas.as_mut()?;
        let (pipe, ring) = if into { (w.u.data_in, &mut d.ring_in) } else { (w.u.data_out, &mut d.ring_out) };
        unsafe {
            core::ptr::copy_nonoverlapping(uas::command(cdb).as_ptr(), (page + CBW_AT) as *mut u8, COMMAND_LEN);
            core::ptr::write_bytes(status as *mut u8, 0, STATUS_LEN);
        }
        let db = self.db + 4 * slot as u64;
        // An event at the end, or where the device stopped short.
        let one = |at: u64, len: usize| Trb::new(ring::TYPE_NORMAL, at, len as u32, 1 << 5 | 1 << 2);
        let send = |ring: &mut Ring, bell: u32| {
            let mut sent = [0u64; DATA_PAGES];
            for (at, t) in sent.iter_mut().zip(ring::transfer(&bufs, len, pipe.mps)) {
                *at = ring.push(t);
            }
            wr(db, bell);
            sent
        };
        let mut sent = [0; DATA_PAGES];
        let mut waiting = w.status.push(one(status, STATUS_LEN));
        wr(db, w.bell(w.u.status.dci));
        let mut ready = w.u.streams;
        if ready && len > 0 {
            sent = send(ring, w.bell(pipe.dci));
        }
        let command = w.command.push(one(page + CBW_AT, COMMAND_LEN));
        wr(db, w.bell(w.u.command.dci));
        // The bytes moved, once the data has ended.
        let mut moved = None;
        let mut slow = 0;
        let outcome = loop {
            let t = self.wait(ms, Some(d.root), |t| {
                if t.kind() != ring::TYPE_TRANSFER_EVENT {
                    return false;
                }
                let good = t.code() == 1 || t.code() == 13;
                if let Some(k) = sent.iter().position(|&a| a != 0 && a == t.param).filter(|_| good) {
                    moved = Some(len.min((k as u32 + 1) * ring::PART).saturating_sub(t.status & 0xFF_FFFF));
                    return false;
                }
                // The status ends it, and so does anything that went wrong.
                t.param == waiting || !good && (t.param == command || sent.contains(&t.param))
            });
            slow += self.polls;
            let t = t.filter(|t| t.param == waiting && (t.code() == 1 || t.code() == 13))?;
            let n = STATUS_LEN.saturating_sub(t.status as usize & 0xFF_FFFF);
            // SAFETY: in the disk's own page.
            match uas::said(unsafe { core::slice::from_raw_parts(status as *const u8, n) }) {
                Said::Ready if !ready && len > 0 => {
                    ready = true;
                    waiting = w.status.push(one(status, STATUS_LEN));
                    wr(db, w.bell(w.u.status.dci));
                    sent = send(ring, w.bell(pipe.dci));
                }
                Said::Done(o) => break o,
                _ => return None,
            }
        };
        if ready && len > 0 && moved.is_none() {
            // It did not want all of the data, or any: what waits for it
            // goes.
            let target = slot << 24 | pipe.dci << 16;
            let stream = if w.u.streams { (TAG as u32) << 16 } else { 0 };
            let next = ring.next() | if w.u.streams { 1 << 1 } else { 0 };
            self.command(Trb::new(ring::TYPE_STOP_ENDPOINT, 0, 0, target))?;
            self.command(Trb::new(ring::TYPE_SET_TR_DEQUEUE, next, stream, target))?;
        }
        d.took(slow);
        Some((outcome, moved.unwrap_or(0)))
    }

    /// How long command `cdb` may take on disk `d`, in ms.
    pub(super) fn how_long(&self, d: &Disk, cdb: &[u8]) -> u32 {
        match d.kept {
            false => self.patience(),
            true if [msc::SYNC_CACHE[0], scsi::UNMAP].contains(&cdb[0]) => super::WAIT_SYNC_MS,
            true => super::WAIT_KEPT_MS,
        }
    }
}
