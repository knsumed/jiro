//! jyu on screen: the prompt, the input row and command output. Each line
//! typed is run by jsh.

use core::fmt::{self, Write};
use core::ptr::addr_of_mut;

use kiro::jsh::{Effect, Program, Shell};
use kiro::jyu::complete::Completion;
use kiro::jyu::history::{History, MAX_LINE};
use kiro::jyu::line::{Action, LineEditor};
use kiro::keyboard::Key;
use kiro::screen::Screen;

use crate::disk::Files;
use crate::process::{self, Outcome};
use crate::{cursor, serial};

const PROMPT: &str = "jsh> ";

static mut HISTORY: History = History::new();

pub struct Jyu {
    screen: Screen<'static>,
    shell: Shell,
    editor: LineEditor,
    history: &'static mut History,
    files: &'static mut Files,
    prompt_row: usize,
    /// Tabs pressed in a row on an ambiguous word (the second one lists matches).
    tabs: u8,
}

/// Command output: to the screen and to COM1.
struct Out<'a, 'b>(&'a mut Screen<'b>);

impl Write for Out<'_, '_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.0.write_str(s);
        serial::write_str(s);
        Ok(())
    }
}

impl Jyu {
    /// Takes over `screen`, which already shows the boot log. Call once.
    pub fn new(screen: Screen<'static>, files: &'static mut Files) -> Jyu {
        // SAFETY: called once; nothing else uses HISTORY.
        let history = unsafe { &mut *addr_of_mut!(HISTORY) };
        let mut shell = Shell::new();
        shell.set_memory_only(files.disk().in_memory());
        Jyu { screen, shell, editor: LineEditor::new(), history, files, prompt_row: 0, tabs: 0 }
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
        let mut before = [0u8; MAX_LINE];
        let n = self.editor.cursor();
        before[..n].copy_from_slice(&self.editor.text().as_bytes()[..n]);
        let before = core::str::from_utf8(&before[..n]).unwrap_or("");
        let mut buf = [0u8; MAX_LINE];
        match self.shell.complete(before, self.files, &mut buf) {
            Completion::Unique(n) | Completion::Prefix(n) => {
                self.editor.insert_str(core::str::from_utf8(&buf[..n]).unwrap_or(""));
                self.redraw();
            }
            Completion::Ambiguous => {
                self.tabs += 1;
                if self.tabs >= 2 {
                    self.end_input_row();
                    self.shell.list_matches(before, self.files, &mut Out(&mut self.screen));
                    self.prompt_row = self.screen.position().0;
                    self.redraw();
                }
            }
            Completion::None => {}
        }
    }

    fn run(&mut self, line: &str) {
        let effect = self.shell.run(line, self.history, self.files, &mut Out(&mut self.screen));
        match effect {
            Effect::None => {}
            Effect::ClearScreen => {
                self.screen.clear();
                self.screen.set_position(0, 0);
            }
            Effect::Run(program) => self.run_program(program),
        }
    }

    fn run_program(&mut self, program: Program) {
        let files = &mut *self.files;
        let path = program.path;
        let mut read = |offset: u32, buf: &mut [u8]| {
            let at = jx::HEADER_SIZE as u32 + offset;
            files.read(path.as_str(), at, buf).map_or(false, |n| n == buf.len())
        };
        let outcome = process::run(program.header, &mut read, &mut Out(&mut self.screen));
        let mut out = Out(&mut self.screen);
        if out.0.position().1 != 0 {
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
            Outcome::ReadError => writeln!(out, "run: disk error"),
        };
    }
}
