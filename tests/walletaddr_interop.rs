//! Validate the shared classic<->TRI7 walletaddr interop vectors against
//! tri7's implementation.
//!
//! The vectors live in docs/reference/walletaddr-interop-vectors.json and
//! are shared with the classic wallet, which validates the SAME file
//! (src/test/walletaddr-interop-vectors.json). That is what proves the two
//! implementations agree on the wire format: if either side computed a
//! different signed hash, a different signature encoding or a different
//! payload layout, one of the two suites would fail.
//!
//! The fixture is read at COMPILE time (include_str!) so the test cannot
//! pass against a stale copy of the file.
//!
//! The test calls the SHARED implementation (`onion::sign_walletaddr`,
//! `onion::encode_walletaddr_payload`, `onion::verify_walletaddr_response`),
//! not a GUI wrapper, so what is graded is the code both wallets mirror.
use tri7_core::onion;

const VECTORS: &str = include_str!("../docs/reference/walletaddr-interop-vectors.json");

fn hex_to_bytes(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("hex"))
        .collect()
}

fn bytes_to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The signed bytes, rebuilt independently of tri7's helper, the way the
/// classic's CDataStream builds them: CompactSize(len) + bytes for each
/// string, then double sha256.
fn classic_signed_bytes(onion: &str) -> Vec<u8> {
    const MAGIC: &str = "Triangles Signed Message:\n";
    let mut buf = Vec::new();
    for s in [MAGIC, onion] {
        buf.push(s.len() as u8);
        buf.extend_from_slice(s.as_bytes());
    }
    buf
}

fn sha256d(data: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let once = Sha256::digest(data);
    let mut h = Sha256::new();
    h.update(once);
    h.finalize().into()
}

fn vector<'a>(v: &'a serde_json::Value, name: &str) -> &'a serde_json::Value {
    let vectors = v["vectors"]
        .as_object()
        .unwrap_or_else(|| panic!("the vector file must have a 'vectors' object"));
    vectors
        .get(name)
        .unwrap_or_else(|| panic!("vector {name} must be present"))
}

#[test]
fn the_signed_bytes_layout_matches_the_classic_stream_layout() {
    let v: serde_json::Value = serde_json::from_str(VECTORS).expect("the vector file must parse");
    let signing = vector(&v, "walletaddr_signing");
    let onion = signing["onion"].as_str().expect("onion");

    // The bytes are identical to the classic's CDataStream layout.
    let ours = classic_signed_bytes(onion);
    assert_eq!(
        bytes_to_hex(&ours),
        signing["signed_bytes_hex"].as_str().expect("signed_bytes_hex"),
        "the signed bytes must match the classic's CDataStream layout"
    );

    // And the digest is identical to the classic's Hash() (double sha256).
    let expected = sha256d(&ours);
    assert_eq!(
        bytes_to_hex(&expected),
        signing["signed_hash_hex"].as_str().expect("signed_hash_hex"),
        "the signed hash must match the classic's Hash()"
    );

    // And tri7's own helper agrees with the independent computation, so
    // the two implementations cannot have drifted.
    assert_eq!(
        &onion::walletaddr_signed_hash(onion)[..],
        &expected[..],
        "tri7's signed-hash helper must equal the classic's layout"
    );
}

#[test]
fn tri7_signs_the_same_signature_the_classic_would_produce() {
    let v: serde_json::Value = serde_json::from_str(VECTORS).expect("the vector file must parse");
    let signing = vector(&v, "walletaddr_signing");
    let onion = signing["onion"].as_str().expect("onion");
    let secret: [u8; 32] = hex_to_bytes(signing["secret_hex"].as_str().expect("secret_hex"))
        .try_into()
        .expect("32 secret bytes");

    // The address the key controls must be the vector's address.
    let address = signing["address"].as_str().expect("address");

    // The signature header byte is the compressed-key recovery id:
    // 27 + recid + 4 with recid 0..3, so 31..34.
    let sig_bytes = hex_to_bytes(signing["signature_hex"].as_str().expect("signature_hex"));
    assert_eq!(sig_bytes.len(), 65);
    assert!(
        (31..=34).contains(&sig_bytes[0]),
        "the header byte must be a compressed-key recovery id (31..34), got {}",
        sig_bytes[0]
    );

    // tri7 signs the same bytes the classic signs, so the signature is
    // byte-identical.
    let sig = onion::sign_walletaddr(onion, address, &secret).expect("sign_walletaddr");
    assert_eq!(
        bytes_to_hex(&sig),
        signing["signature_hex"].as_str().expect("signature_hex"),
        "tri7's signature must be byte-identical to the classic's"
    );

    // The payload is the classic's wire layout: CompactSize(len(address))
    // + address + CompactSize(65) + signature.
    let payload = onion::encode_walletaddr_payload(address, &sig);
    assert_eq!(
        bytes_to_hex(&payload),
        signing["payload_hex"].as_str().expect("payload_hex"),
        "the payload must be byte-identical to the classic's"
    );
}

