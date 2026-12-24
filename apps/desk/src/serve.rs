//! Runs a bus (`bus.rs`) with jinxed's part of it, and does what the programs
//! on it ask of the user, in the window of `choose`: a file, a link to open
//! (`choose` starts what opens it), a picture of the screen.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use jrt::sys::{self, BusEvent};
use jinxed::clock::DateTime;

use crate::bus::{uri, Ask, Back, Bus, Choice, Desk, End, ASKS};
use crate::dbus::Val;
use crate::make_folders;

const CHOOSE: &str = "/arcane/system/programs/choose.jx";
/// How often what the user chose is looked for, and whether the screen is
/// locked, if someone asks.
const LOOK_MS: u32 = 100;
const LOCK_MS: u32 = 1000;
/// The longest link it opens: what jinxed gives a program as arguments.
const LINK: usize = 255;
/// How long the window of a question takes to go from the screen.
const GONE_MS: u64 = 200;
const HOME: &str = "/arcane/home";
const TRASH: &str = "/arcane/home/.local/share/Trash";
const SECRET: usize = 64;

/// Whose bus it is.
pub struct App {
    /// Its name; "" for the programs not kept apart.
    pub id: String,
    /// The folder it sees as `/`.
    pub root: Option<String>,
    /// Where the questions for `choose` go: a path, but for a number.
    pub questions: String,
    pub net: bool,
}

/// A question on the screen: its answer comes in the file named.
struct Shown {
    back: Back,
    /// `choose`'s task.
    task: u32,
    file: String,
    what: What,
}

enum What {
    /// Paths come back.
    Files,
    /// A folder does, for these.
    Folder(Vec<String>),
    /// `choose` did it, or not.
    Open,
    Shot,
}

struct Jinxed {
    root: Option<String>,
}

impl Desk for Jinxed {
    fn notify(&mut self, text: &str) -> Option<u32> {
        sys::notify(text)
    }

    fn close_notification(&mut self, id: u32) {
        sys::notify(&format!("close\t{id}"));
    }

    fn keep_screen(&mut self, on: bool) -> bool {
        sys::keep_screen(on)
    }

    fn file(&mut self, conn: u32) -> Option<(String, bool)> {
        sys::bus_file(conn)
    }

    fn write_file(&mut self, conn: u32, data: &[u8]) -> bool {
        sys::bus_file_write(conn, data) == data.len()
    }

    fn close_file(&mut self, conn: u32) {
        sys::bus_file_close(conn);
    }

    fn trash(&mut self, path: &str) -> bool {
        trash(path).is_some()
    }

    /// Made the first time, and kept in the application's own folder.
    fn secret(&mut self) -> Option<Vec<u8>> {
        let at = format!("{}/.secret", self.root.as_ref()?);
        let mut b = Vec::new();
        if sys::read_file(&at, &mut b) && b.len() == SECRET {
            return Some(b);
        }
        let new = sys::random::<SECRET>()?;
        sys::write_file(&at, &new).then(|| new.into())
    }
}

/// Moves `path` to the trash, as freedesktop.org's "Trash specification"
/// lays it out: the thing in `files`, where it came from in `info`.
fn trash(path: &str) -> Option<()> {
    // A stick has no trash of arcane's, and what is in the trash stays.
    let name = path.strip_prefix(HOME)?.strip_prefix('/').filter(|p| !p.starts_with(".local/share/Trash"))?.rsplit('/').next()?;
    let make = |f: &str| make_folders(&format!("{TRASH}/{f}"), sys::make_folder).ok();
    make("files")?;
    make("info")?;
    let taken = sys::list(&format!("{TRASH}/files"))?;
    let name = free_name(name, &taken);
    let info = format!("{TRASH}/info/{name}.trashinfo");
    if !sys::write_file(&info, trash_info(path, sys::date()).as_bytes()) {
        return None;
    }
    if sys::rename(path, &format!("{TRASH}/files/{name}")).is_err() {
        let _ = sys::delete(&info);
        return None;
    }
    Some(())
}

fn trash_info(path: &str, now: i64) -> String {
    let d = DateTime::from_unix(now);
    let (day, time) = (d.date(), d.time());
    let text = |b| String::from(core::str::from_utf8(b).unwrap_or(""));
    format!("[Trash Info]\nPath={}\nDeletionDate={}T{}:{:02}\n", &uri(path)["file://".len()..], text(&day), text(&time), d.second)
}

