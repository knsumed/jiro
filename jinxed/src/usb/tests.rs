use super::*;

fn qemu() -> Caps {
    Caps { caplen: 0x40, doorbells: 0x2000, runtime: 0x1000, slots: 16, ports: 8, scratchpad: 0 }
}

#[test]
fn registers_must_be_inside_the_mapping() {
    assert!(caps_fit(qemu(), 0x4000));
    assert!(!caps_fit(Caps { doorbells: 0x3FC0, ..qemu() }, 0x4000));
    assert!(!caps_fit(Caps { doorbells: 0xFFFF_FFFC, ..qemu() }, 0x10000));
    assert!(!caps_fit(Caps { runtime: 0x3FD0, ..qemu() }, 0x4000));
    assert!(!caps_fit(Caps { ports: 255, ..qemu() }, 0x1000));
    assert!(!caps_fit(Caps { caplen: 0, ..qemu() }, 0x4000));
    assert!(caps_fit(Caps { scratchpad: 512, ..qemu() }, 0x4000));
    assert!(!caps_fit(Caps { scratchpad: 513, ..qemu() }, 0x4000));
}

#[test]
fn a_transfer_reported_twice_queues_once() {
    let mut f = InFlight::default();
    f.queued(0x1000);
    assert!(f.ends(0x1000));
    f.queued(0x1010);
    // The second "success" for the first TRB.
    assert!(!f.ends(0x1000));
    assert!(f.ends(0x1010));
    assert!(!f.ends(0x1010));
}

mod hubs {
    use super::super::hub::*;

    /// A configuration: one interface (class, subclass, protocol) and an
    /// interrupt IN endpoint 1 of 8 bytes every 10 ms.
    fn config(class: (u8, u8, u8)) -> Vec<u8> {
        let mut d = vec![9, 2, 0, 0, 1, 1, 0, 0xA0, 50];
        d.extend([9, 4, 0, 0, 1, class.0, class.1, class.2, 0]);
        d.extend([7, 5, 0x81, 3, 8, 0, 10]);
        let n = d.len() as u16;
        d[2..4].copy_from_slice(&n.to_le_bytes());
        d
    }

    #[test]
    fn keyboards_mice_and_hubs() {
        let k = interface(&config((3, 1, 1))).unwrap();
        assert_eq!(k, (1, Interface { class: Class::Keyboard, number: 0, endpoint: Some((1, 8, 10)), bulk_in: None, bulk_out: None }));
        assert_eq!(interface(&config((3, 1, 2))).unwrap().1.class, Class::Mouse);
        assert_eq!(interface(&config((9, 0, 0))).unwrap().1.class, Class::Hub);
        assert_eq!(interface(&config((8, 6, 0x50))).unwrap().1.class, Class::Storage);
        assert_eq!(interface(&config((8, 6, 0x62))), None, "UAS, not yet");
        assert_eq!(interface(&[9, 2, 9, 0]), None, "too short");
    }

    #[test]
    fn a_descriptor_that_lies_about_its_length() {
        let mut d = config((3, 1, 1));
        d[2] = 0xFF;
        d[3] = 0xFF;
        assert!(interface(&d).is_some(), "read as far as there are bytes");
        let mut d = config((3, 1, 1));
        d[9] = 0; // an interface of length 0
        assert_eq!(interface(&d), None);
    }

    #[test]
    fn endpoint_0_is_not_an_interrupt_endpoint() {
        let mut d = config((3, 1, 1));
        d[20] = 0x80; // IN endpoint 0
        assert_eq!(interface(&d).unwrap().1.endpoint, None);
    }

    #[test]
    fn speeds_of_hub_ports() {
        assert_eq!(port_speed(CONNECTED | ENABLED | 1 << 9), LOW);
        assert_eq!(port_speed(CONNECTED | ENABLED | 1 << 10), HIGH);
        assert_eq!(port_speed(CONNECTED | ENABLED), FULL);
    }

