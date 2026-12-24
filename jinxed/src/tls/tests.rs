use super::keys::{self, Keys, AES_128_GCM, CHACHA20_POLY1305};
use super::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------- helpers

/// A Client on the heap, idle.
fn new_client() -> Box<Client> {
    let layout = std::alloc::Layout::new::<Client>();
    // SAFETY: the layout is a Client's; all-zero bytes are a valid Client.
    unsafe {
        let p = std::alloc::alloc_zeroed(layout) as *mut Client;
        assert!(!p.is_null());
        Client::init_in_place(p);
        Box::from_raw(p)
    }
}

/// Keys for one direction, as the other side would have them.
fn new_keys(suite: u16, secret: &[u8]) -> Box<Keys> {
    // SAFETY: all-zero bytes are a valid Keys.
    let mut k: Box<Keys> = Box::new(unsafe { core::mem::zeroed() });
    k.set(suite, secret.try_into().unwrap());
    k
}

/// A protected record of `typ` carrying `content`.
fn seal(k: &mut Keys, typ: u8, content: &[u8]) -> Vec<u8> {
    let mut inner = content.to_vec();
    inner.push(typ);
    let len = inner.len() + 16;
    let head = [23, 3, 3, (len >> 8) as u8, len as u8];
    let tag = k.seal(&head, &mut inner).unwrap();
    [&head[..], &inner, &tag].concat()
}

/// The inner type and content of the protected record `rec` (exactly one).
fn open(k: &mut Keys, rec: &[u8]) -> (u8, Vec<u8>) {
    assert_eq!(rec[0], 23);
    let len = u16::from_be_bytes([rec[3], rec[4]]) as usize;
    assert_eq!(rec.len(), 5 + len);
    let mut text = rec[5..5 + len - 16].to_vec();
    let tag: [u8; 16] = rec[5 + len - 16..].try_into().unwrap();
    assert!(k.open(&rec[..5], &mut text, &tag));
    let end = text.iter().rposition(|&b| b != 0).unwrap();
    (text[end], text[..end].to_vec())
}

/// Splits concatenated records.
fn records(mut b: &[u8]) -> Vec<&[u8]> {
    let mut v = vec![];
    while b.len() >= 5 {
        let n = 5 + u16::from_be_bytes([b[3], b[4]]) as usize;
        v.push(&b[..n]);
        b = &b[n..];
    }
    assert!(b.is_empty());
    v
}

/// Takes everything waiting for TCP.
fn drain(c: &mut Client) -> Vec<u8> {
    let v = c.output().to_vec();
    c.sent(v.len());
    v
}

/// Gives `data` to the client, as much as it takes at a time.
fn feed(c: &mut Client, mut data: &[u8], roots: &[&[u8]]) {
    while !data.is_empty() {
        let room = c.room();
        if room == 0 {
            let mut sink = [0u8; 4096];
            while c.read(&mut sink).unwrap_or(0) > 0 {}
            if c.room() == 0 {
                return;
            }
            continue;
        }
        let n = c.input(&data[..data.len().min(room)], roots);
        assert!(n > 0);
        data = &data[n..];
    }
}

/// A small random generator for the hostile tests.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.next() as u8).collect()
    }
}

// ---------------------------------------------------------------- RFC 8448

const RFC: &str = include_str!("testdata/rfc8448-3.txt");

/// The bytes of `field` ("name (N octets): hex...") in the first block
/// after the headings `after`, found one after the other.
fn rfc(after: &[&str], field: &str) -> Vec<u8> {
    let mut t = RFC;
    for a in after {
        t = &t[t.find(a).unwrap_or_else(|| panic!("{a}")) + a.len()..];
    }
    let key = format!("{field} (");
    t = &t[t.find(&key).unwrap_or_else(|| panic!("{field}")) + key.len()..];
    let close = t.find(" octets):").unwrap();
    let n: usize = t[..close].parse().unwrap();
    let out: Vec<u8> = t[close + 9..]
        .split_whitespace()
        .take(n)
        .map(|h| u8::from_str_radix(h, 16).unwrap())
        .collect();
    assert_eq!(out.len(), n);
    out
}

fn arr(v: Vec<u8>) -> [u8; 32] {
    v.try_into().unwrap()
}

const SH_RECORD: (&[&str], &str) = (&["{server}  send handshake record:"], "complete record");
const FLIGHT: &[&str] = &["construct a Finished handshake message", "{server}  send handshake record:"];

/// Our Finished record, as the trace has it.
fn client_finished() -> Vec<u8> {
    rfc(&["{client}  construct a Finished", "{client}  send handshake record:"], "complete record")
}

fn client_hello() -> Vec<u8> {
    rfc(&["construct a ClientHello"], "ClientHello")
}

fn server_hs_secret() -> [u8; 32] {
    arr(rfc(&["derive secret \"tls13 s hs traffic\""], "expanded"))
}

fn server_ap_secret() -> [u8; 32] {
    arr(rfc(&["derive secret \"tls13 s ap traffic\""], "expanded"))
}

fn client_ap_secret() -> [u8; 32] {
    arr(rfc(&["derive secret \"tls13 c ap traffic\""], "expanded"))
}

/// A client started with the trace's random and key, its transcript taking
/// the trace's ClientHello, certificate checks off; its own ClientHello
/// already sent.
fn rfc_client() -> Box<Client> {
    let ch = client_hello();
    let mut random = [0u8; 64];
    random[..32].copy_from_slice(&ch[6..38]);
    random[32..].copy_from_slice(&rfc(&["{client}  create an ephemeral"], "private key"));
    let mut c = new_client();
    c.start("server", &random, 1_500_000_000);
    c.c.use_hello(&ch);
    c.c.skip_auth = true;
    drain(&mut c);
    c
}

