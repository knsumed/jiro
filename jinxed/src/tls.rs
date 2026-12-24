//! A TLS 1.3 client (RFC 8446) with no I/O: bytes from TCP go in through
//! `input`, bytes for TCP come out of `output`, and plaintext goes through
//! `write` and `read`. Only TLS 1.3, with TLS_CHACHA20_POLY1305_SHA256 or
//! TLS_AES_128_GCM_SHA256, X25519, and server certificates checked by
//! `x509::verify` against the roots the caller gives. No resumption, no
//! 0-RTT, no client certificates; a HelloRetryRequest fails.
//!
//! Everything is fixed-size (about 98 KiB): one record of input, one
//! handshake message (32 KiB at most), one record of plaintext and two
//! records of output. Hostile input fails the connection, never panics.
//!
//! Initialising in place: every field is an integer, a byte array or a
//! `repr(u8)` enum whose zero is a variant, so all-zero memory is a valid
//! idle `Client`, which the kernel keeps in static memory and sets up with
//! `init_in_place`; `start` begins a connection (and may be called again for
//! another one).

mod handshake;
mod keys;

#[cfg(test)]
mod tests;

use crate::crypto::{ecdsa, rsa};
use crate::x509::{Key, SigAlg};
use handshake::{Conn, BAD_RECORD_MAC, DECODE_ERROR, INTERNAL_ERROR, NO_ALERT, RECORD_OVERFLOW, UNEXPECTED_MESSAGE};
use keys::Keys;

/// The most plaintext a record carries.
pub const RECORD: usize = 16384;

/// The Mozilla roots jinxed carries.
pub static ROOTS: &[u8] = include_bytes!("tls/roots.der");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// No chain of signatures from the server's certificate to a root.
    Untrusted,
    /// A certificate of the chain is not valid now.
    Expired,
    /// The certificate is for other names.
    WrongHost,
    /// Anything else: the handshake, a record or an alert went wrong.
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Handshake,
    Open,
    /// close_notify came or was sent (or `start` was never called).
    Closed,
    Failed(Error),
}

/// Where the handshake is: the message expected next.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Phase {
    /// Never started: the all-zero phase, made by zeroing.
    #[allow(dead_code)]
    Idle,
    ServerHello,
    Extensions,
    Certificate,
    Verify,
    Finished,
    Open,
    /// Closed before the handshake was over.
    Closed,
    Failed,
}

// Record content types.
const CHANGE_CIPHER_SPEC: u8 = 20;
const ALERT: u8 = 21;
const HANDSHAKE: u8 = 22;
const APPLICATION_DATA: u8 = 23;

/// The largest protected record: header, plaintext, inner type and padding
/// (at most 256 bytes in all past the plaintext).
const IN: usize = 5 + RECORD + 256;
/// The largest handshake message, header included.
const HS: usize = 32 * 1024;
/// A record of ours: header, plaintext, inner type, tag.
const SEALED: usize = 5 + RECORD + 1 + 16;
/// Output kept free by `write` for a KeyUpdate and an alert.
const RESERVE: usize = 64;
const OUT: usize = 2 * SEALED + RESERVE;

/// Records waiting for TCP.
struct Out {
    buf: [u8; OUT],
    len: usize,
}

impl Out {
    /// Queues an unprotected record (`version`: 0x0301 for the
    /// ClientHello, else 0x0303); false when it does not fit.
    fn plain(&mut self, typ: u8, content: &[u8], version: u16) -> bool {
        let n = content.len();
        let Some(rec) = self.buf.get_mut(self.len..self.len + 5 + n) else {
            return false;
        };
        rec[0] = typ;
        rec[1..3].copy_from_slice(&version.to_be_bytes());
        rec[3..5].copy_from_slice(&(n as u16).to_be_bytes());
        rec[5..].copy_from_slice(content);
        self.len += 5 + n;
        true
    }

