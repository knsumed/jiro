use super::super::aml::tests::{loaded, Bare};
use super::*;

const LAPTOP: &[u8] = include_bytes!("../fixtures/laptop.aml");

const PM1: u16 = 0x1800;
const GPE: u16 = 0x1820;

/// What an embedded controller does with the bytes it is sent.
struct Controller {
    ram: [[u8; 256]; 2],
    command: u8,
    at: Option<u8>,
    out: Option<u8>,
    events: Vec<u8>,
    /// Looks at its status before it is ready.
    slow: u32,
    wait: u32,
    dead: bool,
    /// It takes what it is sent, has an event, and gives nothing.
    mute: bool,
}

/// The machine `laptop.asl` is the table of.
struct Laptop {
    bare: Bare,
    ec: Controller,
    /// PCI configuration space: its address port, the functions 0:1C.0 (a
    /// bridge to bus 3), 3:0.2 and 0:1F.0.
    pci_at: u32,
    pci: [[u8; 256]; 3],
    sio_at: u8,
    sio: [u8; 256],
    banks: [[u8; 2]; 4],
    /// Time it made jinxed wait, in µs.
    held: u64,
}

impl Laptop {
    fn new() -> Laptop {
        let mut l = Laptop {
            bare: Bare::new(),
            ec: Controller { ram: [[0; 256]; 2], command: 0, at: None, out: None, events: vec![], slow: 0, wait: 0, dead: false, mute: false },
            pci_at: 0,
            pci: [[0; 256]; 3],
            sio_at: 0,
            sio: [0; 256],
            banks: [[0xFF; 2]; 4],
            held: 0,
        };
        l.pci[0][0x0E] = 0x81;
        l.pci[0][0x19] = 3;
        l.pci[1][..4].copy_from_slice(&[0x4B, 0x10, 0x07, 0xA8]);
        l.pci[2][0x62] = 2;
        // Both batteries are in, on mains, the lid open.
        l.ec.ram[0][0] = 0b1111;
        l.ec.ram[0][4..6].copy_from_slice(&[52, 47]);
        l.battery(0, [5200, 5000, 11100, 0, 2, 1500, 4000, 12000], b"JX-20 PACK\0");
        l.battery(1, [2300, 2100, 11400, 77, 0, 0, 2100, 12900], b"");
        l
    }

    /// Its design, full and remaining amounts and so on, as the controller
    /// has them from 0x20.
    fn battery(&mut self, i: usize, v: [u16; 8], model: &[u8]) {
        for (k, v) in v.iter().enumerate() {
            self.ec.ram[i][0x20 + 2 * k..][..2].copy_from_slice(&v.to_le_bytes());
        }
        self.ec.ram[i][0x40..0x40 + model.len()].copy_from_slice(model);
    }

    fn controller(&mut self, data: bool, write: Option<u32>) -> u32 {
        let e = &mut self.ec;
        if e.dead {
            return 2;
        }
        if e.mute {
            return 0x20;
        }
        let bank = e.ram[0][0x10] as usize & 1;
        match (data, write) {
            (false, None) => {
                e.wait = e.wait.saturating_sub(1);
                (e.out.is_some() && e.wait == 0) as u32 | ((!e.events.is_empty()) as u32) << 5
            }
            (false, Some(c)) => {
                (e.command, e.at) = (c as u8, None);
                if c == 0x84 {
                    e.out = Some(if e.events.is_empty() { 0 } else { e.events.remove(0) });
                }
                0
            }
            (true, None) => e.out.take().unwrap_or(0) as u32,
            (true, Some(v)) => {
                // What is in the window is of the battery chosen.
                let of = |at: u8| if (0x20..0x50).contains(&at) { bank } else { 0 };
                match (e.command, e.at) {
                    (0x80, _) => {
                        e.out = Some(e.ram[of(v as u8)][v as usize & 255]);
                        e.wait = e.slow;
                    }
                    (_, None) => e.at = Some(v as u8),
                    (_, Some(at)) => e.ram[of(at)][at as usize] = v as u8,
                }
                0
            }
        }
    }

    /// As jinxed's main loop: no sooner than `next` says, which is later than
    /// now, or nothing else would run.
    fn poll(&mut self, d: &mut Devices, ms: u64) -> Vec<Event> {
        let mut told = vec![];
        let end = self.bare.us / 1000 + ms;
        while self.bare.us / 1000 <= end {
            let now = self.bare.us / 1000;
            told.extend(d.poll(now, self));
            assert!(d.next() > now);
            self.bare.us = self.bare.us.max(d.next() * 1000);
        }
        told
    }
}

