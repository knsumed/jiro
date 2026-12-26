use super::*;

/// As `snd_pcm_hw_params_any`: everything may be.
fn any() -> [u8; PARAMS] {
    let mut p = [0xFF; PARAMS];
    for i in SAMPLE_BITS..20 {
        set(&mut p, i, 0, u32::MAX, 0);
    }
    p
}

fn set(p: &mut [u8; PARAMS], i: usize, min: u32, max: u32, flags: u32) {
    let at = INTERVALS + (i - SAMPLE_BITS) * 12;
    put32(p, at, min);
    put32(p, at + 4, max);
    put32(p, at + 8, flags);
}

fn got(p: &[u8; PARAMS], i: usize) -> (u32, u32, u32) {
    let at = INTERVALS + (i - SAMPLE_BITS) * 12;
    (get32(p, at), get32(p, at + 4), get32(p, at + 8))
}

#[test]
fn what_a_stream_may_be() {
    let mut p = any();
    refine(&mut p, false).unwrap();
    assert_eq!((get32(&p, MASKS), get32(&p, MASKS + 32), get32(&p, MASKS + 64)), (9, 4, 1));
    assert!(p[MASKS + 4..MASKS + 32].iter().all(|b| *b == 0));
    assert_eq!(got(&p, RATES), (48_000, 48_000, 4));
    assert_eq!(got(&p, CHANNELS), (2, 2, 4));
    assert_eq!(got(&p, PERIOD_SIZE), (480, 16_384, 4));
    assert_eq!(got(&p, PERIOD_TIME), (10_000, 341_334, 2), "a little less than");
    assert_eq!(got(&p, BUFFER_BYTES), (3840, 131_072, 4));
    assert_eq!(got(&p, PERIODS), (2, 68, 4));
    assert_ne!(get32(&p, 516) & 1 << RATES, 0);
    // Again: nothing changes.
    let was = p;
    refine(&mut p, false).unwrap();
    assert_eq!(get32(&p, 516), 0);
    assert_eq!(p[..512], was[..512]);
}

#[test]
fn a_shape_is_chosen() {
    // Firefox's: a period of 20 ms, a ring near 100 ms.
    let mut p = any();
    set(&mut p, PERIOD_TIME, 20_000, 20_000, 0);
    set(&mut p, BUFFER_TIME, 0, 100_000, 0);
    assert_eq!(refine(&mut p, true), Ok((960, 4800)));
    assert_eq!(got(&p, PERIODS), (5, 5, 4));
    assert_eq!(get32(&p, MASKS), 1, "one access");
    // 1024 frames are a time between two whole ones.
    let mut p = any();
    set(&mut p, PERIOD_SIZE, 1024, 1024, 4);
    assert_eq!(refine(&mut p, true), Ok((1024, 32_768)));
    assert_eq!(got(&p, PERIOD_TIME), (21_333, 21_334, 3));
    assert_eq!(refine(&mut p, true), Ok((1024, 32_768)), "its own answer");
    // A ring that not all periods make.
    let mut p = any();
    set(&mut p, BUFFER_SIZE, 5000, 5000, 0);
    assert_eq!(refine(&mut p, true), Ok((500, 5000)));
    let mut p = any();
    set(&mut p, PERIOD_SIZE, 1000, 1000, 0);
    set(&mut p, BUFFER_SIZE, 4500, u32::MAX, 0);
    refine(&mut p, false).unwrap();
    assert_eq!(got(&p, BUFFER_SIZE), (5000, 32_000, 4));
    // Bounds left out.
    let mut p = any();
    set(&mut p, PERIOD_SIZE, 480, 962, 3);
    refine(&mut p, false).unwrap();
    assert_eq!(got(&p, PERIOD_SIZE), (481, 961, 4));
}

