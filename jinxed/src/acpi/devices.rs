//! What the machine's ACPI code knows of the battery, the power supply, the
//! lid, the buttons, the temperature and how bright a panel is, and the events that say something
//! changed.
//!
//! Everything is looked at now and then (`poll`), a slice at a time: a
//! method that reads a slow controller, or sleeps, holds no one up.

use core::fmt::Write;

use super::aml::mem::Val;
use super::aml::names::ROOT;
use super::aml::{Host, Machine, Run};
use super::ec::Ec;
use super::i2c;
use super::Events;

/// Steps of a method run in one `poll`.
const SLICE: u32 = 2000;
/// Looks at the events, ms apart; at the battery and the temperature, for
/// machines that do not say when they change.
const LOOK_MS: u64 = 200;
const READ_MS: u64 = 15_000;
/// Time the devices may take at boot in all, in units of 100 ns: 4 s.
const BOOT_TIME: u64 = 40_000_000;
/// The same event again and again, with no pause: it is broken. As many of
/// the controller's, and it waits for the next look like all the rest.
const STORM: u32 = 50;
/// A power button press the machine tells twice (in the chipset and by a
/// method, or as it goes down and up) is one, for so many ms.
const PRESS_MS: u64 = 1000;

pub const BATTERIES: usize = 3;
const ZONES: usize = 6;

/// The percent at which jinxed warns, and where a new warning is possible.
const LOW: u8 = 10;
const LOW_OVER: u8 = 15;

/// Bits of `Devices::due`, one for each thing to read: the batteries'
/// presence, what they are and how they are, the supply, the lid, the
/// zones.
const HERE: usize = 0;
const INFO: usize = HERE + BATTERIES;
const STATE: usize = INFO + BATTERIES;
const SUPPLY: usize = STATE + BATTERIES;
const LID: usize = SUPPLY + 1;
const ZONE: usize = LID + 1;
const LEVELS: usize = ZONE + ZONES;
const LEVEL: usize = LEVELS + 1;
const READS: usize = LEVEL + 1;
const REGULAR: u32 = bits(STATE, BATTERIES) | 1 << SUPPLY | bits(ZONE, ZONES);

const fn bits(from: usize, n: usize) -> u32 {
    ((1 << n) - 1) << from
}

/// PM1 status and enable: the power button.
const BUTTON: u32 = 1 << 8;
/// PM1 status: the machine woke.
const WOKE: u32 = 1 << 15;

/// Suspend to RAM and soft off, as `\_S3_` and `\_S5_` are numbered.
pub const SUSPEND: u8 = 3;
pub const OFF: u8 = 5;
const DEEP: u64 = SUSPEND as u64;

/// What may wake the machine: the lid, the buttons, and the keyboards and
/// mice that are not on USB.
// shortcut: no USB keyboard, which needs its controller left able to wake,
// when a PC has nothing else to wake it.
const WAKERS: [&str; 10] = ["PNP0C0D", "PNP0C0C", "PNP0C0E", "PNP0303", "PNP030B", "PNP0320", "PNP0F13", "PNP0F03", "PNP0F0E", "PNP0F12"];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Text {
    buf: [u8; 24],
    len: u8,
}

impl Text {
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.buf[..self.len as usize]).unwrap_or("")
    }
}

impl Write for Text {
    /// What does not fit is left out, and what is not plain text.
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for b in s.bytes().filter(|b| (0x20..0x7F).contains(b)) {
            if let Some(to) = self.buf.get_mut(self.len as usize) {
                *to = b;
                self.len += 1;
            }
        }
        Ok(())
    }
}

/// One battery, or all of them as one (`State::battery`). Amounts are in
/// mWh, or mAh if `amps`; 0 is "not known".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Battery {
    pub here: bool,
    pub amps: bool,
    pub design: u32,
    pub full: u32,
    pub left: u32,
    /// What it gives or takes now, in mW or mA.
    pub rate: u32,
    pub mv: u32,
    pub cycles: u32,
    pub charging: bool,
    pub discharging: bool,
    pub model: Text,
}

impl Battery {
    /// What it holds when full, or held when new if that is not known.
    fn capacity(&self) -> u32 {
        if self.full != 0 { self.full } else { self.design }
    }

    /// `None` when the machine does not say enough.
    pub fn percent(&self) -> Option<u8> {
        let full = self.capacity();
        (self.here && full != 0 && self.left != UNKNOWN).then(|| (self.left as u64 * 100 / full as u64).min(100) as u8)
    }

    /// Minutes until it is empty, or full while it charges.
    pub fn minutes(&self) -> Option<u32> {
        let much = match (self.discharging, self.charging) {
            (true, _) => self.left,
            (_, true) => self.capacity().saturating_sub(self.left),
            _ => return None,
        };
        let m = (much as u64 * 60).checked_div(self.rate as u64)?;
        (self.left != UNKNOWN && m < 100 * 60).then_some(m as u32)
    }
}

const UNKNOWN: u32 = u32::MAX;

