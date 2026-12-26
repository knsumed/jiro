//! Whether the driver of the display engine may be used. No PC this was
//! written for has run it, and a wrong picture cannot be detected: only a
//! user who saw a good one turns it on for the next starts. A mark on the
//! disk makes a start that it spoils the last one with it.

/// Kept there, as one word.
pub const PATH: &str = "/arcane/system/display-driver.txt";
/// The desktop must have run this long, and be used after that, before a
/// start counts as good.
pub const GOOD_MS: u64 = 120_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Trial {
    /// Also with no file, or one that makes no sense.
    #[default]
    Off,
    On,
    /// It was taken into use, and nobody said yet that all is well.
    Trying,
}

impl Trial {
    pub fn read(text: &[u8]) -> Trial {
        match text.trim_ascii() {
            b"on" => Trial::On,
            b"trying" => Trial::Trying,
            _ => Trial::Off,
        }
    }

    pub fn text(self) -> &'static str {
        match self {
            Trial::Off => "off\n",
            Trial::On => "on\n",
            Trial::Trying => "trying\n",
        }
    }

    /// At a start, with what the last one left: what must be on the disk
    /// before anything else is done, if that changes. The driver is used
    /// only after `Trying` got there.
    pub fn next(self) -> Option<Trial> {
        match self {
            Trial::Off => None,
            Trial::On => Some(Trial::Trying),
            // The last start did not end well.
            Trial::Trying => Some(Trial::Off),
        }
    }
}

/// Whether a start with the driver, in use since `since`, went well: the
/// desktop is open (behind its password), and was used at `used`.
pub fn good(since: u64, open: bool, used: u64) -> bool {
    open && used >= since.saturating_add(GOOD_MS)
}
