//! The sound on its way to headphones: taken from the mixer as time passes,
//! packed as SBC (`sbc`) in the packets A2DP has (4.3.4), with fewer bits
//! when the radio does not keep up. The headphones play at their own pace and
//! follow arcane's: so its clock alone says how much is due.

use super::avdtp::Config;
use super::sbc::{Encoder, FRAMES_MAX, FRAME_MAX};
use crate::mixer::OUT_RATE;
use crate::usb::audio::Resample;

/// Before the sound in each packet: RTP's 12 bytes, and how many frames.
const HEAD: usize = 13;
/// The longest packet.
pub const PACKET: usize = super::l2cap::MTU as usize;
/// Frames of sound in a packet at most: 13 ms.
const TOGETHER: usize = 640;
/// Frames of sound taken from the mixer at once.
const BLOCK: usize = 64;
const FIFO: usize = FRAMES_MAX + BLOCK;
/// How far ahead packets are sent (ms): the timer may be late as much.
const AHEAD_MS: u64 = 40;
/// Behind more than this (ms), jinxed was held up: that time is skipped.
const LOST_MS: u64 = 200;
/// Packets that wait for the radio: with so many the sound gets fewer bits,
/// and with so many it is lost, rather than late from then on.
const SLOW: usize = 5;
const LATE: usize = 8;
/// How long (ms) between two steps down, and before a step up.
const DOWN_MS: u64 = 200;
const UP_MS: u64 = 5_000;
/// Less than this many bits a block sounds bad: only for who wants it.
const WORST: u8 = 15;
/// Nothing was heard for so long (ms): the headphones may rest.
pub const QUIET_MS: u64 = 5_000;

type Mix<'a> = &'a mut dyn FnMut(&mut [i16]);

pub struct Player {
    pub config: Config,
    pub mtu: usize,
    encoder: Encoder,
    resample: Resample,
    fifo: [[i16; 2]; FIFO],
    n: usize,
    /// The time (us) `made` counts from, and frames taken since.
    from: u64,
    made: u64,
    /// The most bits a packet has room for, and those in use.
    high: u8,
    bitpool: u8,
    lowered: u64,
    /// When the radio last had something to catch up with.
    behind: u64,
    /// Frames of silence in a row.
    quiet: u64,
    number: u16,
    stamp: u32,
}

impl Player {
    /// For a channel that takes `mtu` bytes at once. None if no frame fits.
    pub fn new(config: Config, mtu: usize, now: u64) -> Option<Player> {
        let mtu = mtu.min(PACKET);
        let high = (config.low..=config.high).rev().find(|&b| HEAD + config.format.bytes(b) <= mtu)?;
        Some(Player {
            config,
            mtu,
            encoder: Encoder::new(config.format),
            resample: Resample::new(OUT_RATE as u32, config.format.rate),
            fifo: [[0; 2]; FIFO],
            n: 0,
            from: now,
            made: 0,
            high,
            bitpool: high,
            lowered: 0,
            behind: 0,
            quiet: 0,
            number: 0,
            stamp: 0,
        })
    }

    /// Frames there should be at `now` (us), `ahead` ms before their time,
    /// and are not. After a long pause, the time starts anew.
    fn due(&mut self, now: u64, ahead: u64) -> usize {
        // A clock that starts anew: so does the count.
        if now < self.from {
            (self.from, self.made) = (now, 0);
        }
        let rate = self.config.format.rate as u64;
        let ahead = ahead * rate / 1000;
        let gone = (now.saturating_sub(self.from) as u128 * rate as u128 / 1_000_000) as u64;
        let due = (gone + ahead).saturating_sub(self.made);
        if due > LOST_MS * rate / 1000 {
            (self.from, self.made) = (now, 0);
            return ahead as usize;
        }
        due as usize
    }

    /// Sees to it that there is a frame of SBC's worth of sound.
    fn fill(&mut self, mix: Mix) {
        while self.n < self.config.format.frames() {
            let mut block = [0; 2 * BLOCK];
            mix(&mut block);
            self.quiet = if block.iter().any(|&s| s != 0) { 0 } else { self.quiet + BLOCK as u64 };
            for x in block.chunks_exact(2) {
                self.resample.push([x[0], x[1]], |x| {
                    if let Some(place) = self.fifo.get_mut(self.n) {
                        *place = x;
                        self.n += 1;
                    }
                });
            }
        }
    }

    /// The first frame is used.
    fn pass(&mut self) {
        let frames = self.config.format.frames().min(self.n);
        self.fifo.copy_within(frames..self.n, 0);
        self.n -= frames;
        self.made += frames as u64;
        self.stamp = self.stamp.wrapping_add(frames as u32);
    }