/// Screens whose brightness the machine sets, and how many levels each has.
const PANELS: usize = 8;
const MAX_LEVELS: usize = 101;
/// `_ADR` of Intel's graphics on the PCI bus: the panel of a laptop with two
/// graphics cards is nearly always on it.
const INTEL_GRAPHICS: u64 = 0x2_0000;
/// The darkest jinxed goes, in percent: what is on the screen can still be
/// read.
pub const DARKEST: u8 = 5;

/// What a panel can be set to (`_BCL`), in percent, darkest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Levels {
    list: [u8; MAX_LEVELS],
    n: u8,
}

impl Levels {
    pub const NONE: Levels = Levels { list: [0; MAX_LEVELS], n: 0 };

    pub fn as_slice(&self) -> &[u8] {
        &self.list[..self.n as usize]
    }

    /// The level nearest to `percent`, never one that may be dark unless
    /// there is no other.
    pub fn nearest(&self, percent: u8) -> Option<u8> {
        let all = self.as_slice();
        let lit = all.iter().filter(|&&l| l >= DARKEST);
        lit.min_by_key(|l| l.abs_diff(percent)).or(all.last()).copied()
    }
}

/// Everything jinxed shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub batteries: [Battery; BATTERIES],
    /// Is the machine on mains? `None`: it does not say.
    pub mains: Option<bool>,
    pub lid_open: Option<bool>,
    /// The hottest zone, in tenths of a degree Celsius.
    pub temperature: Option<i32>,
    /// Keyboards, touchpads and touch screens on an I2C bus.
    pub i2c_inputs: u32,
}

impl State {
    /// All the batteries as one; `None` if there is none.
    pub fn battery(&self) -> Option<Battery> {
        // One that says enough, if there is one.
        let here = || self.batteries.iter().enumerate().filter(|(_, b)| b.here);
        let (first, mut sum) = here().find(|(_, b)| b.percent().is_some()).or(here().next()).map(|(i, b)| (i, *b))?;
        for (_, b) in here().filter(|(i, b)| *i != first && b.amps == sum.amps && b.percent().is_some()) {
            sum.full = sum.capacity().saturating_add(b.capacity());
            sum.design = sum.design.saturating_add(b.design);
            sum.left = sum.left.saturating_add(b.left).min(UNKNOWN - 1);
            sum.rate = sum.rate.saturating_add(b.rate);
            sum.charging |= b.charging;
            sum.discharging |= b.discharging;
        }
        Some(sum)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    PowerButton,
    Lid { open: bool },
    /// The battery is nearly empty: its percent.
    Low(u8),
    Hot(Hot),
    /// The panel's levels are known, at the start and after a sleep.
    Levels,
    /// The panel's level was set, as far as the machine says.
    Dimmed,
    /// A key for the brightness: more of it, or less.
    Brighter(bool),
}

/// Keys of laptops that come from the machine's ACPI code, not from the
/// keyboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hot {
    Louder,
    Quieter,
    Mute,
    Microphone,
    Wireless,
}

/// ThinkPads and Asus's laptops, which queue their keys and tell them. As
/// OpenBSD's acpithinkpad.c and acpiasus.c have them:
///
/// Copyright (c) 2008 joshua stein <jcs@openbsd.org>
///
/// Permission to use, copy, modify, and distribute this software for any
/// purpose with or without fee is hereby granted, provided that the above
/// copyright notice and this permission notice appear in all copies.
///
/// Copyright (c) 2007, 2008 Jared D. McNeill <jmcneill@invisible.ca>
/// All rights reserved. Redistribution and use in source and binary forms,
/// with or without modification, are permitted provided that the following
/// conditions are met: 1. Redistributions of source code must retain the
/// above copyright notice, this list of conditions and the following
/// disclaimer. 2. Redistributions in binary form must reproduce the above
/// copyright notice, this list of conditions and the following disclaimer in
/// the documentation and/or other materials provided with the distribution.
///
/// THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHORS DISCLAIM ALL WARRANTIES
/// WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
/// MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE. IN NO EVENT SHALL
/// THE AUTHORS BE LIABLE FOR ANY SPECIAL, DIRECT, INDIRECT, INCIDENTAL,
/// EXEMPLARY OR CONSEQUENTIAL DAMAGES (INCLUDING PROCUREMENT OF SUBSTITUTE
/// GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS
/// INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN
/// CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE),
/// ARISING OUT OF OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS
/// SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
///
/// shortcut: other makers' keys (WMI, Intel's "HID events") are left out:
/// add them when there is a source that is not under the GPL.
const THINKPADS: [&str; 3] = ["IBM0068", "LEN0068", "LEN0268"];
const ASUS: [&str; 2] = ["ATK0100", "ATK0101"];
/// The key of a ThinkPad for the microphone, off until asked for, among the
/// 32 it can tell.
const MICROPHONE: u64 = 27;
/// Keys taken for one event, at most: a queue without end holds nothing up.
const KEYS: u8 = 8;

/// The method being run, and what its value is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Job {
    Idle,
    /// Bit `n` of `due`.
    Read(u8),
    /// A general event, its number, and whether its status stays up until
    /// what it is about was seen to.
    Gpe(u8, bool),
    /// The embedded controller's.
    Query,
    /// The next key of a ThinkPad.
    Key,
    /// The panel's level is set.
    Dim,
}

