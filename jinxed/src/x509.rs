//! X.509 certificates for TLS: reading them (DER, PEM), building a chain
//! from the server's certificate to a root, and checking the host name.
//! Signatures are checked by a function the caller gives, so this module
//! does not depend on the crypto code. Nothing is allocated, hostile input
//! gives None or an error (never a panic), and the chain search is bounded.
//!
//! What is understood: signatures sha256/384/512WithRSAEncryption, RSASSA-PSS
//! (MGF1 with the same hash, salt as long as the hash) and
//! ecdsa-with-SHA256/384/512; RSA keys and EC keys on P-256 and P-384;
//! the extensions basicConstraints, keyUsage and subjectAltName. A
//! certificate with anything else that matters (another algorithm, an
//! unknown critical extension) does not parse.

pub mod der;
pub mod pem;

#[cfg(test)]
mod tests;

pub use crate::crypto::{ecdsa::Curve, Hash};
use der::Reader;

/// A public key, as slices of the certificate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key<'a> {
    /// Modulus and exponent, big-endian, without a sign byte.
    Rsa { n: &'a [u8], e: &'a [u8] },
    /// An uncompressed point: 04, X, Y.
    Ec { curve: Curve, point: &'a [u8] },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SigAlg {
    RsaPkcs1(Hash),
    /// MGF1 with the same hash, salt as long as the hash.
    RsaPss(Hash),
    Ecdsa(Hash),
}

/// A certificate, as slices of its DER.
#[derive(Clone, Copy, Debug)]
pub struct Cert<'a> {
    /// The signed bytes: the whole TBSCertificate.
    pub tbs: &'a [u8],
    pub sig_alg: SigAlg,
    /// The signature: RSA bytes, or the DER ECDSA-Sig-Value.
    pub sig: &'a [u8],
    /// Whole DER Names, compared as bytes.
    pub issuer: &'a [u8],
    pub subject: &'a [u8],
    /// Seconds since 1970 UTC.
    pub not_before: i64,
    pub not_after: i64,
    pub key: Key<'a>,
    pub ca: bool,
    pub path_len: Option<u8>,
    /// None: no keyUsage extension.
    pub key_cert_sign: Option<bool>,
    /// The contents of the subjectAltName GeneralNames, or empty.
    pub san: &'a [u8],
    /// False if an extendedKeyUsage leaves out serverAuth (and
    /// anyExtendedKeyUsage): a certificate for mail or for clients only.
    pub server_auth: bool,
    /// It has nameConstraints, which jinxed does not check: such a CA is
    /// never used.
    pub name_constraints: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CertError {
    /// No chain to a root with good signatures.
    Untrusted,
    /// Chains exist, but each has a certificate out of its dates.
    Expired,
    /// A good chain, for another name.
    WrongHost,
    /// The server's certificate does not parse.
    Bad,
}

/// Checks a signature: the issuer's key, the algorithm, the signed bytes
/// and the signature.
pub type Check<'f> = &'f dyn Fn(&Key, SigAlg, &[u8], &[u8]) -> bool;

// Object identifiers, as their DER contents.
const RSA_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0b];
const RSA_SHA384: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0c];
const RSA_SHA512: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0d];
const RSA_PSS: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0a];
const MGF1: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x08];
const RSA_KEY: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];
const ECDSA_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02];
const ECDSA_SHA384: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x03];
const ECDSA_SHA512: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x04];
const EC_KEY: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
const P256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
const P384: &[u8] = &[0x2b, 0x81, 0x04, 0x00, 0x22];
const SHA256: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01];
const SHA384: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x02];
const SHA512: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x03];
const BASIC_CONSTRAINTS: &[u8] = &[0x55, 0x1d, 0x13];
const KEY_USAGE: &[u8] = &[0x55, 0x1d, 0x0f];
const SUBJECT_ALT_NAME: &[u8] = &[0x55, 0x1d, 0x11];
const NAME_CONSTRAINTS: &[u8] = &[0x55, 0x1d, 0x1e];
const EXTENDED_KEY_USAGE: &[u8] = &[0x55, 0x1d, 0x25];
const SERVER_AUTH: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01];
const ANY_KEY_USAGE: &[u8] = &[0x55, 0x1d, 0x25, 0x00];

