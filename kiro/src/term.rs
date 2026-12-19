//! jyu on screen: the prompt, the input row and command output. Each line
//! typed is run by jsh. This is task 0: it waits for keys, and gives the
//! CPU to programs meanwhile.

use core::fmt::Write;

use kiro::fs::Path;
use kiro::jfetch::{self, Facts, Local, Paint, Style};
use kiro::jsh::{Effect, Program, Shell};
use kiro::jyu::complete::Completion;
use kiro::jyu::history::{History, MAX_LINE};
use kiro::jyu::line::{Action, LineEditor};
use kiro::account::{self, Account};
use kiro::keyboard::{Decoder, Key};
use kiro::login::Login;
use kiro::memory::PAGE;
use kiro::screen::{nearest, ACCENT_INDEX, PALETTE};
use kiro::tasks::Outcome;

use crate::console::{self, Out};
use crate::sched::{self, SpawnError, StopError};
use crate::{arch, arch::irq, cursor, disk, hajime, process, serial, sound, ui};

const PROMPT: &str = "jsh> ";
/// Keys typed while a program runs, kept for after it.
const MAX_PENDING: usize = 64;


pub struct Jyu {
    shell: Shell,
    editor: LineEditor,
    history: &'static mut History,
    keys: Decoder,
    pending: [Key; MAX_PENDING],
    pending_len: usize,
    /// When Ctrl+C last went to a program (ms).
    last_ctrl_c: Option<u64>,
    prompt_row: usize,
    /// Tabs pressed in a row on an ambiguous word (the second one lists matches).
    tabs: u8,
    /// In text mode, until the password is given: the login and the
    /// account (`None`: damaged, no one gets in).
    locked: Option<(Login, Option<Account>)>,
}

impl Jyu {
    /// Takes over the console, which already shows the boot log. Call once.
    pub fn new() -> Jyu {
        // The history in frames of its own, not in kiro's image.
        let size = core::mem::size_of::<History>();
        let at = process::frames().alloc_contiguous((size as u64).div_ceil(PAGE)).expect("no memory for the history");
        // SAFETY: fresh, identity-mapped frames, used only here; all zeros
        // is an empty history. Called once.
        let history = unsafe {
            core::ptr::write_bytes(at as *mut u8, 0, size);
            &mut *(at as *mut History)
        };
        let mut shell = Shell::new();
        shell.set_memory_only(disk::files().disk().in_memory());
        Jyu {
            shell,
            editor: LineEditor::new(),
            history,
            keys: Decoder::new(),
            pending: [Key::Enter; MAX_PENDING],
            pending_len: 0,
            last_ctrl_c: None,
            prompt_row: 0,
            tabs: 0,
            locked: None,
        }
    }

    /// Handles what happened while jsh waited: keys, and programs' output
    /// over the prompt.
    pub fn poll(&mut self) {
        if console::take_redraw() && self.locked.is_none() {
            self.prompt();
        }
        loop {
            let key = if self.pending_len > 0 {
                let k = self.pending[0];
                self.pending.copy_within(1..self.pending_len, 0);
                self.pending_len -= 1;
                k
            } else if let Some(b) = ui::take_typed() {
                match b {
                    b'\n' => Key::Enter,
                    // The desktop clears the line first; nothing to clear.
                    3 if self.editor.text().is_empty() => continue,
                    3 => Key::CtrlC,
                    _ => Key::Char(b as char),
                }
            } else {
                let Some(scancode) = irq::next_scancode() else { break };
                // A Wayland window with the keys gets them as they come.
                let theirs = crate::compositor::scancode(scancode);
                match self.keys.feed(scancode) {
                    _ if theirs => continue,
                    Some(k) if ui::key(k) => continue,
                    Some(k) => k,
                    None => continue,
                }
            };
            if self.locked.is_some() {
                self.login_key(key);
            } else {
                self.on_key(key);
            }
        }
    }

