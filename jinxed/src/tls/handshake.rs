//! The handshake: the ClientHello, then the server's messages one by one
//! (ServerHello, EncryptedExtensions, Certificate, CertificateVerify,
//! Finished), our Finished, and the messages that may come after
//! (NewSessionTicket, KeyUpdate).

use super::keys::{self, Keys, AES_128_GCM, CHACHA20_POLY1305};
use super::{Error, Out, Phase, ALERT, HANDSHAKE};
use crate::crypto::{ct_eq, ecdsa::Curve, x25519, Hash};
use crate::sha256::{hmac, Sha256};
use crate::x509::{self, CertError, Cert, Key, SigAlg};

// Handshake message types.
const CLIENT_HELLO: u8 = 1;
const SERVER_HELLO: u8 = 2;
const NEW_SESSION_TICKET: u8 = 4;
const ENCRYPTED_EXTENSIONS: u8 = 8;
const CERTIFICATE: u8 = 11;
const CERTIFICATE_VERIFY: u8 = 15;
const FINISHED: u8 = 20;
const KEY_UPDATE: u8 = 24;

// Alert descriptions.
pub const CLOSE_NOTIFY: u8 = 0;
pub const UNEXPECTED_MESSAGE: u8 = 10;
pub const BAD_RECORD_MAC: u8 = 20;
pub const RECORD_OVERFLOW: u8 = 22;
const HANDSHAKE_FAILURE: u8 = 40;
const BAD_CERTIFICATE: u8 = 42;
const CERTIFICATE_EXPIRED: u8 = 45;
const ILLEGAL_PARAMETER: u8 = 47;
const UNKNOWN_CA: u8 = 48;
pub const DECODE_ERROR: u8 = 50;
const DECRYPT_ERROR: u8 = 51;
const PROTOCOL_VERSION: u8 = 70;
pub const INTERNAL_ERROR: u8 = 80;
const MISSING_EXTENSION: u8 = 109;
const UNSUPPORTED_EXTENSION: u8 = 110;
/// No alert is sent (the peer's own alert ended the connection).
pub const NO_ALERT: u8 = 255;

// Extensions.
const SERVER_NAME: u16 = 0;
const SUPPORTED_GROUPS: u16 = 10;
const SIGNATURE_ALGORITHMS: u16 = 13;
const SUPPORTED_VERSIONS: u16 = 43;
const KEY_SHARE: u16 = 51;

const X25519: u16 = 0x001d;
const TLS13: u16 = 0x0304;

// Signature schemes.
const ECDSA_P256_SHA256: u16 = 0x0403;
const ECDSA_P384_SHA384: u16 = 0x0503;
const PSS_SHA256: u16 = 0x0804;
const PSS_SHA384: u16 = 0x0805;
const PSS_SHA512: u16 = 0x0806;
const PKCS1_SHA256: u16 = 0x0401;
const PKCS1_SHA384: u16 = 0x0501;
const PKCS1_SHA512: u16 = 0x0601;
/// Offered, most wanted first. The PKCS#1 ones are for certificates only.
const SCHEMES: [u16; 8] = [
    ECDSA_P256_SHA256,
    ECDSA_P384_SHA384,
    PSS_SHA256,
    PSS_SHA384,
    PSS_SHA512,
    PKCS1_SHA256,
    PKCS1_SHA384,
    PKCS1_SHA512,
];

/// The random of a HelloRetryRequest (SHA-256 of "HelloRetryRequest").
pub(super) const HELLO_RETRY: [u8; 32] = [
    0xcf, 0x21, 0xad, 0x74, 0xe5, 0x9a, 0x61, 0x11, 0xbe, 0x1d, 0x8c, 0x02, 0x1e, 0x65, 0xb8, 0x91, 0xc2, 0xa2, 0x11,
    0x16, 0x7a, 0xbb, 0x8c, 0x5e, 0x07, 0x9e, 0x09, 0xe2, 0xc8, 0xa8, 0x33, 0x9c,
];

/// Certificates of the server's list that are looked at.
const MAX_CERTS: usize = 8;
/// The longest host name (DNS).
pub const MAX_HOST: usize = 253;
/// The largest public key kept: an RSA 4096 modulus.
const MAX_KEY: usize = 512;

