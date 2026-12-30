//! Another size for the screen while arcane runs: chosen in the settings
//! ("keep this?" goes back to the one before by itself), or because the
//! host's window of the virtual machine changed. The same question for
//! arcane's own display driver, in place of the firmware's screen.

use core::fmt::Write;

use super::*;
use crate::gpu;
use jinxed::powerbox::Before;
use lang::key;

/// The host's window has another size: the screen follows it.
pub(super) fn poll(ui: &mut Ui, now: u64) {
    crate::intel::poll(now);
    let used = idle::since().map_or(0, |ms| now.saturating_sub(ms));
    if let Some(why) = crate::intel::settle(ui.gate.is_none(), used) {
        notes::own("arcane", why, "");
    }
    crate::lx::drm::poll();
    let Some((w, h)) = gpu::poll(now) else { return };
    let (w, h) = jinxed::virtio_gpu::nearest((w, h));
    if change(ui, w as i32, h as i32).is_ok() && ui.power.is_some_and(|b| b.before().is_some()) {
        // The size asked about is gone.
        ui.power = None;
    }
}

/// The screens got a driver only after the desktop was there: the size kept
/// for them, and all is drawn by it.
pub(crate) fn driven() {
    let Some(ui) = ui().filter(|_| fb::active()) else { return };
    if let Some((w, h)) = ui.prefs.look.screen.filter(|s| fb::modes().as_slice().contains(s)) {
        let _ = change(ui, w as i32, h as i32);
    }
    ui.desktop.damage(Rect::new(0, 0, desktop::w(), desktop::h()));
}

/// A size chosen in the settings: it goes back if the user does not say
/// that it can be seen.
pub(super) fn try_out(ui: &mut Ui, w: i32, h: i32) -> Result<(), &'static str> {
    let old = desktop::size();
    if old == (w, h) {
        return Ok(());
    }
    change(ui, w, h)?;
    power_open(ui, PowerBox::screen(sched::now_ms(), Before::Size(old.0, old.1)));
    Ok(())
}

/// Arcane's own driver for the screen: tried at once, and asked about as a
/// new size is; or the firmware's screen again.
pub(super) fn drive(ui: &mut Ui, on: bool) -> Result<(), &'static str> {
    if !on {
        return undrive(ui);
    }
    let took = crate::intel::turn_on();
    all_again(ui);
    took?;
    power_open(ui, PowerBox::screen(sched::now_ms(), Before::Firmware));
    Ok(())
}

fn undrive(ui: &mut Ui) -> Result<(), &'static str> {
    // Whatever comes now, not at the next start.
    let kept = crate::intel::turn_off();
    if let Some((w, h)) = fb::plain_size().filter(|_| crate::intel::has_screen()) {
        change(ui, w as i32, h as i32)?;
        crate::intel::give_back();
        all_again(ui);
    }
    if kept { Ok(()) } else { Err(key!("not saved: the disk said no")) }
}

fn all_again(ui: &mut Ui) {
    ui.pointer_drawn = Rect::EMPTY;
    ui.desktop.damage(Rect::new(0, 0, desktop::w(), desktop::h()));
}

/// The user sees the new size: also the next time arcane starts.
pub(super) fn keep(ui: &mut Ui) {
    if ui.power.is_some_and(|b| b.before() == Some(Before::Firmware)) {
        if !crate::intel::keep() {
            prefs::note(ui, key!("not saved: the disk said no"));
        }
        return;
    }
    let (w, h) = desktop::size();
    prefs::keep_size(ui, (w as u16, h as u16));
}

pub(super) fn back(ui: &mut Ui) {
    let r = match ui.power.and_then(|b| b.before()) {
        None => return,
        Some(Before::Size(w, h)) => change(ui, w, h),
        Some(Before::Firmware) => undrive(ui),
    };
    if let Err(why) = r {
        prefs::note(ui, why);
    }
}

/// The whole desktop at another size. An error changes nothing.
pub(super) fn change(ui: &mut Ui, w: i32, h: i32) -> Result<(), &'static str> {
    if desktop::size() == (w, h) {
        return Ok(());
    }
    let r = fb::Next::of(w as usize, h as usize).and_then(|next| {
        let room = prefs::Room::take(ui, w, h)?;
        next.show()?;
        Ok(room)
    });
    let mut log = crate::serial::Serial;
    let room = match r {
        Ok(room) => room,
        Err(why) => {
            let _ = writeln!(log, "screen: not {w}x{h}: {why}");
            return Err(why);
        }
    };
    control::close(ui);
    overview::close(ui);
    desktop::set_size(w, h);
    prefs::resized(ui, room);
    for action in ui.desktop.screen_changed().into_iter().flatten() {
        act(ui, action);
    }
    notes::screen_changed();
    compositor::screen_changed();
    ui.pointer_drawn = Rect::EMPTY;
    // Parts of the old one.
    ui.pending = Region::EMPTY;
    let _ = writeln!(log, "screen: {w}x{h} now");
    Ok(())
}
