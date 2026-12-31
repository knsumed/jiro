//! Who gives jinxed its interrupts: the 8259 controllers and the 8254 timer
//! every PC had, tried first and heard; or, where they are gone, or the
//! firmware stopped the timer's clock to save power (many Intel PCs since
//! 2015), the APICs. Three interrupts are used: the timer, the PS/2 keyboard
//! and mouse. All other devices are asked by the timer.

use core::sync::atomic::{AtomicBool, Ordering::Relaxed};

use jinxed::acpi::platform::Platform;

use super::{apic, clock, irq, pic, pit};
use crate::sched;

static mut PLATFORM: Platform = Platform::OLD;
/// The APICs give them.
static APIC: AtomicBool = AtomicBool::new(false);
/// The timer is being tried: it only counts.
static TRYING: AtomicBool = AtomicBool::new(false);

/// How long the old timer has to tick a few times (µs): a virtual machine
/// may be held up.
const TRY_US: u64 = 200_000;
const TICKS_WANTED: u64 = 3;

pub fn trying() -> bool {
    TRYING.load(Relaxed)
}

/// At boot, before the drivers: what the machine has, and the interrupts the
/// firmware used stopped.
pub fn init(p: Platform) {
    // SAFETY: once, at boot, with interrupts off.
    unsafe { PLATFORM = p };
    apic::quiet();
    apic::close_inputs(&p, false);
}

pub fn platform() -> &'static Platform {
    // SAFETY: written once, by `init`.
    unsafe { &*core::ptr::addr_of!(PLATFORM) }
}

/// Starts the timer, and the keyboard's interrupt: the old way if it works.
/// Again after a sleep. What gives the ticks; None if nothing does.
pub fn start() -> Option<&'static str> {
    let p = platform();
    TRYING.store(true, Relaxed);
    let mut name = None;
    pic::init();
    if !APIC.load(Relaxed) && p.old_pics && !p.reduced {
        pit::init();
        if ticks() {
            name = Some(source());
        }
    }
    if name.is_none() {
        pic::close();
        APIC.store(true, Relaxed);
        apic::close_inputs(p, true);
        if apic::start(pic::IRQ_BASE + pic::TIMER_IRQ, pit::HZ as u32, p) && ticks() {
            name = Some(source());
        }
        unmask(pic::KEYBOARD_IRQ);
    }
    TRYING.store(false, Relaxed);
    name
}

/// Whether the local APIC's timer gives the ticks.
pub fn by_apic() -> bool {
    APIC.load(Relaxed)
}

/// What gives the ticks now.
pub fn source() -> &'static str {
    if APIC.load(Relaxed) { "local APIC timer" } else { "PIT" }
}

/// Whether the timer's interrupt comes.
fn ticks() -> bool {
    let from = sched::now_ms();
    clock::until_us(TRY_US, || {
        irq::window();
        sched::now_ms() >= from + TICKS_WANTED * 1000 / pit::HZ
    })
}

/// Lets the old interrupt `irq` through. If the I/O APIC does not have it,
/// the timer still looks at the keyboard's controller (`irq::look`).
pub fn unmask(irq: u8) {
    if !APIC.load(Relaxed) {
        return pic::unmask(irq);
    }
    apic::open_input(platform().irqs[irq as usize & 15], pic::IRQ_BASE + irq);
}

/// End of interrupt `irq`.
pub fn eoi(irq: u8) {
    if APIC.load(Relaxed) {
        apic::eoi();
    } else if irq < 8 {
        pic::eoi();
    } else {
        pic::eoi_slave();
    }
}