    /// Queues a record protected by `keys` (or not, before they are set);
    /// false when it does not fit or the keys are used up.
    fn record(&mut self, keys: &mut Keys, typ: u8, content: &[u8]) -> bool {
        if !keys.active() {
            return self.plain(typ, content, 0x0303);
        }
        let n = content.len();
        if n > RECORD {
            return false;
        }
        let Some(rec) = self.buf.get_mut(self.len..self.len + 5 + n + 17) else {
            return false;
        };
        rec[0] = APPLICATION_DATA;
        rec[1..3].copy_from_slice(&[3, 3]);
        rec[3..5].copy_from_slice(&((n + 17) as u16).to_be_bytes());
        rec[5..5 + n].copy_from_slice(content);
        rec[5 + n] = typ;
        let (head, body) = rec.split_at_mut(5);
        let (text, tag) = body.split_at_mut(n + 1);
        match keys.seal(head, text) {
            Some(t) => tag.copy_from_slice(&t),
            None => return false,
        }
        self.len += 5 + n + 17;
        true
    }
}

pub struct Client {
    c: Conn,
    out: Out,
    /// The handshake message being put together.
    hs: [u8; HS],
    hs_len: usize,
    /// Bytes from TCP: `inb[in_at..in_len]` are not processed yet.
    inb: [u8; IN],
    in_at: usize,
    in_len: usize,
    /// Application data for `read`: `plain[plain_at..plain_end]`.
    plain: [u8; RECORD],
    plain_at: usize,
    plain_end: usize,
}

impl Client {
    /// Zeroes the memory at `at`, which makes it an idle Client.
    ///
    /// # Safety
    /// `at` must be valid for writes of a `Client`.
    pub unsafe fn init_in_place(at: *mut Client) {
        at.write_bytes(0, 1);
    }

    /// Starts a handshake: ClientHello queued. `random`: 64 bytes from the
    /// CPU (32 client random, 32 X25519 secret; the legacy_session_id is
    /// made from them too). `now`: Unix seconds (UTC) for the certificate
    /// dates.
    pub fn start(&mut self, host: &str, random: &[u8; 64], now: i64) {
        // SAFETY: all-zero bytes are a valid Client (see the module comment).
        unsafe { Client::init_in_place(self) };
        self.c.start(&mut self.out, host, random, now);
    }

    pub fn state(&self) -> State {
        let c = &self.c;
        match c.phase {
            Phase::Failed => State::Failed(match c.error {
                0 => Error::Untrusted,
                1 => Error::Expired,
                2 => Error::WrongHost,
                _ => Error::Failed,
            }),
            Phase::Idle | Phase::Closed => State::Closed,
            Phase::Open if c.peer_closed || c.self_closed => State::Closed,
            Phase::Open => State::Open,
            _ => State::Handshake,
        }
    }

    /// True when input is dropped: nothing more is wanted from the server.
    fn deaf(&self) -> bool {
        matches!(self.c.phase, Phase::Idle | Phase::Closed | Phase::Failed) || self.c.peer_closed
    }

    /// How many bytes `input` can take now; the caller never gives more.
    pub fn room(&self) -> usize {
        if self.deaf() {
            return IN;
        }
        IN - (self.in_len - self.in_at)
    }

    /// Bytes from TCP; returns how many were taken (all of them when
    /// `tcp.len() <= room()`). Processes every complete record. `roots`:
    /// DER certificates the chain may end at; used when the server's
    /// Certificate arrives (no reference kept).
    pub fn input(&mut self, tcp: &[u8], roots: &[&[u8]]) -> usize {
        if self.deaf() {
            return tcp.len();
        }
        if self.in_at > 0 {
            self.inb.copy_within(self.in_at..self.in_len, 0);
            self.in_len -= self.in_at;
            self.in_at = 0;
        }
        let n = tcp.len().min(IN - self.in_len);
        self.inb[self.in_len..self.in_len + n].copy_from_slice(&tcp[..n]);
        self.in_len += n;
        self.process(roots);
        n
    }

    /// Bytes waiting for TCP.
    pub fn output(&self) -> &[u8] {
        &self.out.buf[..self.out.len]
    }

    /// The first `n` bytes of `output` went out.
    pub fn sent(&mut self, n: usize) {
        let n = n.min(self.out.len);
        self.out.buf.copy_within(n..self.out.len, 0);
        self.out.len -= n;
        self.c.flush(&mut self.out);
    }

