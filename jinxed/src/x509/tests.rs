use super::der::Reader;
use super::*;
use std::cell::Cell;

macro_rules! fixture {
    ($name:literal) => {
        include_bytes!(concat!("testdata/", $name, ".der")) as &[u8]
    };
}

const ROOT: &[u8] = fixture!("root");
const INTER: &[u8] = fixture!("inter");
const TWIN: &[u8] = fixture!("inter-twin");
const OLD: &[u8] = fixture!("inter-old");
const LEAF: &[u8] = fixture!("leaf");
const EXPIRED: &[u8] = fixture!("expired");
const WRONGNAME: &[u8] = fixture!("wrongname");
const NOTCA: &[u8] = fixture!("notca");
const NOTCA_LEAF: &[u8] = fixture!("notca-leaf");
const PL0: &[u8] = fixture!("pl0");
const PL0_BELOW: &[u8] = fixture!("pl0-below");
const PL0_LEAF: &[u8] = fixture!("pl0-leaf");
const CRITICAL: &[u8] = fixture!("critical");
const PSS: &[u8] = fixture!("pss");
const P384: &[u8] = fixture!("p384");
const LOOP_A: &[u8] = fixture!("loop-a");
const LOOP_B: &[u8] = fixture!("loop-b");
const LOOP_LEAF: &[u8] = fixture!("loop-leaf");
const V1ROOT: &[u8] = fixture!("v1root");
const V1LEAF: &[u8] = fixture!("v1leaf");
const V1CHILD: &[u8] = fixture!("v1child");
const ROOT_PEM: &[u8] = include_bytes!("testdata/root.pem");
const ROOTS: &[u8] = include_bytes!("../tls/roots.der");

const Y2025: i64 = 1_735_689_600;
const Y2045: i64 = 2_366_841_600;
const Y2055: i64 = 2_682_374_400;
/// 2026-12-17 00:00 UTC.
const NOW: i64 = 1_797_465_600;
const JUNE_2020: i64 = 1_590_969_600;
const Y2035: i64 = 2_051_222_400;

fn yes(_: &Key, _: SigAlg, _: &[u8], _: &[u8]) -> bool {
    true
}

fn no(_: &Key, _: SigAlg, _: &[u8], _: &[u8]) -> bool {
    false
}

/// A check that tells the truth for the fixtures: `pairs` says which
/// certificate signed which.
fn truthful<'a>(pairs: &'a [(&'a [u8], &'a [u8])]) -> impl Fn(&Key, SigAlg, &[u8], &[u8]) -> bool + 'a {
    move |key, _, tbs, _| {
        pairs.iter().any(|(cert, issuer)| {
            Cert::parse(cert).unwrap().tbs == tbs && parse_any(issuer, true).unwrap().key == *key
        })
    }
}

const SIGNED: &[(&[u8], &[u8])] = &[
    (LEAF, INTER),
    (INTER, ROOT),
    (TWIN, ROOT),
    (OLD, ROOT),
    (EXPIRED, INTER),
    (WRONGNAME, INTER),
    (PSS, ROOT),
    (P384, INTER),
];

fn v(chain: &[&[u8]], roots: &[&[u8]], host: &str, now: i64) -> Result<(), CertError> {
    verify(chain, roots, host, now, &yes)
}

// ---- parsing the fixtures ----

#[test]
fn parses_the_root() {
    let c = Cert::parse(ROOT).unwrap();
    assert_eq!(c.sig_alg, SigAlg::RsaPkcs1(Hash::Sha256));
    assert_eq!(c.issuer, c.subject);
    assert_eq!((c.not_before, c.not_after), (Y2025, Y2055));
    match c.key {
        Key::Rsa { n, e } => {
            assert_eq!(n.len(), 256);
            assert!(n[0] & 0x80 != 0);
            assert_eq!(e, &[1, 0, 1]);
        }
        _ => panic!("not rsa"),
    }
    assert!(c.ca);
    assert_eq!(c.path_len, None);
    assert_eq!(c.key_cert_sign, Some(true));
    assert!(c.san.is_empty());
    assert_eq!(c.sig.len(), 256);
    // tbs is the whole TBSCertificate, inside the certificate.
    assert_eq!(c.tbs[0], 0x30);
    assert!(ROOT.windows(c.tbs.len()).any(|w| w == c.tbs));
}

#[test]
fn parses_the_intermediate_and_leaf() {
    let root = Cert::parse(ROOT).unwrap();
    let i = Cert::parse(INTER).unwrap();
    assert_eq!(i.issuer, root.subject);
    assert_eq!(i.sig_alg, SigAlg::RsaPkcs1(Hash::Sha256));
    match i.key {
        Key::Ec { curve, point } => {
            assert_eq!(curve, Curve::P256);
            assert_eq!(point.len(), 65);
            assert_eq!(point[0], 4);
        }
        _ => panic!("not ec"),
    }
    assert!(i.ca);
    assert_eq!(i.key_cert_sign, Some(true));
    assert_eq!((i.not_before, i.not_after), (Y2025, Y2045));

    let l = Cert::parse(LEAF).unwrap();
    assert_eq!(l.issuer, i.subject);
    assert_eq!(l.sig_alg, SigAlg::Ecdsa(Hash::Sha256));
    assert!(!l.ca);
    assert_eq!(l.key_cert_sign, Some(false));
    assert!(!l.san.is_empty());
    // An ECDSA signature is a DER SEQUENCE of two INTEGERs.
    assert_eq!(l.sig[0], 0x30);
}

#[test]
fn parses_pss_p384_and_path_len() {
    let p = Cert::parse(PSS).unwrap();
    assert_eq!(p.sig_alg, SigAlg::RsaPss(Hash::Sha256));
    assert!(matches!(p.key, Key::Rsa { .. }));
    let p = Cert::parse(P384).unwrap();
    assert_eq!(p.sig_alg, SigAlg::Ecdsa(Hash::Sha384));
    match p.key {
        Key::Ec { curve, point } => assert_eq!((curve, point.len()), (Curve::P384, 97)),
        _ => panic!("not ec"),
    }
    assert_eq!(Cert::parse(PL0).unwrap().path_len, Some(0));
    assert!(!Cert::parse(NOTCA).unwrap().ca);
}

