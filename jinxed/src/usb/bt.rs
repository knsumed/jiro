//! A Bluetooth adapter on USB (Core specification, volume 4, part B): what
//! its configuration descriptor says. Commands go to endpoint 0, events come
//! by an interrupt endpoint, and data by a bulk one each way. The second
//! interface is for voice (SCO), in packets of a millisecond: how big they
//! are is its setting.


/// An endpoint: its number, packet size, and interval.
pub type Endpoint = (u8, u32, u8);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Found {
    pub config: u8,
    pub events: Endpoint,
    pub data_in: Endpoint,
    pub data_out: Endpoint,
    /// It says that it is something of its maker's own: only an adapter if
    /// that is one of `MAKERS`.
    pub own: bool,
    pub voice: Option<Voice>,
}

/// The second interface: its two endpoints, and the packet size in each of
/// its settings (0: it has none).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Voice {
    pub into: u8,
    pub out: u8,
    pub sizes: [u16; SETTINGS],
}

const SETTINGS: usize = 7;

/// How voice goes: the setting, the packet size, and how much of it each
/// piece the adapter is given has (volume 4, part B, table 2.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Road {
    pub setting: u8,
    pub mps: u16,
    pub payload: usize,
}

impl Voice {
    /// For mSBC (`wide`), whole frames if they fit; else 3 ms at once.
    pub fn road(&self, wide: bool) -> Option<Road> {
        let least = |mps: u16, payload| {
            let n = self.sizes.iter().position(|&s| (mps..=PACKET as u16).contains(&s))?;
            Some(Road { setting: n as u8, mps: self.sizes[n], payload })
        };
        if wide { least(63, 60).or(least(9, 24)) } else { least(17, 48) }
    }
}

/// Makers whose adapters say class FF where others say E0: Broadcom's
/// chips, and those who put them in their modules and PCs.
pub const MAKERS: [u16; 12] = [0x0A5C, 0x0489, 0x04CA, 0x04F2, 0x050D, 0x0930, 0x0B05, 0x0BB4, 0x105B, 0x13D3, 0x19FF, 0x413C];

use crate::bt::voice::PACKET;

/// The longest packet of an endpoint jinxed has room for.
pub const PACKET_MAX: u32 = 512;