pub struct Devices<'a> {
    pub machine: Machine<'a>,
    events: Events,
    /// The nodes (`ROOT`: none).
    batteries: [u32; BATTERIES],
    supply: u32,
    lid: u32,
    zones: [u32; ZONES],
    heat: [Option<i32>; ZONES],
    /// A button may be there twice (`PNP0C0C`).
    buttons: [u32; 2],
    controller: u32,
    /// The device that tells a ThinkPad's keys, how many more to ask it for,
    /// and Asus's.
    thinkpad: u32,
    keys: u8,
    asus: u32,
    hot: Option<Hot>,
    /// Input devices on I2C.
    inputs: [u32; i2c::MAX],
    /// Screens with levels, and the one jinxed sets (`ROOT`: none).
    panels: [u32; PANELS],
    panel: u32,
    levels: Levels,
    /// What the machine says it is at.
    level: Option<u8>,
    /// The level to set.
    want: Option<u8>,
    /// Steps of the brightness keys that were not told yet.
    steps: i8,
    /// To tell: `Event::Levels`, `Event::Dimmed`.
    has_levels: bool,
    dimmed: bool,
    /// General events that have a method.
    known: [u8; 32],
    storm: u32,
    /// Events of the controller since it last had none.
    queries: u32,
    job: Job,
    /// When there is more to do for what is `due` or runs; when to look at
    /// the events, and to read everything again.
    wake: u64,
    look: u64,
    regular: u64,
    due: u32,
    /// Bits of `due` that got no answer: asked again with the regular ones.
    again: u32,
    /// The batteries whose `_BIX` failed: `_BIF` is asked first.
    old: [bool; BATTERIES],
    /// An event was seen to: what is due comes before the next one, or a
    /// controller that always has one more would keep it from being read.
    turn: bool,
    state: State,
    pressed: bool,
    /// Until then a press is still the last one.
    same_press: u64,
    lid_told: Option<bool>,
    warned: bool,
}

impl<'a> Devices<'a> {
    /// Around a machine whose tables are loaded.
    pub fn new(machine: Machine<'a>, events: Events) -> Self {
        Devices {
            machine,
            events,
            batteries: [ROOT; BATTERIES],
            supply: ROOT,
            lid: ROOT,
            zones: [ROOT; ZONES],
            heat: [None; ZONES],
            buttons: [ROOT; 2],
            controller: ROOT,
            thinkpad: ROOT,
            keys: 0,
            asus: ROOT,
            hot: None,
            inputs: [ROOT; i2c::MAX],
            panels: [ROOT; PANELS],
            panel: ROOT,
            levels: Levels::NONE,
            level: None,
            want: None,
            steps: 0,
            has_levels: false,
            dimmed: false,
            known: [0; 32],
            storm: 0,
            queries: 0,
            job: Job::Idle,
            wake: 0,
            look: 0,
            regular: 0,
            turn: false,
            due: bits(HERE, BATTERIES) | 1 << LID | 1 << LEVELS,
            again: 0,
            old: [false; BATTERIES],
            state: State::default(),
            pressed: false,
            same_press: 0,
            lid_told: None,
            warned: false,
        }
    }

    pub fn state(&self) -> &State {
        &self.state
    }

    /// Wakes the devices, as the specification asks: the root's `_INI`, the
    /// regions' `_REG`, then every device there is, its `_INI` before those
    /// under it. Finds the ones jinxed knows, and starts the events.
    pub fn init(&mut self, h: &mut impl Host) {
        let end = h.ticks() + BOOT_TIME;
        let m = &mut self.machine;
        if let Some(n) = self.events.ec {
            m.ec = Some(Ec::new(n.0, n.1));
        }
        for at in [Some(ROOT), m.find("_SB")].into_iter().flatten() {
            if let Some(ini) = m.child(at, b"_INI") {
                let _ = m.call(ini, &[], h);
            }
        }
        self.find_controller(end, h);
        self.regions(end, h);
        let mut into = true;
        let mut at = ROOT;
        while let Some(id) = self.machine.walk(at, into) {
            at = id;
            into = true;
            match self.machine.node(id).val {
                Val::Zone => put(&mut self.zones, id),
                Val::Device if h.ticks() < end => {
                    let there = self.machine.child_int(id, b"_STA", h).unwrap_or(0xF);
                    if there & 1 != 0 && self.machine.find("_SB") != Some(id) {
                        if let Some(ini) = self.machine.child(id, b"_INI") {
                            let _ = self.machine.call(ini, &[], h);
                        }
                    }
                    // What is not there may still work for those under it.
                    into = there & 9 != 0;
                    self.classify(id, into, h);
                }
                _ => {}
            }
        }
        if h.ticks() < end {
            self.ask_keys(h);
        }
        self.start_events(h);
    }

    fn ask_keys(&mut self, h: &mut impl Host) {
        for (name, args) in [(b"MHKM", &[MICROPHONE, 1][..]), (b"MHKC", &[1])] {
            if let Some(node) = self.machine.child(self.thinkpad, name).filter(|_| self.thinkpad != ROOT) {
                let _ = self.machine.call(node, args, h);
            }
        }
    }