#[test]
fn tri7_verifies_a_reply_signed_by_the_classic() {
    let v: serde_json::Value = serde_json::from_str(VECTORS).expect("the vector file must parse");
    let signing = vector(&v, "walletaddr_signing");
    let onion = signing["onion"].as_str().expect("onion");
    let payload = hex_to_bytes(signing["payload_hex"].as_str().expect("payload_hex"));

    // The classic's reply verifies with tri7's own verifier, and the
    // recovered address is the claimed one.
    let address = onion::verify_walletaddr_response(onion, &payload)
        .expect("a classic-signed reply must verify in tri7");
    assert_eq!(
        address,
        signing["address"].as_str().expect("address"),
        "the verified address must be the claimed one"
    );
}

#[test]
fn a_reply_signed_for_another_onion_is_rejected() {
    let v: serde_json::Value = serde_json::from_str(VECTORS).expect("the vector file must parse");
    let signing = vector(&v, "walletaddr_signing");
    let wrong = vector(&v, "reject_wrong_onion");
    let onion = signing["onion"].as_str().expect("onion");
    let other = wrong["other_onion"].as_str().expect("other_onion");
    let payload = hex_to_bytes(signing["payload_hex"].as_str().expect("payload_hex"));

    // The signature was made over the REQUESTED onion, so it must not
    // verify against a different one.
    assert!(
        onion::verify_walletaddr_response(other, &payload).is_err(),
        "a reply signed for one onion must not verify for another"
    );

    // The two digests really do differ - that is what binds the onion.
    assert_ne!(
        onion::walletaddr_signed_hash(onion),
        onion::walletaddr_signed_hash(other)
    );
    assert_eq!(
        bytes_to_hex(&onion::walletaddr_signed_hash(other)),
        wrong["other_signed_hash_hex"].as_str().expect("other_signed_hash_hex")
    );
}

#[test]
fn a_corrupt_signature_is_rejected() {
    let v: serde_json::Value = serde_json::from_str(VECTORS).expect("the vector file must parse");
    let signing = vector(&v, "walletaddr_signing");
    let wrong = vector(&v, "reject_corrupt_signature");
    let onion = signing["onion"].as_str().expect("onion");

    // The vector's signature_hex IS the corrupted one (the generator
    // flipped a bit in the last byte of the good signature). It is used
    // AS IS: corrupting it again would restore the original valid
    // signature, which would make this test assert the opposite of what
    // it claims.
    let sig = hex_to_bytes(wrong["signature_hex"].as_str().expect("signature_hex"));
    assert_eq!(sig.len(), 65);
    assert_ne!(
        sig[64],
        hex_to_bytes(signing["signature_hex"].as_str().expect("signature_hex"))[64],
        "the corrupt vector must differ from the good signature"
    );

    // Build the payload with the corrupted signature and check it is
    // refused.
    let address = signing["address"].as_str().expect("address");
    let mut payload = Vec::new();
    payload.push(address.len() as u8);
    payload.extend_from_slice(address.as_bytes());
    payload.push(65);
    payload.extend_from_slice(&sig);

    assert!(
        onion::verify_walletaddr_response(onion, &payload).is_err(),
        "a corrupted signature must be rejected"
    );
}

#[test]
fn a_payload_with_a_mismatched_length_prefix_is_rejected() {
    let v: serde_json::Value = serde_json::from_str(VECTORS).expect("the vector file must parse");
    let wrong = vector(&v, "reject_truncated_payload");
    let onion = signing_onion(&v);
    let payload = hex_to_bytes(wrong["payload_hex"].as_str().expect("payload_hex"));

    assert!(
        onion::verify_walletaddr_response(onion, &payload).is_err(),
        "a payload whose length prefix does not match must be rejected"
    );
}

/// The onion used by the signing vector (the reject vectors reference it).
fn signing_onion(v: &serde_json::Value) -> &str {
    v["vectors"]["walletaddr_signing"]["onion"].as_str().expect("onion")
}
