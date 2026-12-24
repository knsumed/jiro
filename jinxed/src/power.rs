//! Turning the machine off and starting it again, by ACPI (what
//! `jinxed::acpi` found in its tables at boot), with older ways after it.

use core::ptr::addr_of_mut;

use jinxed::acpi::{self, Power, Reset};
use jinxed::memory::frames::FrameAllocator;

use crate::arch::{self, inw, outb, outw};
use crate::{disk, mmio, rtc, serial};

/// In the PM1 control register: the chipset is in ACPI mode; the sleep
/// type's place; sleep now.
const SCI_EN: u16 = 1;
const SLP_TYP: u32 = 10;
const SLP_EN: u16 = 1 << 13;

static mut POWER: Power = Power { pm1a: 0, pm1b: 0, off: None, smi_cmd: 0, enable: 0, reset: None };

struct Memory<'a>(&'a mut FrameAllocator);

impl acpi::Phys for Memory<'_> {
    fn peek<R>(&mut self, at: u64, len: u64, f: impl FnOnce(&[u8]) -> R) -> Option<R> {
        mmio::peek(self.0, at, len, f)
    }
}

/// At boot: reads the ACPI tables from the RSDP the UEFI firmware gave
/// (0: a BIOS, where it is looked for). False if they say nothing.
pub fn init(frames: &mut FrameAllocator, rsdp: u64) -> bool {
    let mut mem = Memory(frames);
    let rsdp = if rsdp != 0 { Some(rsdp) } else { acpi::find_rsdp(&mut mem) };
    let Some(mut p) = rsdp.and_then(|at| acpi::read(&mut mem, at)) else { return false };
    // Its register stays mapped: a restart may come with no memory left.
    if let Some((Reset::Memory(at), v)) = p.reset {
        p.reset = mmio::map(mem.0, at, 1).map(|virt| (Reset::Memory(virt), v));
    }
    unsafe { *addr_of_mut!(POWER) = p };
    p.pm1a != 0 && p.off.is_some()
}

fn delay_ms(ms: u32) {
    for _ in 0..ms * 1000 {
        // SAFETY: a write to port 0x80 does nothing but take about 1 µs.
        unsafe { outb(0x80, 0) };
    }
}

/// What programs wrote is on the disk, not in its cache, before the power
/// goes.
fn flush() {
    crate::lx::shared::write_all();
    let _ = disk::files().sync();
}

/// Turns the machine off. Returns if it is still on.
pub fn shut_down() {
    flush();
    let p = unsafe { *addr_of_mut!(POWER) };
    if let (Some((a, b)), true) = (p.off, p.pm1a != 0) {
        serial::write_str("power: off, by ACPI\n");
        serial::flush();
        // SAFETY: the ports the machine's own tables name for this.
        unsafe {
            if inw(p.pm1a) & SCI_EN == 0 && p.smi_cmd != 0 && p.enable != 0 {
                outb(p.smi_cmd, p.enable);
                for _ in 0..3000 {
                    if inw(p.pm1a) & SCI_EN != 0 {
                        break;
                    }
                    delay_ms(1);
                }
            }
            // The type first, then "now" too, as ACPI asks.
            for go in [0, SLP_EN] {
                for (port, typ) in [(p.pm1a, a), (p.pm1b, b)] {
                    if port != 0 {
                        outw(port, inw(port) & !(7 << SLP_TYP | SLP_EN) | (typ as u16) << SLP_TYP | go);
                    }
                }
            }
        }
        delay_ms(2000);
    }
    serial::write_str("power: off, by the emulators' ports\n");
    serial::flush();
    // QEMU (new and old) and Bochs.
    unsafe {
        outw(0x604, 0x2000);
        outw(0xB004, 0x2000);
    }
    delay_ms(100);
}

/// Starts the machine again, once the files are safe.
pub fn restart() -> ! {
    flush();
    serial::write_str("power: restart\n");
    serial::flush();
    reset()
}

fn reset() -> ! {
    // SAFETY: the reset register the tables name, then the ways of older
    // machines: the keyboard controller, the chipset's port 0xCF9, and an
    // exception no gate can take.
    unsafe {
        match (*addr_of_mut!(POWER)).reset {
            Some((Reset::Port(p), v)) => outb(p, v),
            Some((Reset::Memory(at), v)) => (at as *mut u8).write_volatile(v),
            None => {}
        }
        delay_ms(100);
        outb(0x64, 0xFE);
        delay_ms(100);
        outb(0xCF9, 0x02);
        delay_ms(1);
        outb(0xCF9, 0x06);
        delay_ms(100);
        arch::idt::triple_fault()
    }
}

/// After a panic: time to read the screen, then a restart. The CMOS clock
/// counts, as interrupts are off; without one, the machine stays halted.
pub fn restart_after(seconds: u32) -> ! {
    let mut last = rtc::utc().second;
    let mut left = seconds;
    while left > 0 {
        delay_ms(10);
        let now = rtc::utc().second;
        if now != last {
            last = now;
            left -= 1;
        }
    }
    reset()
}
