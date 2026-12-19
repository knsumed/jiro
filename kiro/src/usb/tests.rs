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
        assert_eq!(k, (1, Interface { class: Class::Keyboard, number: 0, endpoint: Some((1, 8, 10)) }));
        assert_eq!(interface(&config((3, 1, 2))).unwrap().1.class, Class::Mouse);
        assert_eq!(interface(&config((9, 0, 0))).unwrap().1.class, Class::Hub);
        assert_eq!(interface(&config((8, 6, 0x50))), None, "a USB stick, not yet");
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
