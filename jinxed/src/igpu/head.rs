//! A head: the pipe, the transcoder and the port that together light one
//! screen. Read from the registers as the firmware left them, or made for
//! another screen; switched on and off as a whole.

use super::mode::{window, Mode};
use super::pll::{self, Set};
use super::port::{Dp, Link, Signals, WIRED};
use super::{rmw, wait, Chip, Family};
use crate::device::Regs;

/// The transcoder of a laptop's panel, up to Ice Lake.
pub const PANEL_TRANS: u8 = 4;
/// Blocks of the display buffer the pointer is given.
const POINTER_BLOCKS: u32 = 32;
/// In place of a PLL that is not known.
const UNKNOWN: u8 = 0xFF;
/// The pointer's picture is this many pixels wide and high.
pub const POINTER: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Head {
    pub pipe: u8,
    pub trans: u8,
    pub port: u8,
    pub pll: u8,
    pub set: Set,
    pub link: Link,
    pub panel: bool,
    /// kHz: of the link for DisplayPort, of the pixels for HDMI.
    pub rate: u32,
    /// The transcoder's function, configuration, and what the screen is told
    /// of the colours.
    func: u32,
    conf: u32,
    msa: u32,
    misc: u32,
    pub timing: [u32; 6],
    ratio: [u32; 4],
    /// The port's register, and its signals.
    buf: u32,
    signals: Signals,
    /// Everything about it was understood, so that it can be switched off
    /// and on again.
    pub whole: bool,
}

/// The registers of a pipe's picture; the last makes them count.
const SHOWN: [u64; 38] = [
    0x6_001C, 0x6_8180, 0x6_8188, 0x6_8194, 0x6_8170, 0x6_8174, 0x6_8280, 0x6_8274, 0x7_0140, 0x7_0144, 0x7_0148, 0x7_014C, 0x7_0150, 0x7_0154, //
    0x7_0158, 0x7_015C, 0x7_0168, 0x7_017C, 0x7_0080, 0x7_0088, 0x7_0084, 0x7_01CC, 0x7_0240, 0x7_0244, 0x7_0248, 0x7_024C, 0x7_0250, 0x7_0254, //
    0x7_0258, 0x7_025C, 0x7_0268, 0x7_027C, 0x7_0188, 0x7_018C, 0x7_0190, 0x7_01A4, 0x7_0180, 0x7_019C,
];

/// What `Chip::show` changes of a pipe.
pub type Shadow = [u32; SHOWN.len()];

fn trans_at(trans: u8) -> u64 {
    if trans == PANEL_TRANS {
        0x6_F000
    } else {
        0x6_0000 + 0x1000 * trans as u64
    }
}

impl Head {
    /// The size of the screen itself.
    pub fn native(&self) -> (u32, u32) {
        Mode::read(self.timing).size()
    }

    /// Of the pixels, from the ratio to the link's; HDMI's is the link's.
    pub fn clock(&self) -> u32 {
        match self.link {
            Link::Hdmi => self.rate,
            // Twice what any of these chips can, if the registers say more.
            Link::Dp(_) => (self.rate as u64 * self.ratio[2] as u64 / self.ratio[3].max(1) as u64).min(2_000_000) as u32,
        }
    }

    /// The bits of the port's register that say how strong its signals are.
    pub fn strength(&self) -> u32 {
        self.buf & 0xF << 24
    }

    pub fn mode(&self) -> Mode {
        Mode { clock: self.clock(), ..Mode::read(self.timing) }
    }
}

/// The part of the display buffer a pipe has: its first block, and the one
/// after its last.
pub type Blocks = (u32, u32);

/// What a pipe shows: the picture's size, and where the pointer's is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shown {
    pub size: (u32, u32),
    /// Bytes from one line to the next.
    pub pitch: u32,
    /// Graphics addresses.
    pub at: u32,
    pub pointer: u32,
    pub blocks: Blocks,
}

impl<R: Regs> Chip<R> {
    fn pipe(&self, pipe: u8, at: u64) -> u64 {
        at + 0x1000 * pipe as u64
    }

    pub fn r(&self, at: u64) -> u32 {
        self.r.r32(at)
    }

    fn w(&self, at: u64, v: u32) {
        self.r.w32(at, v)
    }