// The kinds of server keys (0: none yet).
pub(super) const KEY_RSA: u8 = 1;
pub(super) const KEY_P256: u8 = 2;
pub(super) const KEY_P384: u8 = 3;

/// The server's public key, copied out of its certificate.
struct Peer {
    /// 0 or a KEY_ constant.
    kind: u8,
    /// The RSA modulus or the EC point.
    n: [u8; MAX_KEY],
    n_len: usize,
    e: [u8; 4],
    e_len: usize,
}

/// The state of a connection, without its buffers. All-zero bytes are a
/// valid idle `Conn`.
pub(super) struct Conn {
    pub phase: Phase,
    /// The `Error` (as a number) when `phase` is Failed.
    pub error: u8,
    /// The server's close_notify came.
    pub peer_closed: bool,
    /// `close` was called; `close_sent`: its close_notify is queued.
    pub self_closed: bool,
    pub close_sent: bool,
    /// The server asked for a KeyUpdate that is not queued yet.
    pub update_pending: bool,
    suite: u16,
    host: [u8; MAX_HOST],
    host_len: usize,
    now: i64,
    /// Our X25519 secret, until the ServerHello.
    secret: [u8; 32],
    sid: [u8; 32],
    sid_len: usize,
    transcript: Sha256,
    hs_secret: [u8; 32],
    pub read: Keys,
    pub write: Keys,
    peer: Peer,
    /// Tests only: accept any certificate and CertificateVerify.
    #[cfg(test)]
    pub skip_auth: bool,
}

/// Reads TLS's big-endian integers and length-prefixed vectors.
struct Reader<'a> {
    b: &'a [u8],
}

impl<'a> Reader<'a> {
    fn new(b: &'a [u8]) -> Reader<'a> {
        Reader { b }
    }

    fn bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        if n > self.b.len() {
            return None;
        }
        let (a, rest) = self.b.split_at(n);
        self.b = rest;
        Some(a)
    }

    fn int(&mut self, n: usize) -> Option<usize> {
        Some(self.bytes(n)?.iter().fold(0, |v, &x| v << 8 | x as usize))
    }

    fn u8(&mut self) -> Option<u8> {
        Some(self.bytes(1)?[0])
    }

    fn u16(&mut self) -> Option<u16> {
        Some(self.int(2)? as u16)
    }

    /// A vector with an `n`-byte length.
    fn vec(&mut self, n: usize) -> Option<&'a [u8]> {
        let len = self.int(n)?;
        self.bytes(len)
    }

    fn is_empty(&self) -> bool {
        self.b.is_empty()
    }
}

/// Writes a message into a fixed buffer; too long is noticed by `ok`.
struct Writer<'a> {
    b: &'a mut [u8],
    n: usize,
    ok: bool,
}

impl<'a> Writer<'a> {
    fn put(&mut self, data: &[u8]) {
        match self.b.get_mut(self.n..self.n + data.len()) {
            Some(d) => {
                d.copy_from_slice(data);
                self.n += data.len();
            }
            None => self.ok = false,
        }
    }

    fn u16(&mut self, v: u16) {
        self.put(&v.to_be_bytes());
    }

    /// Writes an `n`-byte length later filled by `end`; returns its place.
    fn start(&mut self, n: usize) -> usize {
        let at = self.n;
        self.put(&[0; 3][..n]);
        at
    }

    fn end(&mut self, at: usize, n: usize) {
        let len = self.n.saturating_sub(at + n);
        if self.ok {
            self.b[at..at + n].copy_from_slice(&len.to_be_bytes()[8 - n..]);
        }
    }
}

/// True for a dotted IPv4 address (no SNI for those).
fn is_ipv4(h: &[u8]) -> bool {
    let mut parts = 0;
    for p in h.split(|&c| c == b'.') {
        parts += 1;
        if p.is_empty() || p.len() > 3 || !p.iter().all(u8::is_ascii_digit) {
            return false;
        }
    }
    parts == 4
}