#[test]
fn refuses_unknown_critical_and_version_1() {
    assert!(Cert::parse(CRITICAL).is_none());
    assert!(Cert::parse(V1ROOT).is_none());
    assert!(Cert::parse(V1LEAF).is_none());
    // As a root, version 1 is fine.
    let r = parse_any(V1ROOT, true).unwrap();
    assert!(!r.ca);
    assert_eq!(r.key_cert_sign, None);
    assert!(Cert::parse(V1CHILD).is_some());
}

// ---- chains ----

#[test]
fn good_chain() {
    let chain: &[&[u8]] = &[LEAF, INTER];
    assert_eq!(v(chain, &[ROOT], "test.arcane", NOW), Ok(()));
    assert_eq!(v(chain, &[ROOT], "TEST.Arcane.", NOW), Ok(()));
    assert_eq!(v(chain, &[ROOT], "a.wild.arcane", NOW), Ok(()));
    assert_eq!(v(chain, &[ROOT], "10.0.2.2", NOW), Ok(()));
    assert_eq!(v(chain, &[ROOT], "other.arcane", NOW), Err(CertError::WrongHost));
    assert_eq!(v(chain, &[ROOT], "wild.arcane", NOW), Err(CertError::WrongHost));
    assert_eq!(v(chain, &[ROOT], "10.0.2.3", NOW), Err(CertError::WrongHost));
    // Among other roots.
    assert_eq!(v(chain, &[V1ROOT, TWIN, ROOT], "test.arcane", NOW), Ok(()));
    // The real check, made truthful.
    assert_eq!(verify(chain, &[ROOT], "test.arcane", NOW, &truthful(SIGNED)), Ok(()));
    assert_eq!(verify(chain, &[ROOT], "test.arcane", NOW, &no), Err(CertError::Untrusted));
}

#[test]
fn chain_order_and_extras() {
    assert_eq!(v(&[LEAF, WRONGNAME, ROOT, INTER, PL0], &[ROOT], "test.arcane", NOW), Ok(()));
    // Intermediate missing.
    assert_eq!(v(&[LEAF], &[ROOT], "test.arcane", NOW), Err(CertError::Untrusted));
    assert_eq!(v(&[LEAF, INTER], &[], "test.arcane", NOW), Err(CertError::Untrusted));
    // An intermediate trusted as a root: its dates are not checked.
    assert_eq!(v(&[LEAF], &[INTER], "test.arcane", NOW), Ok(()));
    // A twin with the right name and the wrong key, first: the search goes on.
    let t = truthful(SIGNED);
    assert_eq!(verify(&[LEAF, TWIN, INTER], &[ROOT], "test.arcane", NOW, &t), Ok(()));
    assert_eq!(verify(&[LEAF, TWIN], &[ROOT], "test.arcane", NOW, &t), Err(CertError::Untrusted));
    assert_eq!(v(&[LEAF, TWIN], &[ROOT], "test.arcane", NOW), Ok(()));
}

#[test]
fn dates() {
    let chain: &[&[u8]] = &[LEAF, INTER];
    assert_eq!(v(chain, &[ROOT], "test.arcane", Y2025), Ok(()));
    assert_eq!(v(chain, &[ROOT], "test.arcane", Y2045), Ok(()));
    assert_eq!(v(chain, &[ROOT], "test.arcane", Y2025 - 1), Err(CertError::Expired));
    assert_eq!(v(chain, &[ROOT], "test.arcane", Y2045 + 1), Err(CertError::Expired));
    assert_eq!(v(&[EXPIRED, INTER], &[ROOT], "test.arcane", NOW), Err(CertError::Expired));
    // Expired comes before the wrong name.
    assert_eq!(v(&[EXPIRED, INTER], &[ROOT], "other.arcane", NOW), Err(CertError::Expired));
    // In 2020 the leaf is good but the intermediate is not yet valid.
    assert_eq!(v(&[EXPIRED, INTER], &[ROOT], "test.arcane", JUNE_2020), Err(CertError::Expired));
    // An old intermediate (same name, same key) and a good one: one good path is enough.
    assert_eq!(v(&[EXPIRED, OLD], &[ROOT], "test.arcane", JUNE_2020), Ok(()));
    assert_eq!(v(&[LEAF, OLD], &[ROOT], "test.arcane", NOW), Err(CertError::Expired));
    assert_eq!(v(&[LEAF, OLD, INTER], &[ROOT], "test.arcane", NOW), Ok(()));
    let t = truthful(SIGNED);
    assert_eq!(verify(&[LEAF, OLD, INTER], &[ROOT], "test.arcane", NOW, &t), Ok(()));
    // Roots' dates are not checked: v1root ends in 2030, v1child in 2045.
    assert_eq!(v(&[V1CHILD], &[V1ROOT], "test.arcane", Y2035), Ok(()));
    assert_eq!(v(&[LEAF, INTER], &[ROOT], "test.arcane", Y2055 + 1), Err(CertError::Expired));
}

#[test]
fn ca_rules() {
    assert_eq!(v(&[NOTCA_LEAF, NOTCA], &[ROOT], "test.arcane", NOW), Err(CertError::Untrusted));
    // pathLen 0 with an intermediate below it.
    assert_eq!(v(&[PL0_LEAF, PL0_BELOW, PL0], &[ROOT], "test.arcane", NOW), Err(CertError::Untrusted));
    // pathLen 0 right above the leaf is fine (pl0-below as a leaf has no names).
    assert_eq!(v(&[PL0_BELOW, PL0], &[ROOT], "test.arcane", NOW), Err(CertError::WrongHost));
    // A not-CA certificate trusted as a root is a trust anchor all the same.
    assert_eq!(v(&[NOTCA_LEAF], &[NOTCA], "test.arcane", NOW), Ok(()));
}

#[test]
fn version_1() {
    assert_eq!(v(&[V1LEAF], &[V1ROOT], "test.arcane", NOW), Err(CertError::Bad));
    assert_eq!(v(&[V1CHILD], &[V1ROOT], "test.arcane", NOW), Ok(()));
    // A version 1 intermediate is not used.
    assert_eq!(v(&[V1CHILD, V1ROOT], &[ROOT], "test.arcane", NOW), Err(CertError::Untrusted));
}

