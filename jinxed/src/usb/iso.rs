//! The ring of an isochronous endpoint: as `ring::Ring`, over several pages
//! (a high-speed sound card takes 8000 packets a second, a page holds 255),
//! and it knows which of its transfers are done.

use super::ring::{Trb, LEN, TYPE_LINK};

pub const PAGES: usize = 2;
/// Transfers one page holds: the last TRB is the link to the next page.
const EACH: usize = LEN - 1;
/// Most transfers queued at once.
pub const ROOM: usize = PAGES * EACH - 1;

pub struct IsoRing {
    pages: [u64; PAGES],
    cycle: bool,
    /// Transfers queued and done since the ring was made.
    queued: usize,
    done: usize,
}

impl IsoRing {
    /// # Safety
    /// Each of `pages` is the address of a page of zeros, for the ring alone
    /// as long as it is used.
    pub unsafe fn new(pages: [u64; PAGES]) -> IsoRing {
        for (i, &p) in pages.iter().enumerate() {
            // The last one goes back to the first, and turns the cycle bit.
            let turn = if i == PAGES - 1 { 1 << 1 } else { 0 };
            ((p as *mut Trb).add(EACH)).write_volatile(Trb::new(TYPE_LINK, pages[(i + 1) % PAGES], 0, turn));
        }
        IsoRing { pages, cycle: true, queued: 0, done: 0 }
    }

    /// Transfers queued and not done.
    pub fn waiting(&self) -> usize {
        self.queued - self.done
    }

    /// How many transfers were ever queued: the number of the next one.
    pub fn queued(&self) -> usize {
        self.queued
    }

    pub fn done(&self) -> usize {
        self.done
    }

    fn at(&self, n: usize) -> u64 {
        let i = n % (PAGES * EACH);
        self.pages[i / EACH] + (i % EACH * 16) as u64
    }

    /// Where the next transfer goes, with the cycle bit: `ring::Ring::next`.
    pub fn next(&self) -> u64 {
        self.at(self.queued) | self.cycle as u64
    }

    /// Queues a transfer of one TRB. There must be room (`ROOM`).
    pub fn push(&mut self, mut trb: Trb) {
        trb.control = trb.control & !1 | self.cycle as u32;
        // SAFETY: a TRB of the ring's own pages, which the controller is
        // done with.
        unsafe { (self.at(self.queued) as *mut Trb).write_volatile(trb) };
        self.queued += 1;
        let i = self.queued % (PAGES * EACH);
        if i % EACH == 0 {
            // The link of the page just filled is the controller's now.
            let page = self.pages[(i / EACH + PAGES - 1) % PAGES];
            // SAFETY: as above.
            unsafe {
                let link = (page as *mut Trb).add(EACH);
                let mut l = link.read_volatile();
                l.control = l.control & !1 | self.cycle as u32;
                link.write_volatile(l);
            }
            if i == 0 {
                self.cycle = !self.cycle;
            }
        }
    }

    /// The controller says it is done with the transfer at `trb`, and so
    /// with those before it: its number, if it was waiting.
    pub fn ends(&mut self, trb: u64) -> Option<usize> {
        let page = self.pages.iter().position(|&p| (p..p + (EACH * 16) as u64).contains(&trb))?;
        let i = page * EACH + ((trb - self.pages[page]) / 16) as usize;
        let all = PAGES * EACH;
        let n = self.done + (i + all - self.done % all) % all;
        if n >= self.queued {
            return None;
        }
        self.done = n + 1;
        Some(n)
    }

    /// Nothing queued will be done: the endpoint stopped, or ran out.
    pub fn drop_all(&mut self) {
        self.done = self.queued;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usb::ring::TYPE_ISOCH;

    #[test]
    fn the_controller_follows_it_round_and_round() {
        let mut mem = [vec![Trb::default(); LEN], vec![Trb::default(); LEN]];
        let pages = [mem[0].as_mut_ptr() as u64, mem[1].as_mut_ptr() as u64];
        let mut r = unsafe { IsoRing::new(pages) };
        // What a controller does: goes on while the cycle bit is its own.
        let (mut at, mut cycle) = (pages[0], true);
        let mut said = 0;
        for round in 0..200u64 {
            let n = 1 + (round * 37 % ROOM as u64) as usize;
            assert_eq!(r.next(), at | cycle as u64);
            for k in 0..n {
                r.push(Trb::new(TYPE_ISOCH, round << 16 | k as u64, 0, 0));
            }
            assert_eq!(r.waiting(), n);
            let mut seen = 0;
            loop {
                let t = unsafe { (at as *const Trb).read_volatile() };
                if (t.control & 1 != 0) != cycle {
                    break;
                }
                if t.kind() == TYPE_LINK {
                    cycle ^= t.control & 2 != 0;
                    at = t.param;
                    continue;
                }
                assert_eq!(t.param, round << 16 | seen);
                seen += 1;
                // It says so for some of them only.
                if seen % 7 == 0 || seen == n as u64 {
                    said += if seen % 7 == 0 { 7 } else { seen as usize % 7 };
                    assert_eq!(r.ends(at), Some(said - 1));
                    assert_eq!(r.ends(at), None, "twice");
                }
                at += 16;
            }
            assert_eq!((seen as usize, r.waiting()), (n, 0));
        }
    }

    #[test]
    fn what_a_controller_must_not_say() {
        let mut mem = [vec![Trb::default(); LEN], vec![Trb::default(); LEN]];
        let pages = [mem[0].as_mut_ptr() as u64, mem[1].as_mut_ptr() as u64];
        let mut r = unsafe { IsoRing::new(pages) };
        r.push(Trb::default());
        assert_eq!(r.ends(0), None);
        assert_eq!(r.ends(u64::MAX), None);
        assert_eq!(r.ends(pages[0] + 255 * 16), None, "the link");
        assert_eq!(r.ends(pages[1] + 16), None, "never queued");
        assert_eq!(r.waiting(), 1);
        r.drop_all();
        assert_eq!((r.waiting(), r.ends(pages[0])), (0, None));
        assert_eq!(r.next(), pages[0] + 16 | 1);
    }
}
