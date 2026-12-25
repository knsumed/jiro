//! HID over I2C (Microsoft, "HID Over I2C Protocol Specification", 1.0): the
//! descriptor of a device, what it is told, and its reports. The reports
//! themselves are those of USB (`usb::report`). In what order a device is
//! started is as FreeBSD's iichid has it (sys/dev/iicbus/iichid.c; Copyright
//! (c) 2018-2020 Marc Priggemeyer and Vladimir Kondratyev, BSD licence).

use super::designware::Fault;

/// Bytes of the descriptor, and of the longest report descriptor taken.
const LEN: usize = 30;
pub const DESCRIPTION: usize = 4096;

/// What a device says of itself: the registers for each thing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Device {
    description: (u16, u16),
    /// The most a report comes with, its length too.
    pub longest: u16,
    output: (u16, u16),
    command: u16,
    data: u16,
    pub vendor: u16,
    pub product: u16,
    pub version: u16,
}

/// Something sent to a device: a command with what goes with it.
pub struct Sent {
    b: [u8; 20],
    len: usize,
}

impl Sent {
    fn new(words: &[u16]) -> Sent {
        let mut s = Sent { b: [0; 20], len: 0 };
        words.iter().for_each(|w| s.add(&w.to_le_bytes()));
        s
    }

    /// What is too much is left out: none of them is.
    fn add(&mut self, more: &[u8]) {
        if let Some(to) = self.b.get_mut(self.len..self.len + more.len()) {
            to.copy_from_slice(more);
            self.len += more.len();
        }
    }

    pub fn bytes(&self) -> &[u8] {
        &self.b[..self.len]
    }
}

const RESET: u16 = 0x0100;
const SET_REPORT: u16 = 0x0300;
const SET_POWER: u16 = 0x0800;

/// Kinds of report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum To {
    Output,
    Feature,
}

impl Device {
    fn read(d: &[u8; LEN]) -> Option<Device> {
        let word = |i: usize| u16::from_le_bytes([d[2 * i], d[2 * i + 1]]);
        let out = Device {
            description: (word(3), word(2)),
            longest: word(5),
            output: (word(6), word(7)),
            command: word(8),
            data: word(9),
            vendor: word(10),
            product: word(11),
            version: word(12),
        };
        let right = word(0) as usize >= LEN && word(1) == 0x0100;
        (right && (1..=DESCRIPTION as u16).contains(&out.description.1) && out.longest > 2).then_some(out)
    }

    pub fn power(&self, on: bool) -> Sent {
        Sent::new(&[self.command, SET_POWER | !on as u16])
    }

    /// Report `id`, `b` with its id if it has one, to the device. An output
    /// report has a register of its own on most.
    pub fn report(&self, to: To, id: u8, b: &[u8]) -> Sent {
        let len = b.len() as u16 + 2;
        if to == To::Output && self.output.1 >= len {
            let mut s = Sent::new(&[self.output.0, len]);
            s.add(b);
            return s;
        }
        // Ids that do not fit in 4 bits have a byte of their own.
        let kind = if to == To::Output { 0x20 } else { 0x30 };
        let mut s = Sent::new(&[self.command, SET_REPORT | kind | (id as u16).min(15)]);
        if id >= 15 {
            s.add(&[id]);
        }
        s.add(&self.data.to_le_bytes());
        s.add(&len.to_le_bytes());
        s.add(b);
        s
    }
}

/// The report in what was read: nothing if it has none, or says it is
/// longer than what came.
pub fn report(b: &[u8]) -> Option<&[u8]> {
    let len = u16::from_le_bytes([*b.first()?, *b.get(1)?]) as usize;
    b.get(2..len).filter(|r| !r.is_empty())
}

/// Bytes to the device and from it, and time to let go by, in ms.
pub trait Link {
    fn transfer(&mut self, out: &[u8], into: &mut [u8]) -> Result<(), Fault>;
    fn wait(&mut self, ms: u32);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failed {
    Bus(Fault),
    /// What it says of itself makes no sense.
    Descriptor,
}

impl From<Fault> for Failed {
    fn from(f: Fault) -> Failed {
        Failed::Bus(f)
    }
}

impl Failed {
    pub fn text(self) -> &'static str {
        match self {
            Failed::Bus(f) => f.text(),
            Failed::Descriptor => "its descriptor makes no sense",
        }
    }
}

/// Wakes the device whose descriptor is in `register`, and puts its report
/// descriptor in `buf`: what it is, and how long that is.
pub fn start(link: &mut impl Link, register: u16, buf: &mut [u8; DESCRIPTION]) -> Result<(Device, usize), Failed> {
    let mut d = [0; LEN];
    // Many sleep, and wake at the first try without answering it.
    if link.transfer(&register.to_le_bytes(), &mut d).is_err() {
        link.wait(10);
        link.transfer(&register.to_le_bytes(), &mut d)?;
    }
    let d = Device::read(&d).ok_or(Failed::Descriptor)?;
    wake(link, &d)?;
    let (at, len) = (d.description.0.to_le_bytes(), d.description.1 as usize);
    let mut tries = 0;
    while let Err(f) = link.transfer(&at, &mut buf[..len]) {
        tries += 1;
        if tries == 5 {
            return Err(f.into());
        }
        link.wait(50);
    }
    Ok((d, len))
}

/// Gives a device its power and resets it.
pub fn wake(link: &mut impl Link, d: &Device) -> Result<(), Fault> {
    // Some are only awake for the second.
    if link.transfer(d.power(true).bytes(), &mut []).is_err() {
        link.wait(10);
        link.transfer(d.power(true).bytes(), &mut [])?;
    }
    link.wait(1);
    link.transfer(Sent::new(&[d.command, RESET]).bytes(), &mut [])?;
    // It says when it is done with a report of no bytes, which looks like
    // none at all to who does not follow its interrupt: so it gets the time
    // that most need, and what it said is taken.
    link.wait(100);
    let _ = link.transfer(&[], &mut [0; 2]);
    Ok(())
}

#[cfg(test)]
mod tests;
