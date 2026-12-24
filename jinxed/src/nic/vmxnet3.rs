//! VMware's vmxnet3: the pages jinxed shares with the hypervisor to start the
//! card, and the entries of its rings. An entry is valid when its
//! generation bit is the ring's, which turns over at each lap.

/// Descriptors: to receive, in the second ring (which jinxed leaves empty,
/// as the card wants one), and to send. The card takes multiples of 32.
pub const RX_N: usize = 256;
pub const RX2_N: usize = 32;
pub const RX_DONE_N: usize = RX_N + RX2_N;
pub const TX_N: usize = 64;

/// The page that says all: the driver's part, then a queue to send and one
/// to receive.
const QUEUES: usize = 1024;
const QUEUE: usize = 256;
pub const SHARED: usize = QUEUES + 2 * QUEUE;

/// Frames for this card, for all, and for any group (IPv6).
const RX_MODE: u32 = 1 | 1 << 2 | 1 << 3;

/// Where the rings are.
pub struct Rings {
    pub rx: u64,
    pub rx2: u64,
    pub rx_done: u64,
    pub tx: u64,
    pub tx_done: u64,
}

/// Fills the shared page, which is at `at` for the card.
pub fn shared(b: &mut [u8; SHARED], at: u64, r: &Rings) {
    b.fill(0);
    let mut put = |o: usize, v: &[u8]| b[o..o + v.len()].copy_from_slice(v);
    let queues = at + QUEUES as u64;
    // Its magic number, the driver's version, a 64-bit system that is none
    // it knows, and the first revision of the card and of its registers.
    for (o, v) in [(0, 0xBABE_FEE1), (8, 1), (12, 2), (16, 1), (20, 1), (52, 2 * QUEUE as u32), (56, crate::net::MTU as u32)] {
        put(o, &u32::to_le_bytes(v));
    }
    put(40, &queues.to_le_bytes());
    // One buffer a frame, one queue each way.
    put(60, &[1, 0, 1, 1]);
    // One interrupt, and none wanted.
    put(81, &[1]);
    put(108, &1u32.to_le_bytes());
    put(120, &RX_MODE.to_le_bytes());

    let tx = QUEUES + 16;
    for (o, v) in [(0, r.tx), (16, r.tx_done)] {
        put(tx + o, &v.to_le_bytes());
    }
    for (o, n) in [(40, TX_N), (48, TX_N)] {
        put(tx + o, &(n as u32).to_le_bytes());
    }
    let rx = QUEUES + QUEUE + 16;
    for (o, v) in [(0, r.rx), (8, r.rx2), (16, r.rx_done)] {
        put(rx + o, &v.to_le_bytes());
    }
    for (o, n) in [(40, RX_N), (44, RX2_N), (48, RX_DONE_N)] {
        put(rx + o, &(n as u32).to_le_bytes());
    }
}

/// The third word of a descriptor to receive in a buffer of `len` bytes.
pub fn rx_word(len: usize, gen: bool) -> u32 {
    len as u32 | (gen as u32) << 31
}

/// The third and fourth words of a descriptor that sends `len` bytes, all
/// of a frame, and wants to hear of it.
pub fn tx_words(len: usize, gen: bool) -> (u32, u32) {
    (len as u32 | (gen as u32) << 14, 1 << 12 | 1 << 13)
}

/// Whether the last word of an entry of a "done" ring says it is there.
pub fn done(last: u32, gen: bool) -> bool {
    (last >> 31 != 0) == gen
}

/// The frame an entry of the receive "done" ring tells of: its length, or
/// None for a bad one, a part of one, or one that is not in buffer `next`.
pub fn rx_len(words: [u32; 4], next: usize) -> Option<usize> {
    let (len, whole) = ((words[2] & 0x3FFF) as usize, words[0] >> 14 & 0b11 == 0b11);
    let good = words[2] & 1 << 14 == 0 && whole && (words[0] & 0xFFF) as usize == next;
    (good && len >= 14).then_some(len)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shared_page() {
        let mut b = [0xAA; SHARED];
        shared(&mut b, 0x5000, &Rings { rx: 0x1000, rx2: 0x2000, rx_done: 0x3000, tx: 0x4000, tx_done: 0x6000 });
        let at = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
        assert_eq!((at(0), at(8), at(16), at(20)), (0xBABE_FEE1, 1, 1, 1));
        assert_eq!((at(40), at(52), at(56)), (0x5400, 512, 1500));
        assert_eq!((b[60], b[62], b[63]), (1, 1, 1));
        assert_eq!((b[80], b[81], b[82], at(108), at(120)), (0, 1, 0, 1, 13));
        // The queue to send, then the one to receive.
        assert_eq!((at(1024 + 16), at(1024 + 32), at(1024 + 56), at(1024 + 64)), (0x4000, 0x6000, 64, 64));
        assert_eq!((at(1280 + 16), at(1280 + 24), at(1280 + 32)), (0x1000, 0x2000, 0x3000));
        assert_eq!((at(1280 + 56), at(1280 + 60), at(1280 + 64)), (256, 32, 288));
        assert!(b.iter().all(|&b| b != 0xAA));
    }

    #[test]
    fn entries() {
        assert_eq!(rx_word(2048, true), 0x8000_0800);
        assert_eq!(tx_words(60, true), (0x403C, 0x3000));
        assert_eq!(tx_words(60, false).0, 60);
        assert!(done(1 << 31, true) && done(0, false) && !done(0, true));
        assert_eq!(rx_len([0xC005, 0, 60, 0], 5), Some(60));
        assert_eq!(rx_len([0xC005, 0, 60, 0], 6), None, "another buffer");
        assert_eq!(rx_len([0x8005, 0, 60, 0], 5), None, "its start only");
        assert_eq!(rx_len([0xC005, 0, 1 << 14 | 60, 0], 5), None, "bad");
        assert_eq!(rx_len([0xC005, 0, 0, 0], 5), None);
    }
}
