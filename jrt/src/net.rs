//! TCP connections, plain or TLS 1.3 (jinxed does the TLS: certificates are
//! checked against its roots and `/arcane/system/certs.pem`). Every wait has
//! jinxed's time limit, so nothing here hangs for ever.
//!
//! Errors are jinxed's negative codes (`jinxed/src/net.rs`); `error_text`
//! names them.

use lang::t;

use crate::sys::{call, Value, CLOSE, CONNECT, CONNECT_TLS, NET_STATUS, PING, RECEIVE, SEND};

pub const NO_NETWORK: i64 = -1;
pub const NOT_FOUND: i64 = -2;
pub const REFUSED: i64 = -3;
pub const TIMED_OUT: i64 = -4;
pub const CLOSED: i64 = -5;
pub const BAD_ARGUMENT: i64 = -6;
pub const BUSY: i64 = -7;
pub const UNTRUSTED: i64 = -8;
pub const EXPIRED: i64 = -9;
pub const WRONG_HOST: i64 = -10;
pub const SECURE_FAILED: i64 = -11;

/// An error code in plain words.
pub fn error_text(code: i64) -> &'static str {
    match code {
        NO_NETWORK => t!("no network"),
        NOT_FOUND => t!("name not found"),
        REFUSED => t!("connection refused"),
        TIMED_OUT => t!("timed out"),
        CLOSED => t!("connection closed"),
        BAD_ARGUMENT => t!("bad argument"),
        BUSY => t!("too many connections"),
        UNTRUSTED => t!("certificate not trusted"),
        EXPIRED => t!("certificate expired"),
        WRONG_HOST => t!("certificate is for another name"),
        SECURE_FAILED => t!("secure connection failed"),
        _ => t!("network error"),
    }
}

/// jinxed's answer: the value, or the error's code.
fn result(v: u64) -> Result<u64, i64> {
    if (v as i64) < 0 {
        Err(v as i64)
    } else {
        Ok(v)
    }
}

/// A connection; closed when dropped.
pub struct Conn {
    sock: u64,
}

/// Connects to `host` (a name or a.b.c.d) on `port`; with `tls`, a TLS 1.3
/// connection whose certificate jinxed checked for `host`.
pub fn connect(host: &str, port: u16, tls: bool) -> Result<Conn, i64> {
    let h = Value::of(host.as_bytes());
    let n = if tls { CONNECT_TLS } else { CONNECT };
    let sock = result(unsafe { call(n, h.addr(), port as u64, 0) })?;
    Ok(Conn { sock })
}

impl Conn {
    /// Sends all of `data`.
    pub fn send(&self, data: &[u8]) -> Result<(), i64> {
        let v = Value::of(data);
        let n = result(unsafe { call(SEND, self.sock, v.addr(), data.len() as u64) })?;
        if n as usize == data.len() {
            Ok(())
        } else {
            Err(CLOSED)
        }
    }

    /// Waits for bytes: how many came into `buf`; 0 when the other side
    /// ended the connection. On TLS, a stream that stops with no proper
    /// end (someone cut it) is `CLOSED`.
    pub fn receive(&self, buf: &mut [u8]) -> Result<usize, i64> {
        let mut v = Value::zeroed(buf.len());
        let n = result(unsafe { call(RECEIVE, self.sock, v.addr(), 0) })? as usize;
        let n = n.min(buf.len());
        buf[..n].copy_from_slice(&v.bytes_mut()[..n]);
        Ok(n)
    }

    pub fn close(self) {
        // Drop closes it.
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        unsafe { call(CLOSE, self.sock, 0, 0) };
    }
}

/// The round trip to `host` in ms.
pub fn ping(host: &str) -> Result<u64, i64> {
    let h = Value::of(host.as_bytes());
    result(unsafe { call(PING, h.addr(), 0, 0) })
}

/// The network: 1 with an address, 0 still waiting for one, -1 no card.
pub fn status() -> i64 {
    unsafe { call(NET_STATUS, 0, 0, 0) as i64 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_have_names() {
        assert_eq!(error_text(EXPIRED), "certificate expired");
        assert_eq!(error_text(UNTRUSTED), "certificate not trusted");
        assert_eq!(error_text(WRONG_HOST), "certificate is for another name");
        assert_eq!(error_text(SECURE_FAILED), "secure connection failed");
        assert_eq!(error_text(-99), "network error");
        assert_eq!(result(u64::MAX - 4), Err(CLOSED));
        assert_eq!(result(3), Ok(3));
    }
}