#[test]
fn shapes_no_card_has() {
    for (i, min, max, flags) in [
        (RATES, 44_100, 44_100, 0),
        (RATES, 48_000, 50_000, 1),
        (CHANNELS, 1, 1, 0),
        (PERIOD_SIZE, 1, 479, 0),
        (PERIOD_SIZE, 0, 0, 2),
        (BUFFER_SIZE, 40_000, u32::MAX, 0),
        (BUFFER_SIZE, 4801, 4801, 0),
        (PERIODS, 1, 1, 0),
        (PERIODS, 7, 3, 0),
        (BUFFER_TIME, 0, u32::MAX, 8),
        (PERIOD_BYTES, u32::MAX, u32::MAX, 1),
    ] {
        let mut p = any();
        set(&mut p, i, min, max, flags);
        assert_eq!(refine(&mut p, true), Err(-EINVAL), "{i}: {min} to {max}, {flags}");
    }
    let mut p = any();
    put32(&mut p, MASKS + 32, !(1 << 2));
    assert_eq!(refine(&mut p, false), Err(-EINVAL), "not S16_LE");
}

fn random(seed: &mut u32) -> u32 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 17;
    *seed ^= *seed << 5;
    *seed
}

#[test]
fn anything_asked_ends_well() {
    let mut seed = 99;
    let mut chosen = 0;
    for _ in 0..100_000 {
        let mut p = any();
        for _ in 0..1 + random(&mut seed) % 4 {
            let i = PERIOD_TIME + random(&mut seed) as usize % 7;
            let shift = random(&mut seed) % 32;
            let (a, b) = (random(&mut seed) >> shift, random(&mut seed) >> shift);
            set(&mut p, i, a.min(b), if random(&mut seed) % 3 == 0 { u32::MAX } else { a.max(b) }, random(&mut seed) % 4);
        }
        let mut whole = p;
        let one = refine(&mut p, true);
        if let Ok((period, buffer)) = one {
            chosen += 1;
            assert!(period >= PERIOD_MIN && buffer <= BUFFER_MAX && buffer % period == 0 && buffer / period >= 2);
            assert_eq!(refine(&mut whole, false).map(|_| ()), Ok(()), "what can be chosen is not refused");
            // Linux's rule: what comes back is what may be, never more.
            assert!(got(&whole, PERIOD_SIZE).0 <= period && got(&whole, BUFFER_SIZE).1 >= buffer);
        }
    }
    assert!(chosen > 1000);
}

fn playing() -> Stream {
    let mut s = Stream::new(false);
    assert_eq!(s.prepare(), Err(-EBADFD));
    s.shape((480, 1920)).unwrap();
    assert_eq!(s.start(0, true), Err(-EBADFD));
    s.prepare().unwrap();
    s
}

#[test]
fn a_program_plays() {
    let mut s = playing();
    assert_eq!(s.start(0, true), Err(-EPIPE), "nothing to play");
    assert_eq!((s.avail(), s.next(5000)), (1920, (0, 1920)));
    let mut rules = [0; 136];
    put64(&mut rules, 16, 480);
    put64(&mut rules, 32, 960);
    put64(&mut rules, 40, 1920);
    s.rules(&mut rules).unwrap();
    assert_eq!(get64(&rules, 64) % 1920, 0);
    s.moved_by(480, 1);
    assert_eq!(s.state, State::Prepared);
    s.moved_by(480, 2);
    assert_eq!((s.state, s.started), (State::Running, 2));
    assert_eq!(s.card(480, 3), (0, 480));
    assert_eq!((s.waiting(), s.avail(), s.ready()), (480, 1440, Some(true)));
    s.moved_by(1440, 3);
    assert_eq!((s.avail(), s.ready(), s.next(9)), (0, Some(false), (480, 0)));
    s.pause(true, true).unwrap();
    assert!(!s.runs());
    s.pause(false, true).unwrap();
    for at in [480, 960, 1440] {
        assert_eq!(s.card(480, 4), (at, 480));
    }
    assert_eq!(s.drain(5), Ok(After::Wait));
    assert_eq!(s.may_move(), Err(-EBADFD));
    assert_eq!(s.card(480, 6), (0, 480));
    assert_eq!((s.state, s.drain(7)), (State::Setup, Ok(After::Done)));
    // It runs out.
    s.prepare().unwrap();
    s.moved_by(1000, 8);
    assert_eq!(s.card(480, 9).1, 480);
    assert_eq!(s.card(480, 9).1, 480);
    assert_eq!(s.card(480, 9), (960, 40), "the rest is silence");
    assert_eq!((s.state, s.may_move(), s.check(), s.ready()), (State::Xrun, Err(-EPIPE), Err(-EPIPE), None));
    s.prepare().unwrap();
    assert_eq!((s.avail(), s.waiting()), (1920, 0));
}

