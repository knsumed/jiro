use super::*;
use std::collections::BTreeMap;
use std::vec::Vec;

/// A codec: its nodes' parameters, connections and pin settings.
#[derive(Default)]
struct Fake {
    params: BTreeMap<(u8, u32), u32>,
    lists: BTreeMap<u8, (bool, Vec<u32>)>,
    config: BTreeMap<u8, u32>,
    sense: BTreeMap<u8, u32>,
    /// The verbs that set something.
    said: Vec<(u8, u32)>,
    dies_after: Option<usize>,
}

impl Codec for Fake {
    fn ask(&mut self, node: u8, verb: u32) -> Option<u32> {
        if let Some(n) = &mut self.dies_after {
            *n = n.checked_sub(1)?;
        }
        let payload = verb & 0xFF;
        Some(match verb & 0xFFF00 {
            PARAMETER => *self.params.get(&(node, payload)).unwrap_or(&0),
            CONNECTION => {
                let (long, l) = &self.lists[&node];
                let (per, bits) = if *long { (2, 16) } else { (4, 8) };
                l[payload as usize..].iter().take(per).enumerate().fold(0, |v, (i, e)| v | e << (i * bits))
            }
            PIN_CONFIG => *self.config.get(&node).unwrap_or(&0x4000_0000),
            PIN_SENSE => *self.sense.get(&node).unwrap_or(&0),
            _ => {
                self.said.push((node, verb));
                0
            }
        })
    }
}

impl Fake {
    fn new(first: u32, count: u32) -> Fake {
        let mut f = Fake::default();
        f.params.insert((0, P_NODES), 1 << 16 | 1);
        f.params.insert((1, P_GROUP), 1);
        f.params.insert((1, P_NODES), first << 16 | count);
        f.params.insert((1, P_AMP_OUT), 0x1F);
        f
    }

    fn widget(&mut self, node: u8, kind: u32, caps: u32, hears: &[u32]) {
        self.params.insert((node, P_WIDGET), kind << 20 | caps);
        self.params.insert((node, P_CONNECTIONS), hears.len() as u32);
        self.lists.insert(node, (false, hears.to_vec()));
    }

    fn pin(&mut self, node: u8, hears: &[u32], device: u32) {
        self.widget(node, PIN, 0, hears);
        self.params.insert((node, P_PIN), 1 << 4 | 1 << 2 | 1 << 3 | 1 << 16);
        self.config.insert(node, device << 20);
    }

    fn did(&self, node: u8, verb: u32) -> bool {
        self.said.contains(&(node, verb))
    }
}

/// As a laptop's Realtek: DACs 2 and 3, each behind a mixer that hears a
/// microphone too; the speaker (20) can hear both mixers, the headphones
/// (33) only the second one.
fn laptop() -> Fake {
    let mut f = Fake::new(2, 40);
    f.widget(2, DAC, 1 << 2, &[]);
    f.widget(3, DAC, 1 << 2 | 1 << 3 | 1 << 10, &[]);
    f.params.insert((3, P_AMP_OUT), 0x57);
    f.widget(12, MIXER, 1 << 1, &[2, 11]);
    f.widget(13, MIXER, 1 << 1, &[11, 3]);
    f.widget(11, MIXER, 0, &[]);
    f.pin(20, &[12, 13], 1);
    f.pin(33, &[13], 2);
    // A microphone, and a pin no wire leaves.
    f.pin(24, &[12], 0xA);
    f.pin(27, &[12], 0);
    f.config.insert(27, 0x4000_0000);
    f
}

