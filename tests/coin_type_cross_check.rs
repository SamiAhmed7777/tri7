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
fn both_coin_types_match_cpp_vectors() {
    // Pin the public BIP39 fixture independently of the Rust implementation.
    // Source: triangles_v5/src/test/hd_wallet_tests.cpp,
    // keys_match_the_rust_implementation. Compare both paths in CI.
    assert_eq!(
        hex(&derive_triangles(MN12, "", 0, 0, 0).unwrap()),
        "793818ceb675caf19085530cceeeb70e79d42e1d02139dc6ea003b3f6355d869"
    );
    assert_eq!(
        hex(&derive_triangles_legacy_2222(MN12, "", 0, 0, 0).unwrap()),
        "0a3178756e79fefde873798a7f256b3a6c932f9123eea605dbbf5745c03a3637"
    );
}

#[test]
fn print_vectors_for_cross_check() {
    // Keep the extended fixture output for manual comparisons.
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