/// The adapter in configuration descriptor `desc`, if it is one.
/// `high`: at high speed.
pub fn find(desc: &[u8], high: bool) -> Option<Found> {
    if desc.len() < 9 || desc[1] != 2 {
        return None;
    }
    let mut own = false;
    let (mut voice, mut setting, mut ends) = (Voice { into: 0, out: 0, sizes: [0; SETTINGS] }, None, (0, 0));
    let mut done = false;
    let (mut ours, mut events, mut data_in, mut data_out) = (false, None, None, None);
    let mut rest = &desc[..desc.len().min(u16::from_le_bytes([desc[2], desc[3]]) as usize)];
    while let Some(d) = rest.first().and_then(|&n| rest.get(..n as usize)).filter(|d| d.len() >= 2) {
        rest = &rest[d.len()..];
        match (d[1], d.len()) {
            // Wireless, radio, Bluetooth; in the setting it starts in.
            (4, 9..) if !ours => {
                own = d[5] == 0xFF;
                ours = true;
                if d[3] != 0 || !matches!(d[5..8], [0xE0 | 0xFF, 1, 1]) {
                    return None;
                }
            }
            _ if !ours => {}
            // Its other settings, and the interface for voice.
            (4, 9..) => {
                (setting, ends) = ((d[2] == 1).then_some(d[3] as usize).filter(|s| *s < SETTINGS), (0, 0));
                done = true;
            }
            (5, 7..) if done => {
                let Some(n) = setting.filter(|_| d[3] & 3 == 1) else { continue };
                let size = u16::from_le_bytes([d[4], d[5]]);
                let (number, into) = (d[2] & 0xF, d[2] & 0x80 != 0);
                // Not one a millisecond: none that is known.
                if number == 0 || !(1..=1023).contains(&size) || d[6] != if high { 4 } else { 1 } {
                    continue;
                }
                let (end, place) = if into { (&mut ends.0, &mut voice.into) } else { (&mut ends.1, &mut voice.out) };
                (*end, *place) = (size, number);
                voice.sizes[n] = ends.0.min(ends.1);
            }
            (5, 7..) => {
                let e = (d[2] & 0xF, u16::from_le_bytes([d[4], d[5]]) as u32 & 0x7FF, d[6]);
                let place = match (d[3] & 3, d[2] & 0x80 != 0) {
                    (3, true) => &mut events,
                    (2, true) => &mut data_in,
                    (2, false) => &mut data_out,
                    _ => continue,
                };
                if e.0 != 0 && (8..=PACKET_MAX).contains(&e.1) {
                    *place = place.or(Some(e));
                }
            }
            _ => {}
        }
    }
    let taken = |n: u8, e: Option<Endpoint>| e.is_some_and(|e| e.0 == n);
    let good = voice.into != 0 && voice.out != 0 && !taken(voice.into, events) && !taken(voice.into, data_in) && !taken(voice.out, data_out);
    Some(Found { config: desc[5], events: events?, data_in: data_in?, data_out: data_out?, own, voice: good.then_some(voice) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(d: &[u8]) -> Option<Found> {
        super::find(d, false)
    }

    #[test]
    fn an_adapter_is_found_and_nothing_else() {
        let mut d = vec![9, 2, 0, 0, 2, 1, 0, 0xE0, 50];
        d.extend([9, 4, 0, 0, 3, 0xE0, 1, 1, 0, 7, 5, 0x81, 3, 16, 0, 1, 7, 5, 2, 2, 64, 0, 0, 7, 5, 0x82, 2, 64, 0, 0]);
        d.extend([9, 4, 1, 0, 2, 0xE0, 1, 1, 0, 7, 5, 3, 1, 0, 0, 1]);
        d[2] = d.len() as u8;
        let found = Found { config: 1, events: (1, 16, 1), data_in: (2, 64, 0), data_out: (2, 64, 0), own: false, voice: None };
        assert_eq!(super::find(&d, false), Some(found));
        // Voice, as all adapters have it; some without the last.
        for (all, wide) in [(6, Road { setting: 6, mps: 63, payload: 60 }), (5, Road { setting: 1, mps: 9, payload: 24 })] {
            let mut d = d.clone();
            d.truncate(39);
            for (n, size) in [0, 9, 17, 25, 33, 49, 63].into_iter().enumerate().take(all + 1) {
                d.extend([9, 4, 1, n as u8, 2, 0xE0, 1, 1, 0, 7, 5, 0x83, 1, size, 0, 1, 7, 5, 3, 1, size, 0, 1]);
            }
            d[2] = d.len() as u8;
            let v = super::find(&d, false).unwrap().voice.unwrap();
            assert_eq!((v.into, v.out, v.road(true), v.road(false)), (3, 3, Some(wide), Some(Road { setting: 2, mps: 17, payload: 48 })));
            assert_eq!(super::find(&d, true).unwrap().voice, None);
            for i in 39..d.len() {
                for v in 0..=255 {
                    let mut bad = d.clone();
                    bad[i] = v;
                    find(&bad);
                }
            }
        }
        for n in 0..39 {
            assert_eq!(find(&d[..n]), None);
        }
        for i in 0..39 {
            for v in 0..=255 {
                let mut bad = d.clone();
                bad[i] = v;
                find(&bad);
            }
        }
        // A phone's network (E0/01/03), a packet size of 0.
        let with = |i: usize, v: u8| {
            let mut bad = d.clone();
            bad[i] = v;
            find(&bad)
        };
        assert_eq!((with(16, 3), with(22, 0)), (None, None));
        assert!(with(14, 0xFF).unwrap().own);
    }
}
