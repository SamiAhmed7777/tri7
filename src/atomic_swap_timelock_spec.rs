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

// Stage 3: identical fixed wire fixture in Classic's script_tests.cpp.
// Deliberately no outputs or signatures: this is not an admissible payment.
#[test]
fn atomic_swap_restored_refund_wire_fixture() {
    use crate::legacy::{hash_to_display, Reader, Tx};
    let fixture: [u8; 96] = [
        0x01, 0x00, 0x00, 0x00, 0x00, 0xf1, 0x53, 0x65, 0x02, 0x11, 0x11, 0x11,
        0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11,
        0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11,
        0x11, 0x11, 0x11, 0x11, 0x11, 0x07, 0x00, 0x00, 0x00, 0x00, 0xfe, 0xff,
        0xff, 0xff, 0x22, 0x22, 0x22, 0x22, 0x22, 0x22, 0x22, 0x22, 0x22, 0x22,
        0x22, 0x22, 0x22, 0x22, 0x22, 0x22, 0x22, 0x22, 0x22, 0x22, 0x22, 0x22,
        0x22, 0x22, 0x22, 0x22, 0x22, 0x22, 0x22, 0x22, 0x22, 0x22, 0x09, 0x00,
        0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x65, 0xcd, 0x1d,
    ];
    let mut reader = Reader::new(&fixture);
    let restored = Tx::read(&mut reader).unwrap();
    reader.expect_done().unwrap();
    assert_eq!(restored.version, 1);
    assert_eq!(restored.time, 1_700_000_000);
    assert_eq!(restored.vin.len(), 2);
    assert!(restored.vout.is_empty());
    assert_eq!(restored.vin[0].prev_n, 7);
    assert_eq!(restored.vin[1].prev_n, 9);
    assert_eq!(restored.vin[0].sequence, 0xffff_fffe);
    assert_eq!(restored.vin[1].sequence, u32::MAX);
    assert_eq!(restored.locktime, 500_000_000);
    assert_eq!(
        hash_to_display(&restored.hash()),
        "9436a83a1cab52b9435cb61bbeafeb40323a84b3b97e5e7d367e2adabc12e87e"
    );
    assert_eq!(restored.serialize().as_slice(), &fixture);

    // Test-only operand checks, NOT native script or refund finality.
    let sequences = [restored.vin[0].sequence, restored.vin[1].sequence];
    let operand = vec![vec![0x00, 0x65, 0xcd, 0x1d]];
    assert!(check_operand(&operand, 500_000_000, &sequences, 0));
    assert!(!check_operand(&operand, 500_000_000, &sequences, 1));
    assert!(!check_operand(&operand, 499_999_999, &sequences, 0));

    // An incomplete locktime must not deserialize as a complete record.
    for missing in 1..=4 {
        assert!(Tx::read(&mut Reader::new(&fixture[..fixture.len() - missing])).is_err());
    }
    // Tx::read is a stream parser; exact-record consumption is explicit.
    let mut with_trailing = fixture.to_vec();
    with_trailing.push(b'x');
    let mut trailing = Reader::new(&with_trailing);
    assert!(Tx::read(&mut trailing).is_ok());
    assert_eq!(trailing.remaining(), 1);
    assert!(trailing.expect_done().is_err());
}
