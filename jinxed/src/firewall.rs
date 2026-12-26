//! The firewall's rules in use (`jinxed::net::wall`): read at boot, changed
//! by the user in jsh, in the settings and with the button of a question,
//! and never by a program: none can write in /arcane/system, press a button
//! or type in jsh. The stack drops what the rules let nobody send; each
//! socket of a Linux program keeps whose it is (`lx::inet`). Programs made
//! for arcane only connect: they need no rule.

use core::fmt::Write;
use core::ptr::addr_of_mut;

use lang::{key, sayln};
use jinxed::bad;
use jinxed::fs::Path;
use jinxed::net::wall::{Ask, Questions, Rules, FILE_MAX, PATH};
use jinxed::settings::draw::Buf;

use crate::{disk, lx, netdev, ui};

static mut RULES: Rules = Rules::new();
static mut QUESTIONS: Questions = Questions::new();

fn all() -> &'static mut Rules {
    // SAFETY: jinxed is never interrupted by a task in kernel code, and
    // borrows are short.
    unsafe { &mut *addr_of_mut!(RULES) }
}

fn questions() -> &'static mut Questions {
    // SAFETY: as `all`.
    unsafe { &mut *addr_of_mut!(QUESTIONS) }
}

pub fn rules() -> &'static Rules {
    all()
}

/// At boot, once the stack is there: with no file, or a bad one, it is on
/// and lets nobody in.
pub fn init() {
    // One byte more than the file ever has: a longer one is not ours.
    let mut text = [0u8; FILE_MAX + 1];
    let n = disk::files().read(PATH, 0, &mut text).unwrap_or(0).min(text.len());
    *all() = Rules::parse(&text[..n]);
    apply();
}

/// What the stack and the sockets know follows the rules.
fn apply() {
    if let Some((st, _)) = netdev::stack_now() {
        st.set_wall(all().on);
    }
    lx::inet::let_in();
}

/// The rules changed: they count at once. False if the disk did not take
/// them.
fn changed() -> bool {
    apply();
    let _ = writeln!(crate::serial::Serial, "firewall: {}, {} let in", if all().on { "on" } else { "off" }, all().each().count());
    let mut text = Buf::<FILE_MAX>::new();
    let _ = all().write(&mut text);
    disk::files().write(PATH, text.as_str().as_bytes()).is_ok()
}

pub fn set_on(on: bool) -> bool {
    all().on = on;
    changed()
}

/// Takes rule `i` of the list away.
pub fn remove(i: usize) -> bool {
    all().remove(i);
    changed()
}

/// As `camera::changed`.
pub fn forget(path: &str) {
    if all().forget(path) {
        questions().forget(path);
        changed();
    }
}

/// The Linux program at `path` listens on `port` for others, who are kept
/// out: the user is asked, once.
pub fn asks(path: &Path, port: u16) {
    if let Some(id) = questions().ask(path, port, ui::notes::firewall_waits) {
        ui::notes::firewall_asks(id, path.as_str(), port);
    }
}

/// The user pressed the button of question `id`: why it did not go as they
/// meant, if it did not.
pub fn allowed(id: u32) -> Result<(), &'static str> {
    let Some((path, port)) = questions().take(id) else { return Ok(()) };
    if !all().allow(port, path.as_str()) {
        return Err(key!("too many rules: close a port first"));
    }
    let _ = writeln!(crate::serial::Serial, "firewall: port {} open to {}", port, path.as_str());
    if changed() { Ok(()) } else { Err(key!("not saved: the disk said no")) }
}

/// `firewall` in jsh. Whether it went well.
pub fn command(ask: Ask, out: &mut dyn Write) -> bool {
    let kept = match ask {
        Ask::Show => true,
        Ask::On(on) => set_on(on),
        Ask::Allow(port) => {
            if !all().allow(port, "") {
                let _ = bad!(out, "too many rules: close a port first");
                return false;
            }
            changed()
        }
        Ask::Close(port) => {
            if !all().close(port) {
                let _ = bad!(out, "port {} was not open", port);
                return false;
            }
            changed()
        }
    };
    let _ = if all().on { sayln!(out, "firewall: on") } else { sayln!(out, "firewall: off: others can reach every program that listens") };
    for (port, path) in all().each() {
        let _ = if path.is_empty() { sayln!(out, "open:     port {}, to any program", port) } else { sayln!(out, "open:     port {}, to {}", port, path) };
    }
    lx::inet::kept_from(|port, path| {
        let _ = sayln!(out, "closed:   port {}, where {} listens", port, path);
    });
    if !kept {
        let _ = bad!(out, "not saved: the disk said no");
    }
    kept
}
