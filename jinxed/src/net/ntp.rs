//! The time from the network: SNTP (RFC 4330), one question to one server
//! once there is an address, then one a day, and later and later (up to an
//! hour) while nothing answers. The server is in `/arcane/system/clock.txt`:
//!
//! ```text
//! clock 1
//! network on
//! server time.cloudflare.com 123
//! ```
//!
//! Nothing proves who answered. The random number in the question keeps out
//! those who do not see it, but someone on the way can still answer what
//! they like, and a clock moved back makes an expired certificate good
//! again: `shift` says how far an answer may move the clock.

use super::{wire, Error, Ip, Poll, Received, Stack};

pub const PATH: &str = "/arcane/system/clock.txt";
pub const FILE_MAX: usize = 128;
const SERVER: &str = "time.cloudflare.com";
const PORT: u16 = 123;
/// The longest server name.
const NAME_MAX: usize = 64;

const ANSWER_MS: u64 = 5000;
const FIRST_RETRY_MS: u64 = 15_000;
const LAST_RETRY_MS: u64 = 3_600_000;
const AGAIN_MS: u64 = 86_400_000;

/// A message: 48 bytes, with no extension or signature.
const LEN: usize = 48;
/// Where the time the question was sent comes back, and the server's time.
const ORIGIN: usize = 24;
const TRANSMIT: usize = 40;
/// Seconds from 1900 (NTP) to 1970.
const TO_1970: i64 = 2_208_988_800;

const DAY: i64 = 86_400;
/// When this jinxed was made (`tools/build.sh`), in seconds since 1970; built
/// without it, 2026-12-21.
const BUILT: i64 = match option_env!("ARCANE_BUILT") {
    Some(s) => match i64::from_str_radix(s, 10) {
        Ok(n) => n,
        Err(_) => panic!("ARCANE_BUILT is not a number of seconds"),
    },
    None => 1_797_811_200,
};

/// A jinxed does not live this long: someone lying on the network could make
/// every certificate look too old.
const AGE_MAX: i64 = 20 * 365 * DAY;

/// What to add to the PC's clock, at `pc`, for it to say `answer` (both in
/// seconds since 1970). None for an answer that is not believed: before
/// this jinxed was made, long after, or more than a day before the PC's clock (a PC's
/// clock in local time is less than a day ahead; one with a flat battery is
/// behind).
pub fn shift(answer: i64, pc: i64) -> Option<i64> {
    (answer >= BUILT && answer <= BUILT + AGE_MAX && answer >= pc - DAY).then_some(answer - pc)
}

/// What clock.txt says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Choice {
    pub on: bool,
    name: [u8; NAME_MAX],
    len: usize,
    port: u16,
}

impl Default for Choice {
    fn default() -> Self {
        Self::new()
    }
}

impl Choice {
    pub const fn new() -> Choice {
        let mut name = [0; NAME_MAX];
        name.split_at_mut(SERVER.len()).0.copy_from_slice(SERVER.as_bytes());
        Choice { on: true, name, len: SERVER.len(), port: PORT }
    }

    pub fn server(&self) -> &str {
        core::str::from_utf8(&self.name[..self.len]).unwrap_or(SERVER)
    }

    /// Reads the file; lines it does not know keep the defaults.
    pub fn parse(text: &[u8]) -> Choice {
        let mut c = Choice::new();
        let mut lines = core::str::from_utf8(text).unwrap_or("").lines();
        if lines.next().map(str::trim) != Some("clock 1") {
            return c;
        }
        for line in lines {
            let mut words = line.split_ascii_whitespace();
            match (words.next(), words.next()) {
                (Some("network"), Some(v)) => c.on = v != "off",
                (Some("server"), Some(v)) if v.len() <= NAME_MAX => {
                    c.name[..v.len()].copy_from_slice(v.as_bytes());
                    c.len = v.len();
                    c.port = words.next().and_then(|p| p.parse().ok()).filter(|&p| p != 0).unwrap_or(PORT);
                }
                _ => {}
            }
        }
        c
    }

    /// The file's text.
    pub fn write(&self, out: &mut impl core::fmt::Write) -> core::fmt::Result {
        let on = if self.on { "on" } else { "off" };
        write!(out, "clock 1\nnetwork {}\nserver {} {}\n", on, self.server(), self.port)
    }
}

