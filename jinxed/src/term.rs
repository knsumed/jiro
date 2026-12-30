//! jyu on screen: the prompt, the input row and command output. Each line
//! typed is run by jsh. This is task 0: it waits for keys, and gives the
//! CPU to programs meanwhile.

use core::fmt::Write;
use core::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

use lang::{say, sayln, t, tr};

use jinxed::fs::{self, Path, Pause};
use jinxed::jfetch::{self, Facts, Local, Paint, Style};
use jinxed::bad;
use jinxed::jsh::{self, Effect, Pipes, Program, Shell, Wifi, PIPE};
use jinxed::jyu::complete::Completion;
use jinxed::jyu::history::{History, MAX_LINE};
use jinxed::jyu::line::{Action, LineEditor};
use jinxed::account::{self, Account};
use jinxed::keyboard::{self, Decoder, Key};
use jinxed::login::Login;
use jinxed::memory::PAGE;
use jinxed::settings;
use jinxed::screen::{nearest, ACCENT_INDEX, PALETTE};
use jinxed::tasks::Outcome;

use crate::console::{self, Out};
use crate::sched::{self, SpawnError, StopError};
use crate::{arch, arch::irq, cursor, disk, hajime, process, serial, sound, ui};

const PROMPT: &str = "jsh> ";
/// Characters of the input line (and the cursor) on its row.
fn shown_max() -> usize {
    console::screen().size().1 - PROMPT.len()
}
/// Keys typed while a program runs, kept for after it.
const MAX_PENDING: usize = 64;


/// The keys, and the program in the foreground.
struct Fg {
    keys: Decoder,
    pending: [Key; MAX_PENDING],
    pending_len: usize,
    /// When Ctrl+C last went to a program (ms).
    last_ctrl_c: Option<u64>,
    /// What a program shows, kept for `run prog | ...` or `> file`.
    kept: &'static mut [u8],
    /// Ctrl+C came during a command of jsh's own: its line ends.
    stopped: bool,
    /// When the desktop last had its turn during one (ms).
    paused_at: u64,
}

/// The machine was put to sleep in text mode: jyu asks for the password.
// shortcut: a program in the foreground keeps the keys until it ends, look
// at this in `wait_for` too if text mode is used where others pass by.
static LOCK: AtomicBool = AtomicBool::new(false);

pub fn lock_soon() {
    LOCK.store(true, Ordering::Relaxed);
}

/// Jyu's `Fg` while a line runs, for `pause`; null otherwise.
static RUNNING: AtomicPtr<Fg> = AtomicPtr::new(core::ptr::null_mut());

static PAUSE: Pause = Pause(|| {
    let fg = RUNNING.load(Ordering::Relaxed);
    // SAFETY: set by `Jyu::run`, whose other use of it (`effect`) never
    // calls this; only jsh's task does.
    !fg.is_null() && unsafe { (*fg).pause() }
});

