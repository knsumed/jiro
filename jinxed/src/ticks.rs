//! How fast the CPU's cycle counter runs, from what else counts: computed
//! here, measured in `arch::clock`.

/// What a counter gives and a PC's CPU can have, in kHz.
const SLOWEST: u64 = 100_000;
const FASTEST: u64 = 20_000_000;

/// The CPU counted `cycles` while a counter of `hz` went `ticks` further.
/// None if no CPU is like that: the other counter stood still, or jumped.
pub fn khz(cycles: u64, ticks: u64, hz: u64) -> Option<u64> {
    if ticks == 0 {
        return None;
    }
    let khz = u64::try_from(cycles as u128 * hz as u128 / (ticks as u128 * 1000)).ok()?;
    (SLOWEST..=FASTEST).contains(&khz).then_some(khz)
}

/// How far a counter of `bits` bits went from `from` to `to`, over its end
/// once at most.
pub fn since(from: u64, to: u64, bits: u32) -> u64 {
    to.wrapping_sub(from) & (u64::MAX >> (64 - bits.clamp(1, 64)))
}

/// What CPUID says by itself: leaf 15h (`[eax, ebx, ecx]`: the counter runs
/// at `ecx * ebx / eax` Hz) and leaf 16h's `eax` (MHz when it has no turbo),
/// zeros where a CPU has no such leaf. Many give no `ecx`: then the MHz do,
/// which are rounded, so a clock beside the CPU is better if there is one.
pub fn khz_told([den, num, crystal]: [u32; 3], mhz: u32) -> Option<u64> {
    let told = if den != 0 && num != 0 && crystal != 0 {
        crystal as u64 * num as u64 / den as u64 / 1000
    } else {
        (mhz & 0xFFFF) as u64 * 1000
    };
    (SLOWEST..=FASTEST).contains(&told).then_some(told)
}

/// The middle one of three measures: the firmware may stop the CPU in the
/// middle of one (SMM). None if fewer than two are good.
pub fn middle(mut m: [Option<u64>; 3]) -> Option<u64> {
    m.sort_unstable();
    // None comes first.
    m[1]
}

/// Does the CPU's counter run at one speed, whatever the CPU does, so that it
/// can tell the time? By what CPUID says: leaf 1's `ecx` (a hypervisor, which
/// sees to it), and `edx` of leaf 8000_0007h, if `most`, the last such leaf,
/// says it is there ("invariant TSC"). Many CPUs from before 2008 would go
/// slower to save power, and their counter with them.
pub fn steady(ecx: u32, most: u32, edx: impl FnOnce() -> u32) -> bool {
    ecx >> 31 != 0 || most >= 0x8000_0007 && edx() >> 8 & 1 != 0
}

/// How many ticks of `period` cycles a tick at `now` stands for: some may not
/// have come, while interrupts were off. `last`: up to when they are counted
/// (0: this is the first). One that comes late and the next one soon after
/// it are two.
pub fn passed(last: &mut u64, now: u64, period: u64) -> u64 {
    if *last == 0 {
        *last = now.saturating_sub(period);
    }
    let n = (now.saturating_sub(*last) / period).max(1);
    // Not far ahead: a counter that was set back, or runs slower, is followed.
    *last = (*last + n * period).min(now + period);
    n
}

/// The ns since the last tick counted, which `last` (as `passed` left it)
/// tells: never as many as a tick has, so that the next one, late or early,
/// does not turn the time back.
pub fn into(last: u64, now: u64, khz: u64, hz: u64) -> u64 {
    let ns = now.saturating_sub(last) as u128 * 1_000_000 / khz as u128;
    ns.min((1_000_000_000 / hz - 1) as u128) as u64
}

