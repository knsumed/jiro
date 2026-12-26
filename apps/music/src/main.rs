//! music: arcane's music player: WAV, FLAC, MP3 and Ogg Vorbis files, read
//! by `jaudio`.
//!
//! - `run music`: the music of /arcane/home/music, and of what is in it.
//! - `run music FOLDER`: that of FOLDER.
//! - `run music FILE`: plays FILE, then the others of its folder.
//!
//! It plays on while its window is behind others or away, and the
//! keyboard's keys for players are its own as long as it was the last to
//! play. Closing the window ends it.
//!
//! Tests run on the host:
//! `cd apps && cargo test -p music --target x86_64-unknown-linux-gnu`
#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

extern crate alloc;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use jaudio::Source;

mod app;
mod draw;

#[cfg(not(test))]
jrt::entry!(main);

/// arcane as the app sees it (the tests have their own).
pub trait Os {
    /// The names in a folder, a `/` after a folder's; None if it is none.
    fn list(&mut self, folder: &str) -> Option<Vec<String>>;
    fn open(&mut self, path: &str) -> Option<Box<dyn Source>>;
    /// `jrt::sound::play`.
    fn play(&mut self, frames: &[[i16; 2]], held: bool, anew: bool) -> Option<(usize, usize)>;
    fn time_ms(&mut self) -> u64;
    fn random(&mut self) -> u64;
    /// The settings file is `text`, and no more.
    fn keep(&mut self, text: &str);
    /// Shows a title over the other windows, in place of the one before.
    fn tell(&mut self, title: &str, artist: &str);
}

#[cfg_attr(test, allow(dead_code))]
struct Jinxed {
    /// The last title shown.
    told: Option<u32>,
}

#[cfg_attr(test, allow(dead_code))]
struct File {
    path: String,
    size: u32,
}

impl Source for File {
    fn size(&self) -> u64 {
        self.size as u64
    }

    fn read(&mut self, at: u64, buf: &mut [u8]) -> usize {
        let Some(b) = u32::try_from(at).ok().and_then(|at| jrt::sys::read_at(&self.path, at, buf.len())) else { return 0 };
        buf[..b.len()].copy_from_slice(&b);
        b.len()
    }
}

impl Os for Jinxed {
    fn list(&mut self, folder: &str) -> Option<Vec<String>> {
        jrt::sys::list(folder)
    }
    fn open(&mut self, path: &str) -> Option<Box<dyn Source>> {
        Some(Box::new(File { path: String::from(path), size: jrt::sys::file_size(path)? }))
    }
    fn play(&mut self, frames: &[[i16; 2]], held: bool, anew: bool) -> Option<(usize, usize)> {
        jrt::sound::play(frames, held, anew)
    }
    fn time_ms(&mut self) -> u64 {
        jrt::sys::time_ms()
    }
    fn random(&mut self) -> u64 {
        jrt::sys::random().map_or(0, u64::from_le_bytes)
    }
    fn keep(&mut self, text: &str) {
        // Refused when it is there already.
        let _ = jrt::sys::make_folder("/arcane/home/.music");
        jrt::sys::write_file(app::KEPT, text.as_bytes());
    }
    fn tell(&mut self, title: &str, artist: &str) {
        let old = self.told.map_or(String::new(), |id| alloc::format!("\nreplace\t{id}"));
        self.told = jrt::sys::notify(&alloc::format!("title\t{title}\ntext\t{artist}\npassing{old}"));
    }
}

#[cfg_attr(test, allow(dead_code))]
fn main(args: &str) -> i64 {
    let start = match args.trim() {
        "" => None,
        a => jrt::sys::full_path(a),
    };
    if start.is_none() {
        // Refused when it is there already.
        let _ = jrt::sys::make_folder(app::MUSIC);
    }
    let start = start.as_deref().unwrap_or(app::MUSIC);
    jui::run("music", 900, 600, |w, h, accent| app::Music::new(Jinxed { told: None }, start, w, h, accent))
}
