//! The date and time from the CMOS clock registers.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DateTime {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

fn from_bcd(v: u8) -> u8 {
    (v >> 4) * 10 + (v & 0x0F)
}

/// `regs`: seconds, minutes, hours, day, month, year (CMOS registers 0, 2,
/// 4, 7, 8, 9). `status_b`: register 0x0B (bit 2: binary, else BCD; bit 1:
/// 24-hour, else 12-hour with bit 7 of the hour for PM). Years are 20xx.
pub fn from_cmos(regs: [u8; 6], status_b: u8) -> DateTime {
    let binary = status_b & 0x04 != 0;
    let h24 = status_b & 0x02 != 0;
    let conv = |v: u8| if binary { v } else { from_bcd(v) };
    let [second, minute, hour, day, month, year] = regs;
    let pm = hour & 0x80 != 0;
    let mut hour = conv(hour & 0x7F);
    if !h24 {
        hour = hour % 12 + if pm { 12 } else { 0 };
    }
    DateTime {
        year: 2000 + conv(year) as u16,
        month: conv(month),
        day: conv(day),
        hour: hour.min(23),
        minute: conv(minute).min(59),
        second: conv(second).min(59),
    }
}

/// How much to add to `ticks` (the time counted from the timer) so it is
/// not behind the CMOS clock, given what is added now, all in ms: never
/// less than now, so the time does not go back.
pub fn ahead(now: u64, ticks: u64, cmos: u64) -> u64 {
    now.max(cmos.saturating_sub(ticks))
}

fn two(out: &mut [u8], v: u8) {
    out[0] = b'0' + v / 10 % 10;
    out[1] = b'0' + v % 10;
}

impl DateTime {
    /// "HH:MM"
    pub fn time(&self) -> [u8; 5] {
        let mut t = *b"00:00";
        two(&mut t[0..2], self.hour);
        two(&mut t[3..5], self.minute);
        t
    }

    /// "YYYY-MM-DD"
    pub fn date(&self) -> [u8; 10] {
        let mut d = *b"0000-00-00";
        two(&mut d[0..2], (self.year / 100) as u8);
        two(&mut d[2..4], (self.year % 100) as u8);
        two(&mut d[5..7], self.month);
        two(&mut d[8..10], self.day);
        d
    }

    /// The UTC time `s` seconds after 1970-01-01 00:00.
    pub fn from_unix(s: i64) -> DateTime {
        let (y, m, d) = crate::region::date(s.div_euclid(86400));
        let s = s.rem_euclid(86400);
        DateTime {
            year: y.clamp(0, 9999) as u16,
            month: m as u8,
            day: d as u8,
            hour: (s / 3600) as u8,
            minute: (s / 60 % 60) as u8,
            second: (s % 60) as u8,
        }
    }

    /// Seconds since 1970-01-01 00:00, if this is UTC: what certificates
    /// are dated with.
    pub fn unix(&self) -> i64 {
        let days = crate::region::days(self.year as i64, self.month as i64, self.day as i64);
        days * 86400 + self.hour as i64 * 3600 + self.minute as i64 * 60 + self.second as i64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bcd_24_hour() {
        let t = from_cmos([0x59, 0x32, 0x14, 0x16, 0x12, 0x26], 0x02);
        assert_eq!(t, DateTime { year: 2026, month: 12, day: 16, hour: 14, minute: 32, second: 59 });
        assert_eq!(&t.time(), b"14:32");
        assert_eq!(&t.date(), b"2026-12-16");
    }

    #[test]
    fn binary() {
        let t = from_cmos([5, 7, 9, 1, 2, 3], 0x06);
        assert_eq!(&t.time(), b"09:07");
        assert_eq!(&t.date(), b"2003-02-01");
    }

    #[test]
    fn the_time_catches_up_and_never_goes_back() {
        assert_eq!(ahead(0, 10_400, 10_000), 0, "the CMOS clock counts whole seconds");
        assert_eq!(ahead(0, 70_000, 71_000), 1000, "a second of ticks lost");
        assert_eq!(ahead(1000, 130_000, 130_500), 1000, "less behind now: stays");
        assert_eq!(ahead(1000, 190_000, 193_000), 3000);
        assert_eq!(ahead(3000, 250_000, 0), 3000, "a CMOS clock set back changes nothing");
    }

    #[test]
    fn twelve_hour() {
        assert_eq!(from_cmos([0, 0, 0x82, 1, 1, 0], 0).hour, 14, "2 PM");
        assert_eq!(from_cmos([0, 0, 0x12, 1, 1, 0], 0).hour, 0, "12 AM");
        assert_eq!(from_cmos([0, 0, 0x92, 1, 1, 0], 0).hour, 12, "12 PM");
    }

    #[test]
    fn unix_seconds() {
        let t = |year, month, day, hour, minute, second| DateTime { year, month, day, hour, minute, second };
        assert_eq!(t(1970, 1, 1, 0, 0, 0).unix(), 0);
        assert_eq!(t(2000, 3, 1, 0, 0, 0).unix(), 951_868_800);
        assert_eq!(t(2026, 12, 17, 13, 45, 30).unix(), 1_797_515_130);
        for s in [-1, 0, 951_868_799, 1_797_515_130, 4_102_444_800] {
            assert_eq!(DateTime::from_unix(s).unix(), s);
        }
    }

    #[test]
    fn nonsense_stays_in_range() {
        let t = from_cmos([0xFF; 6], 0x06);
        assert!(t.hour <= 23 && t.minute <= 59);
        assert_eq!(t.time().len(), 5);
    }
}