/// How long, in ns, a timer beside the ticks must run to end a wait at `until`
/// (ms), when it is `now` (ns). None if the next tick ends it as well.
pub fn before_tick(until: u64, now: u64, hz: u64) -> Option<u64> {
    let tick = 1_000_000_000 / hz;
    let until = until.saturating_mul(1_000_000);
    (until < (now / tick + 1) * tick).then(|| until.saturating_sub(now))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measures_against_another_clock() {
        // 10 ms of the PM timer on a 2.4 GHz CPU.
        assert_eq!(khz(24_000_000, 35_795, 3_579_545), Some(2_400_030));
        // An HPET that stands still, one that jumps, and numbers past 64 bits.
        assert_eq!(khz(24_000_000, 0, 14_318_180), None);
        assert_eq!(khz(24_000_000, u64::MAX, 14_318_180), None);
        assert_eq!(khz(u64::MAX, 1, u64::MAX), None);
    }

    #[test]
    fn only_a_steady_counter_tells_the_time() {
        assert!(steady(0, 0x8000_0008, || 1 << 8), "invariant");
        assert!(steady(1 << 31, 0x8000_0004, || panic!("no such leaf")), "a hypervisor");
        assert!(!steady(0, 0x8000_0008, || !(1 << 8)), "the leaf's other bits");
        assert!(!steady(0, 0x8000_0004, || panic!("no such leaf")));
        assert!(!steady(!(1 << 31), 0, || panic!("no such leaf")), "no such leaves at all");
    }

    #[test]
    fn ticks_that_did_not_come_are_counted_once() {
        let mut last = 0;
        let mut at = |now| passed(&mut last, now, 10);
        assert_eq!(at(1000), 1);
        assert_eq!(at(1010), 1);
        assert_eq!(at(1055), 4, "three were lost");
        assert_eq!(at(1060), 1, "the next is on time");
        assert_eq!(at(1078), 1, "late");
        assert_eq!(at(1080), 1, "and that one not");
        assert_eq!(at(1090), 1);
        assert_eq!((at(50), at(60), at(90)), (1, 1, 2), "a counter set back");
    }

    #[test]
    fn time_between_ticks_never_turns_back() {
        // 4 ms ticks of a 1 GHz counter, some late, one lost, one early.
        let (mut last, mut ticks, mut was) = (0, 0, 0);
        let mut seen = 0;
        for tick_at in [10_000_000, 14_000_000, 18_900_000, 22_000_000, 30_100_000, 33_000_000, 36_000_000] {
            for now in (seen..tick_at).step_by(100_000).filter(|_| seen != 0) {
                let ns = ticks * 4_000_000 + into(seen, now, 1_000_000, 250);
                assert!(ns >= was, "{ns} after {was}");
                was = ns;
            }
            ticks += passed(&mut last, tick_at, 4_000_000);
            seen = last.min(tick_at);
        }
        assert_eq!(into(1000, 3000, 2_000_000, 250), 1000, "2000 cycles at 2 GHz");
        assert_eq!(into(0, u64::MAX, 1, 250), 3_999_999, "a tick that does not come");
        assert_eq!(into(9, 5, 1_000_000, 250), 0, "a counter behind the first CPU's");
    }

    #[test]
    fn a_wait_ends_between_ticks() {
        assert_eq!(before_tick(5, 4_200_000, 250), Some(800_000));
        assert_eq!(before_tick(7, 7_999_999, 250), Some(0), "over already");
        assert_eq!(before_tick(8, 7_000_000, 250), None, "the tick's own time");
        assert_eq!(before_tick(9, 7_000_000, 250), None);
        assert_eq!(before_tick(u64::MAX, 7_000_000, 250), None);
        // The time stands still at the end of a tick (`into`): what is before
        // the next one is reached all the same.
        assert!(before_tick(3, 0, 250).is_some() && 3_999_999 / 1_000_000 >= 3);
    }

    #[test]
    fn counters_go_round() {
        assert_eq!(since(0xFF_FFF0, 0x10, 24), 0x20);
        assert_eq!(since(0xFFFF_FFFF, 0, 32), 1);
        assert_eq!(since(u64::MAX, 1, 64), 2);
    }

    #[test]
    fn what_cpuid_says() {
        // Skylake: 24 MHz x 216 / 2, no crystal given, 2600 MHz.
        assert_eq!(khz_told([2, 216, 0], 2600), Some(2_600_000));
        // Tiger Lake: 38.4 MHz given.
        assert_eq!(khz_told([2, 146, 38_400_000], 2800), Some(2_803_200));
        // None of it, and nonsense.
        assert_eq!(khz_told([0, 0, 0], 0), None);
        assert_eq!(khz_told([1, u32::MAX, u32::MAX], 0), None);
    }

    #[test]
    fn one_bad_measure_of_three_changes_nothing() {
        assert_eq!(middle([Some(5), None, Some(7)]), Some(5));
        assert_eq!(middle([Some(9), Some(2), Some(3)]), Some(3));
        assert_eq!(middle([None, None, Some(3)]), None);
    }
}