    /// Asks for the password of `account` before jsh takes any command.
    pub fn lock(&mut self, account: Option<Account>) {
        let name = account.as_ref().map(|a| a.name());
        self.locked = Some((Login::new(name), account));
        let screen = console::screen();
        let line = match name {
            Some(n) => {
                let _ = write!(screen, "jiro login: {}\npassword: ", n);
                n
            }
            None => {
                screen.write_str("jiro login: the account file is damaged - no one can log in\n");
                "(damaged)"
            }
        };
        serial::write_str("jiro login: ");
        serial::write_str(line);
        serial::write_str("\n");
    }

    /// A key while locked: no echo; Enter checks the password.
    fn login_key(&mut self, key: Key) {
        let Some((login, account)) = &mut self.locked else { return };
        if !login.key(key, sched::now_ms()) {
            return;
        }
        let right = account.as_ref().is_some_and(|a| account::check(a, login.password()));
        login.clear();
        let screen = console::screen();
        if right {
            screen.write_str("\n");
            serial::write_str("login: ok\n");
            self.locked = None;
            self.prompt();
        } else {
            login.wrong(sched::now_ms());
            screen.write_str("\nwrong password - try again\npassword: ");
            serial::write_str("login: wrong password\n");
        }
    }

    /// Starts a new prompt on the current row.
    pub fn prompt(&mut self) {
        let screen = console::screen();
        let (row, col) = screen.position();
        if col != 0 {
            screen.write_str("\n");
        }
        self.prompt_row = if col != 0 { screen.position().0 } else { row };
        self.redraw();
    }

    fn redraw(&mut self) {
        let screen = console::screen();
        screen.set_position(self.prompt_row, 0);
        screen.write_str(PROMPT);
        screen.write_str(self.editor.text());
        screen.clear_to_end_of_row();
        cursor::move_to(self.prompt_row, PROMPT.len() + self.editor.cursor());
        console::prompt_shown(self.prompt_row);
    }

    /// Moves output below the input row.
    fn end_input_row(&mut self) {
        console::prompt_hidden();
        let screen = console::screen();
        screen.set_position(self.prompt_row, PROMPT.len() + self.editor.text().len());
        screen.write_str("\n");
    }

    fn on_key(&mut self, key: Key) {
        let action = self.editor.handle(key, self.history);
        if action != Action::Complete {
            self.tabs = 0;
        }
        match action {
            Action::None => {}
            Action::Redraw => self.redraw(),
            Action::Submit => {
                let mut buf = [0u8; MAX_LINE];
                // Trailing spaces (e.g. after a completion) are not part of the command.
                let text = self.editor.text().trim_end();
                let n = text.len();
                buf[..n].copy_from_slice(text.as_bytes());
                let line = core::str::from_utf8(&buf[..n]).unwrap_or("");
                self.end_input_row();
                serial::write_str(PROMPT);
                serial::write_str(line);
                serial::write_str("\n");
                self.history.push(line);
                self.editor.clear();
                self.run(line);
                self.prompt();
            }
            Action::Cancel => {
                self.end_input_row();
                serial::write_str("^C\n");
                let screen = console::screen();
                screen.set_position(self.prompt_row, PROMPT.len() + self.editor.text().len());
                screen.write_str("^C\n");
                self.editor.clear();
                self.prompt();
            }
            Action::ClearScreen => {
                console::screen().clear();
                self.prompt_row = 0;
                self.redraw();
            }
            Action::Complete => self.complete(),
        }
    }