    /// Remembers a device jinxed knows. A battery may come later: it is known
    /// even when it is not `there`.
    fn classify(&mut self, id: u32, there: bool, h: &mut impl Host) {
        if self.machine.is(id, &["PNP0C0A"], h) {
            put(&mut self.batteries, id);
        } else if there && self.machine.is(id, &["ACPI0003"], h) && self.supply == ROOT {
            self.supply = id;
        } else if there && self.machine.is(id, &["PNP0C0D"], h) && self.lid == ROOT {
            self.lid = id;
        } else if there && self.machine.is(id, &["PNP0C0C"], h) {
            put(&mut self.buttons, id);
        } else if there && self.machine.is(id, &THINKPADS, h) {
            self.thinkpad = id;
        } else if there && self.machine.is(id, &ASUS, h) {
            self.asus = id;
        } else if there && self.machine.is(id, &["PNP0C50", "ACPI0C50"], h) {
            self.state.i2c_inputs += 1;
            put(&mut self.inputs, id);
        } else if there && self.machine.child(id, b"_BCL").is_some() && self.machine.child(id, b"_BCM").is_some() {
            put(&mut self.panels, id);
            let card = self.machine.node(id).parent;
            if self.panel == ROOT || self.machine.child_int(card, b"_ADR", h) == Some(INTEL_GRAPHICS) {
                self.panel = id;
            }
        }
    }

    /// What the panel can be set to; empty if the machine has no method for
    /// it, or did not say yet.
    pub fn levels(&self) -> &Levels {
        &self.levels
    }

    /// The level the machine says the panel is at, in percent.
    pub fn level(&self) -> Option<u8> {
        self.level
    }

    /// Sets the panel to about `percent`, soon (`Event::Dimmed` then). The
    /// last one asked for counts.
    pub fn dim(&mut self, percent: u8, now: u64) {
        self.want = self.levels.nearest(percent);
        if self.want.is_some() && self.job == Job::Idle {
            self.wake = now;
        }
    }

    /// The input devices on I2C: where each is, or why jinxed has no use for
    /// it.
    pub fn i2c_inputs(&mut self, h: &mut impl Host) -> [Option<Result<i2c::Input, i2c::Why>>; i2c::MAX] {
        self.inputs.map(|n| (n != ROOT).then(|| i2c::input(&mut self.machine, n, h)))
    }

    /// The embedded controller, and its ports if no table told them.
    fn find_controller(&mut self, end: u64, h: &mut impl Host) {
        let mut at = ROOT;
        while let Some(id) = self.machine.walk(at, true) {
            at = id;
            if h.ticks() > end {
                return;
            }
            if self.machine.node(id).val != Val::Device || !self.machine.is(id, &["PNP0C09"], h) || self.machine.child_int(id, b"_STA", h) == Some(0) {
                continue;
            }
            self.controller = id;
            if self.machine.ec.is_none() {
                let ports = self.machine.child(id, b"_CRS").and_then(|n| self.machine.call(n, &[], h).ok()).map(|v| two_ports(self.machine.bytes(v)));
                self.machine.ec = ports.flatten().map(|(data, command)| Ec::new(data, command));
            }
            return;
        }
    }

    /// Tells every device with a region behind the PCI bus, the embedded
    /// controller or the CMOS memory that jinxed reaches it.
    fn regions(&mut self, end: u64, h: &mut impl Host) {
        let mut at = ROOT;
        while let Some(id) = self.machine.walk(at, true) {
            at = id;
            let Some(reg) = self.machine.child(id, b"_REG").filter(|_| h.ticks() < end) else { continue };
            let mut seen = [false; 6];
            seen[3] = id == self.controller;
            let mut of = self.machine.node(id).child;
            while of != u32::MAX {
                if let Some(space) = self.machine.space(of) {
                    if let Some(s) = seen.get_mut(space as usize) {
                        *s = true;
                    }
                }
                of = self.machine.node(of).next;
            }
            for space in [2, 3, 5] {
                if seen[space as usize] && (space != 3 || self.machine.ec.is_some()) {
                    let _ = self.machine.call(reg, &[space, 1], h);
                }
            }
        }
    }

    /// Only the power button is asked for: jinxed looks at the others itself,
    /// and none may start the machine again once it is off.
    fn start_events(&mut self, h: &mut impl Host) {
        let gpe = self.machine.find("_GPE").unwrap_or(ROOT);
        for n in 0..256 {
            if self.gpe_method(gpe, n as u8).is_some() {
                self.known[n / 8] |= 1 << (n % 8);
            }
        }
        self.quiet(h);
        self.button_on(h);
    }

    fn button_on(&self, h: &mut impl Host) {
        if self.events.button {
            for b in self.events.pm1.into_iter().filter(|b| b.len >= 2) {
                h.port(b.port + b.len, 2, Some(BUTTON));
            }
        }
    }

    /// No event is asked for, and none waits.
    fn quiet(&mut self, h: &mut impl Host) {
        for b in self.events.pm1.into_iter().filter(|b| b.len >= 2) {
            h.port(b.port + b.len, 2, Some(0));
            h.port(b.port, 2, Some(0xFFFF));
        }
        for b in self.events.gpe {
            for i in 0..b.len {
                h.port(b.port + b.len + i, 1, Some(0));
                h.port(b.port + i, 1, Some(0xFF));
            }
        }
    }