impl Host for Laptop {
    fn memory(&mut self, at: u64, size: usize, write: Option<u64>) -> Option<u64> {
        if let 0x3010..0x3012 = at {
            assert_eq!(size, 1);
            let b = &mut self.banks[self.bare.memory[0x3000] as usize & 3][at as usize - 0x3010];
            return Some(write.map_or(*b as u64, |v| {
                *b = v as u8;
                0
            }));
        }
        self.bare.memory(at, size, write)
    }
    fn port(&mut self, at: u16, size: usize, write: Option<u32>) -> Option<u32> {
        Some(match at {
            0x62 | 0x66 => self.controller(at == 0x62, write),
            0x2E => {
                self.sio_at = write.map_or(self.sio_at, |v| v as u8);
                self.sio_at as u32
            }
            0x2F => {
                let b = &mut self.sio[self.sio_at as usize];
                *b = write.map_or(*b, |v| v as u8);
                *b as u32
            }
            0xCF8 => {
                self.pci_at = write.unwrap_or(self.pci_at);
                self.pci_at
            }
            0xCFC..=0xCFF => {
                let of = match self.pci_at >> 8 & 0xFF_FFFF {
                    0x80_00E0 => 0,
                    0x80_0302 => 1,
                    0x80_00F8 => 2,
                    _ => return Some(u32::MAX),
                };
                let from = (self.pci_at as usize & 0xFC) + (at as usize & 3);
                let mut v = 0;
                for k in 0..size {
                    let b = &mut self.pci[of][from + k];
                    *b = write.map_or(*b, |w| (w >> (8 * k)) as u8);
                    v |= (*b as u32) << (8 * k);
                }
                v
            }
            // Written ones clear a status.
            PM1 | 0x1820..=0x1823 => {
                for k in 0..size {
                    if let Some(w) = write {
                        self.bare.ports[at as usize + k] &= !((w >> (8 * k)) as u8);
                    }
                }
                self.bare.port(at, size, None)?
            }
            _ => self.bare.port(at, size, write)?,
        })
    }
    fn delay(&mut self, us: u32) {
        self.held += us as u64;
        self.bare.delay(us);
    }
    fn ticks(&mut self) -> u64 {
        self.bare.ticks()
    }
    fn lock(&mut self, take: bool) -> bool {
        self.bare.lock(take)
    }
}

fn events() -> Events {
    let none = super::super::Block::default();
    Events {
        pm1: [super::super::Block { port: PM1, len: 2 }, none],
        gpe: [super::super::Block { port: GPE, len: 4 }, none],
        gpe1_base: 0,
        button: true,
        facs: 0,
        ec: None,
    }
}

fn started(l: &mut Laptop) -> Devices<'static> {
    let m = loaded(&[LAPTOP], l);
    let mut d = Devices::new(m, events());
    d.init(l);
    d
}

fn int(d: &mut Devices, name: &str, l: &mut Laptop) -> u64 {
    let node = d.machine.find(name).unwrap_or_else(|| panic!("no {name}"));
    match d.machine.call(node, &[], l) {
        Ok(Val::Int(v)) => v,
        r => panic!("{name}: {r:?}"),
    }
}

#[test]
fn a_laptop_starts_as_its_table_says() {
    let mut l = Laptop::new();
    let mut d = started(&mut l);
    assert_eq!(d.machine.skipped, 0);
    assert_eq!(int(&mut d, "OSYS", &mut l), 2015, "Windows, not Linux; and nothing of what is not there");
    assert_eq!(&l.bare.memory[0x2000..0x2002], &2015u16.to_le_bytes());
    assert_eq!(int(&mut d, "REGS", &mut l), 1, "the controller was told once");
    // Bits of a PCI function on the first bus, and behind a bridge.
    assert_eq!(int(&mut d, "_SB.PCI0.RP01.PXSX.DEVI", &mut l), 0xA807);
    assert_eq!(int(&mut d, "_SB.PCI0.LPCB.LIDP", &mut l), 1);
    let toggle = d.machine.find("_SB.PCI0.LPCB.LIDS").unwrap();
    d.machine.call(toggle, &[], &mut l).unwrap();
    assert_eq!(l.pci[2][0x62], 0);
    // The lid switch is lifted only by its own bit.
    assert_eq!(l.bare.locks, 0);
    // Through an index: only the bits named change.
    l.sio[0x30] = 0xFF;
    l.sio[0x60..0x62].copy_from_slice(&[0x03, 0xF8]);
    let port = d.machine.find("_SB.PCI0.LPCB.SIO0.PORT").unwrap();
    assert_eq!(d.machine.call(port, &[4], &mut l), Ok(Val::Int(0x3F8)));
    assert_eq!((l.sio[7], l.sio[0x30]), (4, 0xEF));
    // Through banks: the bits beside are zeros in one, ones in the other.
    l.banks[1][1] = 0xA5;
    assert_eq!(int(&mut d, "_SB.PCI0.LPCB.PG1B", &mut l), 5);
    assert_eq!(l.bare.memory[0x3000], 1);
}