#[test]
fn a_laptop_plays_on_its_speakers_and_headphones() {
    let mut f = laptop();
    let mut outs = set_up(&mut f).unwrap();
    let got: Vec<_> = outs.iter().map(|o| (o.pin, o.kind)).collect();
    assert_eq!(got, [(20, Kind::Speaker), (33, Kind::Headphones)]);
    for dac in [2, 3] {
        assert!(f.did(dac, SET_FORMAT | 0x11) && f.did(dac, CONVERTER | 0x10));
    }
    assert!(f.did(3, POWER) && !f.did(2, POWER));
    assert!(f.did(2, SET_AMP | 0xB01F) && f.did(3, SET_AMP | 0xB057), "0 dB: the group's, and its own");
    assert!(f.did(12, SET_AMP | 0x7000) && f.did(13, SET_AMP | 0x7100), "what each mixer hears");
    assert!(f.did(20, SELECT) && f.did(20, PIN_CONTROL | 0x40) && f.did(20, EAPD | 2));
    assert!(!f.said.iter().any(|v| v.0 == 33 && v.1 & 0xFFF00 == SELECT), "nothing to choose");
    assert!(f.did(33, PIN_CONTROL | 0xC0) && !f.did(27, PIN_CONTROL | 0x40) && !f.did(24, PIN_CONTROL | 0x40));

    // Headphones in, then out.
    f.said.clear();
    outs.follow(&mut f).unwrap();
    assert!(f.said.is_empty());
    f.sense.insert(33, 1 << 31);
    outs.follow(&mut f).unwrap();
    outs.follow(&mut f).unwrap();
    f.sense.clear();
    outs.follow(&mut f).unwrap();
    assert_eq!(f.said, [(20, PIN_CONTROL), (20, PIN_CONTROL | 0x40)]);
}

#[test]
fn a_selector_two_pins_share_is_not_turned_away() {
    let mut f = Fake::new(2, 20);
    f.widget(2, DAC, 0, &[]);
    f.widget(3, DAC, 0, &[]);
    f.widget(10, SELECTOR, 0, &[9, 2]);
    f.widget(9, MIXER, 0, &[]);
    f.pin(14, &[10], 0);
    f.pin(15, &[10], 2);
    assert_eq!(set_up(&mut f).unwrap().iter().count(), 2);
    assert_eq!(f.said.iter().filter(|v| **v == (10, SELECT | 1)).count(), 2);
}

#[test]
fn ranges_and_long_lists() {
    let mut f = Fake::new(2, 10);
    f.widget(5, MIXER, 0, &[2, 0x84, 9, 7, 8]);
    let h = heard(&mut f, 5).unwrap();
    assert_eq!(h.nodes[..h.n], [2, 3, 4, 9, 7, 8]);
    f.lists.insert(5, (true, vec![0x90, 0x8093, 3]));
    f.params.insert((5, P_CONNECTIONS), 0x83);
    let h = heard(&mut f, 5).unwrap();
    assert_eq!(h.nodes[..h.n], [0x90, 0x91, 0x92, 0x93, 3]);
}

#[test]
fn loops_screens_and_dead_codecs_give_nothing() {
    let mut f = Fake::new(2, 10);
    f.widget(5, MIXER, 0, &[6]);
    f.widget(6, MIXER, 0, &[5, 6, 7]);
    f.pin(7, &[5], 1);
    assert!(set_up(&mut f).is_none(), "round and round");
    // A screen: a digital pin and converter.
    let mut f = Fake::new(2, 2);
    f.widget(2, DAC, 1 << 9, &[]);
    f.pin(3, &[2], 5);
    assert!(set_up(&mut f).is_none());
    // A list and a tree that say anything.
    let mut f = Fake::new(200, 255);
    f.params.insert((210, P_CONNECTIONS), 0x7F);
    f.lists.insert(210, (false, vec![0xFF; 0x80]));
    f.params.insert((210, P_WIDGET), PIN << 20);
    f.params.insert((210, P_PIN), 1 << 4);
    f.config.insert(210, 0);
    let _ = set_up(&mut f);
    // Every node an audio group with as many pins, none that leads anywhere.
    struct Endless(u32);
    impl Codec for Endless {
        fn ask(&mut self, node: u8, verb: u32) -> Option<u32> {
            self.0 += 1;
            Some(match (verb & 0xFFF00, verb & 0xFF) {
                (PARAMETER, P_NODES) => 2 << 16 | 253,
                (PARAMETER, P_GROUP) => 1,
                (PARAMETER, P_WIDGET) => PIN << 20,
                (PARAMETER, P_PIN) => 1 << 4,
                (PARAMETER, P_CONNECTIONS) => 4,
                (CONNECTION, _) => 0x0102_0304 * (node as u32 | 1),
                _ => 0,
            })
        }
    }
    let mut f = Endless(0);
    assert!(set_up(&mut f).is_none());
    assert!(f.0 < 20_000, "{} questions", f.0);
    for n in 0..120 {
        let mut f = laptop();
        f.dies_after = Some(n);
        let _ = set_up(&mut f);
    }
}

