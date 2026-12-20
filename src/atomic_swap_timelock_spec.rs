//! TEST ONLY: same numeric readiness cases as Classic. This is not
//! interpreter support, settlement validation, or consensus activation.
fn lock_time_satisfied(required: i64, lock_time: u32, sequence: u32) -> bool {
    const THRESHOLD: u32 = 500_000_000;
    required >= 0
        && ((required < i64::from(THRESHOLD)) == (lock_time < THRESHOLD))
        && (required as u64) <= u64::from(lock_time)
        && sequence != u32::MAX
}

#[test]
fn atomic_swap_timelock_reference() {
    let nonfinal = 0xffff_fffe;
    assert!(lock_time_satisfied(0, 0, nonfinal));
    assert!(lock_time_satisfied(100, 100, nonfinal));
    assert!(!lock_time_satisfied(101, 100, nonfinal));
    assert!(!lock_time_satisfied(-1, 100, nonfinal));
    assert!(!lock_time_satisfied(100, 100, u32::MAX));
    assert!(!lock_time_satisfied(100, 500_000_000, nonfinal));
    assert!(!lock_time_satisfied(500_000_000, 499_999_999, nonfinal));
    assert!(lock_time_satisfied(500_000_000, 500_000_000, nonfinal));
    assert!(lock_time_satisfied(4_294_967_295, u32::MAX, nonfinal));
    assert!(!lock_time_satisfied(4_294_967_296, u32::MAX, nonfinal));
}

#[test]
fn non_multisig_redeem_is_not_supported() {
    // A synthetic non-multisig script, never used as a payment destination.
    assert!(crate::multisig::parse_multisig(&[0x51]).is_err());
}