/// The server's time (seconds since 1970) in `m`, an answer to the question
/// that held `sent`.
fn read(m: &[u8], sent: u64) -> Option<i64> {
    let first = *m.first()?;
    let stratum = *m.get(1)?;
    let origin = m.get(ORIGIN..ORIGIN + 8)?;
    // A server's answer (4), from a clock that is set (not "alarm", 3), and
    // that is not a refusal (stratum 0).
    if m.len() < LEN || first & 7 != 4 || first >> 6 == 3 || !(1..=15).contains(&stratum) || origin != sent.to_be_bytes() {
        return None;
    }
    let s = wire::be32(m, TRANSMIT)?;
    // The seconds start again in 2036: a small number is after that.
    let era = if s >> 31 == 0 { 1 << 32 } else { 0 };
    (s != 0).then_some(s as i64 + era - TO_1970)
}

#[derive(Clone, Copy)]
enum State {
    Idle,
    /// The server's name is being looked up, in this slot.
    Looking(u8),
    /// Asked `ip` from our port `lport`; `sent` is the question's number.
    Asked { ip: Ip, lport: u16, sent: u64, until: u64 },
}

pub struct Client {
    state: State,
    next_at: u64,
    /// The last wait after a failure; 0: none.
    wait: u64,
}

impl Default for Client {
    fn default() -> Self {
        Self::new()
    }
}

impl Client {
    pub const fn new() -> Client {
        Client { state: State::Idle, next_at: 0, wait: 0 }
    }

    /// Forgets the question going on; asks again at the next `step`.
    pub fn restart(&mut self, st: &mut Stack) {
        match self.state {
            State::Asked { lport, .. } => st.udp_close(lport),
            // Over by then: this gives its slot back.
            State::Looking(slot) => _ = st.lookup_poll(slot, u64::MAX),
            State::Idle => {}
        }
        *self = Client::new();
    }

    /// Asks `c`'s server when it is time to; called at every tick.
    pub fn step(&mut self, c: &Choice, st: &mut Stack, now: u64) {
        let next = match self.state {
            State::Idle if !c.on || now < self.next_at || st.config().is_none() => return,
            State::Idle => st.lookup(c.server(), now).map(State::Looking),
            State::Looking(slot) => match st.lookup_poll(slot, now) {
                Poll::Pending => return,
                Poll::Ready(ip) => ip.and_then(|ip| ask(st, ip, c.port, now)),
            },
            State::Asked { until, .. } if now < until => return,
            State::Asked { lport, .. } => {
                st.udp_close(lport);
                Err(Error::TimedOut)
            }
        };
        self.state = next.unwrap_or_else(|_| {
            self.wait = (self.wait * 2).clamp(FIRST_RETRY_MS, LAST_RETRY_MS);
            self.next_at = now.saturating_add(self.wait);
            State::Idle
        });
    }

    /// The time in datagram `r`, if it is the answer waited for. False: it
    /// is for someone else's port.
    pub fn answer(&mut self, c: &Choice, st: &mut Stack, r: &Received, data: &[u8], now: u64) -> (bool, Option<i64>) {
        let State::Asked { ip, lport, sent, .. } = self.state else { return (false, None) };
        if r.lport != lport {
            return (false, None);
        }
        let time = if (r.src, r.sport) == (ip, c.port) { read(data, sent) } else { None };
        if time.is_some() {
            st.udp_close(lport);
            *self = Client { state: State::Idle, next_at: now.saturating_add(AGAIN_MS), wait: 0 };
        }
        (true, time)
    }
}

/// Sends the question to `ip`:`port`: all zeros but the version (4), the
/// mode (3, a client) and, for the time it is sent, a random number: the
/// server gives it back, and it does not tell it our clock.
fn ask(st: &mut Stack, ip: Ip, port: u16, now: u64) -> Result<State, Error> {
    let sent = st.random();
    let mut m = [0u8; LEN];
    m[0] = 4 << 3 | 3;
    m[TRANSMIT..].copy_from_slice(&sent.to_be_bytes());
    let lport = st.udp_open(0)?;
    if let Err(e) = st.udp_send(lport, ip, port, &m, now) {
        st.udp_close(lport);
        return Err(e);
    }
    Ok(State::Asked { ip, lport, sent, until: now.saturating_add(ANSWER_MS) })
}