#[test]
fn both_batteries_the_mains_and_the_heat() {
    let mut l = Laptop::new();
    let mut d = started(&mut l);
    l.ec.slow = 3;
    assert_eq!(l.poll(&mut d, 400), [], "how it is at first is no event");
    let s = *d.state();
    let b = s.batteries[0];
    assert_eq!((b.here, b.amps, b.design, b.full, b.left, b.rate, b.mv), (true, true, 5200, 5000, 4000, 1500, 12000));
    assert_eq!((b.charging, b.discharging, b.percent(), b.minutes()), (true, false, Some(80), Some(40)));
    assert_eq!(b.model.as_str(), "JX-20 PACK");
    let b = s.batteries[1];
    assert_eq!((b.design, b.full, b.cycles, b.percent(), b.model.as_str()), (2300, 2100, 77, Some(100), "BIX-1"));
    assert!(!s.batteries[2].here);
    assert_eq!((s.mains, s.lid_open, s.temperature), (Some(true), Some(true), Some(520)));
    // The two as one: 6100 of 7100.
    assert_eq!(s.battery().unwrap().percent(), Some(85));
    // The mains go: the controller says so, and the battery gives.
    l.ec.ram[0][0] &= !2;
    l.battery(0, [5200, 5000, 11100, 0, 1, 0u16.wrapping_sub(1000), 3000, 11800], b"");
    l.ec.events = vec![0x26, 0x99];
    assert_eq!(l.poll(&mut d, 1000), []);
    let b = d.state().batteries[0];
    assert_eq!((d.state().mains, b.discharging, b.rate, b.minutes()), (Some(false), true, 1000, Some(180)));
    // The second one is taken out, and comes back.
    for here in [false, true] {
        l.ec.ram[0][0] ^= 8;
        l.ec.events = vec![0x2A];
        l.poll(&mut d, 1000);
        assert_eq!(d.state().batteries[1].here, here);
    }
    // What changes in silence is seen too, a little later.
    l.ec.ram[0][4] = 95;
    l.poll(&mut d, READ_MS + 1000);
    assert_eq!(d.state().temperature, Some(950));
    assert_eq!(l.bare.locks, 0);
}

#[test]
fn a_battery_nearly_empty_is_told_once() {
    let mut l = Laptop::new();
    l.ec.ram[0][0] = 0b0101;
    let left = |l: &mut Laptop, state: u16, left: u16| {
        l.battery(0, [5200, 5000, 11100, 0, state, 1000, left, 11000], b"");
        l.ec.events = vec![0x26];
    };
    left(&mut l, 1, 600);
    let mut d = started(&mut l);
    assert_eq!(l.poll(&mut d, 1000), [], "12 percent");
    left(&mut l, 1, 500);
    assert_eq!(l.poll(&mut d, 1000), [Event::Low(10)]);
    left(&mut l, 1, 450);
    assert_eq!(l.poll(&mut d, 1000), []);
    left(&mut l, 2, 460);
    assert_eq!(l.poll(&mut d, 1000), [], "it charges");
    left(&mut l, 1, 440);
    assert_eq!(l.poll(&mut d, 1000), [Event::Low(8)], "and no more");
}