#[test]
fn pss_and_p384() {
    let seen = Cell::new(None);
    let rec = |k: &Key, a: SigAlg, _: &[u8], _: &[u8]| {
        if matches!(k, Key::Rsa { .. }) {
            seen.set(Some(a));
        }
        true
    };
    assert_eq!(verify(&[PSS], &[ROOT], "test.arcane", NOW, &rec), Ok(()));
    assert_eq!(seen.get(), Some(SigAlg::RsaPss(Hash::Sha256)));
    assert_eq!(verify(&[P384, INTER], &[ROOT], "test.arcane", NOW, &truthful(SIGNED)), Ok(()));
}

#[test]
fn error_order() {
    assert_eq!(v(&[], &[ROOT], "test.arcane", NOW), Err(CertError::Bad));
    assert_eq!(v(&[b"\x30\x00"], &[ROOT], "test.arcane", NOW), Err(CertError::Bad));
    assert_eq!(v(&[CRITICAL, INTER], &[ROOT], "test.arcane", NOW), Err(CertError::Bad));
    // Untrusted before expired and wrong name.
    assert_eq!(v(&[EXPIRED], &[ROOT], "other.arcane", NOW), Err(CertError::Untrusted));
    assert_eq!(v(&[WRONGNAME, INTER], &[], "test.arcane", NOW), Err(CertError::Untrusted));
    assert_eq!(v(&[WRONGNAME, INTER], &[ROOT], "test.arcane", NOW), Err(CertError::WrongHost));
    assert_eq!(v(&[WRONGNAME, INTER], &[ROOT], "other.arcane", NOW), Ok(()));
    // Garbage among the intermediates and the roots is skipped.
    let junk: &[u8] = b"\x30\x03\x02\x01\x00";
    assert_eq!(v(&[LEAF, junk, &LEAF[..100], INTER], &[junk, ROOT], "test.arcane", NOW), Ok(()));
}

type CheckFn = dyn Fn(&Key, SigAlg, &[u8], &[u8]) -> bool;

fn counting<'a>(n: &'a Cell<usize>, inner: &'a CheckFn) -> impl Fn(&Key, SigAlg, &[u8], &[u8]) -> bool + 'a {
    move |k, a, t, s| {
        n.set(n.get() + 1);
        inner(k, a, t, s)
    }
}

#[test]
fn loops_and_long_chains_are_bounded() {
    let n = Cell::new(0);
    let c = counting(&n, &yes);
    // A signed by B signed by A, and no root.
    assert_eq!(verify(&[LOOP_LEAF, LOOP_A, LOOP_B], &[ROOT], "test.arcane", NOW, &c), Err(CertError::Untrusted));
    assert!(n.get() <= 64, "{} checks", n.get());
    assert_eq!(verify(&[LOOP_LEAF, LOOP_A, LOOP_B], &[LOOP_B], "test.arcane", NOW, &c), Ok(()));

    // Many copies of the loop: every name matches, the budget ends it.
    let mut many: Vec<&[u8]> = vec![LOOP_LEAF];
    for _ in 0..25 {
        many.push(LOOP_A);
        many.push(LOOP_B);
    }
    n.set(0);
    assert_eq!(verify(&many, &[ROOT], "test.arcane", NOW, &c), Err(CertError::Untrusted));
    assert!(n.get() <= 64, "{} checks", n.get());

    // 50 twins before the right intermediate: found within the budget.
    let t = truthful(SIGNED);
    let tc = counting(&n, &t);
    let mut twins: Vec<&[u8]> = vec![LEAF];
    twins.extend(std::iter::repeat_n(TWIN, 49));
    twins.push(INTER);
    n.set(0);
    assert_eq!(verify(&twins, &[ROOT], "test.arcane", NOW, &tc), Ok(()));
    // 70 twins: the budget runs out first.
    let mut twins: Vec<&[u8]> = vec![LEAF];
    twins.extend(std::iter::repeat_n(TWIN, 70));
    twins.push(INTER);
    n.set(0);
    assert_eq!(verify(&twins, &[ROOT], "test.arcane", NOW, &tc), Err(CertError::Untrusted));
    assert_eq!(n.get(), 64);
    // 50 copies of the intermediate and no root: bounded.
    let mut inters: Vec<&[u8]> = vec![LEAF];
    inters.extend(std::iter::repeat_n(INTER, 50));
    n.set(0);
    assert_eq!(verify(&inters, &[], "test.arcane", NOW, &c), Err(CertError::Untrusted));
    assert!(n.get() <= 64);
}

#[test]
fn at_most_six_certificates() {
    // c0 by n1, n1 by n2, ...: made-up CAs, each named n<i> and issued by n<i+1>.
    let ca = || Some(vec![ext(BASIC, Some(0xff), &seq(&[&tlv(0x01, &[0xff])]))]);
    let certs: Vec<Vec<u8>> = (0..8)
        .map(|i| {
            let mut m = made();
            m.issuer = name(&format!("n{}", i + 1));
            m.subject = name(&format!("n{i}"));
            m.exts = if i == 0 { Some(vec![ext(SAN, None, &seq(&[&tlv(0x82, b"a.arcane")]))]) } else { ca() };
            build(&m)
        })
        .collect();
    let c: Vec<&[u8]> = certs.iter().map(|c| &c[..]).collect();
    // Leaf, 4 intermediates, root: 6.
    assert_eq!(v(&c[..5], &[c[5]], "a.arcane", NOW), Ok(()));
    // In any order.
    assert_eq!(v(&[c[0], c[4], c[2], c[3], c[1]], &[c[5]], "a.arcane", NOW), Ok(()));
    // Leaf, 5 intermediates, root: 7.
    assert_eq!(v(&c[..6], &[c[6]], "a.arcane", NOW), Err(CertError::Untrusted));
    // A shorter way is found though.
    assert_eq!(v(&c[..6], &[c[6], c[3]], "a.arcane", NOW), Ok(()));
}

