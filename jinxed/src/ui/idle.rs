//! The screen locks when nobody has touched the keys or the mouse for a
//! while, unless a program asked for the contrary (a film plays).

use core::ptr::addr_of_mut;

use super::*;

const IDLE_MS: u64 = 10 * 60 * 1000;

static mut TOUCHED: u64 = 0;
/// The tasks that keep the screen as it is.
static mut KEPT_BY: [u32; 16] = [0; 16];

fn kept_by() -> &'static mut [u32; 16] {
    // SAFETY: jinxed runs one task at a time.
    unsafe { &mut *addr_of_mut!(KEPT_BY) }
}

pub(super) fn touched() {
    // SAFETY: as above.
    unsafe { TOUCHED = sched::now_ms() };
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

pub(super) fn ended(task: u32) {
    if task != 0 && kept_by().contains(&task) {
        keep(task, false);
    }
}

pub(super) fn poll(ui: &mut Ui, now: u64) {
    // SAFETY: as above.
    let since = now.saturating_sub(unsafe { TOUCHED });
    if since >= IDLE_MS && ui.gate.is_none() && !ui.text && ui.desktop.can_lock && kept_by().iter().all(|&t| t == 0) {
        // Not again at once if it cannot.
        touched();
        lock(ui);
    }
}
