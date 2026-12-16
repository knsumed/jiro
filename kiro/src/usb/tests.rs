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