#[test]
fn key_usage_of_intermediates() {
    // c0 by n1, n1 (a CA with this keyUsage) by the root n2.
    let chain = |ku: Option<&[u8]>| {
        let mut exts = vec![ext(BASIC, Some(0xff), &seq(&[&tlv(0x01, &[0xff])]))];
        if let Some(bits) = ku {
            exts.push(ext(KEY_USAGE, Some(0xff), &tlv(0x03, bits)));
        }
        let mut m = made();
        m.issuer = name("n1");
        m.subject = name("n0");
        let leaf = build(&m);
        m.issuer = name("n2");
        m.subject = name("n1");
        m.exts = Some(exts);
        let inter = build(&m);
        m.issuer = name("n2");
        m.subject = name("n2");
        m.exts = None;
        m.version = None;
        let root = build(&m);
        v(&[&leaf, &inter], &[&root], "made.arcane", NOW)
    };
    assert_eq!(chain(None), Ok(()));
    assert_eq!(chain(Some(&[1, 0x06])), Ok(()));
    assert_eq!(chain(Some(&[7, 0x80])), Err(CertError::Untrusted));
}

// ---- names ----

fn with_san(entries: &[(u8, &[u8])]) -> Vec<u8> {
    let mut s = Vec::new();
    for (tag, v) in entries {
        s.extend(tlv(*tag, v));
    }
    s
}

fn names(san: &[u8], host: &str) -> bool {
    let mut c = Cert::parse(LEAF).unwrap();
    c.san = san;
    names_host(&c, host)
}

#[test]
fn host_names() {
    let table: &[(&str, &str, bool)] = &[
        ("example.com", "example.com", true),
        ("Example.COM", "eXample.com", true),
        ("example.com", "example.com.", true),
        ("example.com", "example.com..", false),
        ("example.com", "", false),
        ("example.com", ".", false),
        ("example.com", "www.example.com", false),
        ("*.example.com", "a.example.com", true),
        ("*.example.com", "A.Example.Com", true),
        ("*.example.com", "a.example.com.", true),
        ("*.example.com", "example.com", false),
        ("*.example.com", ".example.com", false),
        ("*.example.com", "a.b.example.com", false),
        ("*.example.com", "a.example.org", false),
        ("*.com", "a.com", false),
        ("*.com", "com", false),
        ("*", "a", false),
        ("*.", "a.", false),
        ("a*.example.com", "ab.example.com", false),
        ("a*.example.com", "a*.example.com", false),
        ("*a.example.com", "ba.example.com", false),
        ("*.*.x.com", "a.b.x.com", false),
        ("*.a.*.com", "b.a.c.com", false),
        ("w.*.example.com", "w.a.example.com", false),
        ("*.example.com", "*.example.com", false),
        ("10.0.2.2", "10.0.2.2", false),
        ("", "", false),
        ("example.com.", "example.com", false),
    ];
    for (pattern, host, want) in table {
        let san = with_san(&[(0x82, pattern.as_bytes())]);
        assert_eq!(names(&san, host), *want, "{pattern} vs {host}");
    }
}

#[test]
fn host_addresses() {
    let san = with_san(&[(0x82, b"a.arcane"), (0x87, &[10, 0, 2, 2]), (0x87, &[0; 16])]);
    assert!(names(&san, "10.0.2.2"));
    assert!(names(&san, "10.0.2.2."));
    assert!(!names(&san, "10.0.2.3"));
    assert!(!names(&san, "0.0.0.0"));
    assert!(names(&san, "a.arcane"));
    // Not dotted quads: compared as names.
    assert!(!names(&san, "10.0.2"));
    assert!(!names(&san, "10.0.2.256"));
    let san = with_san(&[(0x82, b"10.0.2.2")]);
    assert!(!names(&san, "10.0.2.2"));
    // An IPv6 address, however it is written; IPv4's is not its mapped one.
    let san = with_san(&[(0x87, &[0x20, 1, 0xd, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]), (0x87, &[127, 0, 0, 1])]);
    assert!(names(&san, "2001:db8::1") && names(&san, "2001:DB8:0::0:1"));
    assert!(!names(&san, "2001:db8::2") && !names(&san, "[2001:db8::1]") && !names(&san, "::1"));
    // Other kinds of names are skipped; a broken list ends the search.
    let san = with_san(&[(0x81, b"me@a.arcane"), (0xa4, b"\x30\x00"), (0x82, b"a.arcane")]);
    assert!(names(&san, "a.arcane"));
    assert!(!names(&[0x82, 0x09, b'a'], "a"));
    assert!(!names(&[], "a.arcane"));
}

// ---- PEM ----

fn base64(d: &[u8]) -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::new();
    for c in d.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                s.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

fn pem_of(der: &[u8], eol: &str) -> String {
    let b = base64(der);
    let mut s = String::from("-----BEGIN CERTIFICATE-----") + eol;
    for line in b.as_bytes().chunks(64) {
        s += std::str::from_utf8(line).unwrap();
        s += eol;
    }
    s + "-----END CERTIFICATE-----" + eol
}

fn all_pem(pem: &[u8]) -> Vec<Vec<u8>> {
    let mut out = vec![0u8; 8192];
    let mut v = Vec::new();
    let mut at = 0;
    while let Some((used, n)) = pem::next(&pem[at..], &mut out) {
        assert!(used > 0 && at + used <= pem.len());
        at += used;
        v.push(out[..n].to_vec());
    }
    v
}

#[test]
fn pem_blocks() {
    assert_eq!(all_pem(ROOT_PEM), vec![ROOT.to_vec()]);
    let mut out = [0u8; 4096];
    let (used, n) = pem::next(ROOT_PEM, &mut out).unwrap();
    assert_eq!(&out[..n], ROOT);
    assert!(ROOT_PEM[..used].ends_with(b"-----END CERTIFICATE-----"));

    let bundle = format!(
        "# a comment\n{}\n-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n{}trailing words",
        pem_of(LEAF, "\r\n"),
        pem_of(INTER, "\n")
    );
    assert_eq!(all_pem(bundle.as_bytes()), vec![LEAF.to_vec(), INTER.to_vec()]);
    // Spaces and tabs inside, one long line.
    let b = base64(PSS);
    let odd = format!("-----BEGIN CERTIFICATE-----\n {} \t{}\n-----END CERTIFICATE-----", &b[..10], &b[10..]);
    assert_eq!(all_pem(odd.as_bytes()), vec![PSS.to_vec()]);
}