/// The trace's client, open.
fn rfc_open() -> Box<Client> {
    let mut c = rfc_client();
    feed(&mut c, &rfc(SH_RECORD.0, SH_RECORD.1), &[]);
    feed(&mut c, &rfc(FLIGHT, "complete record"), &[]);
    assert_eq!(c.state(), State::Open);
    drain(&mut c);
    c
}

#[test]
fn rfc8448_key_schedule() {
    let early = crate::crypto::hkdf::extract(&[], &[0; 32]);
    assert_eq!(early.to_vec(), rfc(&["extract secret \"early\""], "secret"));
    let shared = crate::crypto::x25519::x25519(
        &arr(rfc(&["{client}  create an ephemeral"], "private key")),
        &arr(rfc(&["{server}  create an ephemeral"], "public key")),
    );
    assert_eq!(shared.to_vec(), rfc(&["extract secret \"handshake\""], "IKM"));
    let hs = keys::handshake_secret(&shared);
    assert_eq!(hs.to_vec(), rfc(&["extract secret \"handshake\""], "secret"));

    let ch = client_hello();
    let sh = rfc(&["construct a ServerHello"], "ServerHello");
    let h = crate::sha256::digest(&[ch.clone(), sh.clone()].concat());
    assert_eq!(h.to_vec(), rfc(&["derive secret \"tls13 c hs traffic\""], "hash"));
    let c_hs = keys::derive_secret(&hs, b"c hs traffic", &h);
    let s_hs = keys::derive_secret(&hs, b"s hs traffic", &h);
    assert_eq!(c_hs.to_vec(), rfc(&["derive secret \"tls13 c hs traffic\""], "expanded"));
    assert_eq!(s_hs, server_hs_secret());

    let master = keys::master_secret(&hs);
    assert_eq!(master.to_vec(), rfc(&["extract secret \"master\""], "secret"));

    // The handshake keys, both ways.
    let k = new_keys(AES_128_GCM, &s_hs);
    let w = &["derive write traffic keys for handshake data"];
    assert_eq!(k.key[..16].to_vec(), rfc(w, "key expanded"));
    assert_eq!(k.iv.to_vec(), rfc(w, "iv expanded"));
    let k = new_keys(AES_128_GCM, &c_hs);
    let r = &["{server}  derive read traffic keys for handshake data"];
    assert_eq!(k.key[..16].to_vec(), rfc(r, "key expanded"));
    assert_eq!(k.iv.to_vec(), rfc(r, "iv expanded"));

    // The server's Finished.
    let flight = rfc(FLIGHT, "payload");
    let fin_at = flight.len() - 36;
    let h = crate::sha256::digest(&[&ch[..], &sh, &flight[..fin_at]].concat());
    assert_eq!(keys::finished(&s_hs, &h).to_vec(), rfc(&["{server}  calculate finished"], "finished"));

    // The application secrets and keys.
    let h = crate::sha256::digest(&[&ch[..], &sh, &flight].concat());
    assert_eq!(h.to_vec(), rfc(&["derive secret \"tls13 c ap traffic\""], "hash"));
    assert_eq!(keys::derive_secret(&master, b"c ap traffic", &h), client_ap_secret());
    assert_eq!(keys::derive_secret(&master, b"s ap traffic", &h), server_ap_secret());
    assert_eq!(keys::finished(&c_hs, &h).to_vec(), rfc(&["{client}  calculate finished"], "finished"));
    let k = new_keys(AES_128_GCM, &server_ap_secret());
    let w = &["derive write traffic keys for application data"];
    assert_eq!(k.key[..16].to_vec(), rfc(w, "key expanded"));
    assert_eq!(k.iv.to_vec(), rfc(w, "iv expanded"));
    let k = new_keys(AES_128_GCM, &client_ap_secret());
    let w = &["{client}  derive write traffic keys for application data"];
    assert_eq!(k.key[..16].to_vec(), rfc(w, "key expanded"));
    assert_eq!(k.iv.to_vec(), rfc(w, "iv expanded"));
}

#[test]
fn rfc8448_expand_label() {
    // The info of "tls13 c hs traffic", rebuilt.
    let hs = arr(rfc(&["extract secret \"handshake\""], "secret"));
    let h = arr(rfc(&["derive secret \"tls13 c hs traffic\""], "hash"));
    let info = rfc(&["derive secret \"tls13 c hs traffic\""], "info");
    let mut want = [0u8; 32];
    crate::crypto::hkdf::expand(&hs, &info, &mut want);
    assert_eq!(keys::derive_secret(&hs, b"c hs traffic", &h), want);
}

#[test]
fn rfc8448_handshake() {
    let mut c = rfc_client();
    let sh = rfc(SH_RECORD.0, SH_RECORD.1);
    assert_eq!(c.input(&sh, &[]), sh.len());
    assert_eq!(c.state(), State::Handshake);
    assert!(c.output().is_empty());
    let flight = rfc(FLIGHT, "complete record");
    assert_eq!(c.input(&flight, &[]), flight.len());
    assert_eq!(c.state(), State::Open);
    // Our Finished, byte for byte (no session id: no ChangeCipherSpec).
    assert_eq!(drain(&mut c), client_finished());

    // Application data, both ways.
    let payload = rfc(&["{client}  send application_data record:"], "payload");
    assert_eq!(c.write(&payload), Ok(50));
    assert_eq!(drain(&mut c), rfc(&["{client}  send application_data record:"], "complete record"));
    let ticket = rfc(&["construct a NewSessionTicket", "{server}  send handshake record:"], "complete record");
    feed(&mut c, &ticket, &[]);
    feed(&mut c, &rfc(&["{server}  send application_data record:"], "complete record"), &[]);
    let mut buf = [0u8; 100];
    assert_eq!(c.read(&mut buf), Ok(50));
    assert_eq!(buf[..50], payload[..]);
    assert_eq!(c.read(&mut buf), Ok(0));

    // close_notify, both ways.
    c.close();
    assert_eq!(c.state(), State::Closed);
    assert_eq!(drain(&mut c), rfc(&["{client}  send alert record:"], "complete record"));
    assert_eq!(c.write(b"x"), Err(Error::Failed));
    feed(&mut c, &rfc(&["{server}  send alert record:"], "complete record"), &[]);
    assert_eq!(c.state(), State::Closed);
    assert_eq!(c.read(&mut buf), Ok(0));
}

