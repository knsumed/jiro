//! What the `machine` syscall tells a program that shows who uses the PC:
//! a line of the whole machine, then one for each program, fields apart by
//! tabs.
//!
//! `<ms since the start> <ns programs used> <ns jinxed used for them> <ns
//! nobody used> (of all CPUs together) <bytes of memory> <bytes free> <bytes received> <sent>
//! <read from disks> <written> <tenths of a degree, 0: not known>`, then `<task> <kind> <ns of CPU> <bytes of
//! memory> <name>`. The kind: `a` one of arcane's, `l` a Linux program,
//! `s` a service, `j` jsh, `m` who asks. The numbers only go up, so what is
//! used now is the difference of two calls (but for the memory).

use core::fmt::Write;

/// The first line.
#[derive(Clone, Copy, Debug, Default)]
pub struct Machine {
    pub ms: u64,
    pub cpu: [u64; 3],
    pub memory: [u64; 2],
    pub net: [u64; 2],
    pub disk: [u64; 2],
    /// In tenths of a degree, 0: not known.
    pub heat: u64,
}

/// Text written in a buffer: what does not fit is an error.
struct Page<'a> {
    buf: &'a mut [u8],
    len: usize,
}

impl Write for Page<'_> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let to = self.buf.get_mut(self.len..self.len + s.len()).ok_or(core::fmt::Error)?;
        to.copy_from_slice(s.as_bytes());
        self.len += s.len();
        Ok(())
    }
}

/// Writes `m` and the programs (`(task, kind, ns, bytes, name)`): how many
/// bytes, or `None` if `buf` cannot hold them.
pub fn tell<'a>(buf: &mut [u8], m: &Machine, programs: impl Iterator<Item = (u32, char, u64, u64, &'a str)>) -> Option<usize> {
    let mut p = Page { buf, len: 0 };
    write!(p, "{}", m.ms).ok()?;
    for n in m.cpu.iter().chain(&m.memory).chain(&m.net).chain(&m.disk).chain([&m.heat]) {
        write!(p, "\t{n}").ok()?;
    }
    for (task, kind, ns, bytes, name) in programs {
        write!(p, "\n{task}\t{kind}\t{ns}\t{bytes}\t").ok()?;
        // A Linux program gives itself any name it likes.
        for c in name.chars() {
            p.write_char(if c.is_control() { ' ' } else { c }).ok()?;
        }
    }
    Some(p.len)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_each_whatever_the_names() {
        let m = Machine { ms: 5, cpu: [1, 2, 3], memory: [10, 4], net: [7, 8], disk: [9, 0], heat: 412 };
        let mut buf = [0; 64];
        let list = [(0, 'j', 1, 2, "jsh"), (12, 'l', 3, 4, "a\n9\tb")];
        let n = tell(&mut buf, &m, list.into_iter()).unwrap();
        assert_eq!(core::str::from_utf8(&buf[..n]).unwrap(), "5\t1\t2\t3\t10\t4\t7\t8\t9\t0\t412\n0\tj\t1\t2\tjsh\n12\tl\t3\t4\ta 9 b");
        assert_eq!(tell(&mut buf[..n - 1], &m, list.into_iter()), None);
    }
}