#[test]
fn pem_rejects() {
    let good = pem_of(LEAF, "\n");
    let mut out = [0u8; 4096];
    // A bad character: that block is skipped, the next one is read.
    for bad in ["!", "-", "é", "\0", "=A", "A=A="] {
        let broken = good.replacen("\nM", &format!("\n{bad}M"), 1);
        assert!(pem::next(broken.as_bytes(), &mut out).is_none(), "{bad:?}");
        let two = broken.clone() + &pem_of(INTER, "\n");
        assert_eq!(all_pem(two.as_bytes()), vec![INTER.to_vec()], "{bad:?}");
    }
    // Missing END, missing padding, a too-small buffer, nothing at all.
    assert!(pem::next(good.replace("-----END CERTIFICATE-----", "").as_bytes(), &mut out).is_none());
    let unpadded = pem_of(&LEAF[..LEAF.len() - 1], "\n").replace('=', "");
    assert!(pem::next(unpadded.as_bytes(), &mut out).is_none());
    assert!(pem::next(good.as_bytes(), &mut out[..LEAF.len() - 1]).is_none());
    assert!(pem::next(good.as_bytes(), &mut out[..LEAF.len()]).is_some());
    assert!(pem::next(b"", &mut out).is_none());
    assert!(pem::next(b"-----BEGIN CERTIFICATE-----\n-----END CERTIFICATE-----\n", &mut out).is_none());
    // Base64 of something that is not a certificate.
    assert!(pem::next(b"-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n", &mut out).is_none());
}

// ---- the root store ----

#[test]
fn mozilla_roots() {
    let mut n = 0;
    let mut parsed = 0;
    let mut all: Vec<&[u8]> = Vec::new();
    each_cert(ROOTS, |c| {
        n += 1;
        if parse_any(c, true).is_some() {
            parsed += 1;
        }
        all.push(c);
    });
    println!("roots.der: {n} certificates, {parsed} parse");
    assert_eq!(n, 117);
    assert_eq!(all.iter().map(|c| c.len()).sum::<usize>(), ROOTS.len());
    // All but the one with a P-521 key.
    assert_eq!(parsed, 116);
    // Our chain with all of them plus ours.
    all.push(ROOT);
    assert_eq!(v(&[LEAF, INTER], &all, "test.arcane", NOW), Ok(()));
    assert_eq!(v(&[LEAF, INTER], &all[..117], "test.arcane", NOW), Err(CertError::Untrusted));
}

#[test]
fn each_cert_stops_at_junk() {
    let mut v = Vec::new();
    let mut buf = ROOT.to_vec();
    buf.extend_from_slice(INTER);
    buf.extend_from_slice(&[0x30, 0x85, 1, 2, 3, 4, 5]);
    buf.extend_from_slice(LEAF);
    each_cert(&buf, |c| v.push(c.to_vec()));
    assert_eq!(v, vec![ROOT.to_vec(), INTER.to_vec()]);
    let mut k = 0;
    each_cert(&[], |_| k += 1);
    each_cert(&[0x02, 0x01, 0x00], |_| k += 1);
    assert_eq!(k, 0);
}

// ---- DER ----

#[test]
fn der_reader() {
    let mut r = Reader::new(&[0x02, 0x01, 0x05, 0x04, 0x00]);
    assert_eq!(r.get(0x02), Some(&[5u8][..]));
    assert_eq!(r.get(0x04), Some(&[][..]));
    assert!(r.is_empty());
    assert_eq!(r.get(0x04), None);
    // Long forms, minimal.
    let mut long = vec![0x04, 0x81, 0x80];
    long.extend([7u8; 128]);
    assert_eq!(Reader::new(&long).get(0x04).map(|b| b.len()), Some(128));
    let mut long = vec![0x04, 0x82, 0x01, 0x00];
    long.extend([7u8; 256]);
    assert_eq!(Reader::new(&long).get(0x04).map(|b| b.len()), Some(256));
    for bad in [
        &[0x04, 0x81, 0x05, 1, 2, 3, 4, 5][..],    // long form for a short length
        &[0x04, 0x82, 0x00, 0x05, 1, 2, 3, 4, 5],  // leading zero
        &[0x04, 0x80, 1, 0, 0],                    // indefinite
        &[0x04, 0x88, 0x80, 0, 0, 0, 0, 0, 0, 0],  // 2^63
        &[0x04, 0x88, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff],
        &[0x04, 0x84, 0xff, 0xff, 0xff, 0xff, 1],
        &[0x04, 0x02, 1],                          // short
        &[0x04],
        &[0x1f, 0x81, 0x01, 0x00],                 // high tag number
        &[0x04, 0xff],
    ] {
        assert_eq!(Reader::new(bad).read().map(|t| t.0), None, "{bad:x?}");
    }
}

// ---- made-up certificates ----

fn tlv(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut v = vec![tag];
    let n = body.len();
    if n < 128 {
        v.push(n as u8);
    } else if n < 256 {
        v.extend([0x81, n as u8]);
    } else if n < 65536 {
        v.extend([0x82, (n >> 8) as u8, n as u8]);
    } else {
        v.extend([0x83, (n >> 16) as u8, (n >> 8) as u8, n as u8]);
    }
    v.extend_from_slice(body);
    v
}

fn cat(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

fn seq(parts: &[&[u8]]) -> Vec<u8> {
    tlv(0x30, &cat(parts))
}

fn oid(b: &[u8]) -> Vec<u8> {
    tlv(0x06, b)
}

const ECDSA_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02];
const RSA_PSS: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0a];
const MGF1: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x08];
const SHA256: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01];
const SHA384: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x02];
const SHA256_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0b];
const SAN: &[u8] = &[0x55, 0x1d, 0x11];
const BASIC: &[u8] = &[0x55, 0x1d, 0x13];
const KEY_USAGE: &[u8] = &[0x55, 0x1d, 0x0f];

