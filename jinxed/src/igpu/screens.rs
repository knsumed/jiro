//! All the screens of the PC: the ones the firmware lit are taken over with
//! the picture they show, another one can be added, which shows the same.

use super::ddc::{self, Aux, Way};
use super::head::{Blocks, Head, Shadow, Shown};
use super::mode::{hdmi_most, window, Mode};
use super::pll;
use super::port::{Dp, Link};
use super::vbt::{Output, OUTPUTS};
use super::wake::Kept;
use super::{Chip, Family};
use crate::device::Regs;

pub const HEADS: usize = 3;

pub struct Screens<R> {
    pub chip: Chip<R>,
    pub heads: [Option<Head>; HEADS],
    blocks: [Blocks; HEADS],
    shown: Shown,
    pub outputs: [Option<Output>; OUTPUTS],
    kept: Option<Kept>,
    dark: bool,
}

/// Whether the pipe's scaler can make a picture of size `src` fit a screen
/// of size `dst`.
pub fn scales(family: Family, src: (u32, u32), dst: (u32, u32)) -> bool {
    let most = match family {
        Family::Skylake => (4096, 4096),
        Family::IceLake | Family::JasperLake => (5120, 4096),
        _ => (8192, 8192),
    };
    let [_, _, w, h] = window(src, dst);
    // A Skylake stops short of half as large; later ones go further.
    src == dst || src.0 < 2 * w && src.1 < 2 * h && w <= most.0 && h <= most.1 && src.1 <= most.1
}

