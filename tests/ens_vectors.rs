//! Validate the shared ENS vectors against tri7's implementation.
//!
//! The vectors live in docs/reference/ens-vectors.json and are shared with
//! the classic wallet, which validates against the SAME file. This test is
//! what proves the two implementations agree: if a rule is enforced
//! differently on either side, one of the two suites fails.
//!
//! The fixture is read at COMPILE time (include_str!) so the test cannot
//! pass against a stale copy of the file.
//!
//! The test calls the SHARED implementation (`ens_resolver::validate`),
//! not a GUI wrapper, so what is graded is the code both wallets mirror.
use serde_json::Value;
use tri7_core::ens_resolver::{self, Candidate};
use tri7_core::ens_reverse;

const VECTORS: &str = include_str!("../docs/reference/ens-vectors.json");

fn candidate(v: &Value) -> Candidate {
    serde_json::from_value(v.clone()).expect("vector candidate must deserialize")
}

/// Apply a vector's `mutate` block, if it has one.
fn mutate(mut c: Candidate, v: &Value) -> Candidate {
    if let Some(m) = v.get("mutate") {
        if let Some(a) = m["address"].as_str() {
            c.address = a.to_string();
        }
        if let Some(r) = m["record"].as_str() {
            c.record = r.to_string();
        }
    }
    c
}

#[test]
fn shared_vectors_match_this_implementation() {
    let doc: Value =
        serde_json::from_str(VECTORS).expect("the shared vector file must be valid JSON");
    let vectors = doc["vectors"].as_array().expect("vectors array");
    assert!(!vectors.is_empty(), "the shared vector file must not be empty");

    let mut checked = 0usize;
    for v in vectors {
        let name = v["name"].as_str().unwrap_or("<unnamed>");
        let c = mutate(candidate(&v["candidate"]), v);
        let got = ens_resolver::validate(&c, &c.name.clone(), None);
        let expect_accept = v["expect"] == "accept";
        if expect_accept {
            assert!(
                got.is_ok(),
                "vector {name} should be ACCEPTED but was rejected: {:?}",
                got.err()
            );
        } else {
            assert!(
                got.is_err(),
                "vector {name} should be REJECTED but was accepted"
            );
        }
        checked += 1;
    }
    assert!(
        checked >= 10,
        "the shared vector file should carry a real set of vectors, got {checked}"
    );
}

#[test]
fn shared_recheck_vectors_match_this_implementation() {
    let doc: Value = serde_json::from_str(VECTORS).unwrap();
    let recheck = doc["recheck"].as_array().expect("recheck array");
    assert!(!recheck.is_empty());

    for v in recheck {
        let name = v["name"].as_str().unwrap_or("<unnamed>");
        let first = candidate(&v["first"]);
        let second = candidate(&v["second"]);
        // The re-check rule is applied by passing the FIRST candidate as
        // the previous one.
        let got = ens_resolver::validate(&second, &second.name.clone(), Some(&first));
        // A vector can be a REJECTION (the recipient changed, the block
        // went backwards) or an ACCEPTANCE (the same candidate at a
        // LATER block). Both must be asserted: an over-strict re-check
        // rule would fail the accept case.
        if v["expect"] == "accept" {
            assert!(
                got.is_ok(),
                "recheck vector {name} should be ACCEPTED but was rejected: {:?}",
                got.err()
            );
        } else {
            assert!(
                got.is_err(),
                "recheck vector {name} should be REJECTED but was accepted"
            );
        }
    }
}