const SEQUENCE: u8 = 0x30;
const INTEGER: u8 = 0x02;
const BIT_STRING: u8 = 0x03;
const OCTET_STRING: u8 = 0x04;
const NULL: u8 = 0x05;
const OID: u8 = 0x06;
const BOOLEAN: u8 = 0x01;
const UTC_TIME: u8 = 0x17;
const GENERALIZED_TIME: u8 = 0x18;
/// subjectAltName entries: dNSName [2] and iPAddress [7].
const DNS_NAME: u8 = 0x82;
const IP_ADDRESS: u8 = 0x87;

/// More extensions than this: not a certificate we read.
const MAX_EXTENSIONS: usize = 32;
/// Certificates in a chain, leaf and root included.
const MAX_PATH: usize = 6;
/// Signature checks one `verify` may make.
const BUDGET: u32 = 64;

impl<'a> Cert<'a> {
    /// A version 3 certificate, alone in `der`.
    pub fn parse(der: &'a [u8]) -> Option<Cert<'a>> {
        parse_any(der, false)
    }
}

/// A certificate; `root` also accepts version 1 (no extensions), which only
/// roots may be.
fn parse_any(der: &[u8], root: bool) -> Option<Cert<'_>> {
    let mut r = Reader::new(der::one(der, SEQUENCE)?);
    let (tag, body, tbs) = r.read()?;
    let outer_alg = r.get(SEQUENCE)?;
    let sig = der::bits(r.get(BIT_STRING)?)?;
    if tag != SEQUENCE || !r.is_empty() {
        return None;
    }

    let mut t = Reader::new(body);
    let v3 = match t.optional(0xa0) {
        Some(v) => match der::one(v, INTEGER)? {
            [0] => false,
            [2] => true,
            _ => return None,
        },
        None => false,
    };
    if !v3 && !root {
        return None;
    }
    t.get(INTEGER)?; // serial number
    let alg = t.get(SEQUENCE)?;
    if alg != outer_alg {
        return None;
    }
    // A root's own signature is never checked (it is trusted as it is), so
    // one signed with an algorithm we refuse (SHA-1) still anchors chains.
    let sig_alg = match sig_alg(alg) {
        Some(a) => a,
        None if root => SigAlg::RsaPkcs1(Hash::Sha256),
        None => return None,
    };
    let issuer = whole(&mut t, SEQUENCE)?;
    let mut validity = Reader::new(t.get(SEQUENCE)?);
    let not_before = time(validity.read()?)?;
    let not_after = time(validity.read()?)?;
    if !validity.is_empty() {
        return None;
    }
    let subject = whole(&mut t, SEQUENCE)?;
    let key = key(t.get(SEQUENCE)?)?;
    // issuerUniqueID and subjectUniqueID: not used.
    t.optional(0x81);
    t.optional(0x82);
    let mut c = Cert {
        tbs,
        sig_alg,
        sig,
        issuer,
        subject,
        not_before,
        not_after,
        key,
        ca: false,
        path_len: None,
        key_cert_sign: None,
        san: &[],
        server_auth: true,
        name_constraints: false,
    };
    if t.peek() == Some(0xa3) {
        if !v3 {
            return None;
        }
        extensions(der::one(t.get(0xa3)?, SEQUENCE)?, &mut c)?;
    }
    t.is_empty().then_some(c)
}

/// The next element's whole encoding, if it has this tag.
fn whole<'a>(r: &mut Reader<'a>, tag: u8) -> Option<&'a [u8]> {
    match r.read()? {
        (t, _, all) if t == tag => Some(all),
        _ => None,
    }
}

fn hash_len(h: Hash) -> usize {
    match h {
        Hash::Sha256 => 32,
        Hash::Sha384 => 48,
        Hash::Sha512 => 64,
    }
}

/// Parameters that must be NULL or absent.
fn null_or_absent(mut r: Reader) -> Option<()> {
    if !r.is_empty() && (!r.get(NULL)?.is_empty() || !r.is_empty()) {
        return None;
    }
    Some(())
}

