//! desk: the message bus (D-Bus) of Linux programs, and the desktop that
//! answers on it: notifications, files to choose, links to open, the screen
//! kept on. `flat` uses it for the application it runs; jinxed starts the
//! program `desk` for all the others, when the first of them asks.
//!
//! Tests run on the host:
//! `cd apps && cargo test -p desk --target x86_64-unknown-linux-gnu`
#![cfg_attr(not(test), no_std)]

extern crate alloc;

use alloc::format;
use alloc::string::String;

pub mod bus;
pub mod dbus;
pub mod serve;

/// Makes the folder `path` and those it is in, with `make`.
pub fn make_folders(path: &str, mut make: impl FnMut(&str) -> Result<(), i64>) -> Result<(), String> {
    for (i, _) in path.match_indices('/').skip(2).chain([(path.len(), "")]) {
        match make(&path[..i]) {
            Ok(()) | Err(-3) => {}
            Err(code) => return Err(format!("{}: {}", &path[..i], jrt::sys::error_text(code))),
        }
    }
    Ok(())
}