/// `name`, or with a number before its ending if it is one of `taken` (on a
/// stick, "A" and "a" are the same file).
fn free_name(name: &str, taken: &[String]) -> String {
    let is_taken = |n: &str| taken.iter().any(|t| t.trim_end_matches('/').to_lowercase() == n.to_lowercase());
    let (stem, end) = match name.rfind('.') {
        Some(at) if at > 0 => name.split_at(at),
        _ => (name, ""),
    };
    let mut free = String::from(name);
    let mut n = 1;
    while is_taken(&free) {
        n += 1;
        free = format!("{stem} {n}{end}");
    }
    free
}

/// Answers on the bus until nothing is left of who is on it.
pub fn serve(app: &App) {
    let mut wire = sys::Bus::new();
    let mut bus = Bus::new(Box::new(Jinxed { root: app.root.clone() }), &app.id);
    bus.accent = jui::accent();
    bus.net = app.net;
    let mut shown: Vec<Shown> = Vec::new();
    let mut left = false;
    let mut asked = 0;
    loop {
        let ms = match () {
            _ if left => 10,
            _ if !shown.is_empty() => LOOK_MS,
            _ if bus.watched() => LOCK_MS,
            _ => 30_000,
        };
        match wire.next(ms) {
            BusEvent::Ended => break,
            BusEvent::Late => {}
            BusEvent::Closed(c) => bus.closed(c),
            BusEvent::Bytes(c, files, b) => {
                if !bus.receive(c, files, b) {
                    // It speaks something else: nothing more for it.
                    bus.closed(c);
                    sys::bus_close(c);
                }
            }
        }
        while let Some(c) = bus.stuck(sys::time_ms()) {
            bus.closed(c);
            sys::bus_close(c);
        }
        while let Some((id, what)) = sys::notify_next() {
            bus.happened(id, what);
        }
        if bus.watched() {
            bus.look();
        }
        for ask in core::mem::take(&mut bus.asks) {
            let (back, what, text) = question(ask);
            // Counted here too: a program that connects again starts anew on the bus.
            match text.filter(|_| shown.len() < ASKS).and_then(|text| {
                asked += 1;
                show(app, asked, bus.conn(&back)?, &text)
            }) {
                Some((task, file)) => shown.push(Shown { back, task, file, what }),
                None => bus.answer(&back, End::Failed, vec![]),
            }
        }
        shown.retain(|s| {
            if !bus.waits(&s.back) {
                // Without its question, the window goes.
                let _ = sys::delete(&s.file);
            }
            let Some(answer) = chosen(s) else { return true };
            let (end, results) = match answer.filter(|_| bus.waits(&s.back)) {
                None => (End::Refused, vec![]),
                Some(answer) => done(app, &s.what, &answer).map_or((End::Failed, vec![]), |r| (End::Done, r)),
            };
            bus.answer(&s.back, end, results);
            false
        });
        left = bus.flush(|c, d| wire.send(c, d));
    }
    for s in &shown {
        let _ = sys::delete(&s.file);
    }
}

/// What `choose` is given for `ask`: a line each for the kind, the title,
/// the folder (the link, the file) and a new file's name; then a line for
/// each kind of files, its name and patterns between tabs. None: refused.
fn question(ask: Ask) -> (Back, What, Option<String>) {
    let one = |s: &str| -> String { s.chars().take(LINK).map(|c| if c.is_control() { ' ' } else { c }).collect() };
    let text = |kind: &str, title: &str, at: &str, name: &str| format!("{kind}\n{}\n{}\n{}\n", one(title), one(at), one(name));
    match ask {
        Ask::Link { back, uri } => {
            // Whole, and nothing that hides where it goes.
            let ok = uri.len() <= LINK && uri.bytes().all(|b| b.is_ascii_graphic()) && (uri.starts_with("https://") || uri.starts_with("http://"));
            (back, What::Open, ok.then(|| text("link", "", &uri, "")))
        }
        Ask::File { back, path, folder } => {
            let ok = path.len() <= LINK && !path.contains(char::is_control);
            (back, What::Open, ok.then(|| text(if folder { "where" } else { "file" }, "", &path, "")))
        }
        Ask::Shot { back } => (back, What::Shot, Some(text("picture", "", "", ""))),
        Ask::Choose { back, what: Choice { title, save, folder, at, several, filters, files } } => {
            let kind = match save {
                Some(_) => "save",
                None if folder => "folder",
                None if several => "several",
                None => "open",
            };
            let mut text = text(kind, &title, at.as_deref().unwrap_or(""), save.as_deref().unwrap_or(""));
            for (name, patterns) in &filters {
                text += &one(name);
                patterns.iter().for_each(|p| text += &format!("\t{}", one(p)));
                text += "\n";
            }
            (back, if files.is_empty() { What::Files } else { What::Folder(files) }, Some(text))
        }
    }
}