    #[test]
    fn route_strings() {
        assert_eq!(route(0, 0, 3), Some(0x3));
        assert_eq!(route(0x3, 1, 2), Some(0x23));
        assert_eq!(route(0x4321, 4, 15), Some(0xF4321));
        assert_eq!(route(0, 5, 1), None, "past five tiers");
        assert_eq!(route(0, 0, 0), None);
        assert_eq!(route(0, 0, 16), None, "a port a route cannot name");
    }

    #[test]
    fn transaction_translators() {
        // A keyboard behind a high-speed hub in slot 4, on its port 2.
        assert_eq!(tt(LOW, HIGH, 4, 2, (0, 0)), (4, 2));
        // Behind a full-speed hub that is itself behind that one.
        assert_eq!(tt(FULL, FULL, 7, 1, (4, 2)), (4, 2));
        // A full-speed hub on a root port: no TT.
        assert_eq!(tt(FULL, FULL, 5, 1, (0, 0)), (0, 0));
        assert_eq!(tt(HIGH, HIGH, 4, 2, (0, 0)), (0, 0), "high speed needs none");
    }

    #[test]
    fn hub_descriptors() {
        // QEMU's hub: 8 ports, power on 2 ms after a request (1 x 2).
        let d = [9, 0x29, 8, 0x0A, 0, 1, 0, 0, 0xFF];
        assert_eq!(hub_info(&d), Some(HubInfo { ports: 8, power_ms: 2, think: 0 }));
        let d = [9, 0x29, 200, 0x60, 0, 50, 0, 0, 0];
        assert_eq!(hub_info(&d), Some(HubInfo { ports: MAX_PORTS, power_ms: 100, think: 3 }));
        assert_eq!(hub_info(&[9, 0x2A, 4, 0, 0, 0, 0]), None, "not a USB 2 hub");
        assert_eq!(hub_info(&[9, 0x29, 4]), None);
    }
}

mod sticks {
    use super::super::hub::*;
    use super::super::msc::*;

    #[test]
    fn a_stick_has_its_bulk_endpoints() {
        let mut d = vec![9, 2, 0, 0, 1, 1, 0, 0x80, 50];
        d.extend([9, 4, 0, 0, 2, 8, 6, 0x50, 0]);
        d.extend([7, 5, 0x81, 2, 0, 2, 0]); // IN 1, 512 bytes
        d.extend([7, 5, 0x02, 2, 0, 2, 0]); // OUT 2
        let n = d.len() as u16;
        d[2..4].copy_from_slice(&n.to_le_bytes());
        let (_, i) = interface(&d).unwrap();
        assert_eq!((i.class, i.bulk_in, i.bulk_out, i.endpoint), (Class::Storage, Some((1, 512)), Some((2, 512)), None));
    }

    #[test]
    fn command_wrappers() {
        let b = cbw(7, 512, true, &read10(0x0102_0304, 1));
        assert_eq!(&b[0..4], b"USBC");
        assert_eq!(&b[4..8], &[7, 0, 0, 0]);
        assert_eq!(&b[8..12], &[0, 2, 0, 0]);
        assert_eq!((b[12], b[13], b[14]), (0x80, 0, 10));
        assert_eq!(&b[15..25], &[0x28, 0, 1, 2, 3, 4, 0, 0, 1, 0]);
        assert_eq!(cbw(1, 0, false, &TEST_UNIT_READY)[12], 0);
        assert_eq!(write10(9, 1)[0], 0x2A);
    }

    fn status(tag: u32, residue: u32, s: u8) -> Vec<u8> {
        let mut b = b"USBS".to_vec();
        b.extend(tag.to_le_bytes());
        b.extend(residue.to_le_bytes());
        b.push(s);
        b
    }

    #[test]
    fn statuses() {
        assert_eq!(csw(&status(7, 0, 0), 7), Status::Passed);
        assert_eq!(csw(&status(7, 0, 1), 7), Status::Failed);
        assert_eq!(csw(&status(7, 100, 0), 7), Status::Failed, "fewer bytes than asked");
        assert_eq!(csw(&status(7, 0, 2), 7), Status::Lost, "phase error");
        assert_eq!(csw(&status(6, 0, 0), 7), Status::Lost, "another command's");
        assert_eq!(csw(&status(7, 0, 0)[..12], 7), Status::Lost);
        let mut b = status(7, 0, 0);
        b[0] = b'X';
        assert_eq!(csw(&b, 7), Status::Lost);
    }

