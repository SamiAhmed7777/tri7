//! Generate the shared classic<->TRI7 walletaddr interop vectors.
//!
//! The vectors are produced by tri7's REAL signing and encoding code, so
//! the fixture cannot drift from the implementation that produces it. The
//! classic wallet validates the SAME file, which is what proves the two
//! implementations agree on the wire format.
//!
//! Run with: cargo run --release --bin gen_walletaddr_vectors
//!
//! The output is written to docs/reference/walletaddr-interop-vectors.json.
//! The classic's copy lives at src/test/walletaddr-interop-vectors.json and
//! MUST stay byte-identical.
use std::collections::BTreeMap;

use tri7_core::onion;

/// The canonical magic, exactly as the classic's `strMessageMagic`.
const MAGIC: &str = "Triangles Signed Message:\n";

/// A deterministic test secret. NOT a real key: it exists only to make the
/// vectors reproducible.
const SECRET_HEX: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";

fn hex_to_bytes(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("hex"))
        .collect()
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The exact byte layout the classic signs: CDataStream << magic << onion.
/// A Bitcoin CDataStream writes a std::string as CompactSize(len) + bytes,
/// and Hash() is DOUBLE sha256. This function reproduces that byte-for-byte
/// using only the primitives, so the vector proves the layout rather than
/// assuming it.
fn classic_signed_bytes(onion: &str) -> Vec<u8> {
    fn compact_size(len: usize) -> Vec<u8> {
        assert!(len < 0xfd, "the vectors only need the one-byte form");
        vec![len as u8]
    }
    let mut buf = Vec::new();
    buf.extend_from_slice(&compact_size(MAGIC.len()));
    buf.extend_from_slice(MAGIC.as_bytes());
    buf.extend_from_slice(&compact_size(onion.len()));
    buf.extend_from_slice(onion.as_bytes());
    buf
}

/// sha256d, as tri7's `sha256d` and the classic's `Hash()` both do.
fn sha256d(data: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let once = Sha256::digest(data);
    let mut h = Sha256::new();
    h.update(once);
    h.finalize().into()
}