#[test]
fn buttons_and_the_lid() {
    let mut l = Laptop::new();
    let mut d = started(&mut l);
    l.poll(&mut d, 500);
    assert_eq!(l.bare.ports[PM1 as usize + 2..][..2], [0, 1], "the power button is asked for");
    // The one in the chipset, then the one that is a device.
    l.bare.ports[PM1 as usize + 1] = 1;
    assert_eq!(l.poll(&mut d, 500), [Event::PowerButton]);
    assert_eq!(l.bare.ports[PM1 as usize + 1], 0);
    // Both tell the same press: it is one.
    l.ec.events = vec![0x54];
    assert_eq!(l.poll(&mut d, 600), []);
    l.ec.events = vec![0x54];
    assert_eq!(l.poll(&mut d, 500), [Event::PowerButton]);
    // The lid, by a general event whose method clears nothing itself.
    for open in [false, true] {
        l.ec.ram[0][0] ^= 1;
        l.bare.ports[GPE as usize + 3] = 0x20;
        assert_eq!(l.poll(&mut d, 500), [Event::Lid { open }]);
        assert_eq!(l.bare.ports[GPE as usize + 3], 0);
    }
    l.bare.ports[GPE as usize] = 4;
    l.poll(&mut d, 500);
    assert_eq!(int(&mut d, "_SB.PCI0.LPCB.HOTK", &mut l), 1);
}

#[test]
fn keys_that_come_by_acpi() {
    let mut l = Laptop::new();
    let mut d = Devices::new(loaded(&[LAPTOP, include_bytes!("../fixtures/keys.aml")], &mut l), events());
    d.init(&mut l);
    assert_eq!((int(&mut d, "_SB.HKEY.ON", &mut l), int(&mut d, "_SB.HKEY.MASK", &mut l)), (1, 55));
    l.poll(&mut d, 500);
    for (code, key) in [(0x101B, Some(Hot::Microphone)), (0x1005, Some(Hot::Wireless)), (0x1002, None)] {
        let press = d.machine.find("PRES").unwrap();
        d.machine.call(press, &[code], &mut l).unwrap();
        d.notes();
        let told: Vec<_> = [Some(Hot::Mute), Some(Hot::Quieter), key].into_iter().flatten().map(Event::Hot).collect();
        assert_eq!(l.poll(&mut d, 500), told, "{code:x}");
    }
}

#[test]
fn turning_off_by_the_tables_methods() {
    let mut l = Laptop::new();
    let mut d = started(&mut l);
    assert_eq!(d.prepare(OFF, &mut l), Some((7, 7)));
    assert_eq!(int(&mut d, "SLPT", &mut l), 5);
    assert_eq!(l.bare.ports[0x80], 0xE5);
    assert_eq!(l.bare.ports[PM1 as usize + 2..][..2], [0, 0], "no event wakes it");
}

#[test]
fn a_sleep_and_what_ends_it() {
    let mut l = Laptop::new();
    let mut d = started(&mut l);
    l.poll(&mut d, 1000);
    assert_eq!(d.sleep_types(SUSPEND, &mut l), Some((5, 5)));
    assert_eq!(d.prepare(SUSPEND, &mut l), Some((5, 5)));
    assert_eq!(int(&mut d, "SLPT", &mut l), 3);
    // The power button and the lid wake it, not the button for light sleep.
    assert_eq!(l.bare.ports[PM1 as usize + 2..][..2], [0, 1]);
    assert_eq!(l.bare.ports[GPE as usize + 4..][..4], [0, 0, 0, 0x20]);
    assert_eq!(int(&mut d, "LIDA", &mut l), 1);
    assert!(!d.has_woken(&mut l));
    // Woken by the button, with the lid closed meanwhile.
    l.bare.ports[PM1 as usize + 1] = 0x81;
    assert!(d.has_woken(&mut l));
    l.ec.ram[0][0] &= !1;
    let now = l.bare.us / 1000;
    d.woken(now, &mut l);
    assert_eq!((int(&mut d, "WOKE", &mut l), int(&mut d, "LIDA", &mut l)), (3, 0x81));
    assert_eq!(l.bare.ports[PM1 as usize..][..4], [0, 0, 0, 1], "the button is seen to again, and wakes nothing");
    assert_eq!(l.bare.ports[GPE as usize + 4..][..4], [0; 4]);
    // The same press is told late, once more; the next one is another.
    l.bare.ports[PM1 as usize + 1] = 1;
    assert_eq!(l.poll(&mut d, 1000), [Event::Lid { open: false }]);
    l.poll(&mut d, 1500);
    l.bare.ports[PM1 as usize + 1] = 1;
    assert_eq!(l.poll(&mut d, 500), [Event::PowerButton]);
    assert!(d.state().battery().is_some());
}

