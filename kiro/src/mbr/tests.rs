use super::*;

#[test]
fn the_table_has_both_partitions() {
    let t = table(131072);
    assert_eq!(&t[510..], &[0x55, 0xAA]);
    assert_eq!(t[446 + 4], 0xEF);
    assert_eq!(u32::from_le_bytes(t[446 + 8..446 + 12].try_into().unwrap()), 2048);
    assert_eq!(u32::from_le_bytes(t[446 + 12..446 + 16].try_into().unwrap()), 32768);
    assert_eq!(t[462 + 4], 0x4A);
    assert_eq!(u32::from_le_bytes(t[462 + 8..462 + 12].try_into().unwrap()), 34816);
    assert_eq!(u32::from_le_bytes(t[462 + 12..462 + 16].try_into().unwrap()), 96256);
    assert!(t[..446].iter().all(|&b| b == 0), "no boot code");
    assert_eq!(find_jfs(&t, 131072), Some((34816, 96256)));
}

#[test]
fn a_table_that_lies_is_not_believed() {
    assert_eq!(find_jfs(&[0; 512], 131072), None);
    let t = table(131072);
    assert_eq!(find_jfs(&t, 131071), None, "past the end of the disk");
    let mut no_sig = t;
    no_sig[511] = 0;
    assert_eq!(find_jfs(&no_sig, 131072), None);
    let mut at_zero = t;
    at_zero[462 + 8..462 + 12].copy_from_slice(&0u32.to_le_bytes());
    assert_eq!(find_jfs(&at_zero, 131072), None);
    let mut wraps = t;
    wraps[462 + 12..462 + 16].copy_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(find_jfs(&wraps, u32::MAX), None);
    let mut empty = t;
    empty[462 + 12..462 + 16].copy_from_slice(&0u32.to_le_bytes());
    assert_eq!(find_jfs(&empty, 131072), None);
}
