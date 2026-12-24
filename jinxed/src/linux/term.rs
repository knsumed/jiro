//! What Linux programs write to a terminal, where there is only a stream of
//! lines to keep it: COM1, the logs of services, a pipe or a file of jsh's
//! (`jyu::vt` is the terminal itself).
//!
//! A CSI sequence (`ESC [`, parameters, a final letter) is dropped, except
//! a move right (`ESC [ n C`), which becomes `n` spaces: Wine's console
//! writes the spaces between words so.

/// The most spaces one move right gives.
const MAX_MOVE: u32 = 200;

/// Where a stream stands between two bytes.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Term {
    state: State,
    /// A letter cut between two writes: its first bytes.
    pub cut: ([u8; 3], u8),
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
enum State {
    #[default]
    Text,
    /// After ESC.
    Esc,
    /// After ESC and an intermediate byte (`ESC ( B` chooses a charset):
    /// the next byte ends it.
    EscMore,
    /// Inside `ESC [`: the first number given so far (None: no digit
    /// yet), and whether a `;` came (later numbers don't count).
    Csi { first: Option<u32>, more: bool },
    /// Inside a string for the terminal (`ESC ]`, `ESC P`: a title, say),
    /// up to BEL, or ESC and one more byte.
    Str,
}

/// What one byte gives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Out {
    /// Show this byte.
    Byte(u8),
    /// Show this many spaces.
    Spaces(u32),
    /// Nothing to show.
    Nothing,
}

impl Term {
    pub fn feed(&mut self, b: u8) -> Out {
        match self.state {
            State::Text if b == 0x1B => {
                self.state = State::Esc;
                Out::Nothing
            }
            // A bell, a step back: no text.
            State::Text if matches!(b, 0x07 | 0x08) => Out::Nothing,
            State::Text => Out::Byte(b),
            State::Str => {
                self.state = match b {
                    0x07 | 0x18 | 0x1A => State::Text,
                    0x1B => State::EscMore,
                    _ => State::Str,
                };
                Out::Nothing
            }
            State::Esc => {
                self.state = match b {
                    b'[' => State::Csi { first: None, more: false },
                    0x20..=0x2F => State::EscMore,
                    b']' | b'P' | b'_' | b'^' | b'X' => State::Str,
                    _ => State::Text,
                };
                Out::Nothing
            }
            State::EscMore => {
                self.state = State::Text;
                Out::Nothing
            }
            State::Csi { first, more } => match b {
                b'0'..=b'9' if !more => {
                    let d = (b - b'0') as u32;
                    self.state = State::Csi { first: Some(first.unwrap_or(0).saturating_mul(10).saturating_add(d)), more };
                    Out::Nothing
                }
                b'0'..=b'9' | b'?' | b'<'..=b'>' | 0x20..=0x2F => Out::Nothing,
                b';' | b':' => {
                    self.state = State::Csi { first, more: true };
                    Out::Nothing
                }
                // The end of a sequence.
                0x40..=0x7E => {
                    self.state = State::Text;
                    if b == b'C' { Out::Spaces(first.unwrap_or(1).clamp(1, MAX_MOVE)) } else { Out::Nothing }
                }
                // Not a sequence after all: dropped.
                _ => {
                    self.state = State::Text;
                    Out::Nothing
                }
            },
        }
    }
}