    /// Encrypts as much of `plain` as fits in the output; Ok(0) when it is
    /// full. Err when the connection is not open.
    pub fn write(&mut self, plain: &[u8]) -> Result<usize, Error> {
        match self.state() {
            State::Open => {}
            State::Failed(e) => return Err(e),
            _ => return Err(Error::Failed),
        }
        self.c.flush(&mut self.out);
        if self.c.update_pending {
            return Ok(0);
        }
        let mut done = 0;
        while done < plain.len() {
            // A KeyUpdate may have gone into the reserve: then nothing is free.
            let free = (OUT - RESERVE).saturating_sub(self.out.len).saturating_sub(5 + 17);
            if free == 0 {
                break;
            }
            let n = (plain.len() - done).min(RECORD).min(free);
            if !self.out.record(&mut self.c.write, APPLICATION_DATA, &plain[done..done + n]) {
                self.c.fail(&mut self.out, Error::Failed, NO_ALERT);
                return Err(Error::Failed);
            }
            done += n;
        }
        Ok(done)
    }

    /// Plaintext from the server; Ok(0): nothing now (`state` says Closed
    /// at the end).
    pub fn read(&mut self, buf: &mut [u8]) -> Result<usize, Error> {
        if let State::Failed(e) = self.state() {
            return Err(e);
        }
        let n = buf.len().min(self.plain_end - self.plain_at);
        buf[..n].copy_from_slice(&self.plain[self.plain_at..self.plain_at + n]);
        self.plain_at += n;
        if self.plain_at == self.plain_end {
            self.plain_at = 0;
            self.plain_end = 0;
            // Records that waited for room.
            if !self.deaf() {
                self.process(&[]);
            }
        }
        if n == 0 {
            if let State::Failed(e) = self.state() {
                return Err(e);
            }
        }
        Ok(n)
    }

    /// Queues close_notify; nothing more can be written.
    pub fn close(&mut self) {
        let c = &mut self.c;
        if matches!(c.phase, Phase::Idle | Phase::Closed | Phase::Failed) || c.self_closed {
            return;
        }
        c.self_closed = true;
        c.flush(&mut self.out);
        if c.phase < Phase::Open {
            c.phase = Phase::Closed;
        }
    }

    /// Ends the connection.
    fn fail(&mut self, err: Error, alert: u8) {
        self.c.fail(&mut self.out, err, alert);
    }

    /// Processes the complete records in the input, as long as there is
    /// room for their plaintext.
    fn process(&mut self, roots: &[&[u8]]) {
        loop {
            if self.deaf() {
                self.in_at = self.in_len;
                break;
            }
            let rec = &self.inb[self.in_at..self.in_len];
            if rec.len() < 5 {
                break;
            }
            let typ = rec[0];
            let len = u16::from_be_bytes([rec[3], rec[4]]) as usize;
            let protected = self.c.read.active();
            if !(CHANGE_CIPHER_SPEC..=APPLICATION_DATA).contains(&typ) {
                return self.fail(Error::Failed, UNEXPECTED_MESSAGE);
            }
            if len > if protected { RECORD + 256 } else { RECORD } {
                return self.fail(Error::Failed, RECORD_OVERFLOW);
            }
            if rec.len() < 5 + len {
                break;
            }
            // Its plaintext could be application data: wait for `read`.
            if protected && self.plain_end > 0 {
                break;
            }
            let at = self.in_at;
            self.in_at += 5 + len;
            self.record(typ, at, len, roots);
        }
        self.c.flush(&mut self.out);
    }

