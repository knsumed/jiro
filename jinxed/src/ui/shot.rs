//! Print Screen: the screen as a picture in the user's pictures.

use core::fmt::Write;

use jinxed::appearance::PICTURES;
use jinxed::image::png;
use jinxed::settings::draw::Buf;

use super::prefs::Frames;
use crate::console::ProgramOut;
use crate::process;
use crate::{fb, rtc};

pub fn take() {
    let now = rtc::now();
    let mut path = Buf::<64>::new();
    let _ = write!(
        path,
        "{}/screen-{:04}-{:02}-{:02}-{:02}{:02}{:02}.png",
        PICTURES, now.year, now.month, now.day, now.hour, now.minute, now.second
    );
    let _ = match save(path.as_str()) {
        Ok(()) => writeln!(ProgramOut, "screenshot: {}", path.as_str()),
        Err(why) => writeln!(ProgramOut, "screenshot: not saved: {}", why),
    };
}

fn save(path: &str) -> Result<(), &'static str> {
    // The back buffer: all of the screen but the pointer.
    let back = fb::back();
    let (w, h) = (back.w as usize, back.h as usize);
    let (n, work) = (png::size_max(w, h), png::write_scratch(w, h));
    let no_room = "not enough memory";
    let file = Frames::take(n as u64).ok_or(no_room)?;
    let scratch = Frames::take(work as u64).ok_or(no_room)?;
    let out = file.bytes(n);
    let n = png::write(back.pixels(), w, scratch.bytes(work), out).map_err(|e| e.message())?;
    // The user may have deleted it; if it is there, this does nothing.
    let _ = process::files().make_folder(PICTURES);
    process::files().create(path, &out[..n]).map_err(|e| match e {
        jfs::Error::DiskFull => "the disk is full",
        _ => "the disk said no",
    })
}