#[test]
fn a_machine_without_suspend() {
    let mut h = Bare::new();
    let m = loaded(&[include_bytes!("../fixtures/qemu.aml")], &mut h);
    let mut d = Devices::new(m, Events::default());
    assert_eq!(d.prepare(SUSPEND, &mut h), None);
}

#[test]
fn a_controller_that_does_not_answer() {
    let mut l = Laptop::new();
    l.ec.dead = true;
    let mut d = started(&mut l);
    let before = l.bare.us;
    l.poll(&mut d, 30_000);
    assert_eq!(d.state().battery(), None);
    assert!(l.bare.us - before < 31_500_000, "it is left alone soon: {}", l.bare.us - before);
    // An event that never goes away does not take all the time, nor one
    // the controller has without end.
    let mut l = Laptop::new();
    let mut d = started(&mut l);
    l.poll(&mut d, 500);
    l.ec.events = vec![0x26; 100_000];
    l.ec.ram[0][4] = 60;
    l.poll(&mut d, READ_MS + 5000);
    assert_eq!(d.state().temperature, Some(600));
    // Nor one whose method does not even sleep; the lid is still seen.
    l.ec.events = vec![0x2A; 100_000];
    l.ec.ram[0][4] = 70;
    l.ec.ram[0][0] ^= 1;
    l.bare.ports[GPE as usize + 3] = 0x20;
    assert_eq!(l.poll(&mut d, READ_MS + 5000), [Event::Lid { open: false }]);
    assert_eq!(d.state().temperature, Some(700));
}

#[test]
fn a_controller_that_takes_commands_and_gives_nothing() {
    let mut l = Laptop::new();
    let mut d = started(&mut l);
    l.poll(&mut d, 1000);
    l.ec.mute = true;
    let held = l.held;
    l.poll(&mut d, 60_000);
    assert!(l.held - held < 600_000, "it is left alone soon: {} µs", l.held - held);
    // It is asked now and then, and may come back.
    l.ec.mute = false;
    l.poll(&mut d, READ_MS + 1000);
    assert_eq!((d.state().battery().unwrap().percent(), d.state().lid_open), (Some(85), Some(true)));
}

#[test]
fn what_is_not_answered_is_asked_again() {
    // The very first `_STA` fails.
    let mut l = Laptop::new();
    let mut d = started(&mut l);
    l.ec.dead = true;
    d.poll(l.bare.us / 1000, &mut l);
    l.ec.dead = false;
    l.poll(&mut d, READ_MS + 1000);
    assert_eq!(d.state().batteries[0].percent(), Some(80));
    // Then every one of the lid, `_STA`, `_BIF` and `_BIX`: what was known stays.
    let before = *d.state();
    for bit in [HERE, INFO, HERE + 1, INFO + 1, LID] {
        d.took(bit, Val::None, &mut l);
    }
    assert_eq!(*d.state(), before);
    assert!(d.old[0], "the other method is next");
    l.poll(&mut d, READ_MS + 1000);
    assert_eq!(*d.state(), before);
    // Numbers not known yet when asked first.
    let mut l = Laptop::new();
    l.battery(0, [0; 8], b"");
    let mut d = started(&mut l);
    l.poll(&mut d, 1000);
    assert_eq!(d.state().batteries[0].percent(), None);
    l.battery(0, [5200, 5000, 11100, 0, 2, 1500, 4000, 12000], b"");
    l.poll(&mut d, READ_MS + 1000);
    assert_eq!(d.state().batteries[0].percent(), Some(80));
}