    #[test]
    fn capacities() {
        // 64 MiB of 512-byte sectors: the last is 131071.
        assert_eq!(sectors(&[0, 1, 0xFF, 0xFF, 0, 0, 2, 0]), Some(131072));
        assert_eq!(sectors(&[0, 0, 0x7F, 0xFF, 0, 0, 0x10, 0]), None, "4 KiB sectors");
        assert_eq!(sectors(&[0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 2, 0]), None, "past READ(10)");
        assert_eq!(sectors(&[0, 0, 2]), None);
    }

    #[test]
    fn inquiry_names() {
        let mut b = [b' '; 36];
        b[0] = 0;
        b[8..12].copy_from_slice(b"QEMU");
        b[16..30].copy_from_slice(b"QEMU HARDDISK\x01");
        let mut out = [0u8; 25];
        let n = model(&b, &mut out);
        assert_eq!(&out[..n], b"QEMU QEMU HARDDISK ");
        assert!(is_disk(&b));
        b[0] = 5;
        assert!(!is_disk(&b), "a CD drive");
        assert_eq!(model(&[0; 4], &mut out), 0);
    }
}

mod rings {
    use super::super::ring::*;

    #[test]
    fn where_a_ring_starts_again() {
        let mut mem = vec![Trb::default(); LEN];
        let phys = 0x10_0000;
        let mut r = unsafe { Ring::new(mem.as_mut_ptr(), phys) };
        assert_eq!(r.next(), phys | 1);
        let at = r.push(Trb::new(TYPE_NORMAL, 0, 0, 0));
        assert_eq!((at, r.next()), (phys, phys + 16 | 1));
        for _ in 1..LEN - 1 {
            r.push(Trb::new(TYPE_NORMAL, 0, 0, 0));
        }
        assert_eq!(r.next(), phys, "round the link TRB: the cycle bit is 0");
    }
}

mod hotplugs {
    use super::super::hotplug::*;

    #[test]
    fn slots_and_their_pages() {
        let mut s = Slots::new();
        assert!(s.take(3, 2, 0, 0));
        assert!(!s.take(3, 2, 0, 0), "already used");
        assert!(!s.take(0, 2, 0, 0) && !s.take(MAX_SLOTS as u32 + 1, 2, 0, 0), "no such slot");
        assert!(!s.take(4, 0, 0, 0), "no root port 0");
        assert!(s.take(MAX_SLOTS as u32, 5, 0, 0));
        for p in 0..MAX_PAGES as u64 {
            assert!(s.page(3, 0x1000 * (p + 1)));
        }
        assert!(!s.page(3, 0xdead_0000), "full");
        assert!(!s.page(7, 0x1000), "not used");
        assert_eq!(s.on_root(2), Some(3));
        assert_eq!(s.on_root(9), None);
        let mut freed = vec![];
        s.release(3, |p| freed.push(p));
        assert_eq!(freed.len(), MAX_PAGES);
        assert_eq!(freed[0], 0x1000);
        assert_eq!(s.on_root(2), None);
        assert!(s.take(3, 1, 0, 0), "free again");
        s.release(99, |_| panic!("no such slot"));
    }

    #[test]
    fn acknowledging_a_port() {
        // Connected, enabled, powered, high speed, connect and reset changed.
        let v = CONNECTED | 1 << 1 | POWER | 3 << 10 | 1 << 17 | 1 << 21;
        assert_eq!(ack(v), POWER | 1 << 17 | 1 << 21);
        assert_eq!(ack(v) & (1 << 1 | 1 << 4), 0, "never disable or reset");
        assert_eq!(ack(POWER | 1 << 25), POWER | 1 << 25, "wake bits kept");
    }