impl<R: Regs> Screens<R> {
    /// The screens lit now, which must all show `size` pixels from graphics
    /// address `at` on. Only reads; an error says what is not known.
    /// `learn` comes before anything else is done with them.
    pub fn read(chip: Chip<R>, size: (u32, u32), pitch: u32, at: u32, outputs: [Option<Output>; OUTPUTS]) -> Result<Screens<R>, &'static str> {
        let found = chip.heads()?;
        if found[0].is_none() || found[HEADS].is_some() {
            return Err("no screen is lit, or too many");
        }
        let mut heads = [None; HEADS];
        let mut blocks = [(0, 0); HEADS];
        for (i, mut head) in found.into_iter().flatten().enumerate() {
            chip.shows(head.pipe, size, pitch, at)?;
            let table = outputs.iter().flatten().find(|o| o.port == head.port);
            head.panel |= table.is_some_and(|o| o.panel);
            // Whether it is a panel is not known, and that says how it is
            // switched off.
            head.whole &= table.is_some() && (!head.panel || chip.knows_panel());
            blocks[i] = chip.blocks(head.pipe);
            heads[i] = Some(head);
        }
        // A laptop's panel is the first: it stays.
        if let Some(i) = heads.iter().position(|h| h.is_some_and(|h| h.panel)) {
            heads.swap(0, i);
            blocks.swap(0, i);
        }
        let shown = Shown { size, pitch, at, pointer: 0, blocks: (0, 0) };
        Ok(Screens { chip, heads, blocks, shown, outputs, kept: None, dark: false })
    }

    /// Asks the screens for what only they know, over their AUX channels.
    /// An error: there is no way to show them anything well.
    pub fn learn(&mut self) -> Result<(), &'static str> {
        for (head, blocks) in self.heads.iter_mut().zip(self.blocks) {
            let Some(head) = head else { continue };
            let (aux, boost) = self.outputs.iter().flatten().find(|o| o.port == head.port).map_or((head.port, 0), |o| (o.aux, o.boost.1));
            if let Link::Dp(dp) = &mut head.link {
                dp.boost = boost;
            }
            self.chip.learn(head, aux);
            if head.clock() == 0 {
                // Not known: taken for the most HDMI has.
                head.rate = 340_000;
                head.whole = false;
            }
            if !self.chip.enough(blocks, self.shown.size.0, &head.mode()) {
                return Err("too little of the buffer");
            }
        }
        Ok(())
    }

    pub fn lit(&self) -> impl Iterator<Item = &Head> {
        self.heads.iter().flatten()
    }

    fn pipes(&self) -> u8 {
        self.lit().fold(0, |p, h| p | 1 << h.pipe)
    }

    /// What the first screen says of itself.
    pub fn edid(&self, into: &mut [u8; ddc::EDID]) -> Option<usize> {
        let h = self.heads[0]?;
        let way = match h.link {
            Link::Dp(dp) => Way::Aux(dp.aux),
            Link::Hdmi => Way::Pins(self.outputs.iter().flatten().find(|o| o.port == h.port)?.pins),
        };
        self.chip.edid(way, into)
    }

    /// Whether every screen can show a picture of this size.
    pub fn can(&self, size: (u32, u32)) -> bool {
        self.heads.iter().zip(self.blocks).all(|(h, b)| h.is_none_or(|h| self.fits(&h.mode(), size, b)))
    }

    fn fits(&self, m: &Mode, size: (u32, u32), blocks: Blocks) -> bool {
        let [_, _, w, h] = window(size, m.size());
        // The pixels it reads a second: more, if the picture gets smaller.
        let more = |s: u32, n: u32| (s as u64 * 1000).div_ceil(n.max(1) as u64).max(1000);
        let rate = m.clock as u64 * more(size.0, w) * more(size.1, h) / 1_000_000;
        let clocks = if self.chip.family.is_skylake() { 1 } else { 2 };
        let widest = if self.chip.family.is_skylake() { 4096 } else { 5120 };
        rate <= self.chip.cdclk() as u64 * clocks
            && size.0 <= widest
            && scales(self.chip.family, size, m.size())
            && self.chip.enough(blocks, size.0, m)
    }

    /// Shows another picture, or the same again: its pointer is away. It
    /// starts at `at`.
    pub fn show(&mut self, size: (u32, u32), pitch: u32, at: u32, pointer: u32) {
        self.shown = Shown { size, pitch, at, pointer, blocks: (0, 0) };
        self.again();
    }

    fn again(&self) {
        if self.dark {
            return;
        }
        for (h, b) in self.heads.iter().zip(self.blocks) {
            if let Some(h) = h {
                self.chip.show(h, &Shown { blocks: b, ..self.shown });
            }
        }
    }

    /// The picture's size, and the bytes of a line.
    pub fn size(&self) -> ((u32, u32), u32) {
        (self.shown.size, self.shown.pitch)
    }

    /// What each pipe shows now, for `give_back`.
    pub fn planes(&self) -> [Option<(u8, Shadow)>; HEADS] {
        self.heads.map(|h| h.map(|h| (h.pipe, self.chip.plane(h.pipe))))
    }

    /// The screens the firmware lit as they were, by `was`; no other is lit.
    pub fn give_back(&mut self, was: &[Option<(u8, Shadow)>; HEADS]) {
        if self.dark {
            self.light();
        }
        // First the others: theirs is a part of the buffer that goes back.
        for h in &mut self.heads {
            if let Some(gone) = h.take_if(|h| !was.iter().flatten().any(|w| w.0 == h.pipe)) {
                self.chip.off(&gone);
            }
        }
        for h in self.heads.iter().flatten() {
            if let Some((pipe, regs)) = was.iter().flatten().find(|w| w.0 == h.pipe) {
                // Off for a picture: its parts change one by one.
                self.chip.hide(h);
                self.chip.replace(*pipe, regs);
            }
        }
    }

    pub fn flip(&mut self, at: u32) {
        self.shown.at = at;
        if !self.dark {
            self.lit().for_each(|h| self.chip.flip(h.pipe, at));
        }
    }

    /// Every screen shows the picture last given.
    pub fn flipped(&self) -> bool {
        self.dark || self.lit().all(|h| self.chip.showing(h.pipe) == self.shown.at)
    }

    pub fn pointer(&self, at: Option<(i32, i32)>) {
        if !self.dark {
            self.lit().for_each(|h| self.chip.pointer(h.pipe, at, self.shown.pointer));
        }
    }

    /// Nothing on the screens, and no power for the panel. The pipes go on,
    /// so that little can go wrong on the way back.
    pub fn dark(&mut self) {
        for h in self.lit() {
            if h.panel {
                self.chip.panel_dark();
            }
            self.chip.hide(h);
            if !h.whole {
                continue;
            }
            match h.link {
                Link::Dp(dp) => {
                    Aux::new(self.chip.r, dp.aux).write(0x600, &[2]);
                    self.chip.link_off(h.port, h.trans);
                }
                Link::Hdmi => self.chip.buf_off(h.port),
            }
            if h.panel {
                self.chip.panel_off();
            }
        }
        self.dark = true;
    }

    /// Back from it. False if a screen did not come back, even when it was
    /// switched off and on again as a whole.
    pub fn light(&mut self) -> bool {
        self.dark = false;
        let c = &self.chip;
        let mut ok = true;
        for h in self.lit().filter(|h| h.whole) {
            if h.panel {
                c.panel_on();
            }
            let back = match h.link {
                Link::Dp(dp) => c.train(h.port, h.trans, &dp, h.rate, false, h.strength()).is_some(),
                Link::Hdmi => {
                    c.buf_on(h.port, h.strength());
                    true
                }
            };
            if !back && !self.start(h) {
                ok = false;
            }
        }
        self.again();
        for _ in self.lit().filter(|h| h.panel) {
            c.panel_light();
        }
        ok
    }

    /// The screen of the first head was away, and is there again: it has
    /// forgotten the link.
    pub fn back(&self) -> bool {
        let Some(h) = self.heads[0].filter(|h| h.whole && !self.dark) else { return true };
        let ok = self.start(&h);
        self.again();
        ok
    }

    /// Lights a head as it was, from nothing.
    fn start(&self, h: &Head) -> bool {
        self.chip.off(h);
        (0..3).any(|i| self.chip.on(h, i == 2 && !h.panel))
    }

    /// The parts of the buffer for two pipes, and which halves of it need
    /// power: Intel gives each pipe the part nearest to it.
    fn halves(family: Family, pipes: (u8, u8)) -> Option<([Blocks; 2], usize)> {
        Some(match family {
            Family::Skylake => ([(0, 446), (446, 892)], 1),
            Family::IceLake | Family::JasperLake => ([(0, 1024), (1024, 2048)], 2),
            Family::AlderLakeP if pipes.0 == 0 => ([(0, 2048), (2048, 4096)], 4),
            Family::TigerLake | Family::RocketLake | Family::AlderLakeS if pipes == (0, 1) => ([(1024, 2048), (0, 1024)], 2),
            Family::TigerLake | Family::RocketLake | Family::AlderLakeS => ([(0, 1024), (1024, 2048)], 2),
            _ => return None,
        })
    }

    /// Lights the screen at output `o`, next to the one there is, with the
    /// same picture. An error leaves all as it was.
    pub fn plug(&mut self, o: &Output) -> Result<Mode, &'static str> {
        let c = self.chip;
        let first = self.heads[0].ok_or("no first screen")?;
        if self.heads[1].is_some() || self.dark {
            return Err("two screens already, or a dark one");
        }
        if o.panel || !c.family.drives(o.port) || first.port == o.port {
            return Err("a port arcane does not drive");
        }
        // The chip's own observer has taken a port and a PLL.
        if c.family >= Family::TigerLake && c.r(0x4_5050) & 1 != 0 {
            return Err("ports are in the hands of a debugger");
        }
        if c.family == Family::AlderLakeP && c.r(0x4_438C) >> 31 != 0 {
            return Err("the whole buffer is one pipe's");
        }
        let pipe = (0..3).find(|p| *p != first.pipe).ok_or("no pipe")?;
        let pair = (first.pipe.min(pipe), first.pipe.max(pipe));
        let (halves, parts) = Self::halves(c.family, pair).ok_or("no share of the buffer")?;
        let of = |p: u8| halves[(p != pair.0) as usize];
        let (mine, its) = (of(first.pipe), of(pipe));
        if !self.fits(&first.mode(), self.shown.size, mine) {
            return Err("half of the buffer is too little for the first screen");
        }
        let used = |p: u8| p == first.pll || pll::is_on(c.r, c.family, p);
        let pll = c.family.plls().find(|p| !used(*p)).ok_or("no free PLL")?;
        // The pipe's wells first: the port and its AUX channel are behind.
        if !c.pipe_power(pipe) {
            return Err("its pipe has no power");
        }
        if !c.port_power(o.port, o.dp.then_some(o.aux), false) {
            return Err("its port has no power");
        }

        let mut edid = [0; ddc::EDID];
        let mut caps = [0; 6];
        // What a DisplayPort with an adapter for HDMI does not answer.
        let dp = o.dp && Aux::new(c.r, o.aux).read(0, &mut caps) && caps[1] != 0;
        let way = if dp { Way::Aux(o.aux) } else { Way::Pins(o.pins) };
        if !dp && (!o.hdmi || o.pins == 0) {
            return Err("its screen does not answer");
        }
        let n = c.edid(way, &mut edid).ok_or("its screen says nothing of itself")?;
        if !(0..parts).all(|i| c.dbuf_on(i)) {
            return Err("its part of the buffer has no power");
        }
        if c.family >= Family::IceLake {
            // As the first one shares the memory, and draws its pixels.
            for at in [0x7_003C, 0x7_0038] {
                c.r.w32(at + 0x1000 * pipe as u64, c.r(at + 0x1000 * first.pipe as u64));
            }
        }
        let before = self.blocks;
        self.blocks[0] = mine;
        self.blocks[1] = its;
        self.again();
        let made = if dp { self.make_dp(pipe, pll, o, &caps, &edid[..n]) } else { self.make_hdmi(pipe, pll, o, &edid[..n]) };
        match made {
            Ok(head) => {
                self.heads[1] = Some(head);
                c.show(&head, &Shown { blocks: its, ..self.shown });
                Ok(head.mode())
            }
            Err(why) => {
                self.blocks = before;
                self.again();
                Err(why)
            }
        }
    }

    fn make_hdmi(&self, pipe: u8, pll: u8, o: &Output, edid: &[u8]) -> Result<Head, &'static str> {
        let c = &self.chip;
        let most = o.most.min(hdmi_most(edid));
        let can = |m: &Mode| m.clock <= most && self.fits(m, self.shown.size, self.blocks[1]);
        let mode = Mode::best(edid, can).ok_or("no mode of it is possible")?;
        let mut head = c.plan(pipe, o.port, pll, &mode, Link::Hdmi, mode.clock).ok_or("no PLL makes that clock")?;
        let row = o.level as usize;
        match c.family.phy(o.port) {
            Some(p) => super::phy::set(c.r, (c.family, c.id), p, true, mode.clock, 4, [row; 4]),
            None => super::phy::skylake(c.r, c.id, o.port, true, row, o.boost.0),
        }
        c.keep_signals(&mut head);
        if c.on(&head, false) {
            Ok(head)
        } else {
            Err("it did not light")
        }
    }

    fn make_dp(&self, pipe: u8, pll: u8, o: &Output, caps: &[u8; 6], edid: &[u8]) -> Result<Head, &'static str> {
        let c = &self.chip;
        let lanes = match caps[2] & 0x1F {
            n @ (1 | 2 | 4) => n,
            _ => return Err("no lanes that make sense"),
        };
        let mut why = "no mode of it is possible";
        // Slower if the cable is not good enough.
        for speed in [0x14u8, 0x0A, 0x06].into_iter().filter(|s| *s <= caps[1]) {
            let rate = speed as u32 * 27_000;
            let room = rate as u64 * lanes as u64;
            let can = |m: &Mode| m.clock as u64 * 3 <= room && self.fits(m, self.shown.size, self.blocks[1]);
            let Some(mode) = Mode::best(edid, can) else { continue };
            let link = Link::Dp(Dp { aux: o.aux, lanes, speed: [speed, 0], enhanced: caps[2] >> 7 != 0, levels: [0; 4], boost: o.boost.1 });
            let Some(mut head) = c.plan(pipe, o.port, pll, &mode, link, rate) else { continue };
            if c.on(&head, true) {
                c.keep_signals(&mut head);
                return Ok(head);
            }
            why = "no link with it";
        }
        Err(why)
    }

    /// The screen of the second head is gone, or not wanted any more.
    pub fn unplug(&mut self) {
        if let Some(h) = self.heads[1].take() {
            self.chip.off(&h);
        }
    }

    /// Before a sleep that takes the engine's power.
    pub fn sleep(&mut self) {
        self.kept = Some(self.chip.keep(self.pipes()));
        // The panel's power ends in the order it likes.
        if !self.dark {
            self.dark();
        }
    }

    /// Whether a sleep can be come back from.
    pub fn comes_back(&self) -> bool {
        self.heads[0].is_some_and(|h| h.whole)
    }

    /// After it, once the graphics addresses lead to the memory again. An
    /// error names the step that failed.
    pub fn wake(&mut self) -> Result<(), &'static str> {
        let Some(kept) = self.kept.take() else { return Ok(()) };
        // It did not sleep, or the firmware lit the same again.
        let same = self.chip.r(0x4_5404) != !0
            && self.chip.heads().is_ok_and(|now| {
                self.lit().all(|h| now.iter().flatten().any(|n| (n.pipe, n.port, n.timing) == (h.pipe, h.port, h.timing))) && now.iter().flatten().count() == self.lit().count()
            });
        if same && self.light() {
            return Ok(());
        }
        self.dark = false;
        self.chip.wake(&kept)?;
        let mut ok = Ok(());
        for i in 0..HEADS {
            let Some(h) = self.heads[i] else { continue };
            if !self.start(&h) {
                self.heads[i] = None;
                if i == 0 {
                    ok = Err("the first screen did not light");
                }
            }
        }
        self.again();
        ok
    }
}