/// The server's handshake messages in records of `size` bytes each.
fn flight_in_records(size: usize) -> Vec<u8> {
    let mut k = new_keys(AES_128_GCM, &server_hs_secret());
    let payload = rfc(FLIGHT, "payload");
    payload.chunks(size).flat_map(|p| seal(&mut k, HANDSHAKE, p)).collect()
}

#[test]
fn handshake_messages_across_records() {
    for size in [1, 3, 4, 5, 100, 657] {
        let mut c = rfc_client();
        feed(&mut c, &rfc(SH_RECORD.0, SH_RECORD.1), &[]);
        // ChangeCipherSpec records are dropped before the Finished.
        feed(&mut c, &[20, 3, 3, 0, 1, 1], &[]);
        // Byte by byte from TCP too.
        for b in flight_in_records(size) {
            c.input(&[b], &[]);
        }
        assert_eq!(c.state(), State::Open, "{size}");
        assert_eq!(drain(&mut c), client_finished());
    }
}

#[test]
fn key_update() {
    let mut c = rfc_open();
    let mut s = new_keys(AES_128_GCM, &server_ap_secret());
    let mut ours = new_keys(AES_128_GCM, &client_ap_secret());
    // KeyUpdate with update_requested.
    feed(&mut c, &seal(&mut s, HANDSHAKE, &[24, 0, 0, 1, 1]), &[]);
    let out = drain(&mut c);
    assert_eq!(open(&mut ours, &out), (HANDSHAKE, vec![24, 0, 0, 1, 0]));
    ours.update();
    s.update();
    assert_eq!(c.write(b"after"), Ok(5));
    assert_eq!(open(&mut ours, &drain(&mut c)), (APPLICATION_DATA, b"after".to_vec()));
    feed(&mut c, &seal(&mut s, APPLICATION_DATA, b"news"), &[]);
    let mut buf = [0u8; 10];
    assert_eq!(c.read(&mut buf), Ok(4));
    assert_eq!(&buf[..4], b"news");
    // Not requested: only the read side changes.
    feed(&mut c, &seal(&mut s, HANDSHAKE, &[24, 0, 0, 1, 0]), &[]);
    s.update();
    assert!(c.output().is_empty());
    feed(&mut c, &seal(&mut s, APPLICATION_DATA, b"more"), &[]);
    assert_eq!(c.read(&mut buf), Ok(4));
    assert_eq!(c.write(b"x"), Ok(1));
    assert_eq!(open(&mut ours, &drain(&mut c)), (APPLICATION_DATA, b"x".to_vec()));
    // A bad KeyUpdate.
    feed(&mut c, &seal(&mut s, HANDSHAKE, &[24, 0, 0, 1, 2]), &[]);
    assert_eq!(c.state(), State::Failed(Error::Failed));
}

#[test]
fn padding_and_empty_records() {
    let mut c = rfc_open();
    let mut s = new_keys(AES_128_GCM, &server_ap_secret());
    // Padding zeros are stripped; empty application data is fine.
    let mut padded = b"abc".to_vec();
    padded.push(APPLICATION_DATA);
    padded.extend([0; 200]);
    let len = padded.len() + 16;
    let head = [23, 3, 3, (len >> 8) as u8, len as u8];
    let tag = s.seal(&head, &mut padded).unwrap();
    feed(&mut c, &[&head[..], &padded, &tag].concat(), &[]);
    feed(&mut c, &seal(&mut s, APPLICATION_DATA, b""), &[]);
    let mut buf = [0u8; 10];
    assert_eq!(c.read(&mut buf), Ok(3));
    assert_eq!(c.read(&mut buf), Ok(0));
    assert_eq!(c.state(), State::Open);
    // All zeros: no inner type.
    let mut zeros = [0u8; 10];
    let head = [23, 3, 3, 0, 26];
    let tag = s.seal(&head, &mut zeros).unwrap();
    feed(&mut c, &[&head[..], &zeros, &tag].concat(), &[]);
    assert_eq!(c.state(), State::Failed(Error::Failed));
    assert_eq!(c.read(&mut buf), Err(Error::Failed));
}

#[test]
fn big_records_and_room() {
    let mut c = rfc_open();
    let mut s = new_keys(AES_128_GCM, &server_ap_secret());
    let data: Vec<u8> = (0..RECORD * 3).map(|i| (i * 7) as u8).collect();
    let recs: Vec<u8> = data.chunks(RECORD).flat_map(|p| seal(&mut s, APPLICATION_DATA, p)).collect();
    let mut got = vec![];
    let mut at = 0;
    let mut buf = vec![0u8; 5000];
    while got.len() < data.len() {
        let room = c.room();
        let n = c.input(&recs[at..(at + room).min(recs.len())], &[]);
        at += n;
        let k = c.read(&mut buf).unwrap();
        got.extend_from_slice(&buf[..k]);
        assert!(n > 0 || k > 0);
    }
    assert_eq!(got, data);
    // Writing: full records, then Ok(0) when the output is full.
    let big = vec![9u8; 5 * RECORD];
    let n = c.write(&big).unwrap();
    assert_eq!(n, 2 * RECORD);
    assert_eq!(c.write(&big), Ok(0));
    let out = drain(&mut c);
    let mut ours = new_keys(AES_128_GCM, &client_ap_secret());
    for r in records(&out) {
        assert_eq!(open(&mut ours, r), (APPLICATION_DATA, vec![9u8; RECORD]));
    }
    // Inner plaintext over 2^14: record_overflow.
    feed(&mut c, &seal(&mut s, APPLICATION_DATA, &vec![1u8; RECORD + 1]), &[]);
    assert_eq!(c.state(), State::Failed(Error::Failed));
}