impl Conn {
    pub fn failed(&self) -> bool {
        self.phase == Phase::Failed
    }

    /// Ends the connection with `err`; sends the alert `alert` (best
    /// effort) unless it is NO_ALERT. The keys are forgotten.
    pub fn fail(&mut self, out: &mut Out, err: Error, alert: u8) {
        if self.phase == Phase::Failed {
            return;
        }
        if alert != NO_ALERT && !self.close_sent {
            out.record(&mut self.write, ALERT, &[2, alert]);
        }
        self.phase = Phase::Failed;
        self.error = err as u8;
        self.forget();
    }

    fn forget(&mut self) {
        self.read.clear();
        self.write.clear();
        crate::crypto::wipe(&mut self.secret);
        crate::crypto::wipe(&mut self.hs_secret);
    }

    /// Queues the ClientHello. `random`: 32 bytes of client random, then
    /// our X25519 secret.
    pub fn start(&mut self, out: &mut Out, host: &str, random: &[u8; 64], now: i64) {
        let h = host.as_bytes();
        let h = h.strip_suffix(b".").unwrap_or(h);
        if h.len() > MAX_HOST {
            self.phase = Phase::ServerHello;
            return self.fail(out, Error::Failed, NO_ALERT);
        }
        self.host[..h.len()].copy_from_slice(h);
        self.host_len = h.len();
        self.now = now;
        self.secret.copy_from_slice(&random[32..]);
        // The session id only has to look random: made from the random
        // bytes, it tells nothing of them.
        self.sid = hmac(b"arcane tls session id", random);
        self.sid_len = 32;
        self.transcript = Sha256::new();
        self.phase = Phase::ServerHello;

        let mut buf = [0u8; 512];
        let mut w = Writer { b: &mut buf, n: 0, ok: true };
        w.put(&[CLIENT_HELLO]);
        let body = w.start(3);
        w.u16(0x0303);
        w.put(&random[..32]);
        w.put(&[32]);
        w.put(&self.sid);
        w.put(&[0, 4]);
        w.u16(CHACHA20_POLY1305);
        w.u16(AES_128_GCM);
        w.put(&[1, 0]);
        let exts = w.start(2);
        // Nor for an IPv6 address: no name has a colon.
        if !h.is_empty() && !is_ipv4(h) && !h.contains(&b':') {
            w.u16(SERVER_NAME);
            let e = w.start(2);
            let list = w.start(2);
            w.put(&[0]);
            let name = w.start(2);
            w.put(h);
            w.end(name, 2);
            w.end(list, 2);
            w.end(e, 2);
        }
        w.u16(SUPPORTED_GROUPS);
        w.put(&[0, 4, 0, 2]);
        w.u16(X25519);
        w.u16(SIGNATURE_ALGORITHMS);
        w.u16(2 + 2 * SCHEMES.len() as u16);
        w.u16(2 * SCHEMES.len() as u16);
        for s in SCHEMES {
            w.u16(s);
        }
        w.u16(KEY_SHARE);
        w.put(&[0, 38, 0, 36]);
        w.u16(X25519);
        w.put(&[0, 32]);
        w.put(&x25519::public(&self.secret));
        w.u16(SUPPORTED_VERSIONS);
        w.put(&[0, 3, 2]);
        w.u16(TLS13);
        w.end(exts, 2);
        w.end(body, 3);
        let (ok, n) = (w.ok, w.n);
        if !ok || !out.plain(HANDSHAKE, &buf[..n], 0x0301) {
            return self.fail(out, Error::Failed, NO_ALERT);
        }
        self.transcript.update(&buf[..n]);
    }

    /// Tests only: the transcript starts with `hello` (another client's
    /// ClientHello) instead of ours, and the session id is the one in it.
    #[cfg(test)]
    pub fn use_hello(&mut self, hello: &[u8]) {
        self.transcript = Sha256::new();
        self.transcript.update(hello);
        let len = hello[38] as usize;
        self.sid[..len].copy_from_slice(&hello[39..39 + len]);
        self.sid_len = len;
    }

    fn hash(&self) -> [u8; 32] {
        self.transcript.clone().finish()
    }