#[test]
fn a_program_records() {
    let mut s = Stream::new(true);
    s.shape((480, 960)).unwrap();
    s.prepare().unwrap();
    assert_eq!((s.avail(), s.ready()), (0, Some(false)));
    assert!(s.wanted(100));
    s.start(1, true).unwrap();
    assert_eq!(s.state, State::Running);
    assert_eq!(s.card(480, 2), (0, 480));
    assert_eq!((s.ready(), s.next(2000)), (Some(true), (0, 480)));
    s.moved_by(400, 2);
    assert_eq!(s.card(480, 3), (480, 480));
    assert_eq!(s.next(2000), (400, 560));
    assert_eq!(s.card(480, 3), (0, 480));
    assert_eq!(s.state, State::Xrun, "no one read it in time");
    s.prepare().unwrap();
    s.start(4, true).unwrap();
    s.card(480, 5);
    assert_eq!((s.drain(6), s.state), (Ok(After::Done), State::Draining));
    assert!(!s.runs());
    s.moved_by(480, 7);
    assert_eq!((s.state, s.may_move()), (State::Setup, Err(-EBADFD)));
}

#[test]
fn nothing_records_unasked() {
    let ready = || {
        let mut s = Stream::new(true);
        s.shape((480, 960)).unwrap();
        s.prepare().unwrap();
        s
    };
    let mut s = ready();
    // The program's own ways to start it: none does without leave.
    s.next(480);
    s.moved_by(0, 1);
    assert_eq!((s.start(1, false), s.state, s.heard), (Err(-EACCES), State::Prepared, false));
    s.start(1, true).unwrap();
    // It fell behind: it may go on. Taken back, paused or stopped: not.
    s.card(960, 2);
    s.card(960, 2);
    s.prepare().unwrap();
    assert_eq!((s.state, s.heard), (State::Prepared, true));
    s.start(3, true).unwrap();
    s.pause(true, false).unwrap();
    assert!(!s.heard);
    assert_eq!((s.pause(false, false), s.state), (Err(-EACCES), State::Paused));
    // One reads, the leave goes, another thread prepares.
    s.silence();
    assert_eq!(s.state, State::Xrun);
    s.prepare().unwrap();
    assert!(!s.heard && s.wanted(480) && s.start(4, false).is_err() && !s.runs());
    for stop in [|s: &mut Stream| s.stop(), |s: &mut Stream| s.drain(5).map(|_| ()), |s: &mut Stream| s.pause(true, false)] {
        let mut s = ready();
        s.start(4, true).unwrap();
        stop(&mut s).unwrap();
        s.prepare().unwrap();
        assert!(!s.heard && !s.runs());
    }
}