#[test]
fn sequence_numbers_do_not_wrap() {
    let mut c = rfc_open();
    let mut s = new_keys(AES_128_GCM, &server_ap_secret());
    s.seq = u64::MAX - 1;
    c.c.read.seq = u64::MAX - 1;
    feed(&mut c, &seal(&mut s, APPLICATION_DATA, b"last"), &[]);
    let mut buf = [0u8; 10];
    assert_eq!(c.read(&mut buf), Ok(4));
    assert_eq!(c.c.read.seq, u64::MAX);
    feed(&mut c, &[23, 3, 3, 0, 17, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], &[]);
    assert_eq!(c.state(), State::Failed(Error::Failed));
    let mut c = rfc_open();
    c.c.write.seq = u64::MAX;
    assert_eq!(c.write(b"x"), Err(Error::Failed));
}

// ------------------------------------------------------- hostile servers

fn failed(c: &Client) -> bool {
    matches!(c.state(), State::Failed(_))
}

/// The ServerHello record with its message changed by `f` (the record
/// length follows).
fn server_hello_with(f: impl Fn(&mut Vec<u8>)) -> Vec<u8> {
    let mut sh = rfc(&["construct a ServerHello"], "ServerHello");
    f(&mut sh);
    let n = sh.len() - 4;
    sh[1..4].copy_from_slice(&(n as u32).to_be_bytes()[1..]);
    let mut rec = vec![22, 3, 3, (sh.len() >> 8) as u8, sh.len() as u8];
    rec.extend(sh);
    rec
}

#[test]
fn bad_server_hellos() {
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("version", server_hello_with(|sh| sh[5] = 2)),
        ("hello retry", server_hello_with(|sh| sh[6..38].copy_from_slice(&super::handshake::HELLO_RETRY))),
        ("suite", server_hello_with(|sh| sh[40] = 2)),
        // supported_versions says TLS 1.2.
        ("supported_versions", server_hello_with(|sh| *sh.last_mut().unwrap() = 3)),
        ("truncated", server_hello_with(|sh| sh.truncate(60))),
        ("extension too long", server_hello_with(|sh| sh[43] += 1)),
        ("low order point", server_hello_with(|sh| sh[52..84].fill(0))),
        ("trailing bytes", server_hello_with(|sh| sh.push(0))),
    ];
    for (name, rec) in cases {
        let mut c = rfc_client();
        feed(&mut c, &rec, &[]);
        assert!(failed(&c), "{name}");
        // An alert went out, in the clear.
        assert_eq!(&c.output()[..3], &[21, 3, 3], "{name}");
    }
    // The session id must be echoed.
    let mut c = new_client();
    c.start("server", &[7; 64], 0);
    feed(&mut c, &rfc(SH_RECORD.0, SH_RECORD.1), &[]);
    assert!(failed(&c));
}

#[test]
fn wrong_finished_mac() {
    let mut c = rfc_client();
    feed(&mut c, &rfc(SH_RECORD.0, SH_RECORD.1), &[]);
    let mut k = new_keys(AES_128_GCM, &server_hs_secret());
    let mut payload = rfc(FLIGHT, "payload");
    *payload.last_mut().unwrap() ^= 1;
    feed(&mut c, &seal(&mut k, HANDSHAKE, &payload), &[]);
    assert_eq!(c.state(), State::Failed(Error::Failed));
    // The alert (decrypt_error) is protected with our handshake keys.
    let mut ours = new_keys(AES_128_GCM, &arr(rfc(&["derive secret \"tls13 c hs traffic\""], "expanded")));
    assert_eq!(open(&mut ours, c.output()), (ALERT, vec![2, 51]));
}