pub struct Jyu {
    shell: Shell,
    editor: LineEditor,
    history: &'static mut History,
    /// Room for the pipes of a command line.
    pipes: &'static mut Pipes,
    fg: Fg,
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
        // The history in frames of its own, not in jinxed's image.
        let size = core::mem::size_of::<History>();
        let at = process::frames().alloc_contiguous((size as u64).div_ceil(PAGE)).expect("no memory for the history");
        // SAFETY: fresh, identity-mapped frames, used only here; all zeros
        // is an empty history. Called once.
        let history = unsafe {
            core::ptr::write_bytes(at as *mut u8, 0, size);
            &mut *(at as *mut History)
        };
        let size = core::mem::size_of::<Pipes>();
        let at = process::frames().alloc_contiguous((size as u64).div_ceil(PAGE)).expect("no memory for jsh's pipes");
        // SAFETY: as for the history: fresh frames, only used here, and
        // all zeros is ready to use.
        let pipes = unsafe {
            core::ptr::write_bytes(at as *mut u8, 0, size);
            &mut *(at as *mut Pipes)
        };
        let at = process::frames().alloc_contiguous((PIPE as u64).div_ceil(PAGE)).expect("no memory for jsh's pipes");
        // SAFETY: fresh frames, only used here.
        let kept = unsafe { core::slice::from_raw_parts_mut(at as *mut u8, PIPE) };
        fs::set_pause(&PAUSE);
        fs::set_holders(&crate::lx::opens::HOLDERS);
        let mut shell = Shell::new();
        shell.set_memory_only(disk::files().disk().in_memory());
        Jyu {
            shell,
            editor: LineEditor::new(),
            history,
            pipes,
            fg: Fg { keys: Decoder::new(), pending: [Key::Enter; MAX_PENDING], pending_len: 0, last_ctrl_c: None, kept, stopped: false, paused_at: 0 },
            prompt_row: 0,
            tabs: 0,
            locked: None,
        }
    }

    /// Handles what happened while jsh waited: keys, and programs' output
    /// over the prompt.
    pub fn poll(&mut self) {
        if LOCK.swap(false, Ordering::Relaxed) && self.locked.is_none() {
            self.end_input_row();
            self.lock(crate::last_account());
        }
        if console::take_redraw() && self.locked.is_none() {
            self.prompt();
        }
        loop {
            let key = if self.fg.pending_len > 0 {
                let k = self.fg.pending[0];
                self.fg.pending.copy_within(1..self.fg.pending_len, 0);
                self.fg.pending_len -= 1;
                k
            } else if let Some(b) = ui::take_typed() {
                match b {
                    '\n' => Key::Enter,
                    // The desktop clears the line first; nothing to clear.
                    '\u{3}' if self.editor.text().is_empty() => continue,
                    '\u{3}' => Key::CtrlC,
                    c => Key::Char(c),
                }
            } else {
                let Some(scancode) = irq::next_scancode() else { break };
                let key = self.fg.feed(scancode, self.locked.is_some());
                if self.locked.is_none() && key.is_some_and(ui::shortcut) {
                    crate::compositor::let_go(scancode);
                    continue;
                }
                // A Wayland window with the keys gets them as they come.
                let theirs = crate::compositor::scancode(scancode);
                match key {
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
                let _ = say!(screen, "arcane login: {}\npassword: ", n);
                n
            }
            None => {
                screen.write_str(t!("arcane login: the account file is damaged - no one can log in\n"));
                "(damaged)"
            }
        };
        serial::echo("arcane login: ");
        serial::echo(line);
        serial::echo("\n");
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
            screen.write_str(t!("\nwrong password - try again\npassword: "));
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
        let (text, at) = self.editor.shown(shown_max());
        screen.write_str(text);
        screen.clear_to_end_of_row();
        cursor::move_to(self.prompt_row, PROMPT.len() + at);
        console::prompt_shown(self.prompt_row);
    }

    /// Moves output below the input row.
    fn end_input_row(&mut self) {
        console::prompt_hidden();
        let screen = console::screen();
        screen.set_position(self.prompt_row, PROMPT.len() + self.editor.shown(shown_max()).0.chars().count());
        screen.write_str("\n");
    }

    fn on_key(&mut self, key: Key) {
        if key == Key::Paste {
            for c in ui::clip().line() {
                self.editor.handle(Key::Char(c), self.history);
            }
            self.tabs = 0;
            self.redraw();
            return;
        }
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
                serial::echo(PROMPT);
                serial::echo(jsh::kept(line));
                serial::echo("\n");
                self.history.push(jsh::kept(line));
                self.editor.clear();
                self.run(line);
                self.prompt();
            }
            Action::Cancel => {
                self.end_input_row();
                serial::echo("^C\n");
                let screen = console::screen();
                screen.set_position(self.prompt_row, PROMPT.len() + self.editor.shown(shown_max()).0.chars().count());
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
        self.shell.width = console::screen().size().1;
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
        self.fg.stopped = false;
        let fg: *mut Fg = &mut self.fg;
        RUNNING.store(fg, Ordering::Relaxed);
        self.shell.width = console::screen().size().1;
        self.shell.run_line(line, self.history, disk::files(), self.pipes, &mut Out, &mut |e, cwd, input, out, screen| {
            // SAFETY: `self.fg`, which only this and `PAUSE` use meanwhile,
            // never one inside the other.
            unsafe { (*fg).effect(e, cwd, input, out, screen) }
        });
        RUNNING.store(core::ptr::null_mut(), Ordering::Relaxed);
    }
}

impl Fg {
    /// The key a scancode gives. `locked`: it is for the password.
    fn feed(&mut self, scancode: u8, locked: bool) -> Option<Key> {
        keyboard::set_plain(locked || ui::secret());
        self.keys.feed(scancode)
    }