    fn gpe_method(&self, gpe: u32, n: u8) -> Option<(u32, bool)> {
        let hex = |d: u8| b"0123456789ABCDEF"[d as usize & 15];
        [(b'L', true), (b'E', false)].into_iter().find_map(|(kind, level)| Some((self.machine.child(gpe, &[b'_', kind, hex(n >> 4), hex(n)])?, level)))
    }

    /// The registers of general event `n`: its status port, its bit, and how
    /// far its enable port is from there.
    fn gpe_port(&self, n: u8) -> Option<(u16, u8, u16)> {
        let n = n as u16;
        [(self.events.gpe[0], 0), (self.events.gpe[1], self.events.gpe1_base)].into_iter().find_map(|(b, base)| {
            let at = n.checked_sub(base)?;
            (at / 8 < b.len).then(|| (b.port + at / 8, 1 << (at % 8), b.len))
        })
    }

    fn clear_gpe(&self, n: u8, h: &mut impl Host) {
        if let Some((port, bit, _)) = self.gpe_port(n) {
            h.port(port, 1, Some(bit as u32));
        }
    }

    /// A general event that has a method and waits.
    fn waiting_gpe(&self, h: &mut impl Host) -> Option<u8> {
        for i in (0..=255).step_by(8) {
            let known = self.known[i / 8];
            let Some((port, ..)) = self.gpe_port(i as u8).filter(|_| known != 0) else { continue };
            // All ones: there is nothing at that port.
            let up = h.port(port, 1, None).filter(|&v| v != 0xFF).unwrap_or(0) as u8 & known;
            if up != 0 {
                return Some(i as u8 + up.trailing_zeros() as u8);
            }
        }
        None
    }

    /// Goes on with what is being read, or looks for something to do. `now`
    /// is in ms.
    pub fn poll(&mut self, now: u64, h: &mut impl Host) -> Option<Event> {
        if now >= self.look && self.events.button {
            for b in self.events.pm1 {
                if b.len >= 2 && h.port(b.port, 2, None).is_some_and(|v| v & BUTTON != 0 && v != 0xFFFF) {
                    h.port(b.port, 2, Some(BUTTON));
                    self.pressed = true;
                }
            }
        }
        // One slice, then the rest of jinxed has its turn: `next` is never now.
        if self.job == Job::Idle {
            self.wake = now + 1;
            self.next_job(now, h);
        }
        if self.job != Job::Idle && now >= self.wake {
            self.wake = now + 1;
            match self.machine.run(SLICE, h) {
                Run::More => {}
                Run::Sleep(ms) => self.wake = now + ms as u64,
                Run::Done(v) => self.done(v, h),
                Run::Failed(_) => self.done(Val::None, h),
            }
            self.notes();
        }
        self.tell(now)
    }

    /// When `poll` has something to do again: always later than when it was
    /// last called.
    pub fn next(&self) -> u64 {
        if self.job == Job::Idle && self.due == 0 && self.keys == 0 && self.want.is_none() { self.wake.max(self.look) } else { self.wake }
    }

    fn next_job(&mut self, now: u64, h: &mut impl Host) {
        if let Some(level) = self.want.take() {
            if let Some(node) = self.machine.child(self.panel, b"_BCM") {
                self.machine.start(node, &[level as u64], h);
                (self.job, self.wake) = (Job::Dim, now);
                return;
            }
        }
        self.turn &= self.due != 0;
        if now >= self.look && !self.turn {
            self.look = now + LOOK_MS;
            // After too many, the others are looked at first.
            if self.controller != ROOT && self.queries < STORM {
                let query = self.machine.ec.as_mut().and_then(|ec| ec.event(h));
                self.queries += 1;
                let hex = |d: u8| b"0123456789ABCDEF"[d as usize & 15];
                if let Some(node) = query.and_then(|q| self.machine.child(self.controller, &[b'_', b'Q', hex(q >> 4), hex(q)])) {
                    return self.start(Job::Query, node, now, h);
                }
            }
            self.queries = 0;
            if let Some(n) = self.waiting_gpe(h) {
                self.storm += 1;
                let method = self.gpe_method(self.machine.find("_GPE").unwrap_or(ROOT), n);
                match method.filter(|_| self.storm < STORM) {
                    Some((node, level)) => {
                        if !level {
                            self.clear_gpe(n, h);
                        }
                        return self.start(Job::Gpe(n, level), node, now, h);
                    }
                    None => self.known[n as usize / 8] &= !(1 << (n % 8)),
                }
            }
            self.storm = 0;
        }
        if now >= self.regular {
            self.regular = now + READ_MS;
            self.due |= REGULAR | core::mem::take(&mut self.again);
            // One that stopped answering may only have been busy.
            if let Some(ec) = &mut self.machine.ec {
                ec.try_again();
            }
        }
        if self.keys > 0 && self.hot.is_none() {
            self.keys -= 1;
            if let Some(node) = self.machine.child(self.thinkpad, b"MHKP") {
                return self.start(Job::Key, node, now, h);
            }
        }
        while self.due != 0 {
            let bit = self.due.trailing_zeros() as usize;
            self.due &= self.due - 1;
            if let Some(node) = self.source(bit) {
                return self.start(Job::Read(bit as u8), node, now, h);
            }
            self.took(bit, Val::None, h);
        }
    }

