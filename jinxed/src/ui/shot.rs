//! Print Screen: the screen as a picture in the user's pictures.

use core::fmt::Write;

use lang::{sayln, t};

use jinxed::appearance::PICTURES;
use jinxed::image::png;
use jinxed::settings::draw::Buf;

use super::prefs::Frames;
use crate::console::ProgramOut;
use crate::{fb, process, rtc, sched};

/// How often programs may have one.
const EVERY_MS: u64 = 1000;

/// For a program: the one the user is in, or one that asks them (for the
/// Linux programs). The others would see what is not theirs.
pub fn take_for(task: u32) -> Option<Buf<64>> {
    static mut NEXT: u64 = 0;
    let now = sched::now_ms();
    // SAFETY: jinxed runs one task at a time.
    let next = unsafe { &mut *core::ptr::addr_of_mut!(NEXT) };
    if !super::active() || !(super::has_keys(task) || crate::lx::bus::serves(task)) || now < *next {
        return None;
    }
    *next = now + EVERY_MS;
    take()
}

/// Its path, if it was saved.
pub fn take() -> Option<Buf<64>> {
    let now = rtc::now();
    let mut path = Buf::<64>::new();
    let _ = write!(
        path,
        "{}/screen-{:04}-{:02}-{:02}-{:02}{:02}{:02}.png",
        PICTURES, now.year, now.month, now.day, now.hour, now.minute, now.second
    );
    match save(path.as_str()) {
        Ok(()) => {
            let _ = sayln!(ProgramOut, "screenshot: {}", path.as_str());
            super::notes::own(lang::key!("screenshot saved"), jfs::name(path.as_str()), path.as_str());
            Some(path)
        }
        Err(why) => {
            let _ = sayln!(ProgramOut, "screenshot: not saved: {}", why);
            super::notes::own(lang::key!("no screenshot"), why, "");
            None
        }
    }
}

fn save(path: &str) -> Result<(), &'static str> {
    // The back buffer: all of the screen but the pointer.
    let back = fb::back();
    let (w, h) = (back.w as usize, back.h as usize);
    let (n, work) = (png::size_max(w, h), png::write_scratch(w, h));
    let no_room = t!("not enough memory");
    let file = Frames::take(n as u64).ok_or(no_room)?;
    let scratch = Frames::take(work as u64).ok_or(no_room)?;
    let out = file.bytes(n);
    let n = png::write(back.pixels(), w, scratch.bytes(work), out).map_err(|e| e.message())?;
    // The user may have deleted it; if it is there, this does nothing.
    let _ = process::files().make_folder(PICTURES);
    process::files().create(path, &out[..n]).map_err(|e| match e {
        jfs::Error::DiskFull => t!("the disk is full"),
        _ => t!("the disk said no"),
    })
}