    /// Between two pieces of a long command of jsh's own: once a tick, the
    /// programs, the services and the desktop have their turn, and the keys
    /// are read as in `wait_for`. Whether Ctrl+C came.
    fn pause(&mut self) -> bool {
        irq::window();
        let now = sched::now_ms();
        if self.stopped || now == self.paused_at {
            return self.stopped;
        }
        self.paused_at = now;
        sched::yield_now();
        hajime::poll();
        disk::next_due(None);
        disk::poll();
        ui::poll();
        while let Some(scancode) = irq::next_scancode() {
            let key = self.feed(scancode, false);
            if key.is_some_and(ui::shortcut) {
                crate::compositor::let_go(scancode);
                continue;
            }
            let theirs = crate::compositor::scancode(scancode);
            match key {
                _ if theirs => {}
                Some(k) if ui::key(k) => {}
                Some(Key::CtrlC) => self.stopped = true,
                Some(k) if self.pending_len < MAX_PENDING => {
                    self.pending[self.pending_len] = k;
                    self.pending_len += 1;
                }
                _ => {}
            }
        }
        self.stopped
    }

    /// Does what jsh asks of the screen side, writing to `out` (the
    /// screen when `screen`). Whether it went well.
    fn effect(&mut self, effect: Effect, cwd: &str, input: Option<&[u8]>, out: &mut dyn Write, screen: bool) -> bool {
        match effect {
            Effect::None => {}
            Effect::ClearScreen => {
                let screen = console::screen();
                screen.clear();
                screen.set_position(0, 0);
                if let Some(past) = screen.past() {
                    past.clear();
                }
            }
            Effect::Run(program) => return self.start(program, false, cwd, input, (!screen).then_some(out)),
            Effect::Go(program) => return self.start(program, true, cwd, input, None),
            Effect::Settings => {
                if !ui::open_settings() {
                    let _ = bad!(out, "settings: they need the desktop");
                    return false;
                }
            }
            Effect::Tasks => sched::list(&mut &mut *out),
            Effect::Services => hajime::list(&mut &mut *out),
            Effect::Volume(v) => {
                if let Some(v) = v {
                    sound::set_volume(v);
                }
                let card = if sound::name().is_some() { "" } else { t!(" (no sound card)") };
                let _ = sayln!(out, "volume: {}%{}", sound::volume(), card);
            }
            Effect::Net => return net_out(out),
            Effect::Firewall(ask) => return crate::firewall::command(ask, out),
            Effect::Wifi(what) => return wifi_out(what, out),
            Effect::Battery => return jinxed::battery::report(&crate::power::state(), out),
            Effect::Bluetooth(o) => return bluetooth_out(o, out),
            Effect::Smart => return smart_out(out),
            Effect::Report => return crate::report::command(out),
            Effect::Suspend => return suspend_out(out),
            Effect::Notify { title, text, urgent } => {
                if !ui::notes::from_jsh(title.as_str(), text.as_str(), urgent) {
                    let _ = bad!(out, "notify: too many: wait a little");
                    return false;
                }
            }
            Effect::Clock { date, time } => {
                let now = crate::rtc::now();
                let (d, t) = (now.date(), now.time());
                let d = core::str::from_utf8(&d).unwrap_or("");
                let t = core::str::from_utf8(&t).unwrap_or("");
                let _ = match (date, time) {
                    (true, true) => writeln!(out, "{} {}", d, t),
                    (true, false) => writeln!(out, "{}", d),
                    _ => writeln!(out, "{}", t),
                };
            }
            Effect::Jfetch(local) => jfetch_out(&local, out, screen),
            Effect::Start(name) => hajime::start_command(name, &mut &mut *out),
            Effect::StopService(name) => hajime::stop_command(name, &mut &mut *out),
            Effect::Stop(id) => {
                let _ = match sched::stop(id) {
                    Ok(()) => return true,
                    Err(StopError::NoSuchTask) => bad!(out, "stop: no task {}", id),
                    Err(StopError::Jsh) => bad!(out, "stop: jsh can't be stopped"),
                };
                return false;
            }
        }
        true
    }

