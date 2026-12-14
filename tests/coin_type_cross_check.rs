//! Cross-implementation check: the Rust wallet and the C++ wallet must derive
//! byte-identical keys at both coin types.
//!
//! This exists because a coin-type change touches two independent codebases.
//! If they disagree, a user who creates a wallet in one and restores in the
//! other sees an empty balance, and no unit test in either project would catch
//! it — each would be internally consistent and mutually wrong.

use tri7_core::seed::{
    derive_triangles, derive_triangles_legacy_2222, derive_triangles_with_coin_type,
    TRI_COIN_TYPE, TRI_COIN_TYPE_LEGACY,
};

const MN12: &str = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{:02x}", x)).collect()
}

#[test]
fn print_vectors_for_cross_check() {
    // Exactly the cases the C++ test asserts, so the two outputs can be
    // diffed mechanically rather than by eye.
    println!("registered_2223_index0={}", hex(&derive_triangles(MN12, "", 0, 0, 0).unwrap()));
    println!("registered_2223_index1={}", hex(&derive_triangles(MN12, "", 0, 0, 1).unwrap()));
    println!("registered_2223_passphrase={}", hex(&derive_triangles(MN12, "25th word", 0, 0, 2).unwrap()));
    println!("legacy_2222_index0={}", hex(&derive_triangles_legacy_2222(MN12, "", 0, 0, 0).unwrap()));
    println!("legacy_2222_index1={}", hex(&derive_triangles_legacy_2222(MN12, "", 0, 0, 1).unwrap()));
    println!("legacy_2222_passphrase={}", hex(&derive_triangles_legacy_2222(MN12, "25th word", 0, 0, 2).unwrap()));

    // Invariants that must hold regardless of the values above.
    assert_eq!(TRI_COIN_TYPE, 2223);
    assert_eq!(TRI_COIN_TYPE_LEGACY, 2222);
    // The generic function at each constant reproduces the named functions.
    assert_eq!(
        derive_triangles(MN12, "", 0, 0, 0).unwrap(),
        derive_triangles_with_coin_type(MN12, "", 0, 0, 0, TRI_COIN_TYPE).unwrap()
    );
    assert_eq!(
        derive_triangles_legacy_2222(MN12, "", 0, 0, 0).unwrap(),
        derive_triangles_with_coin_type(MN12, "", 0, 0, 0, TRI_COIN_TYPE_LEGACY).unwrap()
    );
    // And the two paths must differ, or a fallback would be meaningless.
    assert_ne!(
        derive_triangles(MN12, "", 0, 0, 0).unwrap(),
        derive_triangles_legacy_2222(MN12, "", 0, 0, 0).unwrap()
    );
}