/// An AlgorithmIdentifier's contents naming a signature algorithm.
fn sig_alg(alg: &[u8]) -> Option<SigAlg> {
    let mut r = Reader::new(alg);
    let id = r.get(OID)?;
    let pkcs1 = |h| null_or_absent(r).map(|_| SigAlg::RsaPkcs1(h));
    let ecdsa = |h| r.is_empty().then_some(SigAlg::Ecdsa(h));
    match id {
        RSA_SHA256 => pkcs1(Hash::Sha256),
        RSA_SHA384 => pkcs1(Hash::Sha384),
        RSA_SHA512 => pkcs1(Hash::Sha512),
        ECDSA_SHA256 => ecdsa(Hash::Sha256),
        ECDSA_SHA384 => ecdsa(Hash::Sha384),
        ECDSA_SHA512 => ecdsa(Hash::Sha512),
        RSA_PSS => {
            let h = pss(r.get(SEQUENCE)?)?;
            r.is_empty().then_some(SigAlg::RsaPss(h))
        }
        _ => None,
    }
}

/// A hash AlgorithmIdentifier's contents.
fn hash(alg: &[u8]) -> Option<Hash> {
    let mut r = Reader::new(alg);
    let h = match r.get(OID)? {
        SHA256 => Hash::Sha256,
        SHA384 => Hash::Sha384,
        SHA512 => Hash::Sha512,
        _ => return None,
    };
    null_or_absent(r).map(|_| h)
}

/// RSASSA-PSS-params: a hash we know, MGF1 with the same hash, a salt as
/// long as the hash, the usual trailer. The defaults (SHA-1) are refused.
fn pss(params: &[u8]) -> Option<Hash> {
    let mut r = Reader::new(params);
    let h = hash(der::one(r.get(0xa0)?, SEQUENCE)?)?;
    let mut mgf = Reader::new(der::one(r.get(0xa1)?, SEQUENCE)?);
    if mgf.get(OID)? != MGF1 || hash(mgf.get(SEQUENCE)?)? != h || !mgf.is_empty() {
        return None;
    }
    let salt = der::uint(der::one(r.get(0xa2)?, INTEGER)?)?;
    if salt != [hash_len(h) as u8] {
        return None;
    }
    if let Some(t) = r.optional(0xa3) {
        if der::one(t, INTEGER)? != [1] {
            return None;
        }
    }
    r.is_empty().then_some(h)
}

/// A SubjectPublicKeyInfo's contents.
fn key(spki: &[u8]) -> Option<Key<'_>> {
    let mut r = Reader::new(spki);
    let mut alg = Reader::new(r.get(SEQUENCE)?);
    let bits = der::bits(r.get(BIT_STRING)?)?;
    if !r.is_empty() {
        return None;
    }
    match alg.get(OID)? {
        RSA_KEY => {
            if !alg.get(NULL)?.is_empty() || !alg.is_empty() {
                return None;
            }
            let mut k = Reader::new(der::one(bits, SEQUENCE)?);
            let n = der::uint(k.get(INTEGER)?)?;
            let e = der::uint(k.get(INTEGER)?)?;
            k.is_empty().then_some(Key::Rsa { n, e })
        }
        EC_KEY => {
            let (curve, len) = match alg.get(OID)? {
                P256 => (Curve::P256, 65),
                P384 => (Curve::P384, 97),
                _ => return None,
            };
            (alg.is_empty() && bits.len() == len && bits[0] == 4).then_some(Key::Ec { curve, point: bits })
        }
        _ => None,
    }
}

/// Extensions: basicConstraints, keyUsage and subjectAltName are read into
/// `c`; others are skipped unless critical. Each may appear once.
fn extensions<'a>(list: &'a [u8], c: &mut Cert<'a>) -> Option<()> {
    let mut r = Reader::new(list);
    if r.is_empty() {
        return None;
    }
    let mut count = 0;
    while !r.is_empty() {
        count += 1;
        if count > MAX_EXTENSIONS {
            return None;
        }
        let mut x = Reader::new(r.get(SEQUENCE)?);
        let id = x.get(OID)?;
        let critical = match x.optional(BOOLEAN) {
            Some(b) => der::boolean(b)?,
            None => false,
        };
        let value = x.get(OCTET_STRING)?;
        if !x.is_empty() {
            return None;
        }
        let mut later = r;
        while !later.is_empty() {
            if Reader::new(later.get(SEQUENCE)?).get(OID)? == id {
                return None;
            }
        }
        match id {
            BASIC_CONSTRAINTS => {
                let mut b = Reader::new(der::one(value, SEQUENCE)?);
                if let Some(ca) = b.optional(BOOLEAN) {
                    c.ca = der::boolean(ca)?;
                }
                if let Some(n) = b.optional(INTEGER) {
                    let n = der::uint(n)?;
                    c.path_len = Some(if n.len() > 1 { 255 } else { n[0] });
                }
                if !b.is_empty() {
                    return None;
                }
            }
            KEY_USAGE => {
                let bits = der::one(value, BIT_STRING)?;
                let (&unused, bytes) = bits.split_first()?;
                if unused > 7 || (bytes.is_empty() && unused != 0) {
                    return None;
                }
                // keyCertSign is bit 5, counting from the top bit.
                c.key_cert_sign = Some(bytes.first().is_some_and(|b| b & 0x04 != 0));
            }
            SUBJECT_ALT_NAME => c.san = der::one(value, SEQUENCE)?,
            EXTENDED_KEY_USAGE => {
                let mut uses = Reader::new(der::one(value, SEQUENCE)?);
                if uses.is_empty() {
                    return None;
                }
                c.server_auth = false;
                while !uses.is_empty() {
                    let u = uses.get(OID)?;
                    c.server_auth |= u == SERVER_AUTH || u == ANY_KEY_USAGE;
                }
            }
            NAME_CONSTRAINTS => c.name_constraints = true,
            _ if critical => return None,
            _ => {}
        }
    }
    Some(())
}