#[test]
fn both_sides_say_where_they_are() {
    let mut s = playing();
    let mut p = [0; 136];
    put64(&mut p, 72, 960);
    put64(&mut p, 80, 240);
    s.sync(&mut p, |ns| ns).unwrap();
    assert_eq!((s.waiting(), s.avail_min, s.state), (960, 240, State::Prepared), "it starts when told");
    s.start(1_500_000_000, true).unwrap();
    s.card(480, 2_500_000_000);
    p.fill(0xFF);
    put32(&mut p, 0, 1 | 2 | 4);
    s.sync(&mut p, |ns| ns).unwrap();
    assert_eq!((get32(&p, 8), get64(&p, 16), get64(&p, 24), get64(&p, 32), get64(&p, 72), get64(&p, 80)), (3, 480, 2, 500_000_000, 960, 240));
    // A place past the end of all places.
    put32(&mut p, 0, 0);
    put64(&mut p, 72, u64::MAX);
    assert_eq!(s.sync(&mut p, |ns| ns), Err(-EINVAL));
    // One far from the card's: nothing breaks.
    for appl in [480, 479, 1 << 29, 0, s.boundary - 1] {
        put32(&mut p, 0, 0);
        put64(&mut p, 72, appl);
        s.sync(&mut p, |ns| ns).unwrap();
        let (at, n) = s.next(u64::MAX);
        assert!(at + n <= 1920 && s.waiting() <= 1920);
        let mut t = s;
        let (at, n) = t.card(480, 1);
        assert!(at < 1920 && n <= 480);
        assert!(t.slide(u64::MAX, true).is_err() || t.waiting() <= 1920);
        let mut t = s;
        let moved = t.slide(u64::MAX, false).unwrap();
        assert!(moved <= 1920);
    }
    let mut p = [1; 152];
    s.status(&mut p, 100, |ns| ns);
    assert_eq!(get32(&p, 0), 3);
}

#[test]
fn positions_start_again_at_the_boundary() {
    for capture in [false, true] {
        let mut s = Stream::new(capture);
        s.shape((480, 1920)).unwrap();
        s.prepare().unwrap();
        (s.hw, s.appl) = (s.boundary - 480, s.boundary - 480);
        for _ in 0..8 {
            if capture {
                if s.wanted(1) {
                    s.start(0, true).unwrap();
                }
                s.card(480, 0);
            }
            assert_eq!(s.next(480).1, 480);
            s.moved_by(480, 0);
            if !capture {
                s.card(480, 0);
            }
            assert!(s.hw < s.boundary && s.appl < s.boundary);
            assert_eq!(s.waiting(), 0);
            s.state = State::Running;
        }
    }
}

#[test]
fn rules_that_make_no_sense() {
    let mut s = playing();
    for (at, v) in [(0, 2), (16, 0), (48, 4000), (56, 1), (72, 0x20010 | 3 << 32)] {
        let mut p = [0; 136];
        put64(&mut p, 16, 1);
        put64(&mut p, at, v);
        if at == 48 {
            put64(&mut p, 56, 1);
        }
        assert_eq!(s.rules(&mut p), Err(-EINVAL), "at {at}");
    }
}

#[test]
fn the_volume_is_a_control() {
    let (mut l, mut id) = ([0; 80], [9; 64]);
    assert_eq!((elem_list(&mut l, &mut id), get32(&l, 8), get32(&l, 12)), (None, 0, 1));
    put32(&mut l, 4, 5);
    put64(&mut l, 16, 0x1234);
    assert_eq!((elem_list(&mut l, &mut id), get32(&l, 8)), (Some(0x1234), 1));
    let mut i = [0; 272];
    assert!(!elem_info(&mut i));
    i[..64].copy_from_slice(&id);
    put32(&mut i, 0, 0);
    assert!(elem_info(&mut i), "by its name");
    assert_eq!((get32(&i, 0), get32(&i, 64), get32(&i, 88)), (1, 2, 100));
    let mut v = [0; 1224];
    put32(&mut v, 0, 1);
    assert!(elem_read(&mut v, 42));
    assert_eq!(get64(&v, 72), 42);
    assert_eq!(elem_write(&mut v), Some(Ok(42)));
    put64(&mut v, 72, 356);
    assert_eq!(elem_write(&mut v), Some(Err(-EINVAL)));
    put32(&mut v, 0, 2);
    assert_eq!(elem_write(&mut v), None);
    // A name that never ends.
    let mut v = [b'M'; 1224];
    put32(&mut v, 0, 0);
    put32(&mut v, 4, 2);
    v[8..16].fill(0);
    assert!(!elem_read(&mut v, 1));
    let mut c = [1; 376];
    card_info(&mut c, "USB audio");
    assert_eq!((&c[24..31], &c[40..50]), (&b"arcane\0"[..], &b"USB audio\0"[..]));
}
