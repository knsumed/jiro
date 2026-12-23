//! Runs an application with its bus (`bus.rs`), and does what it asks of
//! the user: a file to choose, in the window of `choose`, and links, which
//! tabi opens.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use jrt::sys::{self, BusEvent};

use crate::bus::{Ask, Back, Bus, Choice};
use crate::repo::FLAT;

/// How often what the user chose is looked for.
const LOOK_MS: u32 = 100;

/// A question on the screen: its answer comes in the file named.
struct Shown {
    back: Back,
    /// `choose`'s task.
    task: u32,
    file: String,
}

/// Starts what `plan` says; its exit code, None if it did not start.
pub fn run(plan: &str) -> Option<i64> {
    let task = sys::run_apart(plan)?;
    let mut wire = sys::Bus::new();
    let mut bus = Bus::default();
    bus.accent = jui::accent();
    let mut shown: Vec<Shown> = Vec::new();
    let mut left = false;
    loop {
        let ms = if left { 10 } else if shown.is_empty() { 60_000 } else { LOOK_MS };
        match wire.next(task, ms) {
            BusEvent::Ended => break,
            BusEvent::Late => {}
            BusEvent::Closed(c) => bus.closed(c),
            BusEvent::Bytes(c, b) => {
                if !bus.receive(c, b) {
                    // It speaks something else: nothing more for it.
                    bus.closed(c);
                }
            }
        }
        for ask in core::mem::take(&mut bus.asks) {
            match ask {
                Ask::Link { back, uri } => {
                    let web = uri.starts_with("https://") || uri.starts_with("http://");
                    let ok = web && !uri.contains(char::is_whitespace) && sys::launch("/jiro/system/programs/tabi.jx", &uri).is_some();
                    bus.answer(&back, ok, None);
                }
                Ask::Choose { back, what } => match show(task, &what) {
                    Some((child, file)) => shown.push(Shown { back, task: child, file }),
                    None => bus.answer(&back, false, None),
                },
            }
        }
        shown.retain(|s| {
            let Some(path) = chosen(s) else { return true };
            let ok = path.as_deref().is_some_and(|p| sys::show(task, p));
            bus.answer(&s.back, ok, path.as_deref().filter(|_| ok));
            false
        });
        left = bus.flush(|c, d| wire.send(c, d));
    }
    for s in &shown {
        let _ = sys::delete(&s.file);
    }
    Some(sys::wait(task))
}

/// Asks the user, in a window of its own.
fn show(app: u32, what: &Choice) -> Option<(u32, String)> {
    let one = |s: &str| s.replace(char::is_control, " ");
    let file = format!("{FLAT}/ask-{app}-{}", sys::time_ms());
    let kind = if what.save.is_some() { "save" } else if what.folder { "folder" } else { "open" };
    let text = format!("{kind}\n{}\n{}\n{}\n", one(&what.title), one(what.at.as_deref().unwrap_or("")), one(what.save.as_deref().unwrap_or("")));
    if !sys::write_file(&file, text.as_bytes()) {
        return None;
    }
    match sys::spawn("choose", &file) {
        Some(task) => Some((task, file)),
        None => {
            let _ = sys::delete(&file);
            None
        }
    }
}

/// None: no answer yet; then the path chosen, if there is one.
fn chosen(s: &Shown) -> Option<Option<String>> {
    if !sys::has_ended(s.task) {
        return None;
    }
    sys::wait(s.task);
    let mut b = Vec::new();
    sys::read_file(&s.file, &mut b);
    let _ = sys::delete(&s.file);
    // Still the question, if it was stopped.
    Some(String::from_utf8(b).ok().filter(|p| p.starts_with('/')))
}
