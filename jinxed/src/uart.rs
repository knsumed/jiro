//! What waits to go out on a serial port. The port is slow (87 us a
//! character on real hardware): jinxed queues its text and sends a little
//! whenever the port has room, it never waits for it.

/// A 16550's own queue: this many bytes at once when it says it is empty.
pub const FIFO: usize = 16;

pub struct Queue<const N: usize> {
    bytes: [u8; N],
    at: usize,
    len: usize,
}

impl<const N: usize> Queue<N> {
    pub const EMPTY: Queue<N> = Queue { bytes: [0; N], at: 0, len: 0 };

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Queues `b`; dropped if there is no room.
    pub fn push(&mut self, b: u8) {
        if self.len < N {
            self.bytes[(self.at + self.len) % N] = b;
            self.len += 1;
        }
    }

    /// Sends `burst` bytes at a time while the port is `ready`.
    pub fn drain(&mut self, burst: usize, mut ready: impl FnMut() -> bool, mut send: impl FnMut(u8)) {
        while self.len > 0 && ready() {
            for _ in 0..burst.min(self.len) {
                send(self.bytes[self.at]);
                self.at = (self.at + 1) % N;
                self.len -= 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slow_port_gets_the_text_in_order_a_burst_at_a_time() {
        let mut q = Queue::<64>::EMPTY;
        let mut out = Vec::new();
        let text: Vec<u8> = (0..200).collect();
        let mut fed = text.iter();
        for turn in 0..40 {
            fed.by_ref().take(10).for_each(|&b| q.push(b));
            // The port has room once every turn.
            let mut room = true;
            q.drain(FIFO, || core::mem::take(&mut room), |b| out.push(b));
            assert!(out.len() <= (turn + 1) * FIFO);
        }
        assert_eq!(out, text);
        assert!(q.is_empty());
    }

    #[test]
    fn a_stuck_port_costs_nothing_but_the_text() {
        let mut q = Queue::<8>::EMPTY;
        (0..20).for_each(|b| q.push(b));
        q.drain(FIFO, || false, |_| panic!("not ready"));
        assert_eq!(q.len(), 8);
        // Unstuck: what was kept, the oldest first.
        let mut out = Vec::new();
        q.drain(1, || true, |b| out.push(b));
        assert_eq!(out, (0..8).collect::<Vec<u8>>());
    }
}