    fn complete(&mut self) {
        let mut before = [0u8; MAX_LINE];
        let n = self.editor.cursor();
        before[..n].copy_from_slice(&self.editor.text().as_bytes()[..n]);
        let before = core::str::from_utf8(&before[..n]).unwrap_or("");
        let mut buf = [0u8; MAX_LINE];
        match self.shell.complete(before, disk::files(), &mut buf) {
            Completion::Unique(n) | Completion::Prefix(n) => {
                self.editor.insert_str(core::str::from_utf8(&buf[..n]).unwrap_or(""));
                self.redraw();
            }
            Completion::Ambiguous => {
                self.tabs += 1;
                if self.tabs >= 2 {
                    self.end_input_row();
                    self.shell.list_matches(before, disk::files(), &mut Out);
                    self.prompt_row = console::screen().position().0;
                    self.redraw();
                }
            }
            Completion::None => {}
        }
    }

    fn run(&mut self, line: &str) {
        let effect = self.shell.run(line, self.history, disk::files(), &mut Out);
        match effect {
            Effect::None => {}
            Effect::ClearScreen => {
                let screen = console::screen();
                screen.clear();
                screen.set_position(0, 0);
            }
            Effect::Run(program) => self.start(program, false),
            Effect::Go(program) => self.start(program, true),
            Effect::Tasks => sched::list(&mut Out),
            Effect::Services => hajime::list(&mut Out),
            Effect::Volume(v) => {
                if let Some(v) = v {
                    sound::set_volume(v);
                }
                let card = if sound::present() { "" } else { " (no sound card)" };
                let _ = writeln!(Out, "volume: {}%{}", sound::volume(), card);
            }
            Effect::Net => net_out(),
            Effect::Jfetch(local) => jfetch_out(&local),
            Effect::Start(name) => hajime::start_command(name, &mut Out),
            Effect::StopService(name) => hajime::stop_command(name, &mut Out),
            Effect::Stop(id) => match sched::stop(id) {
                Ok(()) => {}
                Err(StopError::NoSuchTask) => {
                    let _ = writeln!(Out, "stop: no task {}", id);
                }
                Err(StopError::Jsh) => {
                    let _ = writeln!(Out, "stop: jsh can't be stopped");
                }
            },
        }
    }

    fn start(&mut self, program: Program, background: bool) {
        let cmd = if background { "go" } else { "run" };
        let cwd = Path::from_str(self.shell.cwd()).unwrap_or(Path::root());
        let _ = match sched::spawn(&program, &cwd, background) {
            Err(SpawnError::TooMany) => writeln!(Out, "{}: too many programs running", cmd),
            Err(SpawnError::OutOfMemory) => writeln!(Out, "{}: not enough memory", cmd),
            Err(SpawnError::ReadError) => writeln!(Out, "{}: disk error", cmd),
            Ok(id) if background => writeln!(Out, "[{}] {}", id, program.name()),
            Ok(id) => {
                crate::lx::tty::set_foreground(program.linux.is_some().then_some(id));
                self.wait_for(id);
                crate::lx::tty::take_unread(|k| {
                    if self.pending_len < MAX_PENDING {
                        self.pending[self.pending_len] = k;
                        self.pending_len += 1;
                    }
                });
                crate::lx::tty::set_foreground(None);
                Ok(())
            }
        };
    }