/// The pieces of a made-up certificate; `build` puts them together.
#[derive(Clone)]
struct Made {
    version: Option<u8>,
    alg: Vec<u8>,
    issuer: Vec<u8>,
    subject: Vec<u8>,
    outer_alg: Option<Vec<u8>>,
    not_before: Vec<u8>,
    not_after: Vec<u8>,
    spki: Vec<u8>,
    exts: Option<Vec<Vec<u8>>>,
    sig: Vec<u8>,
    trailing: Vec<u8>,
}

/// The SubjectPublicKeyInfo of a fixture.
fn spki_of(der: &[u8]) -> Vec<u8> {
    let mut r = Reader::new(Reader::new(der).get(0x30).unwrap());
    let mut tbs = Reader::new(r.get(0x30).unwrap());
    tbs.get(0xa0).unwrap();
    for _ in 0..5 {
        tbs.read().unwrap();
    }
    tbs.read().unwrap().2.to_vec()
}

fn made() -> Made {
    Made {
        version: Some(2),
        alg: seq(&[&oid(ECDSA_SHA256)]),
        issuer: name("issuer"),
        subject: name("subject"),
        outer_alg: None,
        not_before: tlv(0x17, b"250101000000Z"),
        not_after: tlv(0x18, b"20450101000000Z"),
        spki: spki_of(LEAF),
        exts: Some(vec![ext(SAN, None, &seq(&[&tlv(0x82, b"made.arcane")]))]),
        sig: tlv(0x03, &[0, 0x30, 0]),
        trailing: vec![],
    }
}

fn ext(id: &[u8], critical: Option<u8>, value: &[u8]) -> Vec<u8> {
    let crit = critical.map(|b| tlv(0x01, &[b])).unwrap_or_default();
    seq(&[&oid(id), &crit, &tlv(0x04, value)])
}

fn name(cn: &str) -> Vec<u8> {
    seq(&[&tlv(0x31, &seq(&[&oid(&[0x55, 0x04, 0x03]), &tlv(0x0c, cn.as_bytes())]))])
}

fn build(m: &Made) -> Vec<u8> {
    let version = m.version.map(|v| tlv(0xa0, &tlv(0x02, &[v]))).unwrap_or_default();
    let exts = m.exts.as_ref().map(|e| tlv(0xa3, &seq(&e.iter().map(|x| &x[..]).collect::<Vec<_>>()))).unwrap_or_default();
    let tbs = seq(&[
        &version,
        &tlv(0x02, &[1]),
        &m.alg,
        &m.issuer,
        &seq(&[&m.not_before, &m.not_after]),
        &m.subject,
        &m.spki,
        &exts,
    ]);
    let mut c = seq(&[&tbs, m.outer_alg.as_ref().unwrap_or(&m.alg), &m.sig]);
    c.extend_from_slice(&m.trailing);
    c
}

type Parsed = (SigAlg, i64, i64, bool, Option<u8>, Option<bool>, usize);

fn parse_made(m: &Made) -> Option<Parsed> {
    let d = build(m);
    let c = Cert::parse(&d)?;
    Some((c.sig_alg, c.not_before, c.not_after, c.ca, c.path_len, c.key_cert_sign, c.san.len()))
}

#[test]
fn made_up_basics() {
    let (alg, nb, na, ca, pl, kcs, san) = parse_made(&made()).unwrap();
    assert_eq!((alg, nb, na, ca, pl, kcs), (SigAlg::Ecdsa(Hash::Sha256), Y2025, Y2045, false, None, None));
    assert_eq!(san, 11);
    let mut m = made();
    m.exts = None;
    assert_eq!(parse_made(&m).unwrap().6, 0);
    // Versions: v2 never, v1 only as a root and without extensions.
    for (ver, exts, ok) in [(Some(1), true, false), (Some(3), true, false), (None, false, false), (Some(0), false, false)] {
        let mut m = made();
        m.version = ver;
        if !exts {
            m.exts = None;
        }
        assert_eq!(parse_made(&m).is_some(), ok, "{ver:?}");
    }
    let mut m = made();
    m.version = None;
    m.exts = None;
    assert!(parse_any(&build(&m), true).is_some());
    m.exts = Some(vec![]);
    assert!(parse_any(&build(&m), true).is_none());
    // The outer algorithm must be the inner one.
    let mut m = made();
    m.outer_alg = Some(seq(&[&oid(&[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x03])]));
    assert!(parse_made(&m).is_none());
    // Trailing bytes, a signature with unused bits.
    let mut m = made();
    m.trailing = vec![0];
    assert!(parse_made(&m).is_none());
    let mut m = made();
    m.sig = tlv(0x03, &[1, 0x30, 0]);
    assert!(parse_made(&m).is_none());
    m.sig = tlv(0x03, &[]);
    assert!(parse_made(&m).is_none());
}