/// The reverse vectors: the wallet-local reverse-record rules.
///
/// These are asserted against the REAL rule functions, not a mock. The
/// "held" half needs a wallet, so the test builds one whose keys and
/// keypool contain the held address.
#[test]
fn shared_reverse_vectors_match_this_implementation() {
    let doc: Value = serde_json::from_str(VECTORS).unwrap();
    let reverse = doc["reverse"].as_array().expect("reverse array");
    assert!(!reverse.is_empty(), "the reverse vectors must not be empty");

    for v in reverse {
        let name = v["name"].as_str().unwrap_or("<unnamed>");
        let address = v["address"].as_str().expect("a reverse vector needs an address");
        let held = v["held"] == true;

        // The HELD half: build a wallet that holds the address (or not).
        let mut keys = tri7_core::ens_reverse::test_support::keys_with(if held {
            vec![address.to_string()]
        } else {
            vec![]
        });
        if let Some(stored) = v.get("storedName").and_then(|s| s.as_str()) {
            keys.names.push((address.to_string(), stored.to_string()));
        }

        // The rule under test: `held_addresses` decides ownership, and a
        // stored name is only usable when it is canonical.
        let is_held = tri7_core::ens_reverse::held_addresses(&keys)
            .iter()
            .any(|a| a == address);
        assert_eq!(
            is_held, held,
            "vector {name}: the held set must match the vector"
        );

        // The PRE-QUERY REFUSAL: an address the wallet does not hold is
        // refused by the REAL lookup, before any resolver query. The
        // bridge points at a program that does not exist, so if the
        // lookup reached the resolver the error would be about running
        // the bridge, not about the address.
        if !held {
            let err = tri7_core::ens_reverse::lookup(
                &keys,
                address,
                &tri7_core::ens_resolver::Bridge {
                    program: "/nonexistent/ens-bridge-that-must-not-run".into(),
                    endpoint: "https://resolver.invalid/".into(),
                },
            )
            .unwrap_err();
            assert!(
                err.contains("not held by this wallet"),
                "vector {name}: the refusal must happen before any resolver query: {err}"
            );
            assert!(
                !err.contains("bridge") && !err.contains("resolver"),
                "vector {name}: the refusal must be local: {err}"
            );
        }

        // The stored name must be canonical for it to count as a record.
        let stored = tri7_core::ens_reverse::stored_name(&keys, address);
        if v.get("storedName").is_some() {
            assert!(stored.is_some(), "vector {name}: the stored name was not found");
        }

        // The FORWARD-CHECK half: drive the REAL `ens_reverse::lookup`
        // with a scripted bridge that answers with the vector's
        // `forwardResolvesTo` address. The implementation decides, not
        // this test.
        if let Some(target) = v.get("forwardResolvesTo").and_then(|s| s.as_str()) {
            let record = record_for_address(target);
            let name_ = v["storedName"].as_str().unwrap_or("example.eth");
            let bridge = scripted_bridge(&format!(
                "{{\"ok\":true,\"candidate\":{{\"name\":\"{name_}\",\"address\":\"{target}\",\"record\":\"{record}\",\"chainId\":1,\"coinType\":2223,\"blockNumber\":\"123\",\"blockHash\":\"0x1212121212121212121212121212121212121212121212121212121212121212\"}}}}"
            ));
            let r = ens_reverse::lookup(&keys, address, &bridge);
            if v["expect"] == "accept" {
                let m = r.unwrap_or_else(|e| panic!("vector {name}: expected a match, got {e}"));
                assert_eq!(m.name, name_, "vector {name}: the wrong name was returned");
            } else {
                assert!(
                    r.is_err(),
                    "vector {name}: a name that resolves elsewhere must NOT be returned"
                );
            }
        }
    }
}

/// The P2PKH record for a TRI address, derived from its payload.
///
/// The vector's `forwardResolvesTo` address is given as base58; this
/// decodes it to the 21-byte payload and builds the 25-byte P2PKH
/// script, so the scripted bridge returns a SELF-CONSISTENT candidate.
fn record_for_address(address: &str) -> String {
    use tri7_core::address::base58_decode;
    let raw = base58_decode(address).expect("the vector address must be base58");
    assert_eq!(raw.len(), 25, "a TRI address payload is 25 bytes");
    let payload: [u8; 21] = raw[..21].try_into().expect("21 bytes");
    // The payload's version byte selects the form; build the matching
    // script so the record decodes back to this address.
    // P2PKH: 76 a9 14 <20> 88 ac   (25 bytes)
    // P2SH:  a9 14 <20> 87          (23 bytes)
    let script: Vec<u8> = match payload[0] {
        65 => {
            let mut v = vec![0x76u8, 0xa9, 0x14];
            v.extend_from_slice(&payload[1..21]);
            v.push(0x88);
            v.push(0xac);
            v
        }
        28 => {
            let mut v = vec![0xa9u8, 0x14];
            v.extend_from_slice(&payload[1..21]);
            v.push(0x87);
            v
        }
        v => panic!("unexpected TRI address version {v}"),
    };
    // The record must decode back to this address, or the vector is
    // testing something else.
    assert_eq!(
        tri7_core::ens_resolver::destination_from_record(
            &format!("0x{}", script.iter().map(|b| format!("{b:02x}")).collect::<String>())
        )
        .as_deref(),
        Some(address),
        "the derived record must decode back to the address"
    );
    format!("0x{}", script.iter().map(|b| format!("{b:02x}")).collect::<String>())
}

/// A bridge script that prints the given JSON and exits.
fn scripted_bridge(body: &str) -> tri7_core::ens_resolver::Bridge {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("ens-vec-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("bridge.sh");
    std::fs::write(&script, format!("#!/bin/sh\nprintf '%s' '{}'\n", body)).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    tri7_core::ens_resolver::Bridge {
        program: script,
        endpoint: "https://resolver.invalid/".into(),
    }
}
