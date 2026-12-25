//! The sound mixer: one stream per program that plays, mixed into what
//! the sound card plays.
//!
//! Programs give 8-bit samples (128 is silence), one channel, 16 000 a
//! second. The card plays 48 000 frames a second, 16-bit, left and right:
//! each sample lasts 3 frames, on both sides, going in a straight line
//! towards the next one (so the change of rate adds no high whistle).
//! Pure code, tested on the host; the driver (`sound.rs`, `ac97.rs` in the jinxed binary) calls `mix`.

pub const MAX_STREAMS: usize = 8;
/// Samples a second from programs.
pub const IN_RATE: usize = 16_000;
/// Frames a second to the card.
pub const OUT_RATE: usize = 48_000;
const STEP: u8 = (OUT_RATE / IN_RATE) as u8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Use {
    Free,
    /// The task with this id plays here.
    Open(u32),
    /// Its task ended: what it queued still plays, then the stream is free.
    Draining,
}

/// Every stream: a ring of samples each (given by the caller, so this
/// needs no allocator), and where it is.
pub struct Streams<'a> {
    rings: [&'a mut [u8]; MAX_STREAMS],
    head: [usize; MAX_STREAMS],
    len: [usize; MAX_STREAMS],
    /// Frames already played of the sample at `head`.
    phase: [u8; MAX_STREAMS],
    used: [Use; MAX_STREAMS],
}

