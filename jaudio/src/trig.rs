//! Sines without floats, for the tables the decoders and the resampler make.

/// 1 in what `sin` and `cos` give.
pub const ONE: i64 = 1 << 30;

/// The cosine of `turn` / 2^32 of a whole turn.
pub fn cos(turn: u32) -> i64 {
    // An eighth of a turn at most, where the series is short.
    let (quarter, rest) = ((turn.wrapping_add(1 << 29)) >> 30, turn.wrapping_add(1 << 29) & (ONE as u32 - 1));
    let x = rest as i64 - (1 << 29);
    // The angle in radians, 1 << 40 each: x * 2 pi / 2^32.
    let a = ((x as i128 * 1_768_559_438_007_110) >> 40) as i64;
    let square = ((a as i128 * a as i128) >> 40) as i64;
    let series = |mut term: i64, mut k: i64| {
        let mut sum = 0i64;
        while term != 0 {
            sum += term;
            term = -(((term as i128 * square as i128) >> 40) as i64) / (k * (k + 1));
            k += 2;
        }
        sum
    };
    let v = match quarter {
        0 => series(1 << 40, 1),
        1 => -series(a, 2),
        2 => -series(1 << 40, 1),
        _ => series(a, 2),
    };
    (v + 512) >> 10
}

pub fn sin(turn: u32) -> i64 {
    cos(turn.wrapping_sub(1 << 30))
}

/// `num` / `den` of a whole turn.
pub fn turn(num: u64, den: u64) -> u32 {
    (((num as u128) << 32) / den as u128) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn as_good_as_floats() {
        for i in 0..100_000u32 {
            let t = i.wrapping_mul(42_949_673);
            let a = t as f64 / 2f64.powi(32) * core::f64::consts::TAU;
            assert!((cos(t) as f64 / ONE as f64 - a.cos()).abs() < 3e-9, "{t}");
            assert!((sin(t) as f64 / ONE as f64 - a.sin()).abs() < 3e-9, "{t}");
        }
        assert_eq!((cos(0), cos(1 << 31), sin(1 << 30)), (ONE, -ONE, ONE));
    }
}
