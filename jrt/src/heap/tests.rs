use super::*;

/// jinxed's heap, in a host buffer: chunks one after another, each after an
/// 8-byte length word, up to `limit` bytes.
struct Fake {
    mem: Vec<u64>,
    next: usize,
    limit: usize,
    calls: usize,
}

impl Fake {
    fn new(limit: usize) -> Fake {
        Fake { mem: vec![0; limit / 8], next: 0, limit, calls: 0 }
    }
}

impl Source for Fake {
    fn grow(&mut self, n: usize) -> *mut u8 {
        assert_eq!(n % 8, 0);
        if self.next + 8 + n > self.limit {
            return null_mut();
        }
        self.calls += 1;
        let base = self.mem.as_mut_ptr() as usize;
        let at = base + self.next;
        unsafe { *(at as *mut usize) = n };
        self.next += 8 + n;
        (at + 8) as *mut u8
    }
}

fn heap(limit: usize) -> State<Fake> {
    State::new(Fake::new(limit))
}

fn layout(n: usize) -> Layout {
    Layout::from_size_align(n, 8).unwrap()
}

/// A tiny random number generator (xorshift), so the test is the same
/// every run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

#[test]
fn small_and_big_blocks_are_aligned_and_separate() {
    let mut h = heap(8 << 20);
    let mut got = vec![];
    for n in [1, 8, 16, 17, 100, 2048, 2049, 5000, 70_000] {
        let p = unsafe { h.alloc(layout(n)) };
        assert!(!p.is_null());
        assert_eq!(p as usize % 16, 0, "{n}");
        unsafe { core::ptr::write_bytes(p, n as u8, n) };
        got.push((p, n));
    }
    for &(p, n) in &got {
        assert!(unsafe { core::slice::from_raw_parts(p, n) }.iter().all(|&b| b == n as u8), "{n} was overwritten");
    }
    for (p, n) in got {
        unsafe { h.dealloc(p, layout(n)) };
    }
    assert_eq!(h.stats().in_use, 0);
}

#[test]
fn freed_memory_is_used_again() {
    // 200 MiB in 1 MiB blocks from 4 MiB of memory.
    let mut h = heap(4 << 20);
    for _ in 0..200 {
        let p = unsafe { h.alloc(layout(1 << 20)) };
        assert!(!p.is_null());
        unsafe { h.dealloc(p, layout(1 << 20)) };
    }
    assert!(h.stats().from_jinxed <= 3 << 20, "{:?}", h.stats());
    // Small blocks too.
    for _ in 0..10_000 {
        let ps: Vec<_> = (0..64).map(|i| unsafe { h.alloc(layout(16 + i * 30)) }).collect();
        for (i, p) in ps.into_iter().enumerate() {
            unsafe { h.dealloc(p, layout(16 + i * 30)) };
        }
    }
    assert!(h.stats().from_jinxed <= 3 << 20);
}

#[test]
fn freed_neighbours_merge() {
    let mut h = heap(4 << 20);
    let ps: Vec<_> = (0..8).map(|_| unsafe { h.alloc(layout(300_000)) }).collect();
    let taken = h.stats().from_jinxed;
    // Free them in an odd order; then one block of all of it fits.
    for i in [1, 3, 0, 2, 7, 5, 6, 4] {
        unsafe { h.dealloc(ps[i], layout(300_000)) };
    }
    let p = unsafe { h.alloc(layout(2_300_000)) };
    assert!(!p.is_null());
    assert_eq!(h.stats().from_jinxed, taken, "no new memory");
}

#[test]
fn chunks_that_follow_each_other_join() {
    let mut h = heap(16 << 20);
    // Two chunks' worth in one block: only if the chunks joined.
    let a = unsafe { h.alloc(layout(600_000)) };
    let b = unsafe { h.alloc(layout(600_000)) };
    unsafe {
        h.dealloc(a, layout(600_000));
        h.dealloc(b, layout(600_000));
    }
    let c = unsafe { h.alloc(layout(1_900_000)) };
    assert!(!c.is_null());
    unsafe { h.dealloc(c, layout(1_900_000)) };
    let d = unsafe { h.alloc(layout(2_000_000)) };
    assert!(!d.is_null());
    assert!(h.stats().from_jinxed <= 3 << 20, "{:?}", h.stats());
}