    /// While the headphones rest: programs go on, unheard as they are silent.
    /// True once there is something to hear, which is kept for `start`.
    pub fn rest(&mut self, now: u64, mix: Mix) -> bool {
        for _ in 0..self.due(now, 0) / self.config.format.frames() {
            self.fill(mix);
            if self.quiet < self.n as u64 {
                return true;
            }
            self.pass();
        }
        false
    }

    /// The headphones want no sound: what plays is lost. True after a while
    /// of silence: what comes then is new.
    pub fn skip(&mut self, now: u64, mix: Mix) -> bool {
        for _ in 0..self.due(now, 0) / self.config.format.frames() {
            self.fill(mix);
            self.pass();
        }
        self.quiet >= OUT_RATE as u64
    }

    /// The headphones listen from `now` on.
    pub fn start(&mut self, now: u64) {
        (self.from, self.made, self.quiet) = (now, 0, 0);
        (self.number, self.stamp) = (0, 0);
        (self.bitpool, self.lowered, self.behind) = (self.high, 0, 0);
    }

    /// Fewer bits when `waiting` packets have not left, and more again after
    /// a while.
    fn adapt(&mut self, now: u64, waiting: usize) {
        if waiting >= 2 {
            self.behind = now;
        }
        let ms = |since: u64| now.saturating_sub(since) / 1000;
        if waiting >= SLOW && ms(self.lowered) >= DOWN_MS {
            let least = WORST.clamp(self.config.low, self.high);
            self.bitpool = (self.bitpool - self.bitpool / 5).max(least);
            self.lowered = now;
        } else if self.bitpool < self.high && ms(self.behind) >= UP_MS && ms(self.lowered) >= UP_MS {
            self.bitpool = (self.bitpool + 4).min(self.high);
            self.lowered = now;
        }
    }