#[test]
fn made_up_extensions() {
    let with = |exts: Vec<Vec<u8>>| {
        let mut m = made();
        m.exts = Some(exts);
        parse_made(&m)
    };
    let unknown = [0x2b, 0x06, 0x01, 0x04, 0x01, 0x82, 0xb2, 0x03, 0x01];
    let san = ext(SAN, None, &seq(&[&tlv(0x82, b"a")]));
    assert!(with(vec![ext(&unknown, None, b"x")]).is_some());
    assert!(with(vec![ext(&unknown, Some(0), b"x")]).is_some());
    assert!(with(vec![ext(&unknown, Some(0xff), b"x")]).is_none());
    assert!(with(vec![ext(&unknown, Some(1), b"x")]).is_none());
    assert!(with(vec![san.clone(), san.clone()]).is_none());
    assert!(with(vec![ext(&unknown, None, b"x"), ext(&unknown, None, b"y")]).is_none());
    assert!(with(vec![ext(SAN, None, &tlv(0x31, &[]))]).is_none());
    // Extensions are a SEQUENCE OF with at least one.
    assert!(with(vec![]).is_none());

    let bc = |body: &[&[u8]], crit| with(vec![ext(BASIC, crit, &seq(body))]);
    let t = tlv(0x01, &[0xff]);
    assert_eq!(bc(&[], Some(0xff)).map(|p| (p.3, p.4)), Some((false, None)));
    assert_eq!(bc(&[&t], Some(0xff)).map(|p| (p.3, p.4)), Some((true, None)));
    assert_eq!(bc(&[&t, &tlv(0x02, &[3])], None).map(|p| (p.3, p.4)), Some((true, Some(3))));
    assert_eq!(bc(&[&t, &tlv(0x02, &[0x03, 0xe8])], None).map(|p| (p.3, p.4)), Some((true, Some(255))));
    assert!(bc(&[&t, &tlv(0x02, &[0xff])], None).is_none());
    assert!(bc(&[&tlv(0x01, &[1])], None).is_none());
    assert!(bc(&[&t, &tlv(0x02, &[3]), &tlv(0x02, &[3])], None).is_none());
    assert!(with(vec![ext(BASIC, None, &tlv(0x04, &[]))]).is_none());

    let ku = |bits: &[u8]| with(vec![ext(KEY_USAGE, Some(0xff), &tlv(0x03, bits))]).map(|p| p.5);
    assert_eq!(ku(&[7, 0x80]), Some(Some(false)));
    assert_eq!(ku(&[1, 0x06]), Some(Some(true)));
    assert_eq!(ku(&[0, 0x04, 0x00]), Some(Some(true)));
    assert_eq!(ku(&[0]), Some(Some(false)));
    assert_eq!(ku(&[8, 0]), None);
    assert_eq!(ku(&[]), None);
}

#[test]
fn made_up_times() {
    let at = |nb: Vec<u8>| {
        let mut m = made();
        m.not_before = nb;
        parse_made(&m).map(|p| p.1)
    };
    assert_eq!(at(tlv(0x17, b"700101000000Z")), Some(0));
    assert_eq!(at(tlv(0x17, b"500101000000Z")), Some(-631_152_000));
    assert_eq!(at(tlv(0x17, b"491231235959Z")), Some(2_524_607_999));
    assert_eq!(at(tlv(0x18, b"20240229120000Z")), Some(1_709_208_000));
    assert_eq!(at(tlv(0x18, b"99991231235959Z")), Some(253_402_300_799));
    assert_eq!(at(tlv(0x18, b"00000101000000Z")), Some(-62_167_219_200));
    for bad in [
        tlv(0x18, b"20230229120000Z"),
        tlv(0x18, b"20231301000000Z"),
        tlv(0x18, b"20231200000000Z"),
        tlv(0x18, b"20231231240000Z"),
        tlv(0x18, b"20231231236000Z"),
        tlv(0x18, b"20231231235960Z"),
        tlv(0x18, b"20231231235959"),
        tlv(0x18, b"20231231235959.5Z"),
        tlv(0x18, b"20231231235959+0100"),
        tlv(0x18, b"202312312359590"),
        tlv(0x17, b"2312312359590"),
        tlv(0x17, b"2312312359Z"),
        tlv(0x17, b"20231231235959Z"),
        tlv(0x17, b"23 231235959Z"),
        tlv(0x17, b"2-1231235959Z"),
        tlv(0x04, b"231231235959Z"),
    ] {
        assert_eq!(at(bad.clone()), None, "{:?}", String::from_utf8_lossy(&bad));
    }
}

fn pss(hash: &[u8], mgf_hash: &[u8], salt: Option<u8>, trailer: Option<u8>) -> Vec<u8> {
    let h = seq(&[&oid(hash)]);
    let mgf = seq(&[&oid(MGF1), &seq(&[&oid(mgf_hash)])]);
    let salt = salt.map(|s| tlv(0xa2, &tlv(0x02, &[s]))).unwrap_or_default();
    let tr = trailer.map(|s| tlv(0xa3, &tlv(0x02, &[s]))).unwrap_or_default();
    seq(&[&oid(RSA_PSS), &seq(&[&tlv(0xa0, &h), &tlv(0xa1, &mgf), &salt, &tr])])
}

#[test]
fn made_up_algorithms() {
    let alg = |a: Vec<u8>| {
        let mut m = made();
        m.alg = a;
        parse_made(&m).map(|p| p.0)
    };
    assert_eq!(alg(pss(SHA256, SHA256, Some(32), None)), Some(SigAlg::RsaPss(Hash::Sha256)));
    assert_eq!(alg(pss(SHA384, SHA384, Some(48), Some(1))), Some(SigAlg::RsaPss(Hash::Sha384)));
    assert_eq!(alg(pss(SHA384, SHA256, Some(48), None)), None);
    assert_eq!(alg(pss(SHA256, SHA256, Some(20), None)), None);
    assert_eq!(alg(pss(SHA256, SHA256, None, None)), None);
    assert_eq!(alg(pss(SHA256, SHA256, Some(32), Some(2))), None);
    assert_eq!(alg(seq(&[&oid(RSA_PSS)])), None);
    assert_eq!(alg(seq(&[&oid(RSA_PSS), &seq(&[])])), None);
    assert_eq!(alg(seq(&[&oid(SHA256_RSA), &tlv(0x05, &[])])), Some(SigAlg::RsaPkcs1(Hash::Sha256)));
    assert_eq!(alg(seq(&[&oid(SHA256_RSA)])), Some(SigAlg::RsaPkcs1(Hash::Sha256)));
    assert_eq!(alg(seq(&[&oid(SHA256_RSA), &tlv(0x02, &[0])])), None);
    assert_eq!(alg(seq(&[&oid(ECDSA_SHA256), &tlv(0x05, &[])])), None);
    // sha1WithRSAEncryption
    assert_eq!(alg(seq(&[&oid(&[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x05]), &tlv(0x05, &[])])), None);
}

