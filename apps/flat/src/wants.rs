//! What an application asks for in its metadata, in plain words: what arcane
//! gives it (`run.rs`), and what it asks for that arcane does not have.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use lang::{key, t, text, tr};

use jinxed::sha256::digest;

use crate::run::{asked, has, value, HOME, STICKS};

/// What Flatpak calls things that are not on arcane, and what they are.
const NOT_HERE: [(&str, &str, &str); 7] = [
    ("sockets", "pulseaudio", key!("PulseAudio (it may be silent)")),
    ("sockets", "cups", key!("printers")),
    ("sockets", "system-bus", key!("the system's services")),
    ("sockets", "session-bus", key!("the other programs' messages")),
    ("sockets", "ssh-auth", key!("your SSH keys")),
    ("devices", "all", key!("the machine's devices")),
    ("devices", "dri", key!("the graphics card")),
];

fn context<'a>(metadata: &'a str, key: &str) -> &'a str {
    value(metadata, "Context", key).unwrap_or("")
}

fn network(metadata: &str) -> bool {
    has(context(metadata, "shared"), "network")
}

fn files(metadata: &str) -> Vec<(String, bool)> {
    asked(context(metadata, "filesystems"))
}

/// As `run::plan` gives them.
fn sound(metadata: &str) -> bool {
    has(context(metadata, "sockets"), "pulseaudio") || has(context(metadata, "devices"), "all")
}

fn camera(metadata: &str) -> bool {
    has(context(metadata, "devices"), "all")
}

fn pads(metadata: &str) -> bool {
    has(context(metadata, "devices"), "all") || has(context(metadata, "devices"), "input")
}

fn line(folder: &str, write: bool) -> String {
    let how = if write { t!("read, change and delete") } else { t!("read") };
    match folder {
        HOME => text!("{} all your files", how),
        STICKS => text!("{} the files on USB sticks", how),
        f => text!("{} your files in {}", how, f.strip_prefix(HOME).unwrap_or(f).trim_start_matches('/')),
    }
}

/// What it may do once installed; each reads after "it can".
pub fn given(metadata: &str) -> Vec<String> {
    more("", metadata)
}

/// What `new` may do that `old` may not.
pub fn more(old: &str, new: &str) -> Vec<String> {
    let had = files(old);
    let mut out = Vec::new();
    for (has, what) in [(network as fn(&str) -> bool, t!("use the network and the internet")), (sound, t!("play sounds and listen to the microphone")), (camera, t!("ask to see through the camera")), (pads, t!("use the game controllers"))] {
        if has(new) && !has(old) {
            out.push(what.into());
        }
    }
    for (folder, write) in files(new) {
        let within = |f: &str| folder.strip_prefix(f).is_some_and(|r| r.is_empty() || r.starts_with('/'));
        let line = line(&folder, write);
        if !had.iter().any(|(f, w)| within(f) && *w >= write) && !out.contains(&line) {
            out.push(line);
        }
    }
    out
}

/// What it asks for that it will not have.
pub fn missing(metadata: &str) -> Vec<&'static str> {
    NOT_HERE.iter().filter(|(key, what, _)| has(context(metadata, key), what)).map(|n| tr(n.2)).collect()
}

/// Why it cannot run on arcane, if so.
pub fn cannot_run(metadata: &str) -> Option<&'static str> {
    let sockets = context(metadata, "sockets");
    (!has(sockets, "wayland") && (has(sockets, "x11") || has(sockets, "fallback-x11"))).then_some(t!("it needs X11, which arcane does not have"))
}

/// Says in a few letters what the metadata is: the store shows one, `install`
/// must get the same.
pub fn mark(metadata: &str) -> String {
    digest(metadata.as_bytes())[..8].iter().map(|b| format!("{b:02x}")).collect()
}
