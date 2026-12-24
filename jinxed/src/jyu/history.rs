//! Command history: the last 1000 lines, oldest dropped first.

pub const CAPACITY: usize = 1000;
/// Longest input line (`History` keeps lengths in a byte).
pub const MAX_LINE: usize = 255;

pub struct History {
    lines: [[u8; MAX_LINE]; CAPACITY],
    lens: [u8; CAPACITY],
    /// Slot of the oldest entry.
    start: usize,
    count: usize,
}

impl History {
    pub const fn new() -> History {
        History { lines: [[0; MAX_LINE]; CAPACITY], lens: [0; CAPACITY], start: 0, count: 0 }
    }

    /// Adds a line; blank lines are not kept, long lines are cut to `MAX_LINE`.
    pub fn push(&mut self, line: &str) {
        if line.trim().is_empty() {
            return;
        }
        let slot = if self.count < CAPACITY {
            self.count += 1;
            (self.start + self.count - 1) % CAPACITY
        } else {
            let s = self.start;
            self.start = (self.start + 1) % CAPACITY;
            s
        };
        let n = line.floor_char_boundary(MAX_LINE);
        self.lines[slot][..n].copy_from_slice(&line.as_bytes()[..n]);
        self.lens[slot] = n as u8;
    }

    /// Puts `line` in place of the newest entry (cut as `push` cuts).
    pub fn set_last(&mut self, line: &str) {
        if self.count > 0 {
            self.count -= 1;
            self.push(line);
        }
    }

    pub fn len(&self) -> usize {
        self.count
    }

    /// Entry `i`, 0 being the oldest.
    pub fn get(&self, i: usize) -> Option<&str> {
        if i >= self.count {
            return None;
        }
        let slot = (self.start + i) % CAPACITY;
        core::str::from_utf8(&self.lines[slot][..self.lens[slot] as usize]).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_drops_oldest() {
        let mut h = Box::new(History::new());
        for i in 0..=CAPACITY {
            h.push(&i.to_string());
        }
        assert_eq!(h.len(), CAPACITY);
        assert_eq!(h.get(0), Some("1"));
        assert_eq!(h.get(CAPACITY - 1), Some("1000"));
        assert_eq!(h.get(CAPACITY), None);
    }

    #[test]
    fn the_longest_line_is_kept_whole() {
        let mut h = Box::new(History::new());
        let line = "a".repeat(MAX_LINE);
        h.push(&line);
        assert_eq!(h.get(0), Some(&line[..]));
    }

    #[test]
    fn empty_line_not_in_history() {
        let mut h = Box::new(History::new());
        h.push("");
        h.push("   ");
        assert_eq!(h.len(), 0);
        h.push("help");
        assert_eq!(h.get(0), Some("help"));
    }
}