    fn start(&mut self, job: Job, node: u32, now: u64, h: &mut impl Host) {
        self.machine.start(node, &[], h);
        (self.job, self.wake) = (job, now);
        self.turn |= !matches!(job, Job::Read(_));
    }

    /// The name that answers what bit `bit` of `due` asks.
    fn source(&self, bit: usize) -> Option<u32> {
        let (at, names): (u32, &[&[u8; 4]]) = match bit {
            LID => (self.lid, &[b"_LID"]),
            SUPPLY => (self.supply, &[b"_PSR"]),
            ZONE..LEVELS => (self.zones[bit - ZONE], &[b"_TMP"]),
            STATE..SUPPLY if self.state.batteries[bit - STATE].here => (self.batteries[bit - STATE], &[b"_BST"]),
            INFO..STATE if self.state.batteries[bit - INFO].here => {
                (self.batteries[bit - INFO], if self.old[bit - INFO] { &[b"_BIF", b"_BIX"] } else { &[b"_BIX", b"_BIF"] })
            }
            HERE..INFO => (self.batteries[bit], &[b"_STA"]),
            LEVELS => (self.panel, &[b"_BCL"]),
            LEVEL => (self.panel, &[b"_BQC"]),
            _ => (ROOT, &[]),
        };
        names.iter().find_map(|n| self.machine.child(at, n)).filter(|_| at != ROOT)
    }

    fn done(&mut self, v: Val, h: &mut impl Host) {
        match core::mem::replace(&mut self.job, Job::Idle) {
            Job::Read(bit) => self.took(bit as usize, v, h),
            Job::Gpe(n, true) => self.clear_gpe(n, h),
            Job::Key => {
                self.hot = match self.machine.as_int(v, h).unwrap_or(0) {
                    0 => {
                        self.keys = 0;
                        None
                    }
                    0x1005 => Some(Hot::Wireless),
                    0x1015 => Some(Hot::Louder),
                    0x1016 => Some(Hot::Quieter),
                    0x1017 => Some(Hot::Mute),
                    0x101B => Some(Hot::Microphone),
                    _ => None,
                };
            },
            Job::Dim => self.dimmed = true,
            _ => {}
        }
        // An event may be followed by others.
        self.look = self.look.min(self.wake);
    }

    /// The answer to what bit `bit` of `due` asked (`None`: there is none).
    /// What seldom changes stays as it was without one, and is asked again
    /// later; the charge, the mains and the heat are then not known.
    fn took(&mut self, bit: usize, v: Val, h: &mut impl Host) {
        let m = &mut self.machine;
        match bit {
            LID => match m.as_int(v, h) {
                Some(v) => self.state.lid_open = Some(v != 0),
                None => self.again |= 1 << LID,
            },
            SUPPLY => self.state.mains = m.as_int(v, h).map(|v| v & 1 != 0),
            ZONE..LEVELS => {
                // Tenths of a kelvin; no machine is colder than ice or
                // hotter than a flame.
                let c = m.as_int(v, h).map(|v| v.min(1 << 20) as i32 - 2732);
                self.heat[bit - ZONE] = c.filter(|c| (1..2000).contains(c));
                self.state.temperature = self.heat.iter().flatten().max().copied();
            }
            LEVELS => {
                // The first two are those for the mains and the battery, and
                // are among the others.
                let mut there = [false; MAX_LEVELS];
                for i in 2..m.count(v).min(2 + 256) {
                    if let Some(l) = m.int_at(v, i, h).and_then(|l| there.get_mut(l as usize)) {
                        *l = true;
                    }
                }
                let mut l = Levels::NONE;
                for (i, _) in there.iter().enumerate().filter(|(_, t)| **t) {
                    l.list[l.n as usize] = i as u8;
                    l.n += 1;
                }
                // One level is no choice.
                if l.n >= 2 {
                    self.levels = l;
                    self.due |= 1 << LEVEL;
                }
            }
            LEVEL => {
                // Some answer with the place in the list: that is no level.
                self.level = m.as_int(v, h).and_then(|v| u8::try_from(v).ok()).filter(|v| self.levels.as_slice().contains(v));
                self.has_levels = self.levels != Levels::NONE;
            }
            STATE..SUPPLY => {
                let b = &mut self.state.batteries[bit - STATE];
                let mut n = [0; 4];
                for (i, n) in n.iter_mut().enumerate() {
                    *n = m.int_at(v, i, h).map_or(UNKNOWN, |v| v.min(UNKNOWN as u64) as u32);
                }
                let known = |v: u32| if v == UNKNOWN { 0 } else { v };
                if n[0] != UNKNOWN {
                    (b.discharging, b.charging) = (n[0] & 1 != 0, n[0] & 3 == 2);
                }
                // Some give what flows out as a number under zero, of 16
                // bits or of 32.
                b.rate = match known(n[1]) {
                    r @ 0x8000_0000.. => r.wrapping_neg(),
                    r @ 0x8000..=0xFFFF if b.amps => 0x1_0000 - r,
                    r => r,
                };
                (b.left, b.mv) = (n[2], known(n[3]));
                self.warn();
            }
            INFO..STATE => {
                let i = bit - INFO;
                // `_BIX` has its version first, and more in the middle.
                let long = m.count(v) > 16;
                let first = long as usize;
                let mut at = |i: usize| m.int_at(v, i, h).filter(|&v| v < UNKNOWN as u64).unwrap_or(0) as u32;
                let (amps, design, full, cycles) = (at(first) == 1, at(first + 1), at(first + 2), if long { at(8) } else { 0 });
                if design | full == 0 {
                    // The other of the two methods at once, then not before
                    // the next round.
                    self.old[i] = !self.old[i];
                    *(if self.old[i] { &mut self.due } else { &mut self.again }) |= 1 << bit;
                } else {
                    let mut model = Text::default();
                    let _ = model.write_str(m.text_at(v, if long { 16 } else { 9 }, h));
                    let b = &mut self.state.batteries[i];
                    *b = Battery { amps, design, full, cycles, model, ..*b };
                }
                self.due |= 1 << (STATE + i);
            }
            _ => {
                // With no `_STA`, it is always there.
                let node = self.batteries[bit];
                let there = if node == ROOT {
                    false
                } else if m.child(node, b"_STA").is_none() {
                    true
                } else if let Some(v) = m.as_int(v, h) {
                    v & 0x10 != 0
                } else {
                    self.again |= 1 << bit;
                    return;
                };
                let b = &mut self.state.batteries[bit];
                if there != b.here {
                    *b = Battery { here: there, left: UNKNOWN, ..Battery::default() };
                }
                if there {
                    self.due |= 1 << (INFO + bit);
                }
            }
        }
    }

