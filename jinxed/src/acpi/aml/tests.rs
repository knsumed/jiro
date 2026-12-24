use super::*;

const OPS: &[u8] = include_bytes!("../fixtures/ops.aml");

/// A machine with nothing in it but memory, ports and time.
pub struct Bare {
    pub memory: Vec<u8>,
    pub ports: Vec<u8>,
    pub us: u64,
    /// Accesses to memory; who has the lock shared with the firmware.
    pub count: u32,
    pub firmware: bool,
    pub locks: i32,
}

impl Bare {
    pub fn new() -> Bare {
        Bare { memory: vec![0; 0x1_0000], ports: vec![0; 0x1_0000], us: 0, count: 0, firmware: false, locks: 0 }
    }
}

fn piece(m: &mut [u8], at: usize, size: usize, write: Option<u64>) -> Option<u64> {
    let m = m.get_mut(at..at.checked_add(size)?)?;
    if let Some(v) = write {
        m.copy_from_slice(&v.to_le_bytes()[..size]);
    }
    let mut v = [0; 8];
    v[..size].copy_from_slice(m);
    Some(u64::from_le_bytes(v))
}

impl Host for Bare {
    fn memory(&mut self, at: u64, size: usize, write: Option<u64>) -> Option<u64> {
        self.count += 1;
        piece(&mut self.memory, usize::try_from(at).ok()?, size, write)
    }
    fn port(&mut self, at: u16, size: usize, write: Option<u32>) -> Option<u32> {
        piece(&mut self.ports, at as usize, size, write.map(|w| w as u64)).map(|v| v as u32)
    }
    fn delay(&mut self, us: u32) {
        self.us += us as u64;
    }
    fn ticks(&mut self) -> u64 {
        self.us * 10
    }
    fn lock(&mut self, take: bool) -> bool {
        if self.firmware {
            assert!(take, "it is not jinxed's to give back");
            return false;
        }
        self.locks += if take { 1 } else { -1 };
        assert!((0..=1).contains(&self.locks));
        true
    }
}

pub fn arena(code: usize) -> &'static mut [u64] {
    Vec::leak(vec![0; arena_words(code)])
}

pub fn loaded(tables: &[&[u8]], h: &mut impl Host) -> Machine<'static> {
    let code = tables.iter().map(|t| t.len()).sum();
    let mut m = Machine::new(arena(code), code).unwrap();
    for t in tables {
        assert!(m.add(t));
    }
    assert!(m.load(h));
    m
}

#[test]
fn the_operations_give_what_acpica_says() {
    let mut h = Bare::new();
    let mut m = loaded(&[OPS], &mut h);
    let r = m.call(m.find("MAIN").unwrap(), &[], &mut h);
    assert_eq!(r, Ok(Val::Int(0)), "the number of the check that is wrong");
}

/// Numbers that look like chance, always the same.
fn chance(seed: &mut u64) -> usize {
    *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
    (*seed >> 33) as usize
}

/// Every method of a machine is called, whatever its table is worth.
fn call_all(tables: &[&[u8]], h: &mut Bare) {
    let code = tables.iter().map(|t| t.len()).sum();
    let mut m = Machine::new(arena(code), code).unwrap();
    m.ec = Some(super::super::ec::Ec::new(0x62, 0x66));
    for t in tables {
        m.add(t);
    }
    m.load(h);
    let mut at = ROOT;
    while let Some(id) = m.walk(at, true) {
        at = id;
        m.start(id, &[3, 1, 0], h);
        // Long enough for what matters; a loop ends by its count.
        for _ in 0..20 {
            match m.run(1000, h) {
                Run::Done(v) => {
                    m.count(v);
                    m.text_at(v, 0, h);
                    break;
                }
                Run::Failed(_) => break,
                _ => {}
            }
        }
    }
}

#[test]
fn tables_with_wrong_bytes_break_nothing() {
    let laptop: &[u8] = include_bytes!("../fixtures/laptop.aml");
    let mut seed = 1;
    let mut h = Bare::new();
    for round in 0..600 {
        let mut t = if round % 2 == 0 { OPS.to_vec() } else { laptop.to_vec() };
        for _ in 0..1 + round % 7 {
            let at = 36 + chance(&mut seed) % (t.len() - 36);
            match chance(&mut seed) % 4 {
                0 => t[at] = chance(&mut seed) as u8,
                1 => t[at] ^= 1 << (chance(&mut seed) % 8),
                2 => t.truncate(at.max(40)),
                // Pieces in the wrong place, which are good code still.
                _ => {
                    let from = 36 + chance(&mut seed) % (t.len() - 36);
                    let n = (chance(&mut seed) % 40).min(t.len() - from.max(at));
                    t.copy_within(from..from + n, at);
                }
            }
            if t.len() < 60 {
                break;
            }
        }
        call_all(&[&t], &mut h);
    }
}

/// A table with this AML in it.
fn table(aml: &[u8]) -> Vec<u8> {
    let mut t = vec![2; 36];
    t.extend_from_slice(aml);
    t
}

