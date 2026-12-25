//! 8259 interrupt controllers: hardware IRQs 0-15 become vectors 32-47.

use super::{inb, outb};

const MASTER_CMD: u16 = 0x20;
const MASTER_DATA: u16 = 0x21;
const SLAVE_CMD: u16 = 0xA0;
const SLAVE_DATA: u16 = 0xA1;

pub const IRQ_BASE: u8 = 32;
pub const TIMER_IRQ: u8 = 0;
pub const KEYBOARD_IRQ: u8 = 1;
pub const MOUSE_IRQ: u8 = 12;

/// Remaps both controllers and masks every IRQ except the timer and the keyboard.
pub fn init() {
    unsafe {
        outb(MASTER_CMD, 0x11); // start init, expect 4 words
        outb(SLAVE_CMD, 0x11);
        outb(MASTER_DATA, IRQ_BASE);
        outb(SLAVE_DATA, IRQ_BASE + 8);
        outb(MASTER_DATA, 4); // slave on IRQ 2
        outb(SLAVE_DATA, 2);
        outb(MASTER_DATA, 1); // 8086 mode
        outb(SLAVE_DATA, 1);
        outb(MASTER_DATA, !((1u8 << KEYBOARD_IRQ) | (1u8 << TIMER_IRQ)));
        outb(SLAVE_DATA, 0xFF);
    }
}

/// Masks them all: the APICs are used.
pub fn close() {
    unsafe {
        outb(MASTER_DATA, 0xFF);
        outb(SLAVE_DATA, 0xFF);
    }
}

/// End of interrupt for an IRQ from the master controller.
pub fn eoi() {
    unsafe { outb(MASTER_CMD, 0x20) };
}

/// Lets IRQ `irq` through (and the slave's line on the master, for 8-15).
pub fn unmask(irq: u8) {
    unsafe {
        if irq < 8 {
            outb(MASTER_DATA, inb(MASTER_DATA) & !(1 << irq));
        } else {
            outb(MASTER_DATA, inb(MASTER_DATA) & !(1 << 2));
            outb(SLAVE_DATA, inb(SLAVE_DATA) & !(1 << (irq - 8)));
        }
    }
}

/// End of interrupt for an IRQ from the slave controller (8-15).
pub fn eoi_slave() {
    unsafe {
        outb(SLAVE_CMD, 0x20);
        outb(MASTER_CMD, 0x20);
    }
}