#[test]
fn unexpected_records_and_messages() {
    let k = || new_keys(AES_128_GCM, &server_hs_secret());
    let payload = rfc(FLIGHT, "payload");
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("application data before finished", seal(&mut k(), APPLICATION_DATA, b"hello")),
        ("finished first", seal(&mut k(), HANDSHAKE, &payload[payload.len() - 36..])),
        ("second server hello", seal(&mut k(), HANDSHAKE, &rfc(&["construct a ServerHello"], "ServerHello"))),
        ("40 KiB message", seal(&mut k(), HANDSHAKE, &[11, 0, 0xa0, 0])),
        ("zero-length handshake", seal(&mut k(), HANDSHAKE, b"")),
        ("unknown alert", seal(&mut k(), ALERT, &[2, 40])),
        ("close_notify in the handshake", seal(&mut k(), ALERT, &[1, 0])),
        ("long alert", seal(&mut k(), ALERT, &[1, 0, 0])),
        ("plaintext handshake", vec![22, 3, 3, 0, 4, 8, 0, 0, 0]),
        ("plaintext alert", vec![21, 3, 3, 0, 2, 2, 40]),
        ("bad change_cipher_spec", vec![20, 3, 3, 0, 1, 2]),
        ("short record", vec![23, 3, 3, 0, 16, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
        ("unknown type", vec![24, 3, 3, 0, 1, 0]),
        ("record of 2^14 + 300", {
            let mut r = vec![23, 3, 3, 0x41, 0x2c];
            r.resize(5 + 16384 + 300, 0);
            r
        }),
    ];
    for (name, rec) in cases {
        let mut c = rfc_client();
        feed(&mut c, &rfc(SH_RECORD.0, SH_RECORD.1), &[]);
        feed(&mut c, &rec, &[]);
        assert!(failed(&c), "{name}");
    }
    // A handshake message cut by another record type.
    for other in [vec![21, 3, 3, 0, 2, 1, 0], vec![20, 3, 3, 0, 1, 1]] {
        let mut c = rfc_client();
        let sh = rfc(SH_RECORD.0, SH_RECORD.1);
        let mut first = sh[..50].to_vec();
        first[3..5].copy_from_slice(&45u16.to_be_bytes());
        let mut rest = vec![22, 3, 3, 0, sh.len() as u8 - 50];
        rest.extend_from_slice(&sh[50..]);
        feed(&mut c, &first, &[]);
        feed(&mut c, &other, &[]);
        feed(&mut c, &rest, &[]);
        assert!(failed(&c), "{other:?}");
    }
    let mut c = rfc_open();
    let mut s = new_keys(AES_128_GCM, &server_ap_secret());
    feed(&mut c, &seal(&mut s, HANDSHAKE, &[4, 0, 0, 10, 1]), &[]);
    feed(&mut c, &seal(&mut s, APPLICATION_DATA, b"cut"), &[]);
    assert!(failed(&c));
    // Before the ServerHello.
    for rec in [
        vec![23, 3, 3, 0, 1, 0],
        vec![22, 3, 3, 0x40, 0x01],
        vec![21, 3, 3, 0, 2, 2, 70],
        vec![22, 3, 3, 0, 4, 2, 0, 0, 0],
    ] {
        let mut c = rfc_client();
        feed(&mut c, &rec, &[]);
        assert!(failed(&c), "{rec:?}");
    }
    // A big plaintext record that is fine by length waits for its bytes.
    let mut c = rfc_client();
    feed(&mut c, &[22, 3, 3, 0x40, 0x00, 2], &[]);
    assert_eq!(c.state(), State::Handshake);
    // After the handshake: a ChangeCipherSpec, a ClientHello-like message.
    let mut s = new_keys(AES_128_GCM, &server_ap_secret());
    let mut c = rfc_open();
    feed(&mut c, &[20, 3, 3, 0, 1, 1], &[]);
    assert!(failed(&c));
    let mut c = rfc_open();
    feed(&mut c, &seal(&mut s, HANDSHAKE, &[20, 0, 0, 0]), &[]);
    assert!(failed(&c));
}

#[test]
fn random_bytes_never_panic() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    for i in 0..300 {
        let mut c = new_client();
        c.start("test.arcane", &[i as u8; 64], 0);
        let mut data = rng.bytes(64 * 1024);
        // Some start like a handshake record.
        if i % 3 == 0 {
            data[..3].copy_from_slice(&[22, 3, 3]);
        }
        feed(&mut c, &data, &[]);
        assert!(failed(&c), "{i}");
        let mut buf = [0u8; 64];
        assert!(c.read(&mut buf).is_err());
        assert!(c.write(b"x").is_err());
    }
}

#[test]
fn flipped_bytes_never_panic() {
    let sh = rfc(SH_RECORD.0, SH_RECORD.1);
    let flight = rfc(FLIGHT, "complete record");
    let all = [&sh[..], &flight].concat();
    let mut rng = Rng(12345);
    for _ in 0..400 {
        let mut c = rfc_client();
        let mut data = all.clone();
        let at = rng.next() as usize % data.len();
        data[at] ^= 1 << (rng.next() % 8);
        let truncate = rng.next() as usize % (data.len() + 1);
        feed(&mut c, &data[..truncate], &[]);
        // The record versions are ignored; anything else breaks it.
        let version = [1, 2, sh.len() + 1, sh.len() + 2].contains(&at);
        let length = [3, 4, sh.len() + 3, sh.len() + 4].contains(&at);
        match c.state() {
            State::Open => assert!(version),
            State::Handshake => assert!(truncate < data.len() || version || length),
            _ => {}
        }
    }
}

// ---------------------------------------------------------------- OpenSSL

const ROOT: &[u8] = include_bytes!("../x509/testdata/root.der");
const Y2030: i64 = 1_893_456_000;
const Y2060: i64 = 2_840_140_800;
const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/x509/testdata");

fn have_openssl() -> bool {
    let ok = Command::new("openssl").arg("version").output().is_ok_and(|o| o.status.success());
    if !ok {
        eprintln!("note: openssl not found, test skipped");
    }
    ok
}

