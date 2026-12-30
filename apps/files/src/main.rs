//! files: arcane's file manager. The places on the left, the open folder in
//! the middle, what is chosen on the right.
//!
//! - `run files`: opens /arcane/home.
//! - `run files FOLDER`: opens FOLDER.
//!
//! Its folder is a list or a grid of icons; which one is kept in
//! `/arcane/home/.files/view.txt`.
//!
//! Every change goes through jinxed, which refuses /arcane/system and arcane's
//! own folders; nothing here is trusted for that.
//!
//! Tests run on the host:
//! `cd apps && cargo test -p files --target x86_64-unknown-linux-gnu`
#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

mod app;
mod draw;
#[cfg(test)]
mod fake;
mod kinds;
mod mime;
mod previews;
mod work;

#[cfg(not(test))]
jrt::entry!(main);

/// arcane as the app and its long work see it (the tests have their own).
pub trait Os {
    /// The names in a folder, a `/` after a folder's; None if it is none.
    fn list(&mut self, folder: &str) -> Option<Vec<String>>;
    /// None for a folder and for what is not there.
    fn size(&mut self, path: &str) -> Option<u32>;
    fn read_at(&mut self, path: &str, at: u32, n: usize) -> Option<Vec<u8>>;
    /// Makes the file if needed.
    fn append(&mut self, path: &str, data: &[u8]) -> Result<(), i64>;
    /// The file is `data`, and no more; false if it could not be written.
    fn write(&mut self, path: &str, data: &[u8]) -> bool;
    fn make_folder(&mut self, path: &str) -> Result<(), i64>;
    fn delete(&mut self, path: &str) -> Result<(), i64>;
    fn rename(&mut self, from: &str, to: &str) -> Result<(), i64>;
    fn clip_set(&mut self, text: &str) -> bool;
    fn clip_get(&mut self) -> Option<String>;
    /// Starts a program on its own; false if it cannot start.
    fn launch(&mut self, program: &str, args: &str) -> bool;
    /// `jrt::sys::drag`.
    fn drag(&mut self, path: &str, openers: &str, picture: &[u32]) -> bool;
    /// Whether Shift and Ctrl were down for the key or click just told.
    fn held(&self) -> (bool, bool);
    fn time_ms(&mut self) -> u64;
}

#[cfg_attr(test, allow(dead_code))]
struct Jinxed;

impl Os for Jinxed {
    fn list(&mut self, folder: &str) -> Option<Vec<String>> {
        jrt::sys::list(folder)
    }
    fn size(&mut self, path: &str) -> Option<u32> {
        jrt::sys::file_size(path)
    }
    fn read_at(&mut self, path: &str, at: u32, n: usize) -> Option<Vec<u8>> {
        jrt::sys::read_at(path, at, n)
    }
    fn append(&mut self, path: &str, data: &[u8]) -> Result<(), i64> {
        jrt::sys::append(path, data)
    }
    fn write(&mut self, path: &str, data: &[u8]) -> bool {
        jrt::sys::write_file(path, data)
    }
    fn make_folder(&mut self, path: &str) -> Result<(), i64> {
        jrt::sys::make_folder(path)
    }
    fn delete(&mut self, path: &str) -> Result<(), i64> {
        jrt::sys::delete(path)
    }
    fn rename(&mut self, from: &str, to: &str) -> Result<(), i64> {
        jrt::sys::rename(from, to)
    }
    fn clip_set(&mut self, text: &str) -> bool {
        jrt::sys::clip_set(text)
    }
    fn clip_get(&mut self) -> Option<String> {
        jrt::sys::clip_get()
    }
    fn launch(&mut self, program: &str, args: &str) -> bool {
        jrt::sys::launch(program, args).is_some()
    }
    fn drag(&mut self, path: &str, openers: &str, picture: &[u32]) -> bool {
        jrt::sys::drag(path, openers, picture)
    }
    fn held(&self) -> (bool, bool) {
        (jrt::window::shift(), jrt::window::ctrl())
    }
    fn time_ms(&mut self) -> u64 {
        jrt::sys::time_ms()
    }
}

#[cfg_attr(test, allow(dead_code))]
fn main(args: &str) -> i64 {
    let start = match args.trim() {
        "" => None,
        a => jrt::sys::full_path(a),
    };
    let start = start.as_deref().unwrap_or(kinds::HOME);
    jui::run("files", 960, 600, |w, h, accent| app::Files::new(Jinxed, start, w, h, accent))
}