    /// Starts `program`; in the foreground, waits for it. Whether it
    /// started (and, in the foreground, ended well).
    /// `input`: what a Linux program reads instead of the keys.
    /// `into`: where what it shows goes, instead of the screen.
    fn start(&mut self, program: Program, background: bool, cwd: &str, input: Option<&[u8]>, into: Option<&mut dyn Write>) -> bool {
        let cmd = if background { "go" } else { "run" };
        let cwd = Path::from_str(cwd).unwrap_or(Path::root());
        let given = match input.map(crate::lx::files::text).transpose() {
            Ok(given) => given,
            Err(_) => {
                let _ = sayln!(Out, "{}: not enough memory", cmd);
                return false;
            }
        };
        let spawned = sched::spawn(&program, &cwd, background);
        if let (Ok(id), Some(given)) = (&spawned, given) {
            crate::lx::files::set_input(*id, given);
        }
        let _ = match spawned {
            Err(SpawnError::TooMany) => sayln!(Out, "{}: too many programs running", cmd),
            Err(SpawnError::OutOfMemory) => sayln!(Out, "{}: not enough memory", cmd),
            Err(SpawnError::ReadError) => sayln!(Out, "{}: disk error", cmd),
            Ok(id) if background => {
                ui::started(id, program.path.as_str());
                return writeln!(Out, "[{}] {}", id, program.name()).is_ok();
            }
            Ok(id) => {
                // Also for an arcane program: a Linux one it starts (`flat`)
                // may read them.
                crate::lx::tty::set_foreground(Some(id));
                if into.is_some() {
                    process::keep_start(self.kept, id);
                }
                let well = self.wait_for(id);
                let (len, over) = process::keep_end();
                if let Some(into) = into {
                    let _ = into.write_str(core::str::from_utf8(&self.kept[..len]).unwrap_or(""));
                    if over {
                        let _ = sayln!(Out, "run: more than {} KiB shown; the rest was left out", PIPE / 1024);
                    }
                }
                crate::lx::tty::take_unread(|k| {
                    if self.pending_len < MAX_PENDING {
                        self.pending[self.pending_len] = k;
                        self.pending_len += 1;
                    }
                });
                crate::lx::tty::set_foreground(None);
                return well;
            }
        };
        false
    }

    /// Waits for the foreground program. Ctrl+C stops it; other keys are
    /// kept for after.
    fn wait_for(&mut self, id: u32) -> bool {
        self.last_ctrl_c = None;
        let outcome = loop {
            if let Some(o) = sched::wait_foreground(id, ui::next_due(disk::next_due(hajime::next_due()))) {
                break o;
            }
            hajime::poll();
            disk::poll();
            ui::poll();
            while let Some(scancode) = irq::next_scancode() {
                let key = self.feed(scancode, false);
                if key.is_some_and(ui::shortcut) {
                    crate::compositor::let_go(scancode);
                    continue;
                }
                let theirs = crate::compositor::scancode(scancode);
                match key {
                    _ if theirs => {}
                    // Ctrl+C too, to an arcane program with the keys.
                    Some(k) if ui::key(k) => {}
                    Some(Key::CtrlC) => {
                        // A Linux program that catches SIGINT gets it, or
                        // the key itself; a second Ctrl+C within 2 s stops
                        // one that does not wait for keys all the same, and
                        // Ctrl+Alt+C any program, at once.
                        let now = sched::now_ms();
                        if keyboard::alt() || !crate::lx::tty::ctrl_c(id, self.last_ctrl_c.map(|t| now - t)) {
                            let _ = sched::stop(id);
                        }
                        self.last_ctrl_c = Some(now);
                    }
                    Some(k) if crate::lx::tty::key(id, k) => {}
                    Some(k) if self.pending_len < MAX_PENDING => {
                        self.pending[self.pending_len] = k;
                        self.pending_len += 1;
                    }
                    _ => {}
                }
            }
        };
        let mut out = Out;
        console::terminal_reset();
        if console::screen().position().1 != 0 {
            let _ = out.write_str("\n");
        }
        let _ = match outcome {
            Outcome::Exited(0) => Ok(()),
            Outcome::Exited(code) => sayln!(out, "program exited with code {}", code),
            Outcome::Crashed { name, rip, cr2 } if name == "page fault" => {
                sayln!(out, "program crashed: page fault at {} (address {})", format_args!("{:#x}", rip), format_args!("{:#x}", cr2))
            }
            Outcome::Crashed { name, rip, .. } => sayln!(out, "program crashed: {} at {}", tr(name), format_args!("{:#x}", rip)),
            Outcome::OutOfMemory => sayln!(out, "{}: not enough memory", "run"),
            // 2: SIGINT, from Ctrl+C.
            Outcome::Stopped | Outcome::Killed(2) => sayln!(out, "program stopped"),
            Outcome::Killed(sig) => sayln!(out, "program killed by signal {}", sig),
        };
        outcome == Outcome::Exited(0)
    }
}