/// A UTCTime (YYMMDDHHMMSSZ, 1950-2049) or GeneralizedTime
/// (YYYYMMDDHHMMSSZ), in seconds since 1970.
fn time((tag, b, _): (u8, &[u8], &[u8])) -> Option<i64> {
    let digits = |i: usize, n: usize| -> Option<i64> {
        b.get(i..i + n)?.iter().try_fold(0i64, |v, &d| d.is_ascii_digit().then(|| v * 10 + (d - b'0') as i64))
    };
    let (year, at) = match (tag, b.len()) {
        (UTC_TIME, 13) => {
            let y = digits(0, 2)?;
            (if y >= 50 { 1900 + y } else { 2000 + y }, 2)
        }
        (GENERALIZED_TIME, 15) => (digits(0, 4)?, 4),
        _ => return None,
    };
    let (month, day) = (digits(at, 2)?, digits(at + 2, 2)?);
    let (hour, min, sec) = (digits(at + 4, 2)?, digits(at + 6, 2)?, digits(at + 8, 2)?);
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days_in_month = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => return None,
    };
    if b[at + 10] != b'Z' || day < 1 || day > days_in_month || hour > 23 || min > 59 || sec > 59 {
        return None;
    }
    Some(days_from_civil(year, month, day) * 86400 + hour * 3600 + min * 60 + sec)
}

/// Days from 1970-01-01 to a date of the proleptic Gregorian calendar.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// True if the leaf's subjectAltName names `host`: a dNSName (ASCII case
/// ignored; `*.` as the whole left-most label stands for one label, and
/// needs two labels after it), or for a dotted-quad host an iPAddress.
/// The common name is not looked at.
pub fn names_host(leaf: &Cert, host: &str) -> bool {
    let h = host.as_bytes();
    let h = h.strip_suffix(b".").unwrap_or(h);
    if h.is_empty() || h.contains(&b'*') {
        return false;
    }
    let ip = dotted_quad(h);
    let mut r = Reader::new(leaf.san);
    while let Some((tag, v, _)) = r.read() {
        let found = match ip {
            Some(a) => tag == IP_ADDRESS && v == a,
            None => tag == DNS_NAME && dns_matches(v, h),
        };
        if found {
            return true;
        }
    }
    false
}

fn dotted_quad(h: &[u8]) -> Option<[u8; 4]> {
    let mut a = [0u8; 4];
    let mut parts = h.split(|&c| c == b'.');
    for x in a.iter_mut() {
        let p = parts.next()?;
        if p.is_empty() || p.len() > 3 || !p.iter().all(u8::is_ascii_digit) {
            return None;
        }
        let v = p.iter().fold(0u32, |v, &d| v * 10 + (d - b'0') as u32);
        *x = u8::try_from(v).ok()?;
    }
    parts.next().is_none().then_some(a)
}

fn dns_matches(pattern: &[u8], host: &[u8]) -> bool {
    if !pattern.contains(&b'*') {
        return pattern.eq_ignore_ascii_case(host);
    }
    let Some(rest) = pattern.strip_prefix(b"*.") else {
        return false;
    };
    // At least two labels after the wildcard, none empty, no other `*`.
    if rest.contains(&b'*') || !rest.contains(&b'.') || rest.split(|&c| c == b'.').any(|l| l.is_empty()) {
        return false;
    }
    match host.iter().position(|&c| c == b'.') {
        Some(dot) => dot > 0 && host[dot + 1..].eq_ignore_ascii_case(rest),
        None => false,
    }
}