/// Does what is left once the user said yes. None: it failed.
fn done(app: &App, what: &What, answer: &str) -> Option<Vec<(&'static str, Val)>> {
    let paths: Vec<String> = match what {
        What::Open => return Some(vec![]),
        What::Shot => {
            sys::sleep(GONE_MS);
            vec![sys::screenshot()?]
        }
        What::Files => answer.lines().map(String::from).collect(),
        What::Folder(files) => {
            let mut taken = sys::list(answer.trim_end())?;
            let mut paths = Vec::new();
            for f in files {
                let name = free_name(f, &taken);
                paths.push(format!("{}/{name}", answer.trim_end()));
                taken.push(name);
            }
            paths
        }
    };
    // Those not kept apart see everything already.
    if let Some(root) = &app.root {
        for p in &paths {
            // The folders it is in, so that one beside it can be made
            // and take its place: how many programs save.
            let _ = make_folders(&format!("{root}{}", p.rsplit_once('/').map_or("", |(up, _)| up)), sys::make_folder);
            if !p.starts_with('/') || !sys::show(p) {
                jrt::println!("{}", lang::text!("flat: {} could not be opened to {}: copy it to your folder first if it is on Windows' partition, else start the application again (it may have too many files open)", p, app.id));
                return None;
            }
        }
    }
    let mut uris: Vec<Val> = paths.iter().map(|p| Val::s(&uri(p))).collect();
    Some(match what {
        What::Shot => vec![("uri", uris.pop()?)],
        _ => vec![("uris", Val::A("s".into(), uris))],
    })
}

/// Asks the user, in a window of its own.
fn show(app: &App, n: u32, conn: u32, text: &str) -> Option<(u32, String)> {
    let file = format!("{}{n}", app.questions);
    // There may be none for the programs not kept apart.
    let _ = make_folders(file.rsplit_once('/')?.0, sys::make_folder);
    // The kind, then who asks.
    let (kind, rest) = text.split_once('\n')?;
    let who = if app.id.is_empty() { "a program" } else { &app.id };
    if !sys::write_file(&file, format!("{kind}\n{who}\n{rest}").as_bytes()) {
        return None;
    }
    match sys::spawn_for(conn, CHOOSE, &file) {
        Some(task) => Some((task, file)),
        None => {
            let _ = sys::delete(&file);
            None
        }
    }
}

/// None: no answer yet; then what was chosen, if there is something.
fn chosen(s: &Shown) -> Option<Option<String>> {
    if !sys::has_ended(s.task) {
        return None;
    }
    let code = sys::wait(s.task);
    let mut b = Vec::new();
    sys::read_file(&s.file, &mut b);
    let _ = sys::delete(&s.file);
    // The yes to a picture is not in the file, where the program that asks
    // could write it, but in how choose ends.
    if matches!(s.what, What::Shot) {
        return Some((code == 2).then(String::new));
    }
    // Still the question, if it was stopped.
    Some(String::from_utf8(b).ok().filter(|p| code == 0 && !p.is_empty()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_that_are_free() {
        let taken: Vec<String> = ["a.txt", "a 2.txt", "b/", ".x"].map(String::from).into();
        for (name, free) in [("a.txt", "a 3.txt"), ("b", "b 2"), (".x", ".x 2"), ("c.txt", "c.txt"), ("A.TXT", "A 3.TXT")] {
            assert_eq!(free_name(name, &taken), free);
        }
        let info = trash_info("/arcane/home/é b.txt", 0);
        assert_eq!(info, "[Trash Info]\nPath=/arcane/home/%C3%A9%20b.txt\nDeletionDate=1970-01-01T00:00:00\n");
    }
}
