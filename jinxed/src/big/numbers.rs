//! The 8 MiB of jinxed's feature `big-jinxed`: written by build.rs, made again
//! and compared at boot (xorshift64).

pub fn numbers() -> impl Iterator<Item = u64> {
    let mut x = 0x6A69_726F_6A69_726F_u64;
    core::iter::repeat_with(move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    })
    .take(1 << 20)
}