    #[test]
    fn what_a_port_asks_for() {
        assert_eq!(action(CONNECTED | 1 << 17, false), Action::Attach);
        // A device jinxed did not take, whose link or power changed: not
        // looked at again until it is plugged in again.
        assert_eq!(action(CONNECTED | 1 << 22, false), Action::Nothing);
        assert_eq!(action(CONNECTED | 1 << 20, false), Action::Nothing);
        assert_eq!(action(1 << 17, true), Action::Detach);
        assert_eq!(action(CONNECTED | 1 << 17, true), Action::Again);
        assert_eq!(action(CONNECTED | 1 << 21, true), Action::Nothing, "only its reset ended");
        assert_eq!(action(0, false), Action::Nothing);
    }
}

mod counts {
    use super::super::hotplug::*;

    #[test]
    fn failures_in_a_row_and_forgotten() {
        assert_eq!(count(5, 1000, 1000, true), 0, "a keyboard or mouse");
        assert_eq!(count(0, 0, 10, false), 1);
        assert_eq!(count(2, 1000, 1500, false), 3);
        assert_eq!(count(7, 1000, 1000 + FORGET_MS, false), 1, "a minute later");
        assert_eq!(count(u32::MAX, 0, 1, false), u32::MAX);
        assert_eq!(count(3, 5000, 5000 + FORGET_MS - 1, false), 4, "not quite a minute");
    }
}

mod backoffs {
    use super::super::hotplug::*;

    #[test]
    fn a_port_that_keeps_failing_waits_longer() {
        assert_eq!(backoff(0), 0);
        assert_eq!(backoff(1), 0);
        assert_eq!(backoff(2), 0, "two tries are free");
        assert_eq!(backoff(3), 4_000);
        assert_eq!(backoff(4), 8_000);
        assert_eq!(backoff(9), 256_000);
        assert_eq!(backoff(200), 256_000, "at most about four minutes");
    }
}

mod hub_hotplug {
    use super::super::hotplug::*;

    #[test]
    fn what_is_behind_a_hub_port() {
        let mut s = Slots::new();
        // A hub on root port 5; on its port 2 a keyboard, on its port 3
        // another hub with a mouse on its port 4.
        assert!(s.take(1, 5, 0, 0));
        assert!(s.take(2, 5, 0x2, 1));
        assert!(s.take(3, 5, 0x3, 1));
        assert!(s.take(4, 5, 0x43, 2));
        assert!(s.take(5, 6, 0x2, 1), "another root port");
        assert_eq!(s.under(5, 0x2, 1), Some(2));
        assert_eq!(s.under(5, 0x1, 1), None);
        // The hub on port 3 and the mouse behind it.
        assert_eq!(s.under(5, 0x3, 1), Some(3));
        s.release(3, |_| {});
        assert_eq!(s.under(5, 0x3, 1), Some(4));
        s.release(4, |_| {});
        assert_eq!(s.under(5, 0x3, 1), None);
        assert_eq!(s.under(5, 0, 0), None, "a root port is not a hub port");
        assert_eq!(s.under(0, 0x2, 1), None);
        assert_eq!(s.under(5, 0x2, 9), None, "past the tiers");
    }

    #[test]
    fn which_hub_ports_changed() {
        assert_eq!(hub_changed(&[0b0000_0100], 4), 0b100);
        assert_eq!(hub_changed(&[0b0000_0001], 4), 0, "the hub itself");
        assert_eq!(hub_changed(&[0xFF], 4), 0b1_1110, "past its ports");
        assert_eq!(hub_changed(&[0xFF, 0xFF], 15), 0xFFFE);
        assert_eq!(hub_changed(&[0xFF, 0xFF], 200), 0xFFFE);
        assert_eq!(hub_changed(&[], 4), 0);
        assert_eq!(hub_changed(&[0, 0x01], 8), 1 << 8);
    }

    #[test]
    fn what_a_hub_port_change_clears() {
        let v: Vec<u16> = hub_acks(0b1_0001).collect();
        assert_eq!(v, [16, 20]);
        assert_eq!(hub_acks(0xFFE0).count(), 0, "no such changes");
        assert_eq!(hub_acks(0x1F).count(), 5);
    }
}

