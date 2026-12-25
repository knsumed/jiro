//! The screen locks when nobody has touched the keys or the mouse for a
//! while, unless a program asked for the contrary (a film plays).

use core::ptr::addr_of_mut;

use super::*;

const IDLE_MS: u64 = 10 * 60 * 1000;

static mut TOUCHED: u64 = 0;
static mut DARK_SINCE: u64 = 0;
const SETTLE_MS: u64 = 1000;
/// The tasks that keep the screen as it is.
static mut KEPT_BY: [u32; 16] = [0; 16];

fn kept_by() -> &'static mut [u32; 16] {
    // SAFETY: jinxed runs one task at a time.
    unsafe { &mut *addr_of_mut!(KEPT_BY) }
}

pub(crate) fn touched() {
    let now = sched::now_ms();
    // The key or button that asked for a dark screen is let go of.
    if fb::is_blank() && now >= unsafe { DARK_SINCE } + SETTLE_MS {
        light();
    }
    // SAFETY: as above.
    unsafe { TOUCHED = now };
}

/// The screen goes dark until a key or the mouse is touched.
pub(crate) fn dark() {
    if fb::blank(true) {
        // SAFETY: as above.
        unsafe { DARK_SINCE = sched::now_ms() };
    }
}

fn light() {
    if let (true, Some(ui)) = (fb::blank(false), ui()) {
        ui.desktop.damage(Rect::new(0, 0, desktop::w(), desktop::h()));
    }
}

/// Syscall: `task` wants the screen kept as it is, or no more. Whether it is
/// locked now.
pub fn keep(task: u32, on: bool) -> bool {
    let k = kept_by();
    let had = k.iter().position(|&t| t == task);
    match had {
        None if on => {
            if let Some(free) = k.iter_mut().find(|t| **t == 0) {
                *free = task;
            }
        }
        Some(i) if !on => {
            k[i] = 0;
            // The wait starts again.
            touched();
        }
        _ => {}
    }
    ui().is_some_and(|ui| matches!(ui.gate, Some(Gate::Login(..))))
}

/// For how long, in ms, nobody has touched the keys or the mouse; None while
/// a program wants the screen kept as it is.
pub(crate) fn since() -> Option<u64> {
    // SAFETY: as above.
    kept_by().iter().all(|&t| t == 0).then(|| sched::now_ms().saturating_sub(unsafe { TOUCHED }))
}

pub(super) fn ended(task: u32) {
    if task != 0 && kept_by().contains(&task) {
        keep(task, false);
    }
}

pub(super) fn poll(ui: &mut Ui) {
    if since().is_some_and(|t| t >= IDLE_MS) && ui.gate.is_none() && !ui.text && ui.desktop.can_lock {
        lock(ui);
        // Not again at once if it could not.
        if ui.gate.is_none() {
            touched();
        }
    }
}