    /// Waits for the foreground program. Ctrl+C stops it; other keys are
    /// kept for after.
    fn wait_for(&mut self, id: u32) {
        self.last_ctrl_c = None;
        let outcome = loop {
            if let Some(o) = sched::wait_foreground(id, ui::next_due(hajime::next_due())) {
                break o;
            }
            hajime::poll();
            ui::poll();
            while let Some(scancode) = irq::next_scancode() {
                let theirs = crate::compositor::scancode(scancode);
                match self.keys.feed(scancode) {
                    _ if theirs => {}
                    Some(Key::CtrlC) => {
                        // A Linux program that catches SIGINT gets it; a
                        // second Ctrl+C within 2 s stops it all the same.
                        let now = sched::now_ms();
                        if self.last_ctrl_c.is_some_and(|t| now - t < 2000) || !crate::lx::signal::interrupt(id) {
                            let _ = sched::stop(id);
                        }
                        self.last_ctrl_c = Some(now);
                    }
                    Some(k) if crate::lx::tty::key(id, k) => {}
                    Some(k) if ui::key(k) => {}
                    Some(k) if self.pending_len < MAX_PENDING => {
                        self.pending[self.pending_len] = k;
                        self.pending_len += 1;
                    }
                    _ => {}
                }
            }
        };
        let mut out = Out;
        if console::screen().position().1 != 0 {
            let _ = out.write_str("\n");
        }
        let _ = match outcome {
            Outcome::Exited(0) => Ok(()),
            Outcome::Exited(code) => writeln!(out, "program exited with code {}", code),
            Outcome::Crashed { name, rip, cr2 } if name == "page fault" => {
                writeln!(out, "program crashed: page fault at {:#x} (address {:#x})", rip, cr2)
            }
            Outcome::Crashed { name, rip, .. } => writeln!(out, "program crashed: {} at {:#x}", name, rip),
            Outcome::OutOfMemory => writeln!(out, "run: not enough memory"),
            Outcome::Stopped => writeln!(out, "program stopped"),
            Outcome::Killed(sig) => writeln!(out, "program killed by signal {}", sig),
        };
    }
}

/// jfetch: what jsh found (`local`) with what kiro knows, in colour on
/// the screen (plain on COM1).
fn jfetch_out(local: &Local) {
    let mut cpu = [0u8; 48];
    let frames = process::frames();
    let graphics = ui::active();
    let screen = graphics.then(|| {
        let (w, h) = kiro::desktop::size();
        (w as u32, h as u32)
    });
    let facts = Facts {
        user: local.name(),
        uptime_ms: sched::now_ms(),
        screen,
        accent: kiro::appearance::accent(),
        cpu: arch::cpu_brand(&mut cpu),
        memory_used: (frames.total_count() - frames.free_count()) * PAGE,
        memory_total: frames.total_count() * PAGE,
        disk_used: local.disk_used,
        disk_total: local.disk_total,
        disk_in_memory: local.disk_in_memory,
    };
    let _ = jfetch::write_painted(&mut Painted { graphics }, &facts);
}

/// Command output whose colour can change (on the screen only).
struct Painted {
    graphics: bool,
}

impl Write for Painted {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        Out.write_str(s)
    }
}

impl Paint for Painted {
    fn paint(&mut self, s: Style) {
        // The accent: in the jyu window colour 12 is drawn in the accent
        // itself; on VGA text, the nearest of the 16 colours. On VGA text,
        // backgrounds 8-15 would blink.
        let attr = match s {
            Style::Text => 0x0F,
            Style::Logo | Style::Key if self.graphics => ACCENT_INDEX,
            Style::Logo | Style::Key => nearest(kiro::appearance::accent(), PALETTE.len()),
            Style::Dim => 0x08,
            Style::Bright => 0x0F,
            Style::Swatch(i) => {
                let c = jfetch::SWATCHES[i as usize % jfetch::SWATCHES.len()];
                nearest(c, if self.graphics { PALETTE.len() } else { 8 }) << 4
            }
        };
        console::screen().set_color(attr);
    }
}

/// `net`: the card, then the addresses from DHCP (or that they are coming).
fn net_out() {
    use crate::netdev::{self, IpText};
    if !netdev::present() {
        let _ = writeln!(Out, "network: no card (kiro knows Intel's e1000, e1000e and igb, and virtio-net)");
        return;
    }
    let _ = match netdev::config() {
        Some(c) => writeln!(
            Out,
            "network: {}\naddress: {}\nmask:    {}\ngateway: {}\ndns:     {}",
            netdev::driver(),
            IpText(c.ip),
            IpText(c.mask),
            IpText(c.gateway),
            IpText(c.dns)
        ),
        None => writeln!(Out, "network: {}, waiting for an address (DHCP)", netdev::driver()),
    };
}