/// The laptop's microphones: its own (18) behind the first ADC's selector,
/// the socket's (24) and a line in (26) in the mixer of the second.
fn ears() -> Fake {
    let mut f = laptop();
    f.widget(8, ADC, 1 << 1 | 1 << 3, &[34]);
    f.params.insert((8, P_AMP_IN), 0x17);
    f.widget(9, ADC, 0, &[35]);
    f.widget(34, SELECTOR, 0, &[26, 18]);
    f.widget(35, MIXER, 1 << 1, &[12, 24, 26]);
    f.pin(18, &[], 0xA);
    f.config.insert(18, 2 << 30 | 0xA << 20);
    f.pin(26, &[], 8);
    for (pin, volts) in [(18, 0), (24, 0x12), (26, 0x12)] {
        f.params.insert((pin, P_PIN), 1 << 5 | 1 << 2 | volts << 8);
    }
    f
}

#[test]
fn a_laptop_hears_by_its_best_microphone() {
    let mut f = ears();
    let mut ins = Ins::find(&mut f).unwrap();
    assert_eq!(ins.all.iter().flatten().count(), 3);
    ins.follow(&mut f).unwrap();
    assert_eq!(ins.now(), Some(18), "its own: nothing is plugged in");
    assert!(f.did(8, SET_FORMAT | 0x11) && f.did(8, CONVERTER | 0x20) && f.did(8, SET_AMP | 0x7017));
    assert!(f.did(34, SELECT | 1) && f.did(18, PIN_CONTROL | 0x20));
    // Still the same: nothing is said again.
    f.said.clear();
    ins.follow(&mut f).unwrap();
    assert!(f.said.is_empty());
    // A headset: the way through the mixer, all else there silent.
    f.sense.insert(24, 1 << 31);
    ins.follow(&mut f).unwrap();
    assert_eq!(ins.now(), Some(24));
    assert!(f.did(35, SET_AMP | 0x7100) && f.did(35, SET_AMP | 0x7080) && f.did(35, SET_AMP | 0x7280) && !f.did(35, SET_AMP | 0x7180));
    assert!(f.did(9, CONVERTER | 0x20) && f.did(24, PIN_CONTROL | 0x24));
    let at = |f: &Fake, v| f.said.iter().position(|s| *s == v);
    assert!(at(&f, (8, CONVERTER)) < at(&f, (9, CONVERTER | 0x20)) && f.did(8, CONVERTER), "the first ADC let go of the stream before");
    assert!(f.did(18, PIN_CONTROL));
    f.sense.clear();
    f.said.clear();
    ins.follow(&mut f).unwrap();
    assert_eq!(ins.now(), Some(18));
    assert!(at(&f, (9, CONVERTER)) < at(&f, (8, CONVERTER | 0x20)) && f.did(9, CONVERTER) && f.did(24, PIN_CONTROL));
    // What plays was left alone.
    assert!(!f.said.iter().any(|v| [2, 3, 13, 20, 33].contains(&v.0)));
}

#[test]
fn a_socket_that_cannot_say_is_better_than_nothing() {
    let mut f = Fake::new(2, 4);
    f.widget(4, ADC, 0, &[5]);
    f.pin(5, &[], 8);
    f.params.insert((5, P_PIN), 1 << 5);
    let mut ins = Ins::find(&mut f).unwrap();
    ins.follow(&mut f).unwrap();
    assert_eq!(ins.now(), Some(5), "QEMU's line in");
    assert!(f.did(5, PIN_CONTROL | 0x20));
    // No way to it; no microphone; a codec that stops.
    f.widget(4, ADC, 0, &[]);
    assert!(Ins::find(&mut f).unwrap().follow(&mut f).is_none());
    assert!(Ins::find(&mut Fake::new(2, 4)).is_none());
    for n in 0..60 {
        let mut f = ears();
        f.dies_after = Some(n);
        if let Some(mut i) = Ins::find(&mut f) {
            let _ = i.follow(&mut f);
        }
    }
}
