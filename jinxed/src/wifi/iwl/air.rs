//! The card at work: where it listens, the access point it is with, and the
//! frames.

use super::file::Image;
use super::*;

const ADD: u32 = 1;
const CHANGE: u32 = 2;
const REMOVE: u32 = 3;

/// The queue of the frames has this name for the card: it takes those of
/// every kind.
const ALL_KINDS: u8 = 15;

/// How long the card stays on the access point's channel for its answers, in
/// 1024 microseconds.
const STAY: u32 = 900;

/// The size of a scan's text.
pub(super) const SCAN_LEN: usize = 1940;

fn index(channel: u8) -> Option<usize> {
    CHANNELS.iter().position(|c| *c == channel)
}

impl<H: Host> Card<H> {
    fn has(&self, channel: u8) -> bool {
        index(channel).is_some_and(|i| self.channels.get().0 >> i & 1 != 0)
    }

    /// Does what `tune` asks for, for good.
    pub(super) async fn work(&self, image: &Image) -> Did {
        let mut renewed = 0;
        loop {
            self.check()?;
            if self.head.get() != self.tail.get() && self.now.get() > self.since.get() + 10_000 {
                self.fail("frames do not go out");
            }
            let left = self.left.replace(false);
            let goal = self.goal.get();
            if let Some(j) = self.joined.get() {
                // The same access point, but for one that starts over.
                let same = goal.and_then(|g| g.peer).is_some_and(|p| p.bssid == j.peer.bssid && (p == j.peer || j.peer.aid == 0));
                if left || goal.is_some() && !same {
                    self.forget().await?;
                    continue;
                }
                if j.settled && self.old() != 0 && self.pace.get().0 != self.paced.get() {
                    self.speeds(&j).await?;
                }
                if j.settled {
                    self.lanes().await?;
                    if self.quiet.get().1 >= 20 && self.nothing_came(&j, 5000) {
                        self.deaf.set(Some(j.peer.bssid));
                        self.fail("nothing comes on a wide channel");
                    }
                }
                // The old ones may take a while to begin.
                let wait = if self.old() == 0 { 200 } else { 1000 };
                if j.peer.aid == 0 && !self.guarded.get() && self.now.get() > renewed + wait {
                    renewed = self.now.get();
                    self.guard(ADD, &j.peer).await?;
                }
            }
            let Some(goal) = goal.filter(|g| self.have.get() != Some(*g)) else {
                rest().await;
                continue;
            };
            match (self.joined.get(), goal.peer) {
                (Some(j), Some(p)) if j.channel == goal.channel => {
                    if p != j.peer {
                        self.associated(j, p).await?;
                    }
                    self.have.set(Some(goal));
                }
                (None, Some(p)) => {
                    if self.has(goal.channel) {
                        self.join(goal.channel, p, image).await?;
                        renewed = self.now.get();
                    }
                    self.have.set(Some(goal));
                }
                _ => self.scan(goal).await?,
            }
        }
    }

    /// Listens on a channel, for what the station thinks is its own time
    /// there: the card goes there by itself, and comes back.
    async fn scan(&self, goal: Goal) -> Did {
        self.asked.borrow_mut().n = 0;
        self.have.set(Some(goal));
        if !self.has(goal.channel) {
            return Ok(());
        }
        // The station says now what it wants to ask there.
        rest().await;
        rest().await;
        let mut b = [0; SCAN_LEN];
        let (cmd, len) = if self.old() != 0 {
            self.scan_old(goal.channel, &mut b)
        } else {
            self.scan_text(goal.channel, &mut b);
            (SCAN, SCAN_LEN)
        };
        self.came.set(self.came.get() & !C_SCAN);
        self.ask(cmd, &b[..len]).await?;
        if !self.come(C_SCAN, 5000).await? {
            self.fail("a scan does not end");
        }
        self.count(|t| t.listened = t.listened.wrapping_add(1));
        let t = self.tally.get();
        // Once, after the first round.
        if t.listened == self.channels.get().0.count_ones() {
            self.h.say(format_args!("listened on {} channels: {} frames, the best at {} dBm, {} damaged", t.listened, t.heard, t.best, t.damaged));
        }
        self.check()
    }