#[test]
fn a_growing_vec_grows_in_place() {
    let mut h = heap(16 << 20);
    let mut n = 4096;
    let mut p = unsafe { h.alloc(layout(n)) };
    unsafe { core::ptr::write_bytes(p, 7, n) };
    let first = p;
    while n < 8 << 20 {
        p = unsafe { h.realloc(p, layout(n), n * 2) };
        assert!(!p.is_null());
        assert!(unsafe { core::slice::from_raw_parts(p, n) }.iter().all(|&b| b == 7));
        unsafe { core::ptr::write_bytes(p.add(n), 7, n) };
        n *= 2;
    }
    assert_eq!(p, first, "never moved");
    assert!(h.stats().from_jinxed <= 10 << 20, "{:?}", h.stats());
    // Shrinking keeps it, and frees the rest.
    let q = unsafe { h.realloc(p, layout(n), 3000) };
    assert_eq!(q, p);
    let other = unsafe { h.alloc(layout(1 << 20)) };
    assert!((other as usize) > p as usize && (other as usize) < p as usize + (1 << 20), "the freed tail is used");
}

#[test]
fn big_alignments() {
    let mut h = heap(4 << 20);
    for align in [32, 64, 4096] {
        let l = Layout::from_size_align(100, align).unwrap();
        let p = unsafe { h.alloc(l) };
        assert_eq!(p as usize % align, 0);
        unsafe { h.dealloc(p, l) };
    }
    assert_eq!(h.stats().in_use, 0);
}

#[test]
fn out_of_memory_is_null() {
    let mut h = heap(2 << 20);
    assert!(unsafe { h.alloc(layout(3 << 20)) }.is_null());
    let p = unsafe { h.alloc(layout(1 << 20)) };
    assert!(!p.is_null(), "a smaller one still fits");
}

#[test]
fn random_work_keeps_every_block_whole() {
    let mut h = heap(64 << 20);
    let mut rng = Rng(0x2545F4914F6CDD1D);
    let mut live: Vec<(*mut u8, usize, u8)> = vec![];
    for step in 0..100_000 {
        let r = rng.next();
        if live.len() < 2000 && (r % 3 != 0 || live.is_empty()) {
            let n = match r % 10 {
                0..=6 => 1 + (r >> 8) as usize % 300,
                7 | 8 => 1 + (r >> 8) as usize % 5000,
                _ => 1 + (r >> 8) as usize % 200_000,
            };
            let p = unsafe { h.alloc(layout(n)) };
            assert!(!p.is_null(), "step {step}");
            let tag = (step % 251) as u8;
            unsafe { core::ptr::write_bytes(p, tag, n) };
            live.push((p, n, tag));
        } else {
            let i = (r >> 8) as usize % live.len();
            let (p, n, tag) = live.swap_remove(i);
            assert!(unsafe { core::slice::from_raw_parts(p, n) }.iter().all(|&b| b == tag), "step {step}");
            if r % 5 == 0 {
                // Resize, and check what was kept.
                let m = 1 + (r >> 20) as usize % 20_000;
                let q = unsafe { h.realloc(p, layout(n), m) };
                assert!(unsafe { core::slice::from_raw_parts(q, n.min(m)) }.iter().all(|&b| b == tag));
                unsafe { core::ptr::write_bytes(q, tag, m) };
                live.push((q, m, tag));
            } else {
                unsafe { h.dealloc(p, layout(n)) };
            }
        }
    }
    for (p, n, tag) in live {
        assert!(unsafe { core::slice::from_raw_parts(p, n) }.iter().all(|&b| b == tag));
        unsafe { h.dealloc(p, layout(n)) };
    }
    assert_eq!(h.stats().in_use, 0);
}