impl<'a> Streams<'a> {
    pub fn new(rings: [&'a mut [u8]; MAX_STREAMS]) -> Streams<'a> {
        Streams {
            rings,
            head: [0; MAX_STREAMS],
            len: [0; MAX_STREAMS],
            phase: [0; MAX_STREAMS],
            used: [Use::Free; MAX_STREAMS],
        }
    }

    /// The stream of task `task`, if it has one.
    pub fn find(&self, task: u32) -> Option<usize> {
        self.used.iter().position(|u| *u == Use::Open(task))
    }

    /// The stream of task `task`, made if needed; `None` if all are taken.
    pub fn open(&mut self, task: u32) -> Option<usize> {
        if let Some(i) = self.find(task) {
            return Some(i);
        }
        let i = self.used.iter().position(|u| *u == Use::Free)?;
        self.used[i] = Use::Open(task);
        self.head[i] = 0;
        self.len[i] = 0;
        self.phase[i] = 0;
        Some(i)
    }

    /// Room left in stream `i`, in samples.
    pub fn space(&self, i: usize) -> usize {
        self.rings[i].len() - self.len[i]
    }

    /// Queues what fits of `data` in stream `i`; returns how many samples.
    pub fn push(&mut self, i: usize, data: &[u8]) -> usize {
        let cap = self.rings[i].len();
        let n = data.len().min(self.space(i));
        for (k, &b) in data[..n].iter().enumerate() {
            self.rings[i][(self.head[i] + self.len[i] + k) % cap] = b;
        }
        self.len[i] += n;
        n
    }

    /// Task `task` ended. `drain`: what it queued still plays (it ended by
    /// itself); else it stops at once (stopped, crashed).
    pub fn close(&mut self, task: u32, drain: bool) {
        if let Some(i) = self.find(task) {
            self.used[i] = if drain && self.len[i] > 0 { Use::Draining } else { Use::Free };
        }
    }

    /// True while some stream has samples to play.
    pub fn playing(&self) -> bool {
        (0..MAX_STREAMS).any(|i| self.used[i] != Use::Free && self.len[i] > 0)
    }

    /// Fills `out` (left, right, left, right…) with the mix of every stream
    /// at `volume` percent.
    pub fn mix(&mut self, out: &mut [i16], volume: u8) {
        let volume = volume.min(100) as i32;
        for frame in out.chunks_exact_mut(2) {
            let mut acc: i32 = 0;
            for i in 0..MAX_STREAMS {
                if self.used[i] == Use::Free || self.len[i] == 0 {
                    continue;
                }
                let cap = self.rings[i].len();
                let now = self.rings[i][self.head[i]] as i32 - 128;
                let next = if self.len[i] > 1 { self.rings[i][(self.head[i] + 1) % cap] as i32 - 128 } else { now };
                acc += (now << 8) + ((next - now) << 8) * self.phase[i] as i32 / STEP as i32;
                self.phase[i] += 1;
                if self.phase[i] == STEP {
                    self.phase[i] = 0;
                    self.head[i] = (self.head[i] + 1) % self.rings[i].len();
                    self.len[i] -= 1;
                    // An empty stream is given back, so a task that played
                    // once and then sleeps does not keep it.
                    if self.len[i] == 0 {
                        self.used[i] = Use::Free;
                    }
                }
            }
            let s = (acc * volume / 100).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
            frame[0] = s;
            frame[1] = s;
        }
    }
}

/// Frames a `Player` holds: a third of a second.
pub const PLAYER_FRAMES: usize = 16_384;

/// A program that plays as the card does: 48 000 frames a second, 16-bit,
/// left and right.
pub struct Player<'a> {
    pub task: u32,
    ring: &'a mut [[i16; 2]],
    head: usize,
    len: usize,
    /// What is queued waits.
    pub held: bool,
}

impl<'a> Player<'a> {
    pub fn new(task: u32, ring: &'a mut [[i16; 2]]) -> Player<'a> {
        Player { task, ring, head: 0, len: 0, held: false }
    }

    /// Queues what fits of `data` (left and right, little-endian): how many
    /// bytes.
    pub fn push(&mut self, data: &[u8]) -> usize {
        let cap = self.ring.len();
        let n = (data.len() / 4).min(cap - self.len);
        for (k, b) in data.chunks_exact(4).take(n).enumerate() {
            self.ring[(self.head + self.len + k) % cap] = [i16::from_le_bytes([b[0], b[1]]), i16::from_le_bytes([b[2], b[3]])];
        }
        self.len += n;
        n * 4
    }

    /// Frames still to play.
    pub fn queued(&self) -> usize {
        self.len
    }

    /// Forgets what is queued.
    pub fn clear(&mut self) {
        self.len = 0;
    }

    /// Adds what it plays to `out`, at `volume` percent.
    pub fn mix(&mut self, out: &mut [i16], volume: u8) {
        if self.held {
            return;
        }
        let n = self.len.min(out.len() / 2);
        for frame in out.chunks_exact_mut(2).take(n) {
            for (o, s) in frame.iter_mut().zip(self.ring[self.head]) {
                *o = (*o as i32 + s as i32 * volume.min(100) as i32 / 100).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
            }
            self.head = (self.head + 1) % self.ring.len();
        }
        self.len -= n;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_player_adds_what_it_queued() {
        let mut ring = [[0i16; 2]; 3];
        let mut p = Player::new(7, &mut ring);
        let bytes = |v: &[i16]| v.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
        assert_eq!(p.push(&bytes(&[100, -100, 200, -200])), 8);
        assert_eq!(p.push(&bytes(&[300, -300, 1, 1])), 4, "only what fits");
        assert_eq!(p.push(&[1, 2, 3]), 0, "no half frames");
        let mut out = [1000, 1000, i16::MAX, i16::MIN];
        p.held = true;
        p.mix(&mut out, 100);
        assert_eq!((out[0], p.queued()), (1000, 3));
        p.held = false;
        p.mix(&mut out, 100);
        assert_eq!(out, [1100, 900, i16::MAX, i16::MIN]);
        // Around the end of the ring, at half the volume, then nothing.
        assert_eq!(p.push(&bytes(&[40, 40])), 4);
        let mut out = [0; 8];
        p.mix(&mut out, 50);
        assert_eq!((out, p.queued()), ([150, -150, 20, 20, 0, 0, 0, 0], 0));
        p.push(&bytes(&[40, 40]));
        p.clear();
        assert_eq!(p.queued(), 0);
    }

    fn streams(size: usize) -> Streams<'static> {
        Streams::new(core::array::from_fn(|_| Box::leak(vec![0u8; size].into_boxed_slice()) as &mut [u8]))
    }

    fn mixed(s: &mut Streams, frames: usize, volume: u8) -> Vec<i16> {
        let mut out = vec![7i16; frames * 2];
        s.mix(&mut out, volume);
        out
    }

    #[test]
    fn silence_when_nothing_plays() {
        let mut s = streams(16);
        assert_eq!(mixed(&mut s, 4, 100), vec![0; 8]);
        assert!(!s.playing());
    }

    #[test]
    fn a_sample_lasts_three_frames_on_both_sides() {
        let mut s = streams(16);
        let i = s.open(5).unwrap();
        assert_eq!(s.push(i, &[129, 127]), 2);
        assert!(s.playing());
        // From +256 towards -256 in three steps, then -256 to the end.
        assert_eq!(mixed(&mut s, 7, 100), vec![256, 256, 86, 86, -85, -85, -256, -256, -256, -256, -256, -256, 0, 0]);
        assert!(!s.playing());
        assert_eq!(s.find(5), None, "given back once empty");
    }

    #[test]
    fn tasks_that_played_once_do_not_keep_every_stream() {
        let mut s = streams(16);
        for task in 0..MAX_STREAMS as u32 {
            let i = s.open(task).unwrap();
            s.push(i, &[128]);
        }
        assert_eq!(s.open(99), None, "all taken while they play");
        mixed(&mut s, 3, 100);
        assert!(s.open(99).is_some(), "free again once played");
    }

    #[test]
    fn the_phase_is_kept_between_calls() {
        let mut s = streams(16);
        let i = s.open(1).unwrap();
        s.push(i, &[130, 126]);
        assert_eq!(mixed(&mut s, 2, 100), vec![512, 512, 171, 171]);
        assert_eq!(mixed(&mut s, 2, 100), vec![-170, -170, -512, -512]);
    }

    #[test]
    fn streams_add_up_and_clamp() {
        let mut s = streams(16);
        let a = s.open(1).unwrap();
        let b = s.open(2).unwrap();
        assert_ne!(a, b);
        s.push(a, &[138]);
        s.push(b, &[133]);
        assert_eq!(mixed(&mut s, 1, 100), vec![15 * 256; 2]);
        let c = s.open(3).unwrap();
        s.push(a, &[255]);
        s.push(b, &[255]);
        s.push(c, &[255]);
        mixed(&mut s, 2, 100); // the end of the first samples
        assert_eq!(mixed(&mut s, 1, 100), vec![i16::MAX; 2]);
    }

    #[test]
    fn volume() {
        let mut s = streams(16);
        let i = s.open(1).unwrap();
        s.push(i, &[228, 228]);
        assert_eq!(mixed(&mut s, 1, 0), vec![0, 0]);
        assert_eq!(mixed(&mut s, 1, 50), vec![50 * 256, 50 * 256]);
        assert_eq!(mixed(&mut s, 1, 200), vec![100 * 256; 2], "more than 100 counts as 100");
    }

    #[test]
    fn a_full_stream_takes_what_fits() {
        let mut s = streams(4);
        let i = s.open(1).unwrap();
        assert_eq!(s.push(i, &[1, 2, 3]), 3);
        assert_eq!(s.space(i), 1);
        assert_eq!(s.push(i, &[4, 5, 6]), 1);
        assert_eq!(s.push(i, &[7]), 0);
        mixed(&mut s, 3, 100);
        assert_eq!(s.space(i), 1);
        assert_eq!(s.push(i, &[8]), 1, "the ring wraps");
    }

    #[test]
    fn an_ended_program_is_heard_to_the_end() {
        let mut s = streams(16);
        let i = s.open(1).unwrap();
        s.push(i, &[200, 200]);
        s.close(1, true);
        assert_eq!(s.find(1), None);
        assert!(s.playing());
        assert_ne!(mixed(&mut s, 6, 100)[10], 0);
        assert!(!s.playing());
        assert_eq!(s.open(2), Some(i), "free again");
    }

    #[test]
    fn a_stopped_program_is_silent_at_once() {
        let mut s = streams(16);
        let i = s.open(1).unwrap();
        s.push(i, &[200; 10]);
        s.close(1, false);
        assert!(!s.playing());
        assert_eq!(mixed(&mut s, 3, 100), vec![0; 6]);
        assert_eq!(s.open(9), Some(i));
        s.close(42, true); // not a stream: nothing happens
    }

    #[test]
    fn at_most_eight() {
        let mut s = streams(4);
        for t in 0..MAX_STREAMS as u32 {
            assert!(s.open(t).is_some());
        }
        assert_eq!(s.open(99), None);
        assert_eq!(s.open(3), s.find(3), "an open one is found again");
    }
}
