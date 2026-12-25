use super::super::aml::tests::{loaded, Bare};
use super::super::devices::Devices;
use super::super::Events;
use super::*;

const TABLE: &[u8] = include_bytes!("../fixtures/i2c.aml");
const ROOTS: &[u8] = include_bytes!("../fixtures/laptop.aml");

fn found() -> (Devices<'static>, Bare, Vec<Result<Input, Why>>) {
    let mut h = Bare::new();
    let mut d = Devices::new(loaded(&[ROOTS, TABLE], &mut h), Events::default());
    d.init(&mut h);
    let all = d.i2c_inputs(&mut h).into_iter().flatten().collect();
    (d, h, all)
}

#[test]
fn where_each_is_and_why_not() {
    let (d, _, all) = found();
    let node = |p: &str| d.machine.find(p).unwrap();
    assert_eq!(all, [
        Ok(Input {
            node: node("_SB.PCI0.I2C1.TPD0"),
            address: 0x2C,
            fast: true,
            register: 0x20,
            signal: Signal::Pin,
            controller: Controller {
                node: node("_SB.PCI0.I2C1"),
                place: Place::Pci(0x15 << 11 | 1 << 8),
                family: None,
                timing: [Some(Timing { high: 0x1B0, low: 0x1FB, hold: Some(0x1E) }), Some(Timing { high: 0x48, low: 0xA0, hold: Some(0x1E) })],
            },
        }),
        Ok(Input {
            node: node("_SB.AMDC.KBD0"),
            address: 0x3A,
            fast: false,
            register: 1,
            signal: Signal::Line { gsi: 0x23, low: true, level: true },
            controller: Controller {
                node: node("_SB.AMDC"),
                place: Place::Memory(0xFEDC_4000),
                family: Some(Family::Amd150),
                timing: [None, Some(Timing { high: 0x7A, low: 0x100, hold: Some(0x14) })],
            },
        }),
        Err(Why::Shared),
        Err(Why::NoBus),
    ]);
    assert_eq!(d.state().i2c_inputs, 4, "the one that is not there does not count");
}

#[test]
fn it_gets_its_power() {
    let (mut d, mut h, all) = found();
    let woke = d.machine.find("_SB.PCI0.WOKE").unwrap();
    assert_eq!(d.machine.call(woke, &[], &mut h), Ok(Val::Int(0)));
    let pad = all[0].unwrap();
    power(&mut d.machine, pad.controller.node, &mut h);
    power(&mut d.machine, pad.node, &mut h);
    assert_eq!(d.machine.call(woke, &[], &mut h), Ok(Val::Int(3)));
}

#[test]
fn a_bus_resource_that_lies() {
    let good = [1, 0, 1, 2, 0, 0, 1, 6, 0, 0x80, 0x1A, 6, 0, 0x2C, 0, b'\\', b'A', 0];
    let mut path = [0; 64];
    assert_eq!(serial(&good, &mut path), Some((0x2C, true, 2)));
    for (at, v) in [(2, 2), (4, 1), (7, 200), (8, 1), (13, 0x03), (13, 0x7F), (14, 3), (17, 1)] {
        let mut d = good;
        d[at] = v;
        assert_eq!(serial(&d, &mut path), None, "{at}: {v}");
    }
    assert_eq!(serial(&good[..14], &mut path), None);
    let long = [&good[..15], &[b'A'; 65], &[0]].concat();
    assert_eq!(serial(&long, &mut path), None, "a name too long");
}
