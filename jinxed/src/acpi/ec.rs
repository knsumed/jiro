//! The embedded controller of a laptop (ACPI specification, chapter 12): a
//! small computer beside the chipset that knows the battery, the lid and
//! the fans. Two ports: commands and status, and data.
//!
//! Every wait has an end; a controller that stops answering is left alone.

use super::aml::Host;

/// In its status: a byte waits for jinxed; one waits for the controller; it
/// has an event to tell.
const OUT_FULL: u32 = 1;
const IN_FULL: u32 = 2;
const EVENT: u32 = 0x20;

const READ: u8 = 0x80;
const WRITE: u8 = 0x81;
const QUERY: u8 = 0x84;

/// Looks at the status before giving up, 10 µs apart: 50 ms.
const TRIES: u32 = 5000;
/// Times it did not answer before jinxed stops asking.
const DEAF: u8 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ec {
    pub data: u16,
    pub command: u16,
    /// Waits in vain since its last answer: that it takes commands is none.
    silent: u8,
}

impl Ec {
    pub const fn new(data: u16, command: u16) -> Ec {
        Ec { data, command, silent: 0 }
    }

    /// One more command for a controller given up on.
    pub fn try_again(&mut self) {
        self.silent = self.silent.min(DEAF - 1);
    }

    /// Waits until `bits` of the status are `want`.
    fn wait(&mut self, bits: u32, want: u32, h: &mut impl Host) -> Option<()> {
        for _ in 0..TRIES {
            if h.port(self.command, 1, None)? & bits == want {
                return Some(());
            }
            h.delay(10);
        }
        self.silent = self.silent.saturating_add(1);
        None
    }

    fn send(&mut self, port: u16, v: u8, h: &mut impl Host) -> Option<()> {
        self.wait(IN_FULL, 0, h)?;
        h.port(port, 1, Some(v as u32)).map(|_| ())
    }

    fn command(&mut self, c: u8, h: &mut impl Host) -> Option<()> {
        if self.silent >= DEAF {
            return None;
        }
        // An answer no one took would pass for this one's.
        for _ in 0..16 {
            if h.port(self.command, 1, None)? & OUT_FULL == 0 {
                break;
            }
            h.port(self.data, 1, None)?;
        }
        self.send(self.command, c, h)
    }

    fn answer(&mut self, h: &mut impl Host) -> Option<u8> {
        self.wait(OUT_FULL, OUT_FULL, h)?;
        self.silent = 0;
        h.port(self.data, 1, None).map(|v| v as u8)
    }

    pub fn read(&mut self, at: u8, h: &mut impl Host) -> Option<u8> {
        self.command(READ, h)?;
        self.send(self.data, at, h)?;
        self.answer(h)
    }

    pub fn write(&mut self, at: u8, v: u8, h: &mut impl Host) -> Option<()> {
        self.command(WRITE, h)?;
        self.send(self.data, at, h)?;
        self.send(self.data, v, h)?;
        self.wait(IN_FULL, 0, h)
    }

    /// The number of the event it wants to tell, if there is one.
    pub fn event(&mut self, h: &mut impl Host) -> Option<u8> {
        let status = h.port(self.command, 1, None)?;
        // All ones: there is nothing at that port.
        if self.silent >= DEAF || status & EVENT == 0 || status & 0xFF == 0xFF {
            return None;
        }
        self.command(QUERY, h)?;
        self.answer(h).filter(|&q| q != 0)
    }
}
