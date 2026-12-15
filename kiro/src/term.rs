//! jyu on screen: the prompt, the input row, command output and the
//! built-in commands used until jsh arrives (M3).

use core::fmt::{self, Write};
use core::ptr::addr_of_mut;

use kiro::jyu::complete::{complete, Completion};
use kiro::jyu::history::{History, MAX_LINE};
use kiro::jyu::line::{Action, LineEditor};
use kiro::keyboard::Key;
use kiro::screen::Screen;

use crate::{cursor, serial};

const PROMPT: &str = "jyu> ";
const BUILTINS: [&str; 4] = ["help", "clear", "about", "history"];

static mut HISTORY: History = History::new();

pub struct Jyu {
    screen: Screen<'static>,
    editor: LineEditor,
    history: &'static mut History,
    prompt_row: usize,
    /// Tabs pressed in a row on an ambiguous word (the second one lists matches).
    tabs: u8,
}

/// Output goes to the screen and to COM1.
impl Write for Jyu {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.screen.write_str(s);
        serial::write_str(s);
        Ok(())
    }
}

impl Jyu {
    /// Takes over `screen`, which already shows the boot log. Call once.
    pub fn new(screen: Screen<'static>) -> Jyu {
        // SAFETY: called once; nothing else uses HISTORY.
        let history = unsafe { &mut *addr_of_mut!(HISTORY) };
        Jyu { screen, editor: LineEditor::new(), history, prompt_row: 0, tabs: 0 }
    }

    /// Starts a new prompt on the current row.
    pub fn prompt(&mut self) {
        let (row, col) = self.screen.position();
        if col != 0 {
            self.screen.write_str("\n");
        }
        self.prompt_row = if col != 0 { self.screen.position().0 } else { row };
        self.redraw();
    }

    fn redraw(&mut self) {
        self.screen.set_position(self.prompt_row, 0);
        self.screen.write_str(PROMPT);
        self.screen.write_str(self.editor.text());
        self.screen.clear_to_end_of_row();
        cursor::move_to(self.prompt_row, PROMPT.len() + self.editor.cursor());
    }

    /// Moves output below the input row.
    fn end_input_row(&mut self) {
        self.screen.set_position(self.prompt_row, PROMPT.len() + self.editor.text().len());
        self.screen.write_str("\n");
    }

    pub fn on_key(&mut self, key: Key) {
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
                self.screen.set_position(self.prompt_row, PROMPT.len() + self.editor.text().len());
                self.screen.write_str("^C\n");
                self.editor.clear();
                self.prompt();
            }
            Action::ClearScreen => {
                self.screen.clear();
                self.prompt_row = 0;
                self.redraw();
            }
            Action::Complete => self.complete(),
        }
    }

    fn complete(&mut self) {
        let before = &self.editor.text()[..self.editor.cursor()];
        if before.contains(' ') {
            return; // only the command word is completed until jsh exists
        }
        let mut buf = [0u8; MAX_LINE];
        let mut word = [0u8; MAX_LINE];
        let wn = before.len();
        word[..wn].copy_from_slice(before.as_bytes());
        let word = core::str::from_utf8(&word[..wn]).unwrap_or("");
        match complete(word, &BUILTINS, &mut buf) {
            Completion::Unique(n) | Completion::Prefix(n) => {
                self.editor.insert_str(core::str::from_utf8(&buf[..n]).unwrap_or(""));
                self.redraw();
            }
            Completion::Ambiguous => {
                self.tabs += 1;
                if self.tabs >= 2 {
                    self.end_input_row();
                    let mut first = true;
                    for c in BUILTINS.iter().filter(|c| c.starts_with(word)) {
                        let _ = write!(self, "{}{}", if first { "" } else { "  " }, c);
                        first = false;
                    }
                    let _ = writeln!(self);
                    self.prompt_row = self.screen.position().0;
                    self.redraw();
                }
            }
            Completion::None => {}
        }
    }

    fn run(&mut self, line: &str) {
        let mut words = line.split(' ').filter(|w| !w.is_empty());
        let Some(cmd) = words.next() else { return };
        match cmd {
            "help" => {
                let _ = writeln!(self, "commands: help, clear, about, history");
                let _ = writeln!(self, "keys: Up/Down history, Tab complete, Ctrl+C cancel, Ctrl+L clear");
            }
            "clear" => {
                self.screen.clear();
                self.screen.set_position(0, 0);
            }
            "about" => {
                let _ = writeln!(self, "jiro 0.1 - kiro micro-kernel, jyu terminal");
            }
            "history" => {
                for i in 0..self.history.len() {
                    let mut buf = [0u8; MAX_LINE];
                    let entry = self.history.get(i).unwrap_or("");
                    let n = entry.len();
                    buf[..n].copy_from_slice(entry.as_bytes());
                    let entry = core::str::from_utf8(&buf[..n]).unwrap_or("");
                    let _ = writeln!(self, "{:>4}  {}", i + 1, entry);
                }
            }
            other => {
                let _ = writeln!(self, "unknown command: {} (jsh arrives in M3)", other);
            }
        }
    }
}