    fn scan_text(&self, channel: u8, b: &mut [u8; SCAN_LEN]) {
        let a = self.asked.borrow();
        let low = channel <= LAST_2GHZ;
        let mut at = 0;
        let mut put = |v: &[u8]| {
            b[at..at + v.len()].copy_from_slice(v);
            at += v.len();
        };
        put(&[0, 0, 0, 0, 6, 0, 0, 0]);
        // All that is heard, a message at the end, longer where there is
        // more; without a question on channels where one may not ask.
        let flags = 1u16 << 1 | 1 << 2 | 1 << 7 | (a.n == 0) as u16 * (1 << 11);
        put(&flags.to_le_bytes());
        put(&[0, 0, 10, 10, 2, 8, 10, 0]);
        let away = if self.joined.get().is_some() { 120u32 } else { 0 };
        put(&(if away != 0 { 100u16 } else { 300 }).to_le_bytes());
        for v in [away, away, away, away, 6] {
            put(&v.to_le_bytes());
        }
        put(&[110, 110, 0, 0]);
        // The one channel.
        put(&[1 << 5, 1, 10, 2]);
        let names = a.names[..a.n].iter().filter(|n| n.0 != 0);
        put(&((1u32 << names.clone().count()) - 1).to_le_bytes());
        put(&[channel, low as u8, 1, 0]);
        put(&[0; 66 * 8]);
        put(&[0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        // The question: a head with no name, and the rest of the station's.
        let len = [26u16, a.len as u16];
        let (own, none) = ([26, len[1]], [26, 0]);
        for v in [[0, 26], if low { own } else { none }, if low { none } else { own }, none, [26 + len[1], 0]] {
            put(&v[0].to_le_bytes());
            put(&v[1].to_le_bytes());
        }
        let mut q = [0; 512];
        let mut w = frame::Writer::new(&mut q, frame::PROBE_REQUEST, 0, &[0xFF; 6], &self.mac.get(), &[0xFF; 6], 0);
        w.element(frame::E_SSID, &[]).put(&a.more[..a.len]);
        put(&q);
        put(&[0; 4]);
        for n in names {
            put(&[frame::E_SSID, n.0]);
            put(&n.1);
        }
    }

    /// The card gets to know the access point, and stays on its channel for
    /// a while.
    async fn join(&self, channel: u8, p: Peer, image: &Image) -> Did {
        self.beacon.set((0, 0, 0, 0));
        self.guarded.set(false);
        let low = channel <= LAST_2GHZ;
        let radio = (image.two && !low) as u32;
        if self.old() != 0 {
            self.phy_old(CHANGE, channel, if p.ht { self.hears() } else { 1 }, 20).await?;
        } else {
            let mut b = Body::new();
            b.words(&[0, ADD, channel as u32]).put(&[low as u8, 0, 0, 0]).words(&[radio, 0, 0, 0]);
            self.ask(PHY, b.get()).await?;
            let mut b = Body::new();
            b.words(&[0, (self.antennas.get().1 as u32) << 1 | 1 << 10 | 1 << 12, 0]).zeros(20);
            self.ask(CHAINS, b.get()).await?;
        }
        let j = Joined { channel, peer: p, settled: false };
        self.mac_text(ADD, &j).await?;
        self.binding(ADD, radio).await?;
        self.station(0, 0, &p).await?;
        if self.old() == 0 {
            self.new_queue().await?;
        }
        self.guard(ADD, &p).await?;
        // It says when it is there; the frames wait for that as well.
        if !self.wait(500, || self.guarded.get()).await? {
            self.h.say(format_args!("it does not say that it stays on channel {}", channel));
        }
        self.count(|t| (t.heard, t.damaged, t.sent, t.lost, t.status, t.fast) = (0, 0, 0, 0, 0, (0, 0, 0)));
        self.joined.set(Some(j));
        self.check()
    }

    async fn binding(&self, action: u32, radio: u32) -> Did {
        let b = [0, action, 0, !0, !0, 0, radio];
        self.must(BINDING, Body::new().words(if self.old() == 0 { &b } else { &b[..6] }).get(), 0).await
    }

    /// A queue for the frames, from the card.
    async fn new_queue(&self) -> Did {
        let mut b = Body::new();
        b.words(&[0, 1, ALL_KINDS as u32, 0, 5]);
        for page in [LENGTHS, QUEUE] {
            b.put(&self.at(page).to_le_bytes());
        }
        self.ask(QUEUES, b.get()).await?;
        // Its number, and where it starts.
        let (q, start) = (self.word(0).unwrap_or(0) as u16, self.word(4).unwrap_or(!0) as u16);
        if !(1..128).contains(&q) || start != 0 {
            self.fail("it gives no queue");
            return self.check();
        }
        self.head.set(0);
        self.tail.set(0);
        self.queue.set(q as u8);
        self.check()
    }

    /// The access point let the station in.
    async fn associated(&self, j: Joined, p: Peer) -> Did {
        let j = Joined { peer: p, ..j };
        // Its beacons say when it speaks to all.
        self.wait(300, || self.beacon.get().3 != 0).await?;
        if p.wide > 20 {
            self.phy_old(CHANGE, j.channel, self.hears(), p.wide).await?;
            self.h.say(format_args!("channel {} with {} MHz", j.channel, p.wide));
        }
        self.quiet.set((self.now.get(), 0, false));
        self.station(1, 0, &p).await?;
        self.mac_text(CHANGE, &j).await?;
        self.buffers(true).await?;
        self.ask(GROUPS, Body::new().put(&[1, 0, 0, 1]).put(&p.bssid).zeros(2).get()).await?;
        self.ask(POWER, &[0; 4]).await?;
        // Always awake; it says that it is there every 25 s.
        self.ask(MAC_POWER, Body::new().words(&[0]).half(&[0, 25]).zeros(32).get()).await?;
        if self.old() != 0 {
            self.share(true).await?;
            self.pace.set((0, 0, 0));
            self.speeds(&j).await?;
            self.joined.set(Some(Joined { settled: true, ..j }));
            return Ok(());
        }
        let low = j.channel <= LAST_2GHZ;
        let mut b = Body::new();
        b.zeros(4).put(&[0, p.ht as u8, 1, 0]).half(&[0, rates(&p, low), if p.ht { 0xFF } else { 0 }]).zeros(10);
        b.half(&[if p.ht { 3839 } else { 2346 }, 0]);
        self.ask(RATES, b.get()).await?;
        self.joined.set(Some(Joined { settled: true, ..j }));
        Ok(())
    }

    /// Whether the channel is wide for so long, and nothing came for this PC
    /// on it. A shorter stay says nothing: whoever sends an access point's
    /// goodbye could make them all slow.
    fn nothing_came(&self, j: &Joined, ms: u64) -> bool {
        let (since, _, came) = self.quiet.get();
        j.peer.aid != 0 && j.peer.wide > 20 && !came && self.now.get() >= since + ms
    }

    /// The card forgets the access point, once the last frames are out.
    async fn forget(&self) -> Did {
        let Some(j) = self.joined.get() else { return Ok(()) };
        self.wait(100, || self.head.get() == self.tail.get()).await?;
        let t = self.tally.get();
        self.h.say(format_args!("left channel {}, it was let in: {}, sent {}, {} not taken (status {:x}), heard {}, {} damaged, the fastest with {} MHz, {} streams, speed {}", j.channel, j.peer.aid != 0, t.sent, t.lost, t.status, t.heard, t.damaged, 20 << t.fast.0, t.fast.1, t.fast.2));
        if self.nothing_came(&j, 3000) {
            self.deaf.set(Some(j.peer.bssid));
            self.h.say(format_args!("nothing came on the wide channel: 20 MHz with this one"));
        }
        // From here on no frame is taken.
        self.joined.set(None);
        self.have.set(None);
        (0..LANES).for_each(|i| self.wish(i, None));
        self.lanes().await?;
        if j.peer.aid != 0 {
            self.buffers(false).await?;
            self.share(false).await?;
            self.mac_text(CHANGE, &Joined { peer: Peer { aid: 0, ..j.peer }, ..j }).await?;
        }
        if self.guarded.get() || self.event.get() != 0 {
            self.guard(REMOVE, &j.peer).await?;
        }
        const DRAIN: u32 = 1 << 12;
        self.station(1, DRAIN, &j.peer).await?;
        // The old ones want the queues, and how.
        let what = if self.old() == 0 { [0, 0xFFFF] } else { [1 << self.queue.get(), 2] };
        self.ask(FLUSH, Body::new().words(&what).get()).await?;
        if self.old() != 0 && !self.wait(PATIENCE, || self.head.get() == self.tail.get()).await? {
            self.fail("frames do not go out");
            return self.check();
        }
        self.station(1, 0, &j.peer).await?;
        if self.old() == 0 {
            self.ask(QUEUES, Body::new().words(&[1, 1, ALL_KINDS as u32]).zeros(24).get()).await?;
            self.queue.set(0);
            self.head.set(0);
            self.tail.set(0);
        }
        self.ask(NO_STATION, &[0; 4]).await?;
        self.binding(REMOVE, 0).await?;
        self.mac_text(REMOVE, &j).await?;
        if self.old() != 0 {
            return self.phy_old(CHANGE, 1, 1, 20).await;
        }
        self.ask(PHY, Body::new().words(&[0, REMOVE]).zeros(24).get()).await
    }

    /// The access point as a station of the card's: one to hold back with
    /// `flags`, or not.
    async fn station(&self, change: u8, flags: u32, p: &Peer) -> Did {
        const DRAIN: u32 = 1 << 12;
        // One stream; blocks of frames as they come.
        // 80 MHz: 40 as well, as OpenBSD says it.
        let flags = flags | if p.aid == 0 { 0 } else { (match p.wide { 80 => 3, 40 => 1, _ => 0 }) << 26 };
        let known = 3 << 26 | 3 << 28 | if p.ht { 0xF << 19 | 7 << 23 } else { 0 };
        let mask = if change != 0 && p.aid == 0 || flags & DRAIN != 0 { DRAIN } else { known | DRAIN };
        let old = self.old() != 0;
        // Of the old ones the queue is told, and that there are no blocks of
        // frames to send.
        let (no_blocks, queue, touched) = if old { (0xFFFF, 1 << self.queue.get(), change * 0x82) } else { (0, 0, 0) };
        let mut b = Body::new();
        b.put(&[change, 0]).half(&[no_blocks]).words(&[0]).put(&p.bssid).zeros(3).put(&[touched, 0, 0]).words(&[flags, mask]).zeros(8);
        b.half(&[p.aid, 0]).words(&[queue, 0]);
        self.must(STATION, &b.get()[..if old { self.station_len() } else { 48 }], 1).await
    }

    /// Whether blocks of frames are asked of the card: of those that leave
    /// their order to the driver, until one failed with an access point.
    /// shortcut: the later ones say what they know of the order in messages
    /// of their own, and take the frames in blocks apart; those when such a
    /// card is there to try.
    pub fn takes_blocks(&self) -> bool {
        matches!(self.old(), 7 | 8) && !self.plain.get()
    }

    /// The streams it hears at once, by its antennas.
    pub(super) fn hears(&self) -> usize {
        if self.takes_blocks() && !self.lone.get() && self.antennas.get().1.count_ones() > 1 { 2 } else { 1 }
    }

    fn wish(&self, lane: usize, what: Option<Block>) {
        let l = &self.blocks[lane];
        l.set(Blocks { want: what, asked: l.get().asked.wrapping_add(1), ..l.get() });
    }

    /// Tells the card of the blocks to come, or that there are no more.
    async fn lanes(&self) -> Did {
        for l in &self.blocks {
            let Blocks { want, asked, have, told } = l.get();
            if asked == told {
                continue;
            }
            if let Some(b) = have {
                self.tell_block(b, false).await?;
            }
            let good = match want {
                Some(b) => self.tell_block(b, true).await?,
                None => false,
            };
            l.set(Blocks { have: want.filter(|_| good), told: asked, ..l.get() });
        }
        Ok(())
    }

    /// One lane begins or ends: false if the card has no place for it.
    async fn tell_block(&self, b: Block, on: bool) -> Did<bool> {
        let mut t = Body::new();
        t.put(&[1]).zeros(16).put(&[if on { 1 << 3 } else { 1 << 4 }]).zeros(10);
        if on {
            t.put(&[b.tid, 0]).half(&[b.first]).zeros(12).half(&[b.size]).zeros(2);
        } else {
            t.put(&[0, b.tid]).zeros(18);
        }
        self.ask(STATION, &t.get()[..self.station_len()]).await?;
        Ok(self.word(0).unwrap_or(0) & 0xFF == 1)
    }

    /// How long the card collects frames before it tells of them.
    pub(super) async fn buffers(&self, on: bool) -> Did {
        let mut b = Body::new();
        b.words(&[if on { 1 } else { 3 }, 4096, if on { 4096 } else { 8192 }]).words(&[1_000_000; 10]);
        let times = if on { [2016, 320, 2016, 320, 10_016, 2016, 2016, 320, 2016, 320] } else { [400, 160, 400, 160, 400, 160, 400, 160, 400, 160] };
        self.ask(BUFFERS, b.words(&times).get()).await
    }

    async fn guard(&self, action: u32, p: &Peer) -> Did {
        let time = STAY.max(p.interval as u32 * 9);
        if self.old() != 0 {
            return self.event(action, time).await;
        }
        self.ask(GUARD, Body::new().words(&[0, action, 0, time, 0, 0]).get()).await
    }

    /// The card as a station of this access point.
    async fn mac_text(&self, action: u32, j: &Joined) -> Did {
        let (p, low) = (j.peer, j.channel <= LAST_2GHZ);
        let mut b = Body::new();
        b.words(&[0, action]);
        if action == REMOVE {
            b.zeros(148 - 8);
            return self.ask(MAC, b.get()).await;
        }
        b.words(&[5, 0]).put(&self.mac.get()).zeros(2).put(&p.bssid).zeros(2);
        // Answers go at speeds every station knows.
        let slow = if low { (rates(&p, low) & 0xF) as u32 } else { 0 };
        b.words(&[slow, 0x15]);
        // Older stations nearby are told before fast frames, always.
        b.words(&[(low as u32) << 3 | (p.ht as u32) << 23, (p.short_preamble as u32) << 5, (p.short_slot || !low) as u32 * (1 << 4)]);
        b.words(&[1 << 2 | 1 << 6, 1 | (p.ht as u32) << 1]);
        // How the four kinds of frames compete, as 802.11 has it.
        let mut kinds = [(0, 0, 0, 0), (15, 1023, 7, 0), (15, 1023, 3, 0), (7, 15, 2, 3008), (3, 7, 2, 1504)];
        if self.old() != 0 {
            // They begin at 0 there.
            kinds.rotate_left(1);
        }
        for (i, (min, max, gap, time)) in kinds.into_iter().enumerate() {
            b.half(&[min, max]).put(&[gap, if max == 0 { 0 } else { 1 << i }]).half(&[time]);
        }
        let on = p.aid != 0;
        let (clock, heard, count, period) = self.beacon.get();
        let next = count as u32 * p.interval as u32 * 1024;
        let (then, at) = if on { (clock.wrapping_add(next as u64), heard.wrapping_add(next)) } else { (0, 0) };
        b.words(&[on as u32, at]).put(&then.to_le_bytes());
        let (each, all) = (p.interval as u32, p.interval as u32 * period.max(1) as u32);
        let part = |of: u32| if self.old() == 0 { 0 } else { u32::MAX.checked_div(of).unwrap_or(0) };
        b.words(&[each, part(each), all, part(all), 10, p.aid as u32, if on { heard } else { 0 }, 0]);
        self.ask(MAC, b.get()).await
    }

    /// A frame came, behind what the card says of it.
    pub(super) fn frame(&self, b: &mut [u8], heard: &mut dyn FnMut(&mut [u8], i8, u8)) {
        let third = self.chip.get().is_some_and(|c| c.third);
        let (len, status, (signal, channel, clock), flags, sub, size);
        if matches!(self.old(), 7 | 8) {
            // What it says of it came before and comes after.
            let Some(n) = le16(b, 0) else { return };
            let Some(s) = le32(b, 4 + n as usize) else { return };
            (len, status, (signal, channel, clock), flags, sub, size) = (n, s, self.last_heard.get(), 0, 0, 4);
        } else {
            let (own, energy) = if third { (64, 40) } else { (48, 32) };
            if b.len() < own {
                return;
            }
            let (Some(n), Some(s)) = (le16(b, 0), le32(b, 12)) else { return };
            let best = b[energy..energy + 2].iter().filter(|e| **e != 0).min().map_or(-100, |e| -(*e.min(&127) as i8));
            let heard = (best, b[energy + 2], le32(b, energy + 4).unwrap_or(0));
            (len, status, (signal, channel, clock), flags, sub, size) = (n, s, heard, b[3], b[4] & 0x7F, own);
        }
        // Good, and all of it.
        if status & 3 != 3 {
            return self.count(|t| t.damaged = t.damaged.wrapping_add(1));
        }
        self.count(|t| (t.heard, t.best) = (t.heard.wrapping_add(1), t.best.max(signal)));
        let Some(mut f) = b.get_mut(size..size + len as usize) else { return };
        if f.first() == Some(&frame::BAR) {
            return heard(f, signal, channel);
        }
        let Some(h) = Head::parse(f) else { return };
        if h.is_data() && !is_group(&h.to) && self.old() != 0 {
            let (since, sent, _) = self.quiet.get();
            self.quiet.set((since, sent, true));
            let speed = self.last_speed.get();
            let new = match (speed >> 26 & 1, speed >> 8 & 1) {
                (1, _) => ((speed >> 11 & 3) as u8, (speed >> 4 & 3) as u8 + 1, speed as u8 & 0xF),
                (_, 1) => ((speed >> 11 & 3) as u8, (speed >> 3 & 3) as u8 + 1, speed as u8 & 7),
                _ => (0, 1, 0),
            };
            self.count(|t| t.fast = t.fast.max(new));
        }
        if flags & 0x20 != 0 {
            // Two bytes after the head bring what follows to a multiple of 4.
            let head = h.len + if status & 0x700 == 0x200 { super::super::ccmp::BEFORE } else { 0 };
            if f.len() < head + 2 {
                return;
            }
            f.copy_within(..head, 2);
            f = &mut f[2..];
        }
        if h.is_data() && h.flags & frame::PROTECTED == 0 && !is_group(&h.to) {
            // The numbers of protected ones tell copies by themselves.
            let this = (h.seq << 4 | h.fragment as u16, h.qos.map_or(0xFF, |q| q as u8 & 0xF));
            if h.flags & 0x08 != 0 && sub == 0 && self.copy.replace(this) == this {
                return;
            }
            self.copy.set(this);
            if flags & 0x40 != 0 && h.qos.is_some() {
                // The card took them apart, but the head still says several.
                f[24] &= !0x80;
                if self.old() == 9 {
                    // These leave the source's address back to front.
                    f[16..22].reverse();
                }
            }
        }
        if h.kind == frame::BEACON && self.joined.get().is_some_and(|j| j.peer.bssid == h.third) {
            if let Some(t) = f.get(24..36).and_then(|b| b.first_chunk::<8>()) {
                let (count, period) = element(&f[36..], 5).and_then(|t| t.first_chunk::<2>()).map_or((0, 1), |t| (t[0], t[1].max(1)));
                self.beacon.set((u64::from_le_bytes(*t), clock, count, period));
            }
        }
        heard(f, signal, channel);
    }

    /// The card says how far it is with the frames.
    pub(super) fn sent(&self, b: &[u8]) {
        let Some(to) = le32(b, if self.old() != 0 { 40 } else { 44 }) else { return };
        let (tail, on) = (self.tail.get(), self.head.get().wrapping_sub(self.tail.get()));
        let done = (to as u16).wrapping_sub(tail) % RING;
        if done != 0 && done <= on {
            if self.old() != 0 && self.joined.get().is_some_and(|j| j.settled) {
                self.went(b);
            }
            let status = b.get(if self.old() != 0 { 36 } else { 40 }).copied().unwrap_or(0);
            self.count(|t| {
                t.sent = t.sent.wrapping_add(done as u32);
                if !matches!(status, 1 | 2) {
                    (t.lost, t.status) = (t.lost.wrapping_add(1), status);
                }
            });
            self.tail.set(tail.wrapping_add(done));
            self.since.set(self.now.get());
        }
    }

    /// Whether the card asks for the station on this channel, now or soon.
    fn asking(&self) -> bool {
        let have = self.have.get();
        have.is_some_and(|g| self.joined.get().is_none_or(|j| j.channel != g.channel))
    }

    /// A frame for the access point.
    fn transmit(&self, f: &[u8]) -> bool {
        let (Some(j), Some(h)) = (self.joined.get(), Head::parse(f)) else { return false };
        let third = self.chip.get().is_some_and(|c| c.third);
        let old = self.old() != 0;
        let (cmd, i) = (if old { 56 } else if third { 28 } else { 20 }, self.head.get());
        let head = h.len.next_multiple_of(4);
        let before = 4 + cmd + head;
        if self.queue.get() == 0 || i.wrapping_sub(self.tail.get()) >= FLYING || before + f.len() - h.len > SLOT || self.fault.get().is_some() {
            return false;
        }
        let at = self.at(FRAMES) + (i as usize % SLOTS * SLOT) as u64;
        // As it is; at the lowest speed until the card knows better ones.
        let slow = !h.is_data() || !j.settled || is_group(&h.to);
        let flags = 2 | slow as u32;
        let ant = self.antenna();
        let cck = j.channel <= LAST_2GHZ && rates(&j.peer, true) & 1 != 0;
        let rate = if slow { ant << 14 | (!cck as u32) << 8 } else { 0 };
        let laid = (h.len as u32 / 2) << 8 | ((head != h.len) as u32) << 13;
        let mut b = Body::new();
        b.put(&[SEND as u8, 0, i as u8, self.queue.get()]);
        if old {
            self.before_old(&mut b, at, f, &h, slow, if slow { ant << 14 | if cck { 0x20A } else { 13 } } else { 0 });
        } else if third {
            b.half(&[f.len() as u16, flags as u16]).words(&[laid, 0, 0, rate, 0, 0]);
        } else {
            b.half(&[f.len() as u16, laid as u16]).words(&[flags, 0, 0, rate]);
        }
        b.put(&f[..h.len]).zeros(head - h.len);
        put(at, b.get());
        put(at + before as u64, &f[h.len..]);
        let rest = f.len() - h.len;
        let parts = 2 + (rest != 0) as usize;
        let first = if old { 16 } else { FIRST };
        self.describe(QUEUE, i, &[(at, first), (at + first as u64, before - first), (at + before as u64, rest)][..parts]);
        // The descriptor fits in the first 64 bytes; the length is in words
        // before the AX210.
        let n = if third { f.len() } else { f.len().div_ceil(4) } as u16;
        if old {
            self.length_old(self.queue.get(), i % RING, f.len());
        } else {
            put(self.at(LENGTHS) + (i % RING) as u64 * 2, &n.to_le_bytes());
        }
        if i == self.tail.get() {
            self.since.set(self.now.get());
        }
        let (since, sent, came) = self.quiet.get();
        self.quiet.set((since, sent.saturating_add((h.is_data() && h.kind & 0x40 == 0) as u32), came));
        self.head.set(i.wrapping_add(1));
        fence(Ordering::SeqCst);
        self.h.w32(WRITE_AT, (self.queue.get() as u32) << if old { 8 } else { 16 } | (self.head.get() & self.wrap()) as u32);
        true
    }
}

/// The access point's speeds without 802.11n, as bits in the order of
/// `ALL_RATES`.
pub(super) fn rates(p: &Peer, low: bool) -> u16 {
    let r = p.rates.r[..p.rates.len as usize % 13].iter().filter_map(|r| ALL_RATES.iter().position(|a| *a == r & 0x7F));
    r.fold(0, |all, i| all | 1 << i) & if low { 0xFFF } else { 0xFF0 }
}

impl<H: Host> Radio for &Card<H> {
    fn tune(&mut self, channel: u8, peer: Option<Peer>) {
        self.goal.set(Some(Goal { channel, peer }));
    }

    fn ready(&self) -> bool {
        self.state.get() == State::Works && self.goal.get().is_some() && self.goal.get() == self.have.get() && !self.left.get()
    }

    fn send(&mut self, f: &[u8], _: bool) -> bool {
        if !self.asking() {
            return self.transmit(f);
        }
        let name = element(f.get(24..).unwrap_or(&[]), frame::E_SSID).filter(|n| f[0] == frame::PROBE_REQUEST && n.len() <= super::super::MAX_NAME);
        if let Some(name) = name {
            let a = &mut *self.asked.borrow_mut();
            let more = &f[26 + name.len()..];
            if a.n < ASK_MAX && more.len() <= a.more.len() {
                a.names[a.n].0 = name.len() as u8;
                a.names[a.n].1[..name.len()].copy_from_slice(name);
                a.names[a.n].1[name.len()..].fill(0);
                a.more[..more.len()].copy_from_slice(more);
                (a.n, a.len) = (a.n + 1, more.len());
            }
        }
        true
    }

    fn has_room(&self) -> bool {
        self.joined.get().is_some() && self.head.get().wrapping_sub(self.tail.get()) < FLYING / 2
    }

    fn strong(&self) -> bool {
        self.h.strong()
    }

    fn random(&mut self, out: &mut [u8]) {
        self.h.random(out);
    }

    fn after(&self, channel: u8) -> Option<u8> {
        // The last one of 2.4 GHz only is in Japan, for 802.11b.
        (0..CHANNELS.len()).filter(|i| self.channels.get().0 >> i & 1 != 0).map(|i| CHANNELS[i]).find(|c| *c > channel && *c != LAST_2GHZ)
    }

    fn asks(&self, channel: u8) -> bool {
        index(channel).is_some_and(|i| self.channels.get().1 >> i & 1 != 0)
    }

    fn leave(&mut self) {
        self.goal.set(None);
        self.left.set(true);
    }

    fn widest(&self, channel: u8, bssid: &Mac) -> u8 {
        let has = |all: u64| index(channel).is_some_and(|i| all >> i & 1 != 0);
        let (half, whole) = self.wide.get();
        if !self.takes_blocks() || self.narrow.get() || self.deaf.get() == Some(*bssid) || !has(half) {
            return 20;
        }
        if has(whole) && self.ac.get() { 80 } else { 40 }
    }

    fn streams(&self) -> usize {
        self.hears()
    }

    fn block(&mut self, lane: usize, what: Option<Block>) -> bool {
        let good = self.takes_blocks() && self.joined.get().is_some_and(|j| j.settled);
        if good {
            self.wish(lane, what);
        }
        good
    }

    fn blocks(&self, lane: usize) -> Option<bool> {
        let l = self.blocks[lane].get();
        (l.asked == l.told).then_some(l.have.is_some())
    }
}
