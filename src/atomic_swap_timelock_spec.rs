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

 
// Isolated signed-magnitude operand reference. Not used in validation or signing.
fn decode_operand(bytes: &[u8]) -> Option<i64> {
    if bytes.len() > 5 {
        return None;
    }
    let mut magnitude = 0u64;
    for (i, &byte) in bytes.iter().enumerate() {
        let byte = if i + 1 == bytes.len() { byte & 0x7f } else { byte };
        magnitude |= u64::from(byte) << (8 * i);
    }
    let value = magnitude as i64;
    Some(if bytes.last().map_or(false, |byte| *byte & 0x80 != 0) { -value } else { value })
}

fn check_operand(stack: &[Vec<u8>], lock_time: u32, sequences: &[u32], input: usize) -> bool {
    match (stack.last().and_then(|bytes| decode_operand(bytes)), sequences.get(input)) {
        (Some(required), Some(&sequence)) => lock_time_satisfied(required, lock_time, sequence),
        _ => false,
    }
}

#[test]
fn atomic_swap_operand_reference() {
    let sequences = [0xffff_fffe, u32::MAX];
    assert!(!check_operand(&[], 100, &sequences, 0));
    assert!(check_operand(&[vec![]], 0, &sequences, 0));
    assert!(check_operand(&[vec![100]], 100, &sequences, 0));
    assert!(!check_operand(&[vec![101]], 100, &sequences, 0));
    assert!(!check_operand(&[vec![0x81]], 100, &sequences, 0));
    assert!(check_operand(&[vec![0x80]], 0, &sequences, 0));
    assert!(!check_operand(&[vec![100]], 100, &sequences, 1));
    assert!(!check_operand(&[vec![100]], 100, &sequences, 2));
    assert!(!check_operand(&[vec![1, 0, 0, 0, 0, 0]], 100, &sequences, 0));
    assert!(check_operand(&[vec![0xff, 0xff, 0xff, 0xff, 0]], u32::MAX, &sequences, 0));
    let stack = vec![vec![42], vec![100]];
    assert!(check_operand(&stack, 100, &sequences, 0));
    assert_eq!(stack, vec![vec![42], vec![100]]);
}

#[test]
fn atomic_swap_transaction_wire_preserves_refund_fields() {
    use crate::legacy::{Reader, Tx, Vin};
    let tx = Tx {
        version: 1,
        time: 1_700_000_000,
        vin: vec![Vin { prev_hash: [0; 32], prev_n: 0, script_sig: vec![], sequence: 0xffff_fffe }],
        vout: vec![],
        locktime: 1_700_000_100,
    };
    let bytes = tx.serialize();
    let decoded = Tx::read(&mut Reader::new(&bytes)).unwrap();
    assert_eq!(decoded.locktime, tx.locktime);
    assert_eq!(decoded.vin[0].sequence, tx.vin[0].sequence);
    assert_eq!(decoded.serialize(), bytes);
}
