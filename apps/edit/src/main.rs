//! edit: arcane's text editor.
//!
//! - `run edit`: a new text.
//! - `run edit FILE`: opens FILE, made by the first save if it is not there.
//!
//! What is not saved is kept beside the file (`FILE.unsaved`) every few
//! seconds and when the window is closed, and offered at the next opening:
//! jinxed closes the window without asking.
//!
//! Tests run on the host:
//! `cd apps && cargo test -p edit --target x86_64-unknown-linux-gnu`
#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

mod app;
mod text;

#[cfg(not(test))]
jrt::entry!(main);

/// arcane as the app sees it (the tests have their own).
pub trait Os {
    fn size(&mut self, path: &str) -> Option<u32>;
    fn read(&mut self, path: &str) -> Option<Vec<u8>>;
    /// Creates or replaces the file.
    fn write(&mut self, path: &str, data: &[u8]) -> bool;
    fn delete(&mut self, path: &str);
    fn is_folder(&mut self, path: &str) -> bool;
    fn clip_set(&mut self, text: &str) -> bool;
    fn clip_get(&mut self) -> Option<String>;
    fn time_ms(&mut self) -> u64;
    /// Shift was down with the last key or click.
    fn shift(&mut self) -> bool;
    fn ctrl(&mut self) -> bool;
    /// Another window, with nothing in it.
    fn another(&mut self) -> bool;
}

#[cfg_attr(test, allow(dead_code))]
struct Jinxed;

impl Os for Jinxed {
    fn size(&mut self, path: &str) -> Option<u32> {
        jrt::sys::file_size(path)
    }
    fn read(&mut self, path: &str) -> Option<Vec<u8>> {
        let mut b = Vec::new();
        jrt::sys::read_file(path, &mut b).then_some(b)
    }
    fn write(&mut self, path: &str, data: &[u8]) -> bool {
        jrt::sys::write_file(path, data)
    }
    fn delete(&mut self, path: &str) {
        let _ = jrt::sys::delete(path);
    }
    fn is_folder(&mut self, path: &str) -> bool {
        jrt::sys::list(path).is_some()
    }
    fn clip_set(&mut self, text: &str) -> bool {
        jrt::sys::clip_set(text)
    }
    fn clip_get(&mut self) -> Option<String> {
        jrt::sys::clip_get()
    }
    fn time_ms(&mut self) -> u64 {
        jrt::sys::time_ms()
    }
    fn shift(&mut self) -> bool {
        jrt::window::shift()
    }
    fn ctrl(&mut self) -> bool {
        jrt::window::ctrl()
    }
    fn another(&mut self) -> bool {
        jrt::sys::launch("/arcane/system/programs/edit.jx", "").is_some()
    }
}

#[cfg_attr(test, allow(dead_code))]
fn main(args: &str) -> i64 {
    let path = match args.trim() {
        "" => String::new(),
        a => jrt::sys::full_path(a).unwrap_or_default(),
    };
    jui::run("edit", 860, 600, |w, h, accent| app::Edit::new(Jinxed, &path, w, h, accent))
}
