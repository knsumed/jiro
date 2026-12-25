//! Sound as the card plays it: 48 000 frames a second, 16-bit, left and
//! right. The mixer adds the programs that play, at the user's volume.

use crate::sys::{call, Value, FAIL, PLAY};

/// Frames a second.
pub const RATE: u32 = 48_000;
/// Frames one `play` gives at most.
pub const AT_ONCE: usize = 4096;
/// Frames jinxed holds at most: past them, `play` takes none.
pub const QUEUE: usize = 16_384;

/// Queues `frames` (`AT_ONCE` at most): how many were taken, and how many
/// are still to play, those too. It never waits. `anew`: what was queued is
/// forgotten; `held`: all of it waits, until a call that says otherwise.
/// `None` with no sound card.
pub fn play(frames: &[[i16; 2]], held: bool, anew: bool) -> Option<(usize, usize)> {
    let n = frames.len().min(AT_ONCE);
    let mut v = Value::zeroed(n * 4);
    for (b, f) in v.bytes_mut().chunks_exact_mut(4).zip(frames) {
        b[..2].copy_from_slice(&f[0].to_le_bytes());
        b[2..].copy_from_slice(&f[1].to_le_bytes());
    }
    match unsafe { call(PLAY, v.addr(), held as u64 | (anew as u64) << 1, 0) } {
        FAIL => None,
        r => Some(((r as u32 / 4) as usize, (r >> 32) as usize)),
    }
}