    /// One whole handshake message. `last`: nothing follows it in its
    /// record (needed where the keys change). `roots` check the
    /// server's certificates.
    pub fn message(&mut self, out: &mut Out, msg: &[u8], last: bool, roots: &[&[u8]]) {
        let body = &msg[4..];
        let r = match (self.phase, msg[0]) {
            (Phase::ServerHello, SERVER_HELLO) if last => self.server_hello(body),
            (Phase::Extensions, ENCRYPTED_EXTENSIONS) => extensions(body),
            (Phase::Certificate, CERTIFICATE) => self.certificate(body, roots),
            (Phase::Verify, CERTIFICATE_VERIFY) => self.verify(body),
            (Phase::Finished, FINISHED) if last => self.finished(body),
            (Phase::Open, NEW_SESSION_TICKET) => return,
            (Phase::Open, KEY_UPDATE) if last => return self.key_update(out, body),
            _ => Err((Error::Failed, UNEXPECTED_MESSAGE)),
        };
        if let Err((e, alert)) = r {
            return self.fail(out, e, alert);
        }
        self.transcript.update(msg);
        match self.phase {
            Phase::ServerHello => self.handshake_keys(),
            Phase::Extensions => self.phase = Phase::Certificate,
            Phase::Certificate => self.phase = Phase::Verify,
            Phase::Verify => self.phase = Phase::Finished,
            Phase::Finished => self.client_finished(out),
            _ => {}
        }
    }

    fn server_hello(&mut self, body: &[u8]) -> Result<(), (Error, u8)> {
        let bad = (Error::Failed, DECODE_ERROR);
        let mut r = Reader::new(body);
        if r.u16().ok_or(bad)? != 0x0303 {
            return Err((Error::Failed, PROTOCOL_VERSION));
        }
        if r.bytes(32).ok_or(bad)? == HELLO_RETRY {
            return Err((Error::Failed, HANDSHAKE_FAILURE));
        }
        let sid = r.vec(1).ok_or(bad)?;
        let suite = r.u16().ok_or(bad)?;
        let compression = r.u8().ok_or(bad)?;
        let exts = r.vec(2).ok_or(bad)?;
        if !r.is_empty() {
            return Err(bad);
        }
        if sid != &self.sid[..self.sid_len]
            || !(suite == AES_128_GCM || suite == CHACHA20_POLY1305)
            || compression != 0
        {
            return Err((Error::Failed, ILLEGAL_PARAMETER));
        }
        let mut version = false;
        let mut share = None;
        let mut r = Reader::new(exts);
        while !r.is_empty() {
            let typ = r.u16().ok_or(bad)?;
            let mut e = Reader::new(r.vec(2).ok_or(bad)?);
            match typ {
                SUPPORTED_VERSIONS if !version => {
                    if e.u16().ok_or(bad)? != TLS13 {
                        return Err((Error::Failed, ILLEGAL_PARAMETER));
                    }
                    version = true;
                }
                KEY_SHARE if share.is_none() => {
                    if e.u16().ok_or(bad)? != X25519 {
                        return Err((Error::Failed, ILLEGAL_PARAMETER));
                    }
                    let key = e.vec(2).ok_or(bad)?;
                    share = Some(<[u8; 32]>::try_from(key).map_err(|_| (Error::Failed, ILLEGAL_PARAMETER))?);
                }
                _ => return Err((Error::Failed, UNSUPPORTED_EXTENSION)),
            }
            if !e.is_empty() {
                return Err(bad);
            }
        }
        if !version {
            return Err((Error::Failed, PROTOCOL_VERSION));
        }
        let share = share.ok_or((Error::Failed, MISSING_EXTENSION))?;
        let mut shared = x25519::x25519(&self.secret, &share);
        crate::crypto::wipe(&mut self.secret);
        // A low-order point from the server gives all zeros.
        if ct_eq(&shared, &[0; 32]) {
            return Err((Error::Failed, ILLEGAL_PARAMETER));
        }
        self.hs_secret = keys::handshake_secret(&shared);
        crate::crypto::wipe(&mut shared);
        self.suite = suite;
        Ok(())
    }