/// jfetch: what jsh found (`local`) with what jinxed knows, in colour on
/// the screen (plain on COM1, and through a pipe).
fn jfetch_out(local: &Local, out: &mut dyn Write, on_screen: bool) {
    let mut cpu = [0u8; 48];
    let frames = process::frames();
    let graphics = ui::active();
    let screen = graphics.then(|| {
        let (w, h) = jinxed::desktop::size();
        (w as u32, h as u32)
    });
    let facts = Facts {
        user: local.name(),
        uptime_ms: sched::now_ms(),
        screen,
        accent: jinxed::appearance::accent(),
        cpu: arch::cpu_brand(&mut cpu),
        cpus: crate::cpus::count(),
        memory_used: (frames.total_count() - frames.free_count()) * PAGE,
        memory_total: frames.total_count() * PAGE,
        disk_used: local.disk_used,
        disk_total: local.disk_total,
        disk_in_memory: local.disk_in_memory,
    };
    let _ = jfetch::write_painted(&mut Painted { graphics, out, screen: on_screen }, &facts);
}

/// Command output whose colour can change (on the screen only).
struct Painted<'a> {
    graphics: bool,
    out: &'a mut dyn Write,
    screen: bool,
}

impl Write for Painted<'_> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        self.out.write_str(s)
    }
}

