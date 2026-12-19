//! The reverse-lookup rule: a name can only be looked up for an address
//! the wallet HOLDS.
//!
//! This is the owner's constraint, and these tests are what make it a
//! property of the code rather than a promise in a document.
//!
//! The property under test: for an address the wallet does NOT hold, the
//! lookup is refused LOCALLY — before any resolver query — so nothing
//! about that address leaves the machine.
use tri7_core::ens_resolver::{self, Bridge, Candidate};
use tri7_core::ens_reverse;
use tri7_core::wallet::WalletKeys;

fn keys_with(owned: &[&str]) -> WalletKeys {
    let mut k = WalletKeys {
        keys: vec![],
        default_key: None,
        best_block: None,
        version: None,
        names: vec![],
        scripts: vec![],
        encrypted: false,
        hd_mnemonic: None,
        hd_passphrase: None,
        hd_chain_index: None,
        keypool: vec![],
    };
    for a in owned {
        k.keys.push(tri7_core::wallet::WalletKey {
            pubkey: vec![0x02; 33],
            secret: [0u8; 32],
            compressed: true,
            address: a.to_string(),
            created: None,
        });
    }
    k
}

const HELD: &str = "TWrw4PfBWQkanfBfEVrAhLkhjyJaMQLNE6";
/// A SECOND, real TRI address, with its own record. The record decodes to
/// THIS address, so a candidate carrying both is internally consistent.
const OTHER: &str = "TFkCi3DxA3paimtEzue9gz7r86cELg5n6d";
const OTHER_RECORD: &str = "0x76a9143f5b1a2c9d8e7f6a5b4c3d2e1f0a9b8c7d6e5f4088ac";

/// An address that is NOT a valid TRI address at all — used where the
/// point is that the wallet does not hold it.
const NOT_HELD: &str = "1BvBMSEYstWetqTFn5Au4m4GFg7xJaNVN2";

/// A bridge that must never be reached. If the code tries to run it, the
/// test fails — which is exactly the point: a refused lookup must not
/// query the resolver.
fn unreachable_bridge() -> Bridge {
    Bridge {
        program: "/nonexistent/ens-bridge-that-must-not-run".into(),
        endpoint: "https://resolver.invalid/".into(),
    }
}

#[test]
fn a_reverse_lookup_of_an_unheld_address_is_refused() {
    let keys = keys_with(&[HELD]);
    let e = ens_reverse::lookup(&keys, NOT_HELD, &unreachable_bridge()).unwrap_err();
    assert!(
        e.contains("not held by this wallet"),
        "the refusal must say why: {e}"
    );
}

#[test]
fn a_reverse_lookup_of_an_unheld_address_never_queries_the_resolver() {
    // The bridge points at a program that does not exist. If the lookup
    // reached the resolver, the error would be about running the bridge,
    // not about the address not being held.
    let keys = keys_with(&[HELD]);
    let e = ens_reverse::lookup(&keys, NOT_HELD, &unreachable_bridge()).unwrap_err();
    assert!(
        !e.contains("bridge") && !e.contains("resolver"),
        "the refusal must happen BEFORE any resolver query: {e}"
    );
}

#[test]
fn an_address_in_the_address_book_alone_is_not_held() {
    // Someone else's address, labelled by us. It is in the wallet's
    // address book but the wallet does NOT hold the key, so it must be
    // refused.
    let mut keys = keys_with(&[HELD]);
    keys.names.push((NOT_HELD.to_string(), "a-friend".to_string()));
    let e = ens_reverse::lookup(&keys, NOT_HELD, &unreachable_bridge()).unwrap_err();
    assert!(
        e.contains("not held by this wallet"),
        "an address book entry is not ownership: {e}"
    );
}

#[test]
fn a_keypool_address_counts_as_held() {
    // A keypool address has NOT been handed out, but its key row exists,
    // so it is a real wallet address.
    let mut keys = keys_with(&[HELD]);
    keys.keypool.push(tri7_core::wallet::KeyPoolEntry {
        index: 0,
        created: 0,
        pubkey: vec![0x02; 33],
        address: NOT_HELD.to_string(),
    });
    // It is held, so the refusal is NOT "not held" — it gets past that
    // gate and fails later (no stored name for it).
    let e = ens_reverse::lookup(&keys, NOT_HELD, &unreachable_bridge()).unwrap_err();
    assert!(
        !e.contains("not held by this wallet"),
        "a keypool address IS held: {e}"
    );
}

#[test]
fn a_stored_name_that_does_not_resolve_to_the_address_is_not_returned() {
    // The spoofing case: the wallet stored a name, but the name now
    // resolves somewhere else. It must not be returned.
    let mut keys = keys_with(&[HELD]);
    keys.names.push((HELD.to_string(), "example.eth".to_string()));
    // The bridge does not exist, so the forward check FAILS — and a
    // failed forward check must not yield the stored name.
    let r = ens_reverse::lookup(&keys, HELD, &unreachable_bridge());
    assert!(r.is_err(), "a name that cannot be forward-checked is not returned");
}