    /// What the machine said while a method ran.
    fn notes(&mut self) {
        while let Some((node, value)) = self.machine.note() {
            if value == 0x80 && self.buttons.contains(&node) {
                self.pressed = true;
            } else if node == self.thinkpad {
                self.keys = if value == 0x80 { KEYS } else { self.keys };
            } else if node == self.asus {
                self.hot = match value {
                    0x13 => Some(Hot::Mute),
                    0x14 => Some(Hot::Quieter),
                    0x15 => Some(Hot::Louder),
                    _ => self.hot,
                };
            } else if node == self.lid {
                self.due |= 1 << LID;
            } else if node == self.supply {
                self.due |= REGULAR;
            } else if let Some(i) = self.batteries.iter().position(|&b| b == node) {
                self.due |= if value == 0x80 { 1 << (STATE + i) | 1 << SUPPLY } else { 1 << (HERE + i) };
            } else if let Some(i) = self.zones.iter().position(|&z| z == node) {
                self.due |= 1 << (ZONE + i);
            } else if self.panels.contains(&node) {
                match value {
                    0x86 => self.steps = self.steps.saturating_add(1),
                    0x87 => self.steps = self.steps.saturating_sub(1),
                    _ => {}
                }
            }
        }
    }

    fn warn(&mut self) {
        let Some((b, percent)) = self.state.battery().and_then(|b| Some((b, b.percent()?))) else { return };
        if !b.discharging || percent > LOW_OVER {
            self.warned = false;
        }
    }

    /// The next thing to tell, once.
    fn tell(&mut self, now: u64) -> Option<Event> {
        if core::mem::take(&mut self.pressed) && now >= self.same_press {
            self.same_press = now + PRESS_MS;
            return Some(Event::PowerButton);
        }
        if let Some(k) = self.hot.take() {
            return Some(Event::Hot(k));
        }
        // How it is at first is no event, unless something waits for it.
        let lid = self.state.lid_open;
        if lid != self.lid_told {
            let known = self.lid_told.is_some();
            self.lid_told = lid;
            if let (true, Some(open)) = (known, lid) {
                return Some(Event::Lid { open });
            }
        }
        if core::mem::take(&mut self.has_levels) {
            return Some(Event::Levels);
        }
        if core::mem::take(&mut self.dimmed) {
            return Some(Event::Dimmed);
        }
        if self.steps != 0 {
            let up = self.steps > 0;
            self.steps -= self.steps.signum();
            return Some(Event::Brighter(up));
        }
        // Every battery was read before the sum is worth something.
        if self.due & (bits(STATE, BATTERIES) | bits(INFO, BATTERIES)) != 0 || self.job != Job::Idle {
            return None;
        }
        let b = self.state.battery()?;
        let percent = b.percent().filter(|&p| p <= LOW && b.discharging && !self.warned)?;
        self.warned = true;
        Some(Event::Low(percent))
    }

    /// The sleep types `\_S3_` (`SUSPEND`) or `\_S5_` (`OFF`) gives, if the
    /// machine has that state.
    pub fn sleep_types(&mut self, state: u8, h: &mut impl Host) -> Option<(u8, u8)> {
        let name = if state == SUSPEND { "_S3_" } else { "_S5_" };
        let v = self.machine.call(self.machine.find(name)?, &[], h).ok()?;
        let a = self.machine.int_at(v, 0, h)?;
        let b = self.machine.int_at(v, 1, h).unwrap_or(a);
        Some((a as u8 & 7, b as u8 & 7))
    }