#[test]
fn code_without_end_is_stopped() {
    let mut h = Bare::new();
    // Method (LOOP) { While (One) {} }, Method (SELF) { SELF () },
    // Method (WAIT) { While (One) { Sleep (100) } }
    let t = table(b"\x14\x09LOOP\x00\xA2\x02\x01\x14\x0ASELF\x00SELF\x14\x0DWAIT\x00\xA2\x06\x01\x5B\x22\x0A\x64");
    let mut m = loaded(&[&t], &mut h);
    assert_eq!(m.skipped, 0);
    for (name, why) in [("LOOP", Error::TooLong), ("SELF", Error::Deep), ("WAIT", Error::TooLong)] {
        assert_eq!(m.call(m.find(name).unwrap(), &[], &mut h), Err(why), "{name}");
    }
    assert!(h.us <= 6_000_000);
    // Expressions and packages in one another without end.
    for op in [&b"\x92"[..], b"\x72", b"\x83", b"\x12\x3F\x01", b"\xA0\x3F", b"\x5B\x12", b"\x10\x3FAAAA"] {
        let deep = table(&op.repeat(4000));
        let mut m = Machine::new(arena(deep.len()), deep.len()).unwrap();
        m.add(&deep);
        m.load(&mut h);
    }
    // Tables too short to be ones, and more code than there is room for.
    let mut m = Machine::new(arena(10), 10).unwrap();
    assert!(!m.add(&[0; 35]) && !m.add(&[0; 47]) && m.add(&[0; 46]));
    assert!(Machine::new(&mut [0; 100], 10).is_none());
    assert!(Machine::new(&mut [], CODE_MAX + 1).is_none());
}

#[test]
fn one_write_of_a_field_makes_so_many_accesses() {
    let mut h = Bare::new();
    let mut m = loaded(&[include_bytes!("../fixtures/index.aml")], &mut h);
    assert!(m.skipped == 1 && m.find("MORE").is_none());
    let mut count = |name: &str| {
        h.count = 0;
        let node = m.find(name).unwrap();
        (m.call(node, &[], &mut h), h.count)
    };
    assert_eq!(count("WLNG"), (Ok(Val::Int(1)), 65535));
    let (r, n) = count("WMNY");
    assert!(r == Err(Error::Bounds) && n <= 1 << 17, "{r:?} {n}");
}

#[test]
fn a_lock_the_firmware_keeps() {
    let mut h = Bare::new();
    let mut m = loaded(&[include_bytes!("../fixtures/index.aml")], &mut h);
    let (field, acquire) = (m.find("WLCK").unwrap(), m.find("ACQU").unwrap());
    h.firmware = true;
    assert_eq!(m.call(field, &[], &mut h), Err(Error::Region));
    assert_eq!((h.memory[0], m.call(acquire, &[], &mut h)), (0, Ok(Val::Int(7))));
    h.firmware = false;
    assert_eq!(m.call(field, &[], &mut h), Ok(Val::Int(1)));
    assert_eq!((h.memory[0], m.call(acquire, &[], &mut h), h.locks), (5, Ok(Val::Int(1)), 0));
}

#[test]
fn a_length_that_ends_too_early() {
    let mut h = Bare::new();
    // A buffer, a method, a processor and a loop shorter than what they
    // begin with; what is good before and after them is there.
    for bad in [&b"\x08BUFF\x11\x02\x0B\x01\x00\xFF"[..], b"\x14\x05METH\x00", b"\x5B\x83\x05CPU0\x00\x00\x00\x00\x00\x00", b"\xA2\x02\x0B\x01\x00"] {
        let t = [b"\x08GOOD\x01", bad, b"\x08LAST\x01"].concat();
        let m = loaded(&[&table(&t)], &mut h);
        assert!(m.skipped > 0 && m.find("GOOD").is_some(), "{bad:?}");
        assert!(["BUFF", "METH", "CPU0"].iter().all(|n| m.find(n).is_none()), "{bad:?}");
    }
}

#[test]
fn a_call_goes_on_where_it_was_left() {
    let mut h = Bare::new();
    let mut m = loaded(&[OPS], &mut h);
    let node = m.find("MAIN").unwrap();
    m.start(node, &[], &mut h);
    let mut slices = 0;
    let v = loop {
        match m.run(1000, &mut h) {
            Run::More => slices += 1,
            r => break r,
        }
    };
    assert_eq!(v, Run::Done(Val::Int(0)));
    assert!(slices > 50, "{slices}");
}

#[test]
fn a_sleep_is_the_callers_to_wait() {
    let mut h = Bare::new();
    // Method (WAIT, 1) { Sleep (Arg0) Return (Arg0) }
    let mut m = loaded(&[&table(b"\x14\x0BWAIT\x01\x5B\x22\x68\xA4\x68")], &mut h);
    let node = m.find("WAIT").unwrap();
    m.start(node, &[70], &mut h);
    assert_eq!(m.run(100, &mut h), Run::Sleep(70));
    assert_eq!(h.us, 0);
    assert_eq!(m.run(100, &mut h), Run::Done(Val::Int(70)));
}