    /// Sends the packets that are due, `waiting` being there already. False
    /// once nothing was heard for a while.
    pub fn play(&mut self, now: u64, mut waiting: usize, mix: Mix, send: &mut dyn FnMut(&[u8])) -> bool {
        let frames = self.config.format.frames();
        let mut due = self.due(now, AHEAD_MS);
        loop {
            self.adapt(now, waiting);
            let len = self.config.format.bytes(self.bitpool);
            // Four bits say how many.
            let k = ((self.mtu - HEAD) / len).min(TOGETHER / frames).min(15);
            if due < k * frames {
                break;
            }
            due -= k * frames;
            let mut packet = [0; PACKET];
            packet[..2].copy_from_slice(&[0x80, 0x60]);
            packet[2..4].copy_from_slice(&self.number.to_be_bytes());
            packet[4..8].copy_from_slice(&self.stamp.to_be_bytes());
            packet[11] = 1;
            packet[12] = k as u8;
            let mut n = HEAD;
            for _ in 0..k {
                self.fill(mix);
                let mut one = [0; FRAME_MAX];
                let len = self.encoder.frame(&self.fifo[..frames], self.bitpool, &mut one);
                packet[n..n + len].copy_from_slice(&one[..len]);
                n += len;
                self.pass();
            }
            if waiting < LATE {
                send(&packet[..n]);
                self.number = self.number.wrapping_add(1);
                waiting += 1;
            }
        }
        self.quiet * 1000 < QUIET_MS * OUT_RATE as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bt::sbc::tests::Reference as Decoder;
    use crate::bt::sbc::{Format, Mode};

    fn config(rate: u32) -> Config {
        Config { format: Format { rate, mode: Mode::Joint, blocks: 16 }, low: 2, high: if rate == 48_000 { 51 } else { 53 } }
    }

    /// A note, for ever.
    fn note(hz: f64) -> impl FnMut(&mut [i16]) {
        let mut i = 0;
        move |out| {
            for f in out.chunks_exact_mut(2) {
                f.fill(((i as f64 * hz * std::f64::consts::TAU / 48_000.0).sin() * 15_000.0) as i16);
                i += 1;
            }
        }
    }

    /// The sound in packets that follow each other.
    fn heard(packets: &[Vec<u8>]) -> Vec<[f64; 2]> {
        let (mut d, mut out) = (Decoder::new(), vec![]);
        for (i, p) in packets.iter().enumerate() {
            assert_eq!((p[0], p[1], p[2] as usize * 256 + p[3] as usize), (0x80, 0x60, i));
            assert_eq!(u32::from_be_bytes([p[4], p[5], p[6], p[7]]) as usize, out.len());
            let mut b = &p[HEAD..];
            for _ in 0..p[12] {
                let (_, n) = d.frame(b, &mut out);
                b = &b[n..];
            }
            assert!(b.is_empty());
        }
        out
    }

    #[test]
    fn as_much_as_time_passes() {
        for rate in [44_100, 48_000] {
            let mut p = Player::new(config(rate), 672, 0).unwrap();
            let (mut packets, mut mix) = (vec![], note(440.0));
            p.start(5_000_000);
            // Ticks that are late, or missing.
            let mut now = 5_000_000;
            while now < 10_000_000 {
                assert!(p.play(now, 0, &mut mix, &mut |b| packets.push(b.to_vec())));
                now += [10_000, 9_000, 31_000, 10_000][now as usize / 1000 % 4];
            }
            let sound = heard(&packets);
            let want = (now - 5_000_000) as f64 / 1e6 * rate as f64;
            assert!((sound.len() as f64 - want).abs() < rate as f64 * 0.06, "{} of {want}", sound.len());
            // One note without a break: each sample follows from the two before.
            let turn = 2.0 * (440.0 * std::f64::consts::TAU / rate as f64).cos();
            let odd = sound[500..].windows(3).map(|w| (w[2][0] - turn * w[1][0] + w[0][0]).abs()).fold(0.0, f64::max);
            assert!(odd < 400.0, "a click of {odd}");
        }
    }

    #[test]
    fn a_slow_radio_gets_less() {
        let mut p = Player::new(config(48_000), 672, 0).unwrap();
        let mut mix = note(1000.0);
        p.start(0);
        // It takes 25 bytes a ms; the sound has 43 at best.
        let (mut queue, mut room, mut most, mut late) = (std::collections::VecDeque::new(), 0, 0, 0);
        for t in 1..1000 {
            p.play(t * 10_000, queue.len(), &mut mix, &mut |b| queue.push_back(b.len()));
            room += 250;
            while queue.front().is_some_and(|&n| n <= room) {
                room -= queue.pop_front().unwrap();
            }
            room = room.min(700);
            most = most.max(queue.len());
            late = if t > 200 { late.max(queue.len()) } else { 0 };
        }
        assert!(most <= LATE && late < LATE, "{most} {late}");
        assert!((15..40).contains(&p.bitpool), "{}", p.bitpool);
        // And all of it again when it is fast.
        for t in 1000..5000 {
            p.play(t * 10_000, 0, &mut mix, &mut |_| {});
        }
        assert_eq!(p.bitpool, 51);
    }

    #[test]
    fn silence_is_not_sent_for_ever() {
        let mut p = Player::new(config(44_100), 672, 0).unwrap();
        let mut taken = 0;
        let mut silence = |b: &mut [i16]| taken += b.len() / 2;
        assert!((1..500).all(|t| !p.rest(t * 10_000, &mut silence)));
        assert!((239_000..240_500).contains(&taken), "{taken}");
        // The first sound is kept until they listen.
        assert!(p.rest(5_000_000, &mut note(300.0)));
        p.start(5_100_000);
        let mut packets = vec![];
        p.play(5_100_000, 0, &mut |b| b.fill(0), &mut |b| packets.push(b.to_vec()));
        assert!(heard(&packets).iter().any(|s| s[0].abs() > 1000.0));
        let end = (511..2000).find(|t| !p.play(t * 10_000, 0, &mut |b| b.fill(0), &mut |_| {})).unwrap();
        assert!((1000..1015).contains(&end), "{end}");
        // A machine that stood still does not send it all at once.
        let mut n = 0;
        p.play(90_000_000, 0, &mut |b| b.fill(1), &mut |_| n += 1);
        assert!(n <= 3, "{n}");
        assert!(!p.skip(90_000_000, &mut |b| b.fill(1)));
        assert!((9001..9200).any(|t| p.skip(t * 10_000, &mut |b| b.fill(0))));
    }

    #[test]
    fn what_fits() {
        assert!(Player::new(config(48_000), 48, 0).is_none_or(|p| p.high < 20));
        assert!(Player::new(Config { low: 40, ..config(48_000) }, 48, 0).is_none());
        for mtu in [60, 100, 335, 672, 60_000] {
            for blocks in [4, 8, 12, 16] {
                for mode in [Mode::Mono, Mode::Stereo, Mode::Joint] {
                    let c = Config { format: Format { rate: 48_000, mode, blocks }, low: 2, high: 29 };
                    let mut p = Player::new(c, mtu, 0).unwrap();
                    p.play(1000, 0, &mut note(500.0), &mut |b| assert!(b.len() <= mtu.min(672) && (1..16).contains(&b[12])));
                }
            }
        }
    }
}