fn main() {
    let secret: [u8; 32] = hex_to_bytes(SECRET_HEX).try_into().expect("32 bytes");

    // A real 62-character .onion v3 address: 56 base32 chars + ".onion".
    // The exact value does not matter for the format, but it must be the
    // right SHAPE, because both implementations validate it.
    let onion = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.onion";
    assert_eq!(onion.len(), 62, "a .onion recipient is 56 chars + '.onion'");

    // The signed bytes, computed independently of tri7's helper, then
    // cross-checked against it. If the two disagree, the fixture would be
    // wrong AND the implementation would be wrong - the cross-check makes
    // that impossible to miss.
    let signed_bytes = classic_signed_bytes(onion);
    let impl_hash = onion::walletaddr_signed_hash(onion);
    let our_hash = sha256d(&signed_bytes);
    assert_eq!(
        impl_hash[..],
        our_hash[..],
        "tri7's signed-hash layout must equal the classic's CDataStream layout"
    );

    // The address that the key controls.
    let payload = tri7_core::address::pubkey_payload(&pubkey_bytes(&secret));
    let address = tri7_core::address::payload_to_address(&payload);
    let sig = onion::sign_walletaddr(onion, &address, &secret).expect("sign");
    let payload = onion::encode_walletaddr_payload(&address, &sig);

    // The classic parses the reply with `vRecv >> triAddr >> vchSig`, i.e.
    // a CompactSize-prefixed string then a CompactSize-prefixed vector.
    // That is EXACTLY tri7's encode_walletaddr_payload layout.
    let mut expected_payload = Vec::new();
    expected_payload.push(address.len() as u8);
    expected_payload.extend_from_slice(address.as_bytes());
    expected_payload.push(65);
    expected_payload.extend_from_slice(&sig);
    assert_eq!(payload, expected_payload, "the payload layout must match");

    // The payload must embed EXACTLY the declared signature - the classic
    // parses it back out of the payload, so a mismatch would make the
    // fixture self-contradictory.
    {
        let embedded = &payload[payload.len() - 65..];
        assert_eq!(
            embedded,
            &sig[..],
            "the payload must embed exactly the declared signature"
        );
        assert_eq!(payload.len(), 1 + address.len() + 1 + 65);
    }

    let mut vectors: BTreeMap<String, serde_json::Value> = BTreeMap::new();
    vectors.insert(
        "walletaddr_signing".to_string(),
        serde_json::json!({
            "description": "A classic-compatible walletaddr reply: the signed bytes, the signature and the payload.",
            "magic": MAGIC,
            "onion": onion,
            "secret_hex": SECRET_HEX,
            "address": address,
            "signed_bytes_hex": to_hex(&signed_bytes),
            "signed_hash_hex": to_hex(&our_hash),
            "signature_hex": to_hex(&sig),
            "payload_hex": to_hex(&payload),
            "notes": [
                "signed_bytes = CompactSize(len(magic)) + magic + CompactSize(len(onion)) + onion",
                "signed_hash = sha256d(signed_bytes) - DOUBLE sha256, matching the classic's Hash()",
                "payload = CompactSize(len(address)) + address + CompactSize(65) + signature",
                "the signature header byte is 31..34 (27 + recid + 4 with recid 0..3, the compressed-key recovery id), which the classic's SetCompactSignature accepts"
            ]
        }),
    );

    // The negative cases: each is a mutation that a verifier must REJECT.
    let mut bad_onion = onion.to_string();
    bad_onion.push('x'); // too long - not a 62-byte .onion
    let bad_hash = sha256d(&classic_signed_bytes(&bad_onion));

    vectors.insert(
        "reject_wrong_onion".to_string(),
        serde_json::json!({
            "description": "A signature made over a DIFFERENT onion must not verify for the requested one.",
            "other_onion": bad_onion,
            "signed_hash_hex": to_hex(&our_hash),
            "other_signed_hash_hex": to_hex(&bad_hash),
            "expect": "reject"
        }),
    );

    let mut wrong_payload = payload.clone();
    wrong_payload[0] = wrong_payload[0].wrapping_add(1); // a different address length
    vectors.insert(
        "reject_truncated_payload".to_string(),
        serde_json::json!({
            "description": "A payload whose address length prefix does not match the bytes present must be rejected.",
            "payload_hex": to_hex(&wrong_payload),
            "expect": "reject"
        }),
    );

    let mut bad_sig = sig;
    bad_sig[64] ^= 0x01; // corrupt the signature's s-byte
    // The generator must PROVE its own vectors are distinct: a corrupt
    // vector identical to the good one would make the negative test
    // assert the opposite of what it claims.
    assert_ne!(
        bad_sig, sig,
        "the corrupt vector must differ from the good signature"
    );
    vectors.insert(
        "reject_corrupt_signature".to_string(),
        serde_json::json!({
            "description": "A corrupted signature must fail verification.",
            "signature_hex": to_hex(&bad_sig),
            "expect": "reject"
        }),
    );

    let doc = serde_json::json!({
        "version": 1,
        "description": "Shared classic<->TRI7 walletaddr interop vectors. Both wallets validate this file; it proves the signed-hash layout, the signature encoding and the payload layout are identical on both sides.",
        "generated_by": "tri7 cargo run --release --bin gen_walletaddr_vectors",
        "vectors": vectors,
    });

    let text = serde_json::to_string_pretty(&doc).expect("serialize") + "\n";

    // The tri7 copy.
    let out = std::path::Path::new("docs/reference/walletaddr-interop-vectors.json");
    std::fs::write(out, &text).expect("write");

    // The classic's copy, if this host has the classic checkout. The
    // generator writes BOTH so the copies cannot drift by hand, and
    // asserts they are byte-identical.
    const CLASSIC_COPY: &str =
        "/root/work/btcpay/triangles_v5/src/test/walletaddr-interop-vectors.json";
    if std::path::Path::new(CLASSIC_COPY).exists() {
        std::fs::write(CLASSIC_COPY, &text).expect("write the classic copy");
        let a = std::fs::read(out).expect("read the tri7 copy");
        let b = std::fs::read(CLASSIC_COPY).expect("read the classic copy");
        assert_eq!(
            a, b,
            "the two copies of the interop vectors must be byte-identical"
        );
        println!("wrote {} and {} ({} bytes, both identical)", out.display(), CLASSIC_COPY, text.len());
    } else {
        println!("wrote {} ({} bytes) - the classic checkout is not present", out.display(), text.len());
    }
}

fn pubkey_bytes(secret: &[u8; 32]) -> Vec<u8> {
    use secp256k1::{PublicKey, Secp256k1};
    let ctx = Secp256k1::new();
    let sk = secp256k1::SecretKey::from_slice(secret).expect("secret");
    PublicKey::from_secret_key(&ctx, &sk).serialize().to_vec()
}