/// True if `now` is within the certificate's dates.
fn in_date(c: &Cert, now: i64) -> bool {
    c.not_before <= now && now <= c.not_after
}

/// A certificate of the path being built: its place in `chain`, the next
/// issuer to try for it (roots first, then `chain`), and whether it and
/// everything below it are within their dates.
#[derive(Clone, Copy)]
struct Step {
    at: usize,
    next: usize,
    fresh: bool,
}

/// Checks the server's certificates. `chain`: DER certificates as the
/// server sent them, leaf first; the others in any order, extras ignored.
/// `roots`: DER certificates (ones that do not parse are skipped). A path
/// is built from the leaf to a root, at most 6 certificates, with at most
/// 64 signature checks in all. Every certificate but the root must be within
/// its dates at `now`; intermediates must be CAs allowed to sign
/// certificates, within their pathLen, with no nameConstraints (jinxed does
/// not check them) and an extendedKeyUsage, if any, that allows servers (as
/// the leaf's must). Errors, first that applies: Bad,
/// Untrusted, Expired, WrongHost.
pub fn verify(chain: &[&[u8]], roots: &[&[u8]], host: &str, now: i64, check: Check) -> Result<(), CertError> {
    let leaf = chain.first().and_then(|d| Cert::parse(d)).ok_or(CertError::Bad)?;
    if !leaf.server_auth {
        return Err(CertError::Untrusted);
    }
    // The root at the end of a path is not kept: 5 steps at most.
    let mut path = [Step { at: 0, next: 0, fresh: in_date(&leaf, now) }; MAX_PATH - 1];
    let mut depth = 0;
    let mut budget = BUDGET;
    let mut expired = false;
    let found = 'search: loop {
        let step = path[depth];
        let mut pushed = false;
        if let Some(cert) = Cert::parse(chain[step.at]) {
            let mut k = step.next;
            while k < roots.len() + chain.len() {
                let cand = k;
                k += 1;
                if let Some(root) = roots.get(cand) {
                    let Some(root) = parse_any(root, true) else { continue };
                    if root.subject != cert.issuer || root.name_constraints {
                        continue;
                    }
                    if budget == 0 {
                        break 'search false;
                    }
                    budget -= 1;
                    if check(&root.key, cert.sig_alg, cert.tbs, cert.sig) {
                        if step.fresh {
                            break 'search true;
                        }
                        expired = true;
                    }
                    continue;
                }
                // An intermediate at depth + 1 needs a root after it.
                let j = cand - roots.len();
                if depth + 3 > MAX_PATH || path[..=depth].iter().any(|s| s.at == j) {
                    continue;
                }
                let Some(c) = Cert::parse(chain[j]) else { continue };
                // `depth` intermediates are below it.
                let allowed = c.ca
                    && c.key_cert_sign != Some(false)
                    && c.path_len.is_none_or(|p| depth <= p as usize)
                    && c.server_auth
                    && !c.name_constraints;
                if c.subject != cert.issuer || !allowed {
                    continue;
                }
                if budget == 0 {
                    break 'search false;
                }
                budget -= 1;
                if check(&c.key, cert.sig_alg, cert.tbs, cert.sig) {
                    path[depth].next = k;
                    depth += 1;
                    path[depth] = Step { at: j, next: 0, fresh: step.fresh && in_date(&c, now) };
                    pushed = true;
                    break;
                }
            }
        }
        if !pushed {
            if depth == 0 {
                break false;
            }
            depth -= 1;
        }
    };
    if !found {
        return Err(if expired { CertError::Expired } else { CertError::Untrusted });
    }
    if !names_host(&leaf, host) {
        return Err(CertError::WrongHost);
    }
    Ok(())
}

/// Calls `f` with each DER certificate of `concat`, where they are one after
/// another (roots.der); stops at anything else.
pub fn each_cert<'a>(concat: &'a [u8], mut f: impl FnMut(&'a [u8])) {
    let mut r = Reader::new(concat);
    while let Some((SEQUENCE, _, cert)) = r.read() {
        f(cert);
    }
}