    /// One record: `inb[at..at + 5]` its header, `len` bytes after it.
    fn record(&mut self, typ: u8, at: usize, len: usize, roots: &[&[u8]]) {
        let body = at + 5..at + 5 + len;
        // A handshake message left unfinished: only its rest may come next.
        if self.hs_len > 0 && typ != HANDSHAKE && typ != APPLICATION_DATA {
            return self.fail(Error::Failed, UNEXPECTED_MESSAGE);
        }
        if typ == CHANGE_CIPHER_SPEC {
            // Dropped before the server's Finished (RFC 8446 section 5).
            if self.inb[body] != [1] || self.c.phase >= Phase::Open {
                self.fail(Error::Failed, UNEXPECTED_MESSAGE);
            }
            return;
        }
        if !self.c.read.active() {
            return match typ {
                HANDSHAKE if len > 0 => self.handshake(body.start, body.end, roots),
                ALERT => self.alert(body.start, body.end),
                _ => self.fail(Error::Failed, UNEXPECTED_MESSAGE),
            };
        }
        if typ != APPLICATION_DATA {
            return self.fail(Error::Failed, UNEXPECTED_MESSAGE);
        }
        if len < 17 {
            return self.fail(Error::Failed, BAD_RECORD_MAC);
        }
        let (head, rest) = self.inb[at..].split_at_mut(5);
        let (text, rest) = rest.split_at_mut(len - 16);
        let mut tag = [0u8; 16];
        tag.copy_from_slice(&rest[..16]);
        if !self.c.read.open(head, text, &tag) {
            return self.fail(Error::Failed, BAD_RECORD_MAC);
        }
        // The inner type is the last byte that is not zero.
        let Some(end) = text.iter().rposition(|&b| b != 0) else {
            return self.fail(Error::Failed, UNEXPECTED_MESSAGE);
        };
        if end > RECORD {
            return self.fail(Error::Failed, RECORD_OVERFLOW);
        }
        let (start, inner) = (at + 5, text[end]);
        if self.hs_len > 0 && inner != HANDSHAKE {
            return self.fail(Error::Failed, UNEXPECTED_MESSAGE);
        }
        match inner {
            HANDSHAKE if end > 0 => self.handshake(start, start + end, roots),
            ALERT => self.alert(start, start + end),
            APPLICATION_DATA if self.c.phase == Phase::Open => {
                self.plain[..end].copy_from_slice(&self.inb[start..start + end]);
                self.plain_at = 0;
                self.plain_end = end;
            }
            _ => self.fail(Error::Failed, UNEXPECTED_MESSAGE),
        }
    }

    /// An alert in `inb[from..to]`: close_notify closes, anything else
    /// (or close_notify before the handshake is over) fails.
    fn alert(&mut self, from: usize, to: usize) {
        match self.inb[from..to] {
            [_, handshake::CLOSE_NOTIFY] if self.c.phase == Phase::Open => self.c.peer_closed = true,
            [_, _] => self.fail(Error::Failed, NO_ALERT),
            _ => self.fail(Error::Failed, DECODE_ERROR),
        }
    }

    /// Handshake bytes in `inb[from..to]`: put together into messages, each
    /// handled when complete.
    fn handshake(&mut self, mut from: usize, to: usize, roots: &[&[u8]]) {
        while from < to {
            // The 4-byte header first, then the body it announces.
            let want = if self.hs_len < 4 { 4 } else { self.hs_need() };
            let n = (want - self.hs_len).min(to - from);
            self.hs[self.hs_len..self.hs_len + n].copy_from_slice(&self.inb[from..from + n]);
            self.hs_len += n;
            from += n;
            if self.hs_len < 4 {
                continue;
            }
            let need = self.hs_need();
            if need > HS {
                return self.fail(Error::Failed, INTERNAL_ERROR);
            }
            if self.hs_len == need {
                self.hs_len = 0;
                self.c.message(&mut self.out, &self.hs[..need], from == to, roots);
                if self.c.failed() {
                    return;
                }
            }
        }
    }

    /// The length of the handshake message whose header is in `hs`.
    fn hs_need(&self) -> usize {
        4 + u32::from_be_bytes([0, self.hs[1], self.hs[2], self.hs[3]]) as usize
    }
}

/// The signature check for `x509::verify` and CertificateVerify: RSA
/// PKCS#1, RSA-PSS, ECDSA.
pub fn check(key: &Key, alg: SigAlg, signed: &[u8], sig: &[u8]) -> bool {
    let mut d = [0u8; 64];
    match (*key, alg) {
        (Key::Rsa { n, e }, SigAlg::RsaPkcs1(h)) => {
            let l = h.digest(signed, &mut d);
            rsa::verify_pkcs1(n, e, h, &d[..l], sig)
        }
        (Key::Rsa { n, e }, SigAlg::RsaPss(h)) => {
            let l = h.digest(signed, &mut d);
            rsa::verify_pss(n, e, h, &d[..l], sig)
        }
        (Key::Ec { curve, point }, SigAlg::Ecdsa(h)) => {
            let l = h.digest(signed, &mut d);
            ecdsa::verify(curve, point, &d[..l], sig)
        }
        _ => false,
    }
}