#[test]
fn numbers_that_mean_nothing() {
    let b = Battery { here: true, left: UNKNOWN, full: 100, ..Battery::default() };
    assert_eq!((b.percent(), b.minutes()), (None, None));
    let b = Battery { here: true, left: UNKNOWN - 1, full: 1, rate: 1, discharging: true, ..Battery::default() };
    assert_eq!((b.percent(), b.minutes()), (Some(100), None));
    assert_eq!(Battery { here: true, left: 5, ..Battery::default() }.percent(), None);
    // One that says nothing beside one that does.
    let good = Battery { here: true, design: 100, left: 50, rate: u32::MAX, ..Battery::default() };
    let mut s = State { batteries: [b, good, Battery { here: true, ..good }], ..State::default() };
    s.batteries[0] = Battery { here: true, left: UNKNOWN, ..Battery::default() };
    let all = s.battery().unwrap();
    assert_eq!((all.percent(), all.rate), (Some(50), u32::MAX));
    // One that does not say what it still holds beside one that does.
    let a = Battery { here: true, design: 5000, left: 500, ..Battery::default() };
    let known = Battery { full: 5000, ..a };
    for (one, two) in [(a, known), (known, a)] {
        let s = State { batteries: [one, two, Battery::default()], ..State::default() };
        assert_eq!(s.battery().unwrap().percent(), Some(10));
    }
    assert_eq!(two_ports(&[0x47, 1, 0x62, 0, 0x62, 0, 1, 1, 0x47, 1, 0x66, 0, 0x66, 0, 1, 1, 0x79, 0]), Some((0x62, 0x66)));
    assert_eq!(two_ports(&[0x86, 9, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x4B, 0x62, 0, 1, 0x4B, 0x66, 0, 1]), Some((0x62, 0x66)));
    for bad in [&b""[..], &[0x47], &[0x79, 0, 0x47, 0, 0, 0, 0, 0], &[0xFF, 0xFF, 0xFF], &[0x00; 9]] {
        assert_eq!(two_ports(bad), None);
    }
}

/// The machine `screen.asl` is the table of: its panel's level.
struct Panel {
    bare: Bare,
    keys: u8,
    set: Vec<u8>,
}

impl Host for Panel {
    fn memory(&mut self, at: u64, size: usize, write: Option<u64>) -> Option<u64> {
        self.bare.memory(at, size, write)
    }
    fn port(&mut self, at: u16, size: usize, write: Option<u32>) -> Option<u32> {
        match (at, write) {
            (0xE9, Some(v)) => self.set.push(v as u8),
            (0xB3, None) => return Some(self.keys as u32),
            (0xB3, Some(v)) => self.keys = v as u8,
            _ => return self.bare.port(at, size, write),
        }
        Some(0)
    }
    fn delay(&mut self, us: u32) {
        self.bare.delay(us)
    }
    fn ticks(&mut self) -> u64 {
        self.bare.ticks()
    }
    fn lock(&mut self, take: bool) -> bool {
        self.bare.lock(take)
    }
}

#[test]
fn a_panels_brightness_and_its_keys() {
    let mut h = Panel { bare: Bare::new(), keys: 0, set: vec![] };
    let m = loaded(&[include_bytes!("../fixtures/screen.aml")], &mut h);
    let mut d = Devices::new(m, events());
    d.init(&mut h);
    let mut now = 0;
    let mut go = |d: &mut Devices, h: &mut Panel, ms: u64| {
        let end = now + ms;
        let mut told = vec![];
        while now < end {
            told.extend(d.poll(now, h));
            now = d.next().max(now + 1);
        }
        told
    };
    assert_eq!(go(&mut d, &mut h, 100), [Event::Levels]);
    assert_eq!(d.levels().as_slice(), [0, 10, 20, 30, 40, 50, 60, 70, 80, 90, 100], "Intel's, in order");
    assert_eq!(d.level(), Some(70));
    // Many at once: the last one counts.
    for p in [80, 60, 42] {
        d.dim(p, 100);
    }
    assert_eq!(go(&mut d, &mut h, 100), [Event::Dimmed]);
    assert_eq!(h.set, [40]);
    d.dim(0, 200);
    go(&mut d, &mut h, 100);
    assert_eq!(h.set, [40, 10], "not dark");
    h.keys = 1;
    assert_eq!(go(&mut d, &mut h, 16_000), [Event::Brighter(true)]);
    h.keys = 2;
    assert_eq!(go(&mut d, &mut h, 16_000), [Event::Brighter(false)]);
    // After a sleep it tells its levels again.
    d.woken(40_000, &mut h);
    assert!(go(&mut d, &mut h, 41_000).contains(&Event::Levels));
}

#[test]
fn the_nearest_level_is_not_dark() {
    let of = |all: &[u8]| {
        let mut l = Levels::NONE;
        l.list[..all.len()].copy_from_slice(all);
        l.n = all.len() as u8;
        l
    };
    assert_eq!([0, 5, 7, 8, 100].map(|p| of(&[0, 1, 5, 10, 100]).nearest(p)), [5, 5, 5, 10, 100].map(Some));
    // Only dark ones: the brightest.
    assert_eq!((of(&[0, 1, 4]).nearest(50), Levels::NONE.nearest(50)), (Some(4), None));
}