/// A disk for `msc::transact`: what each bulk transfer comes to, in turn.
struct Script(Vec<Result<u32, msc::Fault>>, Vec<&'static str>);

impl msc::Transport for Script {
    fn bulk(&mut self, part: msc::Part, into: bool, _: u32) -> Result<u32, msc::Fault> {
        self.1.push(match (part, into) {
            (msc::Part::Command, false) => "cbw",
            (msc::Part::Data, true) => "in",
            (msc::Part::Data, false) => "out",
            (msc::Part::Status, true) => "csw",
            _ => "?",
        });
        self.0.remove(0)
    }

    fn unstall(&mut self, into: bool) -> bool {
        self.1.push(if into { "clear in" } else { "clear out" });
        true
    }
}

#[test]
fn commands_of_a_disk() {
    use msc::{Fault, Status};
    let run = |script: &[Result<u32, Fault>], into, len, says: Status| {
        let mut t = Script(script.to_vec(), vec![]);
        (msc::transact(&mut t, into, len, |_| says), t.1.join(" "))
    };
    let (stall, lost) = (Err(Fault::Stall), Err(Fault::Lost));
    assert_eq!(run(&[Ok(31), Ok(512), Ok(13)], true, 512, Status::Passed), (Status::Passed, "cbw in csw".into()));
    assert_eq!(run(&[Ok(31), Ok(13)], false, 0, Status::Failed), (Status::Failed, "cbw csw".into()));
    assert_eq!(run(&[Ok(31), Ok(100), Ok(13)], true, 512, Status::Passed).0, Status::Failed, "short");
    assert_eq!(run(&[Ok(31), stall, Ok(13)], false, 512, Status::Passed), (Status::Failed, "cbw out clear out csw".into()));
    assert_eq!(run(&[Ok(31), stall, stall, Ok(13)], true, 512, Status::Lost), (Status::Lost, "cbw in clear in csw clear in csw".into()));
    assert_eq!(run(&[Ok(31), Ok(512), stall, stall], true, 512, Status::Passed).0, Status::Lost, "twice");
    assert_eq!(run(&[Ok(31), lost], true, 512, Status::Passed), (Status::Lost, "cbw in".into()));
    assert_eq!(run(&[stall], true, 512, Status::Passed).0, Status::Lost);
    assert_eq!(run(&[Ok(31), Ok(512), Ok(12)], true, 512, Status::Passed).0, Status::Lost, "a short status");
}

#[test]
fn a_hub_forgets_a_split() {
    let p = pipe::Pipe { addr: 5, endpoint: 0, into: false, speed: hub::FULL, mps: 64, tt: (2, 3) };
    assert_eq!(p.forget().collect::<Vec<_>>(), [0x0000_0001_0050_0823, 0x0000_0001_8050_0823], "both ways");
    let p = pipe::Pipe { endpoint: 2, into: true, ..p };
    assert_eq!(p.forget().collect::<Vec<_>>(), [0x0000_0001_9052_0823]);
}

#[test]
fn bulk_in_parts() {
    let bufs: Vec<u64> = (1..=16).map(|i| i * 0x10000).collect();
    let parts = |len, most| pipe::parts(&bufs, len, most).map(|(b, n)| (b[0], b.len(), n)).collect::<Vec<_>>();
    let most = |mps| uhci::most(&pipe::Pipe { addr: 1, endpoint: 1, into: true, speed: hub::FULL, mps, tt: (0, 0) });
    assert_eq!(parts(36, most(32)), [(0x10000, 1, 36)], "an INQUIRY, and nothing empty after it");
    assert_eq!(parts(32768, most(32)), [(0x10000, 8, 32768)]);
    assert_eq!(parts(32769, most(32)), [(0x10000, 8, 32768), (0x90000, 1, 1)]);
    assert_eq!(parts(65536, most(8)).len(), 8);
    assert_eq!(parts(65536, most(64)), [(0x10000, 16, 65536)]);
    assert_eq!(parts(u32::MAX, pipe::MAX), [(0x10000, 16, 65536)], "no more than there are pages");
    assert_eq!(parts(0, pipe::MAX), []);
    assert_eq!(parts(5000, 0), [(0x10000, 1, 4096), (0x20000, 1, 904)]);
}
