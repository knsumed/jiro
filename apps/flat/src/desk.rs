//! Runs an application with its bus (`bus.rs`), and does what it asks of
//! the user, in the window of `choose`: a file, or a link to open (`choose`
//! starts tabi).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use lang::text;

use jrt::sys::{self, BusEvent};

use crate::run::make_folders;
use crate::bus::{Ask, Back, Bus, Choice, End, ASKS};
use crate::repo::FLAT;

/// How often what the user chose is looked for.
const CHOOSE: &str = "/arcane/system/programs/choose.jx";
const LOOK_MS: u32 = 100;
/// The longest link it opens: what jinxed gives a program as arguments.
const LINK: usize = 255;

/// A question on the screen: its answer comes in the file named.
struct Shown {
    back: Back,
    /// `choose`'s task.
    task: u32,
    file: String,
    /// Not a file: a link.
    link: bool,
}

/// Starts what `plan` says; its exit code, None if it did not start.
pub fn run(plan: &str) -> Option<i64> {
    // Its own folder has its name; what it says of itself is not shown.
    let id = plan.lines().next()?.rsplit('/').next()?;
    let root = plan.lines().next()?.strip_prefix("root\t")?;
    if sys::alone() {
        // Questions of one that was stopped.
        for f in sys::list(FLAT).unwrap_or_default().iter().filter(|f| f.starts_with("ask-")) {
            let _ = sys::delete(&format!("{FLAT}/{f}"));
        }
    }
    let task = sys::run_apart(plan)?;
    let mut wire = sys::Bus::new();
    let mut bus = Bus::default();
    bus.accent = jui::accent();
    bus.net = plan.lines().any(|l| l == "net");
    let mut shown: Vec<Shown> = Vec::new();
    let mut left = false;
    let mut asked = 0;
    loop {
        let ms = if left { 10 } else if shown.is_empty() { 60_000 } else { LOOK_MS };
        match wire.next(ms) {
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
            let (back, link, lines) = match ask {
                Ask::Link { back, uri } => (back, true, ["link".into(), String::new(), uri, String::new()]),
                Ask::Choose { back, what: Choice { title, save, folder, at } } => {
                    let kind = if save.is_some() { "save" } else if folder { "folder" } else { "open" };
                    (back, false, [kind.into(), title, at.unwrap_or_default(), save.unwrap_or_default()])
                }
            };
            // A link: whole, and nothing that hides where it goes.
            let ok = !link || (lines[2].len() <= LINK && lines[2].bytes().all(|b| b.is_ascii_graphic()) && (lines[2].starts_with("https://") || lines[2].starts_with("http://")));
            // Counted here too: a program that connects again starts anew on the bus.
            match Some(()).filter(|_| ok && shown.len() < ASKS).and_then(|_| {
                asked += 1;
                show(id, format!("{FLAT}/ask-{task}-{asked}"), &lines)
            }) {
                Some((child, file)) => shown.push(Shown { back, task: child, file, link }),
                None => bus.answer(&back, End::Failed, None),
            }
        }
        shown.retain(|s| {
            if !bus.waits(&s.back) {
                // Without its question, the window goes.
                let _ = sys::delete(&s.file);
            }
            let Some(path) = chosen(s) else { return true };
            let path = path.filter(|p| bus.waits(&s.back) && (s.link || p.starts_with('/')));
            let end = match path.as_deref() {
                None => End::Refused,
                Some(_) if s.link => End::Done,
                Some(p) => {
                    // The folders it is in, so that one beside it can be made
                    // and take its place: how many programs save.
                    let _ = make_folders(&format!("{root}{}", p.rsplit_once('/').map_or("", |(up, _)| up)), sys::make_folder);
                    if sys::show(p) {
                        End::Done
                    } else {
                        jrt::println!("{}", text!("flat: {} could not be opened to {}: start it again (it may have too many files open)", p, id));
                        End::Failed
                    }
                }
            };
            bus.answer(&s.back, end, path.as_deref().filter(|_| end == End::Done && !s.link));
            false
        });
        left = bus.flush(|c, d| wire.send(c, d));
    }
    for s in &shown {
        let _ = sys::delete(&s.file);
    }
    Some(sys::wait(task))
}

/// Asks the user, in a window of its own: `lines` are what is wanted, the
/// title, the folder (or the link) and a new file's name; `file` is how they
/// go to it.
fn show(id: &str, file: String, lines: &[String; 4]) -> Option<(u32, String)> {
    let one = |s: &String| -> String { s.chars().take(LINK).map(|c| if c.is_control() { ' ' } else { c }).collect() };
    let [kind, title, at, name] = lines.each_ref().map(one);
    let text = format!("{kind}\n{id}\n{title}\n{at}\n{name}\n");
    if !sys::write_file(&file, text.as_bytes()) {
        return None;
    }
    match sys::spawn(CHOOSE, &file) {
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
    let done = sys::wait(s.task) == 0;
    let mut b = Vec::new();
    sys::read_file(&s.file, &mut b);
    let _ = sys::delete(&s.file);
    // Still the question, if it was stopped.
    Some(String::from_utf8(b).ok().filter(|p| done && !p.is_empty()))
}