    /// After the ServerHello: both directions take the handshake keys.
    fn handshake_keys(&mut self) {
        let h = self.hash();
        let mut c = keys::derive_secret(&self.hs_secret, b"c hs traffic", &h);
        let mut s = keys::derive_secret(&self.hs_secret, b"s hs traffic", &h);
        self.read.set(self.suite, &s);
        self.write.set(self.suite, &c);
        crate::crypto::wipe(&mut c);
        crate::crypto::wipe(&mut s);
        self.phase = Phase::Extensions;
    }

    fn certificate(&mut self, body: &[u8], roots: &[&[u8]]) -> Result<(), (Error, u8)> {
        let bad = (Error::Failed, DECODE_ERROR);
        let mut r = Reader::new(body);
        let context = r.vec(1).ok_or(bad)?;
        let mut list = Reader::new(r.vec(3).ok_or(bad)?);
        if !context.is_empty() || !r.is_empty() {
            return Err(bad);
        }
        let mut chain: [&[u8]; MAX_CERTS] = [&[]; MAX_CERTS];
        let mut n = 0;
        while !list.is_empty() {
            let cert = list.vec(3).ok_or(bad)?;
            list.vec(2).ok_or(bad)?;
            if cert.is_empty() {
                return Err(bad);
            }
            if n < MAX_CERTS {
                chain[n] = cert;
                n += 1;
            }
        }
        if n == 0 {
            return Err(bad);
        }
        #[cfg(test)]
        if self.skip_auth {
            return Ok(());
        }
        let host = core::str::from_utf8(&self.host[..self.host_len]).map_err(|_| bad)?;
        x509::verify(&chain[..n], roots, host, self.now, &super::check).map_err(|e| match e {
            CertError::Untrusted => (Error::Untrusted, UNKNOWN_CA),
            CertError::Expired => (Error::Expired, CERTIFICATE_EXPIRED),
            CertError::WrongHost => (Error::WrongHost, BAD_CERTIFICATE),
            CertError::Bad => (Error::Failed, BAD_CERTIFICATE),
        })?;
        let leaf = Cert::parse(chain[0]).ok_or((Error::Failed, BAD_CERTIFICATE))?;
        let p = &mut self.peer;
        let (kind, key, e) = match leaf.key {
            Key::Rsa { n, e } => (KEY_RSA, n, e),
            Key::Ec { curve: Curve::P256, point } => (KEY_P256, point, &[][..]),
            Key::Ec { curve: Curve::P384, point } => (KEY_P384, point, &[][..]),
        };
        let e = &e[e.iter().take_while(|&&b| b == 0).count()..];
        if key.len() > MAX_KEY || e.len() > p.e.len() {
            return Err((Error::Failed, BAD_CERTIFICATE));
        }
        p.kind = kind;
        p.n[..key.len()].copy_from_slice(key);
        p.n_len = key.len();
        p.e[..e.len()].copy_from_slice(e);
        p.e_len = e.len();
        Ok(())
    }

    fn verify(&mut self, body: &[u8]) -> Result<(), (Error, u8)> {
        let bad = (Error::Failed, DECODE_ERROR);
        let mut r = Reader::new(body);
        let scheme = r.u16().ok_or(bad)?;
        let sig = r.vec(2).ok_or(bad)?;
        if !r.is_empty() {
            return Err(bad);
        }
        let mut signed = [0x20u8; 64 + 34 + 32];
        signed[64..98].copy_from_slice(b"TLS 1.3, server CertificateVerify\0");
        signed[98..].copy_from_slice(&self.hash());
        #[cfg(test)]
        if self.skip_auth {
            return Ok(());
        }
        let p = &self.peer;
        let n = &p.n[..p.n_len];
        let alg = scheme_alg(scheme, p.kind).ok_or((Error::Failed, ILLEGAL_PARAMETER))?;
        let key = match p.kind {
            KEY_RSA => Key::Rsa { n, e: &p.e[..p.e_len] },
            KEY_P256 => Key::Ec { curve: Curve::P256, point: n },
            _ => Key::Ec { curve: Curve::P384, point: n },
        };
        if !super::check(&key, alg, &signed, sig) {
            return Err((Error::Failed, DECRYPT_ERROR));
        }
        Ok(())
    }