/// A running `openssl s_server`, killed when dropped.
struct Server {
    child: Child,
    port: u16,
    dir: std::path::PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Starts `openssl s_server` with the fixture `leaf` (and `inter` as its
/// chain when `chain`), for one connection, with the options `extra`;
/// `stdin`: its input and output are pipes (else nothing).
fn server(leaf: &str, chain: bool, extra: &[&str], stdin: bool) -> Server {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static N: AtomicUsize = AtomicUsize::new(0);
    let n = N.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("arcane-tls-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let st = Command::new("openssl")
        .args(["x509", "-inform", "DER", "-in", &format!("{FIXTURES}/inter.der"), "-out"])
        .arg(dir.join("inter.pem"))
        .status()
        .unwrap();
    assert!(st.success());
    let big: Vec<u8> = (0..100 * 1024).map(|i| b'a' + (i % 26) as u8).collect();
    std::fs::write(dir.join("big.txt"), big).unwrap();
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut cmd = Command::new("openssl");
    cmd.current_dir(&dir)
        .args(["s_server", "-accept", &format!("127.0.0.1:{port}"), "-naccept", "1"])
        .args(["-cert", &format!("{FIXTURES}/{leaf}.der"), "-certform", "DER"])
        .args(["-key", &format!("{FIXTURES}/{leaf}.key")]);
    if chain {
        cmd.arg("-cert_chain").arg(dir.join("inter.pem"));
    }
    cmd.args(extra)
        .stdin(if stdin { Stdio::piped() } else { Stdio::null() })
        .stdout(if stdin { Stdio::piped() } else { Stdio::null() })
        .stderr(Stdio::null());
    Server { child: cmd.spawn().unwrap(), port, dir }
}

fn connect(port: u16) -> TcpStream {
    let start = Instant::now();
    loop {
        match TcpStream::connect(("127.0.0.1", port)) {
            Ok(s) => {
                s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
                s.set_nodelay(true).unwrap();
                return s;
            }
            Err(e) if start.elapsed() < Duration::from_secs(10) => {
                let _ = e;
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => panic!("s_server: {e}"),
        }
    }
}

/// Moves bytes between the client and TCP until `done` or the end.
fn pump(c: &mut Client, s: &mut TcpStream, roots: &[&[u8]], mut done: impl FnMut(&mut Client) -> bool) {
    let mut buf = vec![0u8; 20000];
    loop {
        let finished = done(c) || matches!(c.state(), State::Failed(_));
        if !c.output().is_empty() {
            if s.write_all(c.output()).is_err() {
                return;
            }
            let n = c.output().len();
            c.sent(n);
        }
        if finished {
            return;
        }
        let room = c.room().min(buf.len());
        if room == 0 {
            // `done` must read.
            continue;
        }
        match s.read(&mut buf[..room]) {
            Ok(0) | Err(_) => return,
            Ok(n) => {
                assert_eq!(c.input(&buf[..n], roots), n);
            }
        }
    }
}

/// Connects to the server and runs the handshake; the client and the
/// handshake's time.
fn handshake(srv: &Server, host: &str, now: i64, roots: &[&[u8]]) -> (Box<Client>, TcpStream, Duration) {
    let mut s = connect(srv.port);
    let mut c = new_client();
    let mut random = [0u8; 64];
    for (i, b) in random.iter_mut().enumerate() {
        *b = (i as u8).wrapping_mul(31).wrapping_add(srv.port as u8);
    }
    let t = Instant::now();
    c.start(host, &random, now);
    pump(&mut c, &mut s, roots, |c| c.state() != State::Handshake);
    (c, s, t.elapsed())
}

/// Reads everything until close_notify (or the end of TCP).
fn read_all(c: &mut Client, s: &mut TcpStream) -> Vec<u8> {
    let mut got = vec![];
    let mut buf = vec![0u8; 3000];
    pump(c, s, &[], |c| {
        while let Ok(n) = c.read(&mut buf) {
            if n == 0 {
                break;
            }
            got.extend_from_slice(&buf[..n]);
        }
        c.state() != State::Open
    });
    got
}

fn https_get(leaf: &str, chain: bool, suite: &str) {
    if !have_openssl() {
        return;
    }
    let srv = server(leaf, chain, &["-tls1_3", "-ciphersuites", suite, "-WWW"], false);
    let (mut c, mut s, t) = handshake(&srv, "test.arcane", Y2030, &[ROOT]);
    assert_eq!(c.state(), State::Open, "{leaf} {suite}");
    let profile = if cfg!(debug_assertions) { "debug" } else { "release" };
    eprintln!("handshake {leaf} {suite} ({profile}): {} ms", t.as_millis());
    assert_eq!(c.write(b"GET /big.txt HTTP/1.0\r\n\r\n"), Ok(25));
    let t = Instant::now();
    let got = read_all(&mut c, &mut s);
    eprintln!("100 KiB {suite} ({profile}): {} ms", t.elapsed().as_millis());
    assert_eq!(c.state(), State::Closed);
    let body = got.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
    assert!(got.starts_with(b"HTTP/1.0 200 ok"));
    assert_eq!(got.len() - body, 100 * 1024);
    assert!(got[body..].iter().enumerate().all(|(i, &b)| b == b'a' + (i % 26) as u8));
    // Our close_notify goes out too.
    c.close();
    let _ = s.write_all(c.output());
}

#[test]
fn openssl_chacha20_ecdsa() {
    https_get("leaf", true, "TLS_CHACHA20_POLY1305_SHA256");
}

#[test]
fn openssl_aes128gcm_ecdsa() {
    https_get("leaf", true, "TLS_AES_128_GCM_SHA256");
}

#[test]
fn openssl_rsa_pss_leaf() {
    https_get("pss", false, "TLS_CHACHA20_POLY1305_SHA256");
}

#[test]
fn openssl_p384_leaf() {
    https_get("p384", true, "TLS_AES_128_GCM_SHA256");
}

/// Both suites offered: ChaCha20 is ours first, but the server chooses.
#[test]
fn openssl_default_suites() {
    if !have_openssl() {
        return;
    }
    let srv = server("leaf", true, &["-tls1_3", "-www"], false);
    let (mut c, mut s, _) = handshake(&srv, "test.arcane", Y2030, &[ROOT]);
    assert_eq!(c.state(), State::Open);
    assert!([AES_128_GCM, CHACHA20_POLY1305].contains(&c.c.write.suite));
    c.write(b"GET / HTTP/1.0\r\n\r\n").unwrap();
    let got = read_all(&mut c, &mut s);
    assert!(got.starts_with(b"HTTP/1.0 200 ok"));
}

/// 100 KiB up and back through `-rev`, then close_notify both ways.
#[test]
fn openssl_echo() {
    if !have_openssl() {
        return;
    }
    let srv = server("leaf", true, &["-tls1_3", "-rev"], false);
    let (mut c, mut s, _) = handshake(&srv, "test.arcane", Y2030, &[ROOT]);
    assert_eq!(c.state(), State::Open);
    let mut sent = vec![];
    let mut want = vec![];
    for i in 0..100 {
        let line: Vec<u8> = (0..1023).map(|j| b'a' + ((i + j) % 26) as u8).collect();
        sent.extend_from_slice(&line);
        sent.push(b'\n');
        want.extend(line.iter().rev());
        want.push(b'\n');
    }
    let mut at = 0;
    let mut got = vec![];
    let mut buf = vec![0u8; 4096];
    pump(&mut c, &mut s, &[], |c| {
        if at < sent.len() {
            at += c.write(&sent[at..]).unwrap();
        }
        while let Ok(n) = c.read(&mut buf) {
            if n == 0 {
                break;
            }
            got.extend_from_slice(&buf[..n]);
        }
        got.len() >= want.len()
    });
    assert_eq!(got.len(), want.len());
    assert!(got == want);
    c.write(b"CLOSE\n").unwrap();
    let rest = read_all(&mut c, &mut s);
    assert!(rest.is_empty() || rest.ends_with(b"\n"));
    assert_eq!(c.state(), State::Closed);
    assert_eq!(c.read(&mut buf), Ok(0));
}

#[test]
fn openssl_key_update() {
    if !have_openssl() {
        return;
    }
    let mut srv = server("leaf", true, &["-tls1_3"], true);
    let (mut c, mut s, _) = handshake(&srv, "test.arcane", Y2030, &[ROOT]);
    assert_eq!(c.state(), State::Open);
    let mut stdin = srv.child.stdin.take().unwrap();
    let stdout = srv.child.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    // "K": a KeyUpdate asking for ours. Then data under the new keys.
    stdin.write_all(b"K\n").unwrap();
    std::thread::sleep(Duration::from_millis(200));
    stdin.write_all(b"after the update\n").unwrap();
    stdin.flush().unwrap();
    let mut got = vec![];
    let mut buf = [0u8; 256];
    pump(&mut c, &mut s, &[], |c| {
        while let Ok(n) = c.read(&mut buf) {
            if n == 0 {
                break;
            }
            got.extend_from_slice(&buf[..n]);
        }
        got.ends_with(b"after the update\n")
    });
    assert!(got.ends_with(b"after the update\n"), "{:?}", String::from_utf8_lossy(&got));
    // Our data under our new keys: the server prints it.
    c.write(b"ping from arcane\n").unwrap();
    s.write_all(c.output()).unwrap();
    let n = c.output().len();
    c.sent(n);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let line = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())).expect("server printed nothing");
        if line.contains("ping from arcane") {
            break;
        }
    }
    assert_eq!(c.state(), State::Open);
}

fn expect_failure(leaf: &str, chain: bool, extra: &[&str], host: &str, now: i64, roots: &[&[u8]], want: Error) {
    if !have_openssl() {
        return;
    }
    let srv = server(leaf, chain, extra, false);
    let (c, _s, _) = handshake(&srv, host, now, roots);
    assert_eq!(c.state(), State::Failed(want), "{leaf} {host}");
}

#[test]
fn openssl_untrusted() {
    expect_failure("leaf", true, &["-tls1_3", "-www"], "test.arcane", Y2030, &[], Error::Untrusted);
}

#[test]
fn openssl_expired() {
    expect_failure("leaf", true, &["-tls1_3", "-www"], "test.arcane", Y2060, &[ROOT], Error::Expired);
}

#[test]
fn openssl_wrong_host() {
    expect_failure("leaf", true, &["-tls1_3", "-www"], "other.arcane", Y2030, &[ROOT], Error::WrongHost);
}

#[test]
fn openssl_ip_host() {
    // The leaf names 10.0.2.2, not 127.0.0.1; no SNI is sent for either.
    expect_failure("leaf", true, &["-tls1_3", "-www"], "127.0.0.1", Y2030, &[ROOT], Error::WrongHost);
}

#[test]
fn openssl_tls12_only() {
    expect_failure("leaf", true, &["-tls1_2", "-www"], "test.arcane", Y2030, &[ROOT], Error::Failed);
}

#[test]
fn openssl_corrupted_record() {
    if !have_openssl() {
        return;
    }
    let srv = server("leaf", true, &["-tls1_3", "-WWW"], false);
    let (mut c, mut s, _) = handshake(&srv, "test.arcane", Y2030, &[ROOT]);
    assert_eq!(c.state(), State::Open);
    c.write(b"GET /big.txt HTTP/1.0\r\n\r\n").unwrap();
    s.write_all(c.output()).unwrap();
    let n = c.output().len();
    c.sent(n);
    // Wait for plenty of bytes, then flip one in the middle.
    let mut data = vec![];
    let mut buf = vec![0u8; 65536];
    while data.len() < 40000 {
        let n = s.read(&mut buf).unwrap();
        assert!(n > 0);
        data.extend_from_slice(&buf[..n]);
    }
    // 8 bytes: more than a record header, so some record's MAC breaks.
    for b in &mut data[30000..30008] {
        *b ^= 0xff;
    }
    feed(&mut c, &data, &[]);
    assert_eq!(c.state(), State::Failed(Error::Failed));
}

#[test]
fn client_size() {
    let size = core::mem::size_of::<Client>();
    eprintln!("Client: {size} bytes");
    assert!(size < 100 * 1024);
}

#[test]
fn idle_and_closed_clients() {
    let mut c = new_client();
    assert_eq!(c.state(), State::Closed);
    assert!(c.output().is_empty());
    assert_eq!(c.input(b"anything", &[]), 8);
    assert_eq!(c.write(b"x"), Err(Error::Failed));
    let mut buf = [0u8; 4];
    assert_eq!(c.read(&mut buf), Ok(0));
    c.close();
    assert!(c.output().is_empty());
    // Closed during the handshake: close_notify in the clear.
    c.start("test.arcane", &[1; 64], 0);
    assert_eq!(c.state(), State::Handshake);
    drain(&mut c);
    c.close();
    assert_eq!(c.state(), State::Closed);
    assert_eq!(c.output(), &[21, 3, 3, 0, 2, 1, 0]);
    // A host name too long.
    c.start(&"a".repeat(300), &[1; 64], 0);
    assert_eq!(c.state(), State::Failed(Error::Failed));
}

#[test]
fn our_client_hello() {
    let mut c = new_client();
    c.start("test.arcane.", &[5; 64], 0);
    let hello = c.output().to_vec();
    assert_eq!(&hello[..3], &[22, 3, 1]);
    // The suites, ChaCha20 first; SNI without the trailing dot.
    assert!(hello.windows(6).any(|w| w == [0, 4, 0x13, 0x03, 0x13, 0x01]));
    assert!(hello.windows(9).any(|w| w == *b"test.arcane"));
    assert!(!hello.windows(10).any(|w| w == *b"test.arcane."));
    // A 32-byte session id that is not the random bytes.
    assert_eq!(hello[5 + 38], 32);
    assert_ne!(&hello[5 + 39..5 + 71], &[5; 32]);
    // No SNI for an address.
    for ip in ["10.0.2.2", "2001:db8::1"] {
        let mut c = new_client();
        c.start(ip, &[5; 64], 0);
        assert_eq!(c.output().len(), hello.len() - 9 - 9, "{ip}");
    }
}

#[test]
fn certificate_verify_schemes() {
    use super::handshake::{scheme_alg, KEY_P256, KEY_P384, KEY_RSA};
    use crate::crypto::Hash;
    assert_eq!(scheme_alg(0x0403, KEY_P256), Some(SigAlg::Ecdsa(Hash::Sha256)));
    assert_eq!(scheme_alg(0x0503, KEY_P384), Some(SigAlg::Ecdsa(Hash::Sha384)));
    assert_eq!(scheme_alg(0x0804, KEY_RSA), Some(SigAlg::RsaPss(Hash::Sha256)));
    assert_eq!(scheme_alg(0x0805, KEY_RSA), Some(SigAlg::RsaPss(Hash::Sha384)));
    assert_eq!(scheme_alg(0x0806, KEY_RSA), Some(SigAlg::RsaPss(Hash::Sha512)));
    // PKCS#1 never; the curve must match; PSS needs an RSA key.
    for (scheme, kind) in [
        (0x0401, KEY_RSA),
        (0x0501, KEY_RSA),
        (0x0601, KEY_RSA),
        (0x0403, KEY_P384),
        (0x0503, KEY_P256),
        (0x0804, KEY_P256),
        (0x0403, KEY_RSA),
        (0x0809, KEY_RSA),
        (0x0403, 0),
    ] {
        assert_eq!(scheme_alg(scheme, kind), None, "{scheme:04x} {kind}");
    }
}

#[test]
fn check_signatures() {
    use crate::x509::Cert;
    let root_key = Cert::parse(ROOT).unwrap().key;
    let inter = Cert::parse(include_bytes!("../x509/testdata/inter.der")).unwrap();
    let leaf = Cert::parse(include_bytes!("../x509/testdata/leaf.der")).unwrap();
    let pss = Cert::parse(include_bytes!("../x509/testdata/pss.der")).unwrap();
    let p384 = Cert::parse(include_bytes!("../x509/testdata/p384.der")).unwrap();
    // RSA PKCS#1, RSA-PSS, ECDSA with SHA-256 and SHA-384.
    assert!(check(&root_key, inter.sig_alg, inter.tbs, inter.sig));
    assert!(check(&root_key, pss.sig_alg, pss.tbs, pss.sig));
    assert!(check(&inter.key, leaf.sig_alg, leaf.tbs, leaf.sig));
    assert!(check(&inter.key, p384.sig_alg, p384.tbs, p384.sig));
    // A changed byte, the wrong key, the wrong algorithm.
    let mut tbs = leaf.tbs.to_vec();
    tbs[10] ^= 1;
    assert!(!check(&inter.key, leaf.sig_alg, &tbs, leaf.sig));
    assert!(!check(&root_key, leaf.sig_alg, leaf.tbs, leaf.sig));
    assert!(!check(&inter.key, SigAlg::RsaPkcs1(crate::crypto::Hash::Sha256), leaf.tbs, leaf.sig));
    assert!(!check(&root_key, SigAlg::RsaPss(crate::crypto::Hash::Sha256), inter.tbs, inter.sig));
}

#[test]
fn mozilla_roots() {
    let mut n = 0;
    let mut parsed = 0;
    crate::x509::each_cert(ROOTS, |c| {
        n += 1;
        if crate::x509::Cert::parse(c).is_some() {
            parsed += 1;
        }
    });
    assert_eq!(n, 117);
    assert!(parsed > 100, "{parsed}");
}

// From the security review of M15.

#[test]
fn write_after_a_key_update_in_a_full_output() {
    let mut c = rfc_open();
    let mut s = new_keys(AES_128_GCM, &server_ap_secret());
    let big = vec![0u8; 100000];
    assert!(c.write(&big).unwrap() > 0);
    // The KeyUpdate answer goes into the room kept for it.
    feed(&mut c, &seal(&mut s, HANDSHAKE, &[24, 0, 0, 1, 1]), &[]);
    assert!(c.output().len() > OUT - RESERVE);
    assert_eq!(c.write(b"x"), Ok(0), "nothing more until the output drains");
    assert!(c.output().len() <= OUT);
}