#[test]
fn made_up_keys() {
    let key = |spki: Vec<u8>| {
        let mut m = made();
        m.spki = spki;
        let d = build(&m);
        Cert::parse(&d).map(|c| match c.key {
            Key::Rsa { n, e } => (0, n.to_vec(), e.to_vec()),
            Key::Ec { curve, point } => (curve as usize + 1, point.to_vec(), vec![]),
        })
    };
    let ec = |curve: &[u8], point: &[u8]| {
        seq(&[&seq(&[&oid(&[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01]), &oid(curve)]), &tlv(0x03, &cat(&[&[0], point]))])
    };
    let p256 = [0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
    let mut pt = vec![4u8; 65];
    assert_eq!(key(ec(&p256, &pt)).unwrap().0, 1);
    pt[0] = 2;
    assert!(key(ec(&p256, &pt)).is_none());
    assert!(key(ec(&p256, &[4; 64])).is_none());
    assert!(key(ec(&[0x2b, 0x81, 0x04, 0x00, 0x22], &[4; 65])).is_none());
    assert_eq!(key(ec(&[0x2b, 0x81, 0x04, 0x00, 0x22], &[4; 97])).unwrap().0, 2);
    assert!(key(ec(&[0x2b, 0x81, 0x04, 0x00, 0x23], &[4; 133])).is_none());

    let rsa = |n: &[u8], e: &[u8], params: &[u8]| {
        let alg = seq(&[&oid(&[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01]), params]);
        seq(&[&alg, &tlv(0x03, &cat(&[&[0], &seq(&[&tlv(0x02, n), &tlv(0x02, e)])]))])
    };
    let null = tlv(0x05, &[]);
    let mut n = vec![0u8; 257];
    n[1] = 0xc0;
    assert_eq!(key(rsa(&n, &[1, 0, 1], &null)), Some((0, n[1..].to_vec(), vec![1, 0, 1])));
    assert!(key(rsa(&n[1..], &[1, 0, 1], &null)).is_none(), "negative n");
    assert!(key(rsa(&[0, 0x40], &[3], &null)).is_none(), "non-minimal n");
    assert!(key(rsa(&n, &[], &null)).is_none());
    assert!(key(rsa(&n, &[3], &[])).is_none());
}

// ---- hostile input ----

struct Xorshift(u64);

impl Xorshift {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

fn poke(d: &[u8]) {
    let _ = Cert::parse(d);
    let _ = parse_any(d, true);
    each_cert(d, |c| {
        let _ = Cert::parse(c);
    });
    let mut out = [0u8; 2048];
    let _ = pem::next(d, &mut out);
    let mut c = Cert::parse(LEAF).unwrap();
    c.san = d;
    let _ = names_host(&c, "a.arcane");
    let _ = names_host(&c, "1.2.3.4");
    let _ = verify(&[d, INTER], &[ROOT, d], "test.arcane", NOW, &yes);
    let _ = verify(&[LEAF, d], &[d], "test.arcane", NOW, &yes);
}

#[test]
fn truncated_certificates() {
    for cert in [LEAF, ROOT, PSS] {
        for n in 0..cert.len() {
            assert!(Cert::parse(&cert[..n]).is_none());
            poke(&cert[..n]);
        }
    }
}

#[test]
fn random_bytes() {
    let mut r = Xorshift(0x2545_f491_4f6c_dd1d);
    let mut buf = vec![0u8; 1024];
    for i in 0..4000 {
        let len = (r.next() % 1024) as usize;
        for b in buf.iter_mut().take(len) {
            *b = r.next() as u8;
        }
        // Half of them look like a SEQUENCE.
        if i % 2 == 0 && len > 4 {
            buf[0] = 0x30;
            buf[1] = 0x82;
            buf[2] = ((len - 4) >> 8) as u8;
            buf[3] = (len - 4) as u8;
        }
        poke(&buf[..len]);
    }
    // Real certificates with a few bytes changed.
    for _ in 0..3000 {
        let mut c = LEAF.to_vec();
        for _ in 0..1 + r.next() % 3 {
            let at = (r.next() as usize) % c.len();
            c[at] = r.next() as u8;
        }
        poke(&c);
    }
}

#[test]
fn huge_lengths_and_deep_nesting() {
    let mut huge = vec![0x30, 0x88, 0x80, 0, 0, 0, 0, 0, 0, 0];
    huge.extend_from_slice(&LEAF[4..]);
    poke(&huge);
    assert!(Cert::parse(&huge).is_none());
    let mut huge = vec![0x30, 0x84, 0xff, 0xff, 0xff, 0xff];
    huge.extend_from_slice(&LEAF[4..]);
    poke(&huge);
    let mut deep = vec![0x05, 0x00];
    for _ in 0..3000 {
        deep = tlv(0x30, &deep);
    }
    poke(&deep);
    let mut n = 0;
    each_cert(&deep, |_| n += 1);
    assert_eq!(n, 1);
    // Indefinite lengths, nested.
    let indefinite = [0x30, 0x80].repeat(5000);
    poke(&indefinite);
}

// From the security review of M15.

/// `verify` with the real signature checks.
fn real(chain: &[&[u8]], roots: &[&[u8]]) -> Result<(), CertError> {
    verify(chain, roots, "test.arcane", NOW, &crate::tls::check)
}

#[test]
fn extended_key_usage_must_allow_servers() {
    assert_eq!(real(&[LEAF, INTER], &[ROOT]), Ok(()), "serverAuth");
    assert_eq!(real(&[fixture!("any-leaf"), INTER], &[ROOT]), Ok(()), "anyExtendedKeyUsage");
    assert_eq!(real(&[fixture!("email-leaf"), INTER], &[ROOT]), Err(CertError::Untrusted), "emailProtection");
    assert_eq!(real(&[fixture!("client-leaf"), INTER], &[ROOT]), Err(CertError::Untrusted), "clientAuth");
    // A CA kept to mail cannot vouch for a server, whatever its leaf says.
    let mail = [fixture!("email-ca-leaf"), fixture!("email-ca")];
    assert_eq!(real(&mail, &[ROOT]), Err(CertError::Untrusted));
}

#[test]
fn name_constraints_are_not_ignored() {
    // Not critical, but a CA limited to example.org must not vouch for
    // test.arcane: jinxed does not check name constraints, so it refuses such
    // CAs altogether.
    assert_eq!(real(&[fixture!("nc-leaf"), fixture!("nc-ca")], &[ROOT]), Err(CertError::Untrusted));
}