impl Paint for Painted<'_> {
    fn paint(&mut self, s: Style) {
        if !self.screen {
            return;
        }
        // The accent: in the jyu window colour 12 is drawn in the accent
        // itself; on VGA text, the nearest of the 16 colours. On VGA text,
        // backgrounds 8-15 would blink.
        let attr = match s {
            Style::Text => 0x0F,
            Style::Logo | Style::Key if self.graphics => ACCENT_INDEX,
            Style::Logo | Style::Key => nearest(jinxed::appearance::accent(), PALETTE.len()),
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

/// `suspend`: whether the machine slept.
fn suspend_out(out: &mut dyn Write) -> bool {
    match crate::suspend::now() {
        Ok(seconds) => {
            let _ = sayln!(out, "awake again after {} s", seconds);
            true
        }
        Err(why) => {
            let _ = bad!(out, "suspend: {}", tr(why.text()));
            false
        }
    }
}

/// `bluetooth`: does `order` first, then shows the devices, a line each:
/// number, kind, state, name. False if it could not be done.
fn bluetooth_out(order: Option<jinxed::bt::host::Order>, out: &mut dyn Write) -> bool {
    if let Some(Err(why)) = order.map(crate::bluetooth::order) {
        let _ = bad!(out, "bluetooth: {}", lang::tr(why));
        return false;
    }
    let Some(b) = crate::bluetooth::view() else {
        let _ = bad!(out, "bluetooth: {}", lang::t!("no bluetooth adapter"));
        return false;
    };
    let _ = sayln!(out, "bluetooth: {}", lang::tr(settings::draw::bluetooth_state(&b)));
    for d in b.devices.iter().flatten() {
        let _ = write!(out, "{:>3}  {}, {}", d.id, lang::tr(d.class.name()), lang::tr(d.status.name()));
        if let Some(full) = d.percent {
            let _ = out.write_str(", ").and_then(|()| lang::say!(out, "{}%", full));
        }
        let _ = writeln!(out, ": {}", d.name.as_str());
    }
    if let Some((name, q)) = b.question {
        let _ = settings::draw::question(name.as_str(), q, out).and_then(|()| out.write_str("\n"));
        if !matches!(q, jinxed::bt::host::Question::Type(_)) {
            let _ = sayln!(out, "(answer with: bluetooth yes, or bluetooth no)");
        }
    } else if let Some((name, what)) = b.note {
        let _ = writeln!(out, "{}{}{}", name.as_str(), if name.as_str().is_empty() { "" } else { ": " }, lang::tr(what));
    }
    true
}

/// `smart`: each disk, and what it says of its health. Whether there is a
/// disk, and none is failing.
fn smart_out(out: &mut dyn Write) -> bool {
    let mut good = None;
    for d in crate::block::disks() {
        let _ = write!(out, "{}: {}, {}, {} MiB", d.name(), d.driver(), d.model(), d.sectors() / 2048);
        let _ = if d.shift() > 0 { sayln!(out, " in blocks of {}", 512 << d.shift()) } else { writeln!(out) };
        let health = d.health();
        good = Some(good.unwrap_or(true) && health.is_none_or(|h| h.good));
        let _ = match health {
            Some(h) => h.write(out),
            None => sayln!(out, "  says nothing of its health"),
        };
    }
    if good.is_none() {
        let _ = bad!(out, "smart: no disk");
    }
    good.unwrap_or(false)
}

/// `net`: the card, then the addresses from DHCP (or that they are
/// coming) and IPv6's. Whether there is a card.
/// `wifi`: what it did is on the next `wifi`, as it takes a while.
fn wifi_out(what: Wifi, out: &mut dyn Write) -> bool {
    use crate::air as wifi;
    let _ = match what {
        Wifi::Show => return wifi::with_air(|air| {
            if let Some((why, what)) = air.lack {
                let _ = writeln!(out, "\u{1}wifi: {}{}", lang::tr(why), what);
                return false;
            }
            let _ = write!(out, "wifi: ");
            let _ = air.say(out);
            let _ = writeln!(out);
            for n in air.near {
                let mark = if n.used { "*" } else if n.known { "+" } else { " " };
                let _ = write!(out, "{} ", mark);
                let _ = match n.signal {
                    jinxed::settings::wifi::NOT_NEAR => write!(out, "    -    "),
                    dbm => write!(out, "{:>4} dBm ", dbm),
                };
                let _ = writeln!(out, "{:<14} {}", n.security.name(), n.name);
            }
            true
        }),
        Wifi::On(on) => {
            wifi::turn(on);
            out.write_str(if on { t!("wi-fi is on") } else { t!("wi-fi is off") }).and_then(|_| writeln!(out))
        }
        Wifi::Join(net) => match wifi::connect(net) {
            true => sayln!(out, "joining {}", net.name),
            false => return wifi_out(Wifi::Show, out),
        },
        Wifi::Leave => {
            wifi::disconnect();
            return wifi_out(Wifi::Show, out);
        }
        Wifi::Forget(name) => match wifi::forget(&name) {
            true => sayln!(out, "forgotten: {}", name),
            false => {
                let _ = bad!(out, "wifi: not known: {}", name);
                return false;
            }
        },
    };
    true
}

fn net_out(out: &mut dyn Write) -> bool {
    use crate::netdev::{self, IpText};
    if !netdev::present() {
        let _ = bad!(out, "network: no card (jinxed knows most of Intel's and Realtek's, virtio-net, vmxnet3, pcnet, tulip, NE2000 on PCI, and phones and adapters on USB)");
        return false;
    }
    let _ = match netdev::config() {
        Some(c) => sayln!(
            out,
            "network: {}\naddress: {}\nmask:    {}\ngateway: {}\ndns:     {}",
            netdev::driver(),
            IpText(c.ip),
            IpText(c.mask),
            IpText(c.gateway),
            IpText(c.dns)
        ),
        None if netdev::cards().any(|(n, used)| used && !n.up()) => sayln!(out, "network: {}, no cable", netdev::driver()),
        None => sayln!(out, "network: {}, waiting for an address (DHCP)", netdev::driver()),
    };
    for (n, used) in netdev::cards() {
        if !used {
            let [a, b, c, d, e, f] = n.card.mac();
            let link = if n.up() { "not used" } else { "no cable" };
            let _ = writeln!(out, "also:    {}, {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}, {}", n.card.name(), a, b, c, d, e, f, link);
            continue;
        }
        for (what, t) in [("received", n.received), ("sent", n.sent)] {
            let _ = writeln!(out, "{}: {} frames, {} KiB", what, t.frames, t.bytes.div_ceil(1024));
        }
    }
    if let Some((st, now)) = netdev::stack_now() {
        for a in st.addrs6() {
            let _ = writeln!(out, "ipv6:    {}", a);
        }
        for (what, a) in st.router6(now).map(|a| ("gateway:", a)).into_iter().chain(st.servers6(now).map(|a| ("dns:    ", a))) {
            let _ = writeln!(out, "{} {}", what, a);
        }
    }
    true
}
