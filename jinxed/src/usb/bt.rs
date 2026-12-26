//! A Bluetooth adapter on USB (Core specification, volume 4, part B): what
//! its configuration descriptor says. Commands go to endpoint 0, events come
//! by an interrupt endpoint, and data by a bulk one each way. The interfaces
//! after the first are for calls (SCO), which arcane does not make.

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
}

/// Makers whose adapters say class FF where others say E0: Broadcom's
/// chips, and those who put them in their modules and PCs.
pub const MAKERS: [u16; 12] = [0x0A5C, 0x0489, 0x04CA, 0x04F2, 0x050D, 0x0930, 0x0B05, 0x0BB4, 0x105B, 0x13D3, 0x19FF, 0x413C];

/// The longest packet of an endpoint jinxed has room for.
pub const PACKET_MAX: u32 = 512;

/// The adapter in configuration descriptor `desc`, if it is one.
pub fn find(desc: &[u8]) -> Option<Found> {
    if desc.len() < 9 || desc[1] != 2 {
        return None;
    }
    let mut own = false;
    let (mut ours, mut events, mut data_in, mut data_out) = (false, None, None, None);
    let mut rest = &desc[..desc.len().min(u16::from_le_bytes([desc[2], desc[3]]) as usize)];
    while let Some(d) = rest.first().and_then(|&n| rest.get(..n as usize)).filter(|d| d.len() >= 2) {
        rest = &rest[d.len()..];
        match (d[1], d.len()) {
            // Wireless, radio, Bluetooth; in the setting it starts in.
            (4, 9..) if !ours => {
                own = d[5] == 0xFF;
                ours = d[3] == 0 && matches!(d[5..8], [0xE0 | 0xFF, 1, 1]);
            }
            (4, _) => break,
            (5, 7..) if ours => {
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
    Some(Found { config: desc[5], events: events?, data_in: data_in?, data_out: data_out?, own })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_adapter_is_found_and_nothing_else() {
        let mut d = vec![9, 2, 0, 0, 2, 1, 0, 0xE0, 50];
        d.extend([9, 4, 0, 0, 3, 0xE0, 1, 1, 0, 7, 5, 0x81, 3, 16, 0, 1, 7, 5, 2, 2, 64, 0, 0, 7, 5, 0x82, 2, 64, 0, 0]);
        d.extend([9, 4, 1, 0, 2, 0xE0, 1, 1, 0, 7, 5, 3, 1, 0, 0, 1]);
        d[2] = d.len() as u8;
        assert_eq!(find(&d), Some(Found { config: 1, events: (1, 16, 1), data_in: (2, 64, 0), data_out: (2, 64, 0), own: false }));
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