    /// The heads that are lit, as far as they can be told apart. An error
    /// is one that is lit in a way not known here.
    pub fn heads(&self) -> Result<[Option<Head>; 4], &'static str> {
        let mut all = [None; 4];
        let mut n = 0;
        let new = self.family >= Family::TigerLake;
        if self.family >= Family::IceLake && [0x6_B400, 0x6_BC00].iter().any(|at| self.r(*at) >> 31 != 0) {
            return Err("a DSI panel");
        }
        for trans in 0..=PANEL_TRANS {
            if (new && trans == PANEL_TRANS) || (!new && trans == 3) {
                continue;
            }
            let at = trans_at(trans);
            let func = self.r(at + 0x400);
            let conf = self.r(at + 0x1_0008);
            // All ones: no power there.
            if func >> 31 == 0 || conf >> 31 == 0 || func == !0 || conf == !0 {
                continue;
            }
            if new && self.r(at + 0x420) >> 31 != 0 {
                return Err("pictures that come when they like");
            }
            // A panel that shows what it has kept, when nothing changes.
            if self.r(at + 0x800) >> 31 != 0 || self.r(at + 0x900) >> 31 != 0 {
                return Err("a panel that refreshes itself");
            }
            let pipe = match (trans, func >> 12 & 7) {
                (PANEL_TRANS, 0 | 4) => 0,
                (PANEL_TRANS, 5) => 1,
                (PANEL_TRANS, 6) => 2,
                (PANEL_TRANS, _) => return Err("a panel on no pipe"),
                _ => trans,
            };
            let port = match (trans, new) {
                (PANEL_TRANS, _) => 0,
                (_, false) => (func >> 28 & 7) as u8,
                (_, true) => match func >> 27 & 0xF {
                    0 => return Err("a pipe without a port"),
                    p => p as u8 - 1,
                },
            };
            let dp = match func >> 24 & 7 {
                0 | 1 => false,
                2 => true,
                _ => return Err("screens in a row on one port, or VGA"),
            };
            let timing = core::array::from_fn(|i| self.r(at + 4 * i as u64));
            let ratio = [0x30, 0x34, 0x40, 0x44].map(|o| self.r(at + o));
            let known = self.family.drives(port);
            let pll = if known { self.pll_of(port) } else { None }.unwrap_or(UNKNOWN);
            // Compressed pictures are not set up again.
            let squeezed = match pipe {
                0 if new => self.r(0x7_8004) >> 31 != 0,
                0 => self.family >= Family::IceLake && self.r(0x6_7404) >> 31 != 0,
                p => self.family >= Family::IceLake && self.r(0x7_8004 + 0x200 * p as u64) >> 31 != 0,
            };
            // On Ice Lake and later, a PLL past the first two has its
            // registers elsewhere.
            let whole = !squeezed && pll < if self.family.is_skylake() { 4 } else { 2 };
            let head = Head {
                pipe,
                trans,
                port,
                pll,
                set: if whole { pll::read(self.r, self.family, pll) } else { Set::default() },
                link: if dp { Link::Dp(Dp { lanes: (func >> 1 & 7) as u8 + 1, aux: port, ..Dp::default() }) } else { Link::Hdmi },
                // Port A is a panel's, but on desktops from Rocket Lake on;
                // the maker's table knows better.
                panel: trans == PANEL_TRANS,
                rate: 0,
                func,
                conf,
                msa: self.r(at + 0x410),
                misc: self.r(self.pipe(pipe, 0x7_0030)),
                timing,
                ratio,
                buf: self.r(self.buf(port)),
                signals: if known { self.signals(port) } else { [0; 20] },
                whole,
            };
            all[n] = Some(head);
            n += 1;
        }
        Ok(all)
    }

    /// Whether the first plane of `pipe` shows `size` pixels of 32 bits from
    /// graphics address `at` on, and it alone.
    pub fn shows(&self, pipe: u8, size: (u32, u32), pitch: u32, at: u32) -> Result<(), &'static str> {
        let p = |o| self.r(self.pipe(pipe, o));
        let ctl = p(0x7_0180);
        let checks = [
            (ctl >> 31 != 0, "the first plane is off"),
            (ctl >> 24 & 0xF == 4 && ctl >> 20 & 1 == 0, "other pixels"),
            (ctl >> 10 & 7 == 0 && ctl & 3 == 0, "tiles, or turned"),
            (p(0x7_0190) & 0x1FFF_1FFF == size.0 - 1 | (size.1 - 1) << 16, "another size"),
            ((p(0x7_0188) & 0xFFF) * 64 == pitch, "other lines"),
            (p(0x7_019C) & !0xFFF == at && p(0x7_01A4) == 0 && p(0x7_018C) == 0, "another place"),
            ((1..if self.family.is_skylake() { 3 } else { 7 }).all(|n| p(0x7_0180 + 0x100 * n) >> 31 == 0), "more planes"),
            (p(0x7_0080) & 0x27 == 0, "a pointer already"),
        ];
        checks.into_iter().find(|c| !c.0).map_or(Ok(()), |c| Err(c.1))
    }

    /// What `show` changes, to put it back with `replace`.
    pub fn plane(&self, pipe: u8) -> Shadow {
        SHOWN.map(|at| self.r(self.shown_at(pipe, at)))
    }

    pub fn replace(&self, pipe: u8, was: &Shadow) {
        SHOWN.iter().zip(was).for_each(|(at, v)| self.w(self.shown_at(pipe, *at), *v));
    }

    fn shown_at(&self, pipe: u8, at: u64) -> u64 {
        at + pipe as u64 * if at >> 12 == 0x68 { 0x800 } else { 0x1000 }
    }

    pub fn blocks(&self, pipe: u8) -> Blocks {
        let v = self.r(self.pipe(pipe, 0x7_027C));
        // The register has the last one.
        (v & 0xFFF, (v >> 16 & 0xFFF) + 1)
    }

    /// Waits for the next picture of a pipe that runs.
    pub fn next_picture(&self, pipe: u8) -> bool {
        let at = self.pipe(pipe, 0x7_0040);
        let now = self.r(at);
        self.r.until(60_000, || self.r(at) != now)
    }

    /// How much of the buffer must be full before the memory may take 50 us
    /// to answer (it can while its clock changes): blocks and lines, for
    /// `width` pixels.
    fn need(&self, width: u32, m: &Mode) -> (u32, u32) {
        let line_ns = (m.across[3] as u64 * 1_000_000 / m.clock.max(1) as u64).max(1) as u32;
        let lines = 50_000u32.div_ceil(line_ns);
        (lines * ((width * 4).div_ceil(512) + 1) + 1, lines)
    }

    /// Whether `blocks` are enough for a picture `width` wide in `m`.
    pub fn enough(&self, (from, to): Blocks, width: u32, m: &Mode) -> bool {
        let (need, lines) = self.need(width, m);
        let pointer = self.need(POINTER as u32, m).0;
        lines <= 31 && from + POINTER_BLOCKS < to && need * 11 / 10 + 2 < to - from - POINTER_BLOCKS && pointer * 11 / 10 + 2 < POINTER_BLOCKS
    }

    /// The levels from which on the pipe asks the memory for more: only the
    /// first is used, so that the memory never sleeps under a picture.
    fn water(&self, at: u64, width: u32, m: &Mode) {
        let (blocks, lines) = self.need(width, m);
        // A Skylake's first level has no lines.
        let lines = if self.family.is_skylake() { 0 } else { lines };
        let first = 1 << 31 | lines << 14 | blocks;
        self.w(at, first);
        for i in 1..8 {
            // From Tiger Lake on, the seventh is for a memory whose clock
            // may change.
            let v = if i == 6 && self.family >= Family::TigerLake { first } else { 0 };
            self.w(at + 4 * i, v);
        }
        self.w(at + 0x28, 0);
    }

    /// The picture of `s` on `head`, as large as fits, and the pointer's off.
    /// All of it counts from the pipe's next picture on.
    pub fn show(&self, head: &Head, s: &Shown) {
        let p = |o| self.pipe(head.pipe, o);
        let native = head.native();
        let m = head.mode();
        // Off while its size changes: a black picture rather than a wrong one.
        self.hide(head);
        self.w(p(0x6_001C), (s.size.0 - 1) << 16 | (s.size.1 - 1));
        self.scale(head.pipe, s.size, native);
        let (from, to) = s.blocks;
        self.w(p(0x7_027C), from | (to - POINTER_BLOCKS - 1) << 16);
        self.w(p(0x7_017C), (to - POINTER_BLOCKS) | (to - 1) << 16);
        self.water(p(0x7_0240), s.size.0, &m);
        self.water(p(0x7_0140), POINTER as u32, &m);
        if !self.family.is_skylake() {
            self.w(p(0x7_01CC), 1 << 13);
        }
        self.w(p(0x7_0188), s.pitch / 64);
        self.w(p(0x7_018C), 0);
        self.w(p(0x7_0190), (s.size.0 - 1) | (s.size.1 - 1) << 16);
        self.w(p(0x7_01A4), 0);
        // On, 32 bits a pixel, blue first, no table of colours of its own.
        let plain = if self.family.is_skylake() { 1 << 13 } else { 0 };
        self.w(p(0x7_0180), 1 << 31 | 4 << 24 | plain | self.turns());
        self.w(p(0x7_019C), s.at);
        self.pointer(head.pipe, None, s.pointer);
    }

    /// How often a plane's turn comes (Intel's workaround 22012358565; it
    /// counts where `light` says so).
    fn turns(&self) -> u32 {
        if self.family == Family::AlderLakeP { 1 << 28 } else { 0 }
    }

    pub fn hide(&self, head: &Head) {
        let p = |o| self.pipe(head.pipe, o);
        self.w(p(0x7_0080), 0);
        self.w(p(0x7_0084), 0);
        self.w(p(0x7_0180), 0);
        self.w(p(0x7_019C), 0);
        self.next_picture(head.pipe);
    }

    /// The pipe's first scaler makes `src` as large as `dst` allows, or is
    /// off if they are the same.
    fn scale(&self, pipe: u8, src: (u32, u32), dst: (u32, u32)) {
        let at = 0x6_8100 + 0x800 * pipe as u64;
        let second = at + 0x100;
        self.w(second + 0x80, 0);
        self.w(second + 0x74, 0);
        if src == dst {
            self.w(at + 0x80, 0);
            self.w(at + 0x70, 0);
            self.w(at + 0x74, 0);
            return;
        }
        let [x, y, w, h] = window(src, dst);
        // Where the first pixel is looked for: the middle of its share.
        let phase = |src: u32, dst: u32| {
            let v = (((src as u64) << 16) / dst.max(1) as u64) as i32 / 2 - 0x8000;
            if v < 0 { ((v + 0x1_0000) as u32 >> 2) & 0xFFFE } else { ((v as u32 >> 2) & 0xFFFE) | 1 }
        };
        self.w(at + 0x80, 1 << 31);
        self.w(at + 0x88, phase(src.1, h));
        self.w(at + 0x94, phase(src.0, w));
        self.w(at + 0x70, x << 16 | y);
        self.w(at + 0x74, w << 16 | h);
    }

    /// The picture at graphics address `at` from the next one on: nothing
    /// tears.
    pub fn flip(&self, pipe: u8, at: u32) {
        self.w(self.pipe(pipe, 0x7_019C), at);
    }

    /// The one it shows now.
    pub fn showing(&self, pipe: u8) -> u32 {
        self.r(self.pipe(pipe, 0x7_01AC)) & !0xFFF
    }

    /// The pointer at a place of the picture, or away.
    pub fn pointer(&self, pipe: u8, at: Option<(i32, i32)>, picture: u32) {
        let p = |o| self.pipe(pipe, o);
        // 64 pixels wide, with what shows through.
        self.w(p(0x7_0080), if at.is_some() { 0x27 | self.turns() } else { 0 });
        let half = |v: i32| v.unsigned_abs().min(0x3FFF) | ((v < 0) as u32) << 15;
        let (x, y) = at.unwrap_or((0, 0));
        self.w(p(0x7_0088), half(x) | half(y) << 16);
        // Now all of it counts.
        self.w(p(0x7_0084), picture);
    }

    /// Switches a head off, from the picture to the clock.
    pub fn off(&self, head: &Head) {
        let at = trans_at(head.trans);
        if head.panel {
            self.panel_dark();
        }
        if self.r(at + 0x1_0008) >> 31 != 0 {
            self.hide(head);
            rmw(self.r, at + 0x1_0008, 1 << 31, 0);
            wait(self.r, 100_000, at + 0x1_0008, 1 << 30, 0);
        }
        // With the port's number and the kind of link.
        let port = if self.family >= Family::TigerLake { 0xF << 27 } else { 7 << 28 };
        rmw(self.r, at + 0x400, 1 << 31 | port | 7 << 24, 0);
        if self.family >= Family::IceLake {
            self.w(at + 0x404, 0);
        }
        self.scale(head.pipe, (1, 1), (1, 1));
        if let Link::Dp(dp) = head.link {
            super::ddc::Aux::new(self.r, dp.aux).write(0x600, &[2]);
        }
        if self.family < Family::TigerLake {
            self.feed(head.trans, None);
        }
        match head.link {
            Link::Dp(_) => self.link_off(head.port, head.trans),
            Link::Hdmi => self.buf_off(head.port),
        }
        if self.family >= Family::TigerLake {
            self.feed(head.trans, None);
        }
        self.w(at + 0x400, 0);
        if head.panel {
            self.panel_off();
        }
        self.clock(head.port, None);
        if head.pll != UNKNOWN && !self.shares(head.port, head.pll) {
            pll::off(self.r, self.family, head.pll);
        }
    }

    /// The clock of a transcoder comes from a port.
    fn feed(&self, trans: u8, port: Option<u8>) {
        if trans == PANEL_TRANS {
            return;
        }
        let shift = if self.family >= Family::TigerLake { 28 } else { 29 };
        // Alder Lake counts PHYs here.
        let of = |p| if self.family >= Family::AlderLakeS { self.family.phy(p).unwrap_or(p) } else { p };
        self.w(0x4_6140 + 4 * trans as u64, port.map_or(0, |p| (of(p) as u32 + 1) << shift));
    }

    /// Switches a head on that is off, with no picture yet. `fresh`: it was
    /// never lit, so the strength of its signals is found out; else it is as
    /// kept. False leaves it off.
    pub fn on(&self, head: &Head, fresh: bool) -> bool {
        let ok = self.light(head, fresh);
        if !ok {
            self.off(head);
        }
        ok
    }

    fn light(&self, head: &Head, fresh: bool) -> bool {
        let (r, at, port) = (self.r, trans_at(head.trans), head.port);
        let new = self.family >= Family::TigerLake;
        let aux = match head.link {
            Link::Dp(dp) => Some(dp.aux),
            Link::Hdmi => None,
        };
        if !self.port_power(port, aux, head.panel) || !pll::on(r, self.family, head.pll, &head.set) {
            return false;
        }
        if head.panel && !self.panel_on() {
            return false;
        }
        self.clock(port, Some(head.pll));
        if !fresh {
            self.w(self.buf(port), head.buf & WIRED);
            self.set_signals(port, &head.signals);
        }
        let how = head.strength();
        if let Link::Dp(dp) = head.link {
            if new {
                self.feed(head.trans, Some(port));
                self.w(at + 0x400, head.func & !(1 << 31));
            }
            if fresh && self.family.is_skylake() {
                super::phy::skylake(r, self.id, port, false, 0, dp.boost);
            }
            if self.train(port, head.trans, &dp, head.rate, fresh, how).is_none() {
                return false;
            }
        }
        if !new || head.link == Link::Hdmi {
            self.feed(head.trans, Some(port));
        }
        self.w(self.pipe(head.pipe, 0x7_0030), head.misc);
        for (o, v) in [0x30, 0x34, 0x40, 0x44].into_iter().zip(head.ratio) {
            self.w(at + o, v);
        }
        self.w(at + 0x410, head.msa);
        for (i, v) in head.timing.into_iter().enumerate() {
            self.w(at + 4 * i as u64, v);
        }
        if self.family >= Family::AlderLakeP {
            // The blank starts with the last line shown.
            self.w(at + 0x7C, 0);
            rmw(r, self.pipe(head.pipe, 0x7_0028), 0, 1 << 13);
        }
        if self.family >= Family::IceLake {
            // The pixels as they are drawn (Intel's workarounds 1153 and
            // 1605353570); no way back by itself from a lack of them.
            let back = if self.family == Family::AlderLakeP { 1 << 30 } else { 0 };
            rmw(r, self.pipe(head.pipe, 0x7_0038), 0, 1 << 7 | 1 << 15 | back);
        }
        if head.trans != PANEL_TRANS {
            self.w(at + 0x2C, 0);
        }
        let native = head.native();
        self.w(self.pipe(head.pipe, 0x6_001C), (native.0 - 1) << 16 | (native.1 - 1));
        let m = head.mode();
        let line = (m.across[3] as u64 * 8000).div_ceil(m.clock.max(1) as u64) as u32;
        self.w(0x4_5270 + 4 * head.pipe as u64, line.min(0x1FF));
        if self.family >= Family::IceLake {
            self.w(at + 0x404, 0);
        }
        // HDMI as DVI: what it says of its pictures and its sound is lost.
        let dvi = if head.link == Link::Hdmi { 1 << 24 } else { 0 };
        self.w(at + 0x400, head.func | dvi | 1 << 31);
        let conf = at + 0x1_0008;
        self.w(conf, head.conf & !(3 << 30));
        rmw(r, conf, 0, 1 << 31);
        if !wait(r, 100_000, conf, 1 << 30, 1 << 30) {
            return false;
        }
        if head.link == Link::Hdmi {
            if self.family.is_skylake() {
                // Display WA #1143; port A's bits are with the panel's
                // transcoder, the others' one further than theirs.
                let (chicken, bits) = ([0x4_20CC, 0x4_20C0, 0x4_20C4, 0x4_20C8][port as usize & 3], 3 << 18);
                rmw(r, chicken, 0, bits);
                r.delay(1);
                rmw(r, chicken, bits, 0);
            }
            self.power_lanes(port, 4);
            self.buf_on(port, how | if self.family >= Family::TigerLake { 0 } else { 3 << 1 });
        }
        if head.panel {
            self.panel_light();
        }
        self.next_picture(head.pipe)
    }

    /// Reads what only the screen's end of the link knows; needed before it
    /// can be switched off. `aux`: the maker's channel for the port.
    pub fn learn(&self, head: &mut Head, aux: u8) {
        match &mut head.link {
            Link::Dp(dp) => {
                dp.aux = aux;
                let (mut set, mut row) = ([0; 7], [0; 1]);
                let a = super::ddc::Aux::new(self.r, aux);
                if !a.read(0x100, &mut set) {
                    head.whole = false;
                    return;
                }
                dp.enhanced = set[1] >> 7 != 0;
                dp.levels = [set[3], set[4], set[5], set[6]].map(|l| l & 0x3F);
                if set[0] == 0 {
                    // The screen's table of speeds, in 200 kHz.
                    let mut table = [0; 16];
                    if !a.read(0x115, &mut row) || !a.read(0x10, &mut table) {
                        head.whole = false;
                        return;
                    }
                    let i = 2 * (row[0] & 7) as usize;
                    head.rate = u16::from_le_bytes([table[i], table[i + 1]]) as u32 * 20;
                } else {
                    head.rate = set[0] as u32 * 27_000;
                }
                dp.speed = [set[0], row[0]];
                head.whole &= set[1] & 0x1F == dp.lanes && (162_000..=810_000).contains(&head.rate);
            }
            Link::Hdmi => {
                // Faster ones need the screen told about it.
                head.rate = pll::hdmi_clock(self.family, self.reference, self.half, &head.set);
                head.whole &= head.func & 0x11 == 0 && (25_000..=340_000).contains(&head.rate);
            }
        }
    }

    /// The new head's own strength of signals, once it is lit.
    pub fn keep_signals(&self, head: &mut Head) {
        head.signals = self.signals(head.port);
        head.buf = self.r(self.buf(head.port));
        if let Link::Dp(dp) = &mut head.link {
            let mut levels = [0; 4];
            super::ddc::Aux::new(self.r, dp.aux).read(0x103, &mut levels);
            dp.levels = levels.map(|l| l & 0x3F);
        }
    }

    /// A head for another screen, on a pipe and a PLL that are free.
    pub fn plan(&self, pipe: u8, port: u8, pll: u8, mode: &Mode, link: Link, rate: u32) -> Option<Head> {
        let new = self.family >= Family::TigerLake;
        let select = if new { (port as u32 + 1) << 27 } else { (port as u32) << 28 };
        let up = (mode.up.1 as u32) << 17 | (mode.up.0 as u32) << 16;
        let (set, func, ratio) = match link {
            // As DVI, which every HDMI screen takes.
            Link::Hdmi => (pll::hdmi(self.family, self.reference, self.half, mode.clock)?, 1 << 24, [0; 4]),
            Link::Dp(dp) => {
                let ratio = |m: u64, n: u64| {
                    let out = n.next_power_of_two().min(0x80_0000);
                    [(m * out / n) as u32, out as u32]
                };
                let [m, n] = ratio(24 * mode.clock as u64, rate as u64 * dp.lanes as u64 * 8);
                let [lm, ln] = ratio(mode.clock as u64, rate as u64);
                let set = pll::dp(self.family, self.reference, self.half, rate)?;
                (set, 2 << 24 | (dp.lanes as u32 - 1) << 1, [63 << 25 | m, n, lm, ln])
            }
        };
        let mut timing = mode.registers();
        if self.family >= Family::AlderLakeP {
            timing[4] &= !0xFFFF;
        }
        Some(Head {
            pipe,
            trans: pipe,
            port,
            pll,
            set,
            link,
            panel: false,
            rate,
            func: select | func | up,
            conf: 0,
            // The picture's clock is the link's own; eight bits a colour.
            msa: 0x21,
            misc: if new { 1 << 8 } else { 0 },
            timing,
            ratio,
            buf: 0,
            signals: [0; 20],
            whole: true,
        })
    }
}