    fn finished(&mut self, body: &[u8]) -> Result<(), (Error, u8)> {
        let want = keys::finished(&self.read.secret, &self.hash());
        if !ct_eq(body, &want) {
            return Err((Error::Failed, DECRYPT_ERROR));
        }
        Ok(())
    }

    /// After the server's Finished: the application keys, and our Finished.
    fn client_finished(&mut self, out: &mut Out) {
        let h = self.hash();
        let mut master = keys::master_secret(&self.hs_secret);
        self.hs_secret.fill(0);
        let mut c = keys::derive_secret(&master, b"c ap traffic", &h);
        let mut s = keys::derive_secret(&master, b"s ap traffic", &h);
        crate::crypto::wipe(&mut master);
        self.read.set(self.suite, &s);
        crate::crypto::wipe(&mut s);
        let mut msg = [0u8; 36];
        msg[..4].copy_from_slice(&[FINISHED, 0, 0, 32]);
        msg[4..].copy_from_slice(&keys::finished(&self.write.secret, &h));
        // Middlebox compatibility (RFC 8446 D.4): a dummy ChangeCipherSpec
        // before our second flight, when we sent a session id.
        let ccs_ok = self.sid_len == 0 || out.plain(super::CHANGE_CIPHER_SPEC, &[1], 0x0303);
        if !ccs_ok || !out.record(&mut self.write, HANDSHAKE, &msg) {
            crate::crypto::wipe(&mut c);
            return self.fail(out, Error::Failed, INTERNAL_ERROR);
        }
        self.write.set(self.suite, &c);
        crate::crypto::wipe(&mut c);
        self.phase = Phase::Open;
    }

    fn key_update(&mut self, out: &mut Out, body: &[u8]) {
        match body {
            [0] => {}
            [1] => self.update_pending = true,
            _ => return self.fail(out, Error::Failed, DECODE_ERROR),
        }
        self.read.update();
        self.flush(out);
    }

    /// Queues what is waiting for room: our KeyUpdate, our close_notify.
    pub fn flush(&mut self, out: &mut Out) {
        if self.failed() || self.close_sent {
            return;
        }
        let update = [KEY_UPDATE, 0, 0, 1, 0];
        if self.update_pending && !self.self_closed && out.record(&mut self.write, HANDSHAKE, &update) {
            self.update_pending = false;
            self.write.update();
        }
        if self.self_closed && out.record(&mut self.write, ALERT, &[1, CLOSE_NOTIFY]) {
            self.close_sent = true;
        }
    }
}

/// The algorithm of a CertificateVerify signed with `scheme` by a key of
/// `kind`: RSA-PSS for RSA keys (never PKCS#1 here), ECDSA with the curve
/// the scheme names.
pub(super) fn scheme_alg(scheme: u16, kind: u8) -> Option<SigAlg> {
    Some(match (scheme, kind) {
        (ECDSA_P256_SHA256, KEY_P256) => SigAlg::Ecdsa(Hash::Sha256),
        (ECDSA_P384_SHA384, KEY_P384) => SigAlg::Ecdsa(Hash::Sha384),
        (PSS_SHA256, KEY_RSA) => SigAlg::RsaPss(Hash::Sha256),
        (PSS_SHA384, KEY_RSA) => SigAlg::RsaPss(Hash::Sha384),
        (PSS_SHA512, KEY_RSA) => SigAlg::RsaPss(Hash::Sha512),
        _ => return None,
    })
}

/// EncryptedExtensions: only checked to be well formed.
fn extensions(body: &[u8]) -> Result<(), (Error, u8)> {
    let bad = (Error::Failed, DECODE_ERROR);
    let mut r = Reader::new(body);
    let mut exts = Reader::new(r.vec(2).ok_or(bad)?);
    if !r.is_empty() {
        return Err(bad);
    }
    while !exts.is_empty() {
        exts.u16().ok_or(bad)?;
        exts.vec(2).ok_or(bad)?;
    }
    Ok(())
}
