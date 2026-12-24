//! Changing the password on the account page, with one field: the
//! password now, then the new one, then the new one again. It always has
//! the keys while the page shows, as the login's field does.

use crate::account::MAX_PASSWORD;
use crate::keyboard::Key;
use crate::login::Login;

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Now,
    New,
    Again,
}

/// What Enter asks jinxed to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    None,
    /// Is `typed` the account's password? The answer goes to `checked`.
    Check,
    /// `typed` is the new password, given twice; then `done`.
    Change,
}

pub struct Password {
    step: Step,
    field: Login,
    /// The new password as first typed.
    first: [u8; MAX_PASSWORD],
    first_len: usize,
    pub note: &'static str,
}

impl Password {
    pub const fn new() -> Password {
        Password { step: Step::Now, field: Login::EMPTY, first: [0; MAX_PASSWORD], first_len: 0, note: "" }
    }

    /// What the field waits for.
    pub fn asks(&self) -> &'static str {
        match self.step {
            Step::Now => "the password you use now, then Enter",
            Step::New => "the new password, then Enter",
            Step::Again => "the new password again, then Enter",
        }
    }

    /// How many characters are in the field.
    pub fn len(&self) -> usize {
        self.field.typed()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn typed(&self) -> &[u8] {
        self.field.password()
    }

    /// A key at `now` (ms); none counts for 2 s after a wrong password.
    pub fn key(&mut self, k: Key, now: u64) -> Ask {
        if !self.field.key(k, now) {
            if !self.is_empty() {
                self.note = "";
            }
            return Ask::None;
        }
        self.note = "";
        match self.step {
            Step::Now => return Ask::Check,
            Step::New => {
                let n = self.field.typed();
                self.first[..n].copy_from_slice(self.field.password());
                self.first_len = n;
                self.step = Step::Again;
            }
            Step::Again if self.field.password() == &self.first[..self.first_len] => return Ask::Change,
            Step::Again => {
                self.first = [0; MAX_PASSWORD];
                self.step = Step::New;
                self.note = "not the same twice: the new password once more";
            }
        }
        self.field.clear();
        Ask::None
    }

    pub fn checked(&mut self, right: bool, now: u64) {
        if right {
            self.field.clear();
            self.step = Step::New;
        } else {
            self.field.wrong(now);
            self.note = "wrong password, try again";
        }
    }

    /// Changed or given up: starts over, and says so.
    pub fn done(&mut self, note: &'static str) {
        *self = Password { note, ..Password::new() };
    }
}

impl Default for Password {
    fn default() -> Self {
        Self::new()
    }
}
