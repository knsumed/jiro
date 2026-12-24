//! The files Linux programs read to find the network, made from what jinxed
//! knows: `/etc/resolv.conf` names the name servers DHCP gave and IPv6
//! routers advertise, and `/etc/hosts` says who localhost is. Each open
//! gets a fresh read-only copy in memory (a sealed memfd). Everything is
//! in `open`, so that it can move wherever Linux paths end up.

use jinxed::linux::abi::{EACCES, EMFILE, O_ACCMODE, O_CLOEXEC, O_RDONLY};
use jinxed::linux::fds::Fd;

use super::{memfd, Lx};
use crate::netdev::{self, IpText};

/// Opens `path` if it is one of those files (None: it is not).
pub fn open(lx: &mut Lx, path: &[u8], flags: u32) -> Option<Result<i64, i64>> {
    let mut text = Text { b: [0; 256], n: 0 };
    match path {
        b"/etc/resolv.conf" => {
            use core::fmt::Write;
            text.add(b"# made by jinxed from DHCP and router advertisements\n");
            if let Some(c) = netdev::config() {
                let _ = writeln!(text, "nameserver {}", IpText(c.dns));
            }
            // libc reads three.
            for a in netdev::stack_now().iter().flat_map(|(st, now)| st.servers6(*now)).take(2) {
                let _ = writeln!(text, "nameserver {}", a);
            }
            // No network yet: a server that answers nothing, quickly.
            if !text.b.windows(10).any(|w| w == b"nameserver") {
                text.add(b"nameserver 127.0.0.1\n");
            }
        }
        b"/etc/hosts" => text.add(b"127.0.0.1\tlocalhost arcane\n::1\tlocalhost ip6-localhost ip6-loopback\n"),
        _ => return None,
    }
    if flags & O_ACCMODE != O_RDONLY {
        return Some(Err(-EACCES));
    }
    let made = memfd::new(text.n as u64).map(|(id, gen)| {
        memfd::copy(id, gen, 0, &mut text.b[..text.n], true);
        let all = memfd::SEAL_SEAL | memfd::SEAL_SHRINK | memfd::SEAL_GROW | memfd::SEAL_WRITE;
        let _ = memfd::add_seals(id, gen, all, false);
        (id, gen)
    });
    Some(made.and_then(|(id, gen)| {
        lx.fds.open(Fd::Mem { id, gen, pos: 0, ro: true }, flags & O_CLOEXEC != 0).ok_or_else(|| {
            super::io::collect();
            -EMFILE
        })
    }))
}

struct Text {
    b: [u8; 256],
    n: usize,
}

impl Text {
    fn add(&mut self, s: &[u8]) {
        let n = s.len().min(self.b.len() - self.n);
        self.b[self.n..self.n + n].copy_from_slice(&s[..n]);
        self.n += n;
    }
}

impl core::fmt::Write for Text {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        self.add(s.as_bytes());
        Ok(())
    }
}
