//! Print Screen: the screen as a picture in the user's pictures.

use core::fmt::Write;

use lang::{sayln, t};

use jinxed::appearance::PICTURES;
use jinxed::image::bmp;
use jinxed::settings::draw::Buf;

use super::prefs::Frames;
use crate::console::ProgramOut;
use crate::process;
use crate::{fb, rtc};

// shortcut: BMP (3 bytes a pixel), until jinxed has a deflate encoder for PNG
pub fn take() {
    let now = rtc::now();
    let mut path = Buf::<64>::new();
    let _ = write!(
        path,
        "{}/screen-{:04}-{:02}-{:02}-{:02}{:02}{:02}.bmp",
        PICTURES, now.year, now.month, now.day, now.hour, now.minute, now.second
    );
    let _ = match save(path.as_str()) {
        Ok(()) => sayln!(ProgramOut, "screenshot: {}", path.as_str()),
        Err(why) => sayln!(ProgramOut, "screenshot: not saved: {}", why),
    };
}

fn save(path: &str) -> Result<(), &'static str> {
    // The back buffer: all of the screen but the pointer.
    let back = fb::back();
    let (w, h) = (back.w as usize, back.h as usize);
    let n = bmp::size(w, h);
    let file = Frames::take(n as u64).ok_or(t!("not enough memory"))?;
    let out = file.bytes(n);
    bmp::write(back.pixels(), w, out);
    // The user may have deleted it; if it is there, this does nothing.
    let _ = process::files().make_folder(PICTURES);
    process::files().create(path, out).map_err(|e| match e {
        jfs::Error::DiskFull => t!("the disk is full"),
        _ => t!("the disk said no"),
    })
}