#[test]
fn the_stored_name_must_be_canonical() {
    let mut keys = keys_with(&[HELD]);
    // A plain label is not an ENS name, so it is not a reverse record.
    keys.names.push((HELD.to_string(), "my-notes".to_string()));
    assert_eq!(ens_reverse::stored_name(&keys, HELD), None);
    // A canonical name is.
    keys.names.clear();
    keys.names.push((HELD.to_string(), "example.eth".to_string()));
    assert_eq!(
        ens_reverse::stored_name(&keys, HELD),
        Some("example.eth".to_string())
    );
}

#[test]
fn list_shows_only_canonical_names() {
    let mut keys = keys_with(&[HELD]);
    keys.names.push((HELD.to_string(), "example.eth".to_string()));
    keys.names.push((NOT_HELD.to_string(), "a-friend".to_string()));
    let l = ens_reverse::list(&keys);
    assert_eq!(l, vec![(HELD.to_string(), "example.eth".to_string())]);
}

#[test]
fn the_candidate_forward_check_is_the_same_rule_the_forward_path_uses() {
    // The record must decode to exactly the displayed address. This is
    // the check that stops a resolver showing one address and recording
    // another.
    let c = Candidate {
        name: "example.eth".into(),
        address: HELD.into(),
        record: "0x76a914e52ad667f06016fd1e318eb99fed679aacbe300f88ac".into(),
        chain_id: 1,
        coin_type: 2223,
        block_number: "123".into(),
        block_hash: format!("0x{}", "12".repeat(32)),
    };
    assert!(ens_resolver::validate(&c, "example.eth", None).is_ok());

    // A record that decodes to a DIFFERENT address is refused.
    let mut bad = c.clone();
    bad.address = NOT_HELD.into();
    let e = ens_resolver::validate(&bad, "example.eth", None).unwrap_err();
    assert!(e.contains("differ"), "got: {e}");
}

#[test]
fn a_stored_name_that_resolves_to_a_different_address_is_not_returned() {
    // The spoofing case, exercised against a RESOLVER THAT ANSWERS:
    // the bridge exists and returns a candidate for a DIFFERENT address.
    // The stored name must not be returned.
    let dir = std::env::temp_dir().join(format!("ens-reverse-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("bridge.sh");
    // The bridge prints a candidate whose address is NOT the held one.
    std::fs::write(
        &script,
        // The bridge answers with a SELF-CONSISTENT candidate for the
        // OTHER address: its record decodes to OTHER, so rule 5 (record
        // must equal the displayed address) PASSES. The candidate is
        // therefore accepted by the resolver, and the FORWARD CHECK in
        // ens_reverse::lookup is what must reject it — the name resolves
        // somewhere else than the address it is stored against.
        format!(
            "#!/bin/sh\nprintf '%s' '{{\"ok\":true,\"candidate\":{{\"name\":\"example.eth\",\"address\":\"{OTHER}\",\"record\":\"{OTHER_RECORD}\",\"chainId\":1,\"coinType\":2223,\"blockNumber\":\"123\",\"blockHash\":\"0x1212121212121212121212121212121212121212121212121212121212121212\"}}}}'\n"
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut keys = keys_with(&[HELD]);
    keys.names.push((HELD.to_string(), "example.eth".to_string()));
    let bridge = Bridge {
        program: script.clone(),
        endpoint: "https://resolver.invalid/".into(),
    };
    let r = ens_reverse::lookup(&keys, HELD, &bridge);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        r.is_err(),
        "a name that resolves to a DIFFERENT address must not be returned: {r:?}"
    );
    let e = r.unwrap_err();
    // The forward check is what fired: the name resolved to a DIFFERENT
    // address than the one it is stored against.
    assert!(
        e.contains("no longer resolves"),
        "the forward check must be the reason: {e}"
    );
}

#[test]
fn a_bridge_that_never_finishes_is_refused_at_the_deadline() {
    // A bridge that hangs without closing stdout must not hang the
    // wallet. The deadline bounds the whole lookup, INCLUDING the read.
    let dir = std::env::temp_dir().join(format!("ens-hang-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("hang.sh");
    std::fs::write(&script, "#!/bin/sh\nsleep 600\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

    let bridge = Bridge {
        program: script.clone(),
        endpoint: "https://resolver.invalid/".into(),
    };
    let started = std::time::Instant::now();
    let r = ens_resolver::resolve(&bridge, "example.eth");
    let elapsed = started.elapsed();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(r.is_err(), "a hanging bridge must be refused");
    // The deadline bounds the lookup. The point is that we return at the
    // DEADLINE rather than waiting for the child (which sleeps 600s).
    assert!(
        elapsed < std::time::Duration::from_secs(120),
        "the lookup must not wait for the bridge child; took {elapsed:?}"
    );
    assert!(
        elapsed >= tri7_core::ens_resolver::DEADLINE - std::time::Duration::from_secs(5),
        "the lookup should have returned AT the deadline, not before; took {elapsed:?}"
    );
}