    /// Before the machine sleeps or is turned off: its methods for that, all
    /// events off but, for a sleep, what may wake it. Its sleep types.
    pub fn prepare(&mut self, state: u8, h: &mut impl Host) -> Option<(u8, u8)> {
        let types = self.sleep_types(state, h)?;
        self.tell_state(&["_TTS", "_PTS"], state, h);
        self.job = Job::Idle;
        self.quiet(h);
        if state == SUSPEND {
            self.wakers(true, h);
            self.button_on(h);
        }
        Some(types)
    }

    fn tell_state(&mut self, names: &[&str], state: u8, h: &mut impl Host) {
        for name in names {
            if let Some(node) = self.machine.find(name) {
                let _ = self.machine.call(node, &[state as u64], h);
            }
        }
    }

    /// Lets the devices of `WAKERS` wake the machine from `SUSPEND`, those
    /// that can (`_PRW`), or no more.
    // shortcut: the power a waker needs (the rest of `_PRW`) is not turned
    // on, when a PC's lid or keyboard is found not to wake it.
    fn wakers(&mut self, on: bool, h: &mut impl Host) {
        let end = h.ticks() + BOOT_TIME;
        let mut at = ROOT;
        while let Some(id) = self.machine.walk(at, true) {
            at = id;
            if self.machine.node(id).val != Val::Device || h.ticks() > end {
                continue;
            }
            let Some(prw) = self.machine.child(id, b"_PRW").filter(|_| self.machine.is(id, &WAKERS, h)) else { continue };
            let Ok(v) = self.machine.call(prw, &[], h) else { continue };
            let (gpe, deepest) = (self.machine.int_at(v, 0, h), self.machine.int_at(v, 1, h));
            let (Some(gpe), Some(DEEP..=5)) = (gpe.and_then(|n| u8::try_from(n).ok()), deepest) else { continue };
            // The newer method, or the older.
            if let Some(dsw) = self.machine.child(id, b"_DSW") {
                let _ = self.machine.call(dsw, &[on as u64, if on { DEEP } else { 0 }, 0], h);
            } else if let Some(psw) = self.machine.child(id, b"_PSW") {
                let _ = self.machine.call(psw, &[on as u64], h);
            }
            if let (true, Some((port, bit, len))) = (on, self.gpe_port(gpe)) {
                h.port(port, 1, Some(bit as u32));
                let was = h.port(port + len, 1, None).unwrap_or(0);
                h.port(port + len, 1, Some(was | bit as u32));
            }
        }
    }

    /// Whether the chipset says that the machine woke.
    pub fn has_woken(&self, h: &mut impl Host) -> bool {
        self.events.pm1.into_iter().any(|b| b.len >= 2 && h.port(b.port, 2, None).is_some_and(|v| v & WOKE != 0 && v != 0xFFFF))
    }

    /// The machine woke, or did not go to sleep after `prepare(SUSPEND)`:
    /// its methods for that, the events on again, and everything read again.
    /// The press of the button that woke it is none.
    pub fn woken(&mut self, now: u64, h: &mut impl Host) {
        self.quiet(h);
        if let Some(ec) = &mut self.machine.ec {
            ec.try_again();
        }
        self.tell_state(&["_WAK"], SUSPEND, h);
        self.tell_state(&["_TTS"], 0, h);
        self.wakers(false, h);
        self.quiet(h);
        self.button_on(h);
        self.ask_keys(h);
        self.notes();
        (self.pressed, self.same_press) = (false, now + 2 * PRESS_MS);
        self.due = bits(0, READS);
        (self.look, self.regular, self.wake) = (now, now, now);
        (self.queries, self.storm) = (0, 0);
    }
}

/// Puts `id` in the first free place, if there is one.
fn put(list: &mut [u32], id: u32) {
    if let Some(p) = list.iter_mut().find(|p| **p == ROOT) {
        *p = id;
    }
}

/// The first two I/O ports of a resource template.
fn two_ports(t: &[u8]) -> Option<(u16, u16)> {
    let word = |d: &[u8], i: usize| u16::from_le_bytes(super::bytes(d, i));
    let mut ports = resources(t).filter_map(|(tag, d)| match tag {
        8 => Some(word(d, 1)),
        9 => Some(word(d, 0)),
        _ => None,
    });
    Some((ports.next()?, ports.next()?))
}

/// The resources in a `_CRS`: the kind of each (short ones by their number,
/// long ones by their first byte) and what follows it.
pub(super) fn resources(t: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    let mut at = 0;
    core::iter::from_fn(move || {
        let tag = *t.get(at)?;
        // Long ones have their length after the tag, short ones in it.
        let (tag, head, len) = match tag & 0x80 {
            0 => (tag >> 3, 1, tag as usize & 7),
            _ => (tag, 3, u16::from_le_bytes(super::bytes(t, at + 1)) as usize),
        };
        let data = t.get(at + head..at + head + len).filter(|_| tag != 15)?;
        at += head + len;
        Some((tag, data))
    })
}

#[cfg(test)]
mod tests;
