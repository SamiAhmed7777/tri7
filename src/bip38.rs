//! BIP38 passphrase-protected private keys (`6P…`).
//!
//! Implements both modes of the spec:
//!   * non-EC-multiply (prefix byte 0x42) — encrypt any known private key
//!   * EC-multiply (prefix byte 0x43)     — decrypt only (key generation is
//!     the printer/owner two-party flow and is not needed by the wallet)
//!
//! The algorithm is chain-agnostic; the only chain inputs are the address
//! version byte (for the addresshash) and the WIF version byte. Triangles
//! mainnet uses P2PKH 0x41 / WIF 0xc1. The BIP38 spec test vectors (Bitcoin
//! 0x00 / 0x80) are exercised in the unit tests as well, which is what proves
//! the scrypt/AES/EC arithmetic itself.
use aes::cipher::{BlockDecrypt, BlockEncrypt, KeyInit};
use aes::Aes256;
use unicode_normalization::UnicodeNormalization;

use crate::address::{base58, base58_decode, hash160};
use crate::legacy::sha256d;

/// Address / WIF version bytes BIP38 binds its addresshash to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Params {
    pub address_version: u8,
    pub wif_version: u8,
}

/// Triangles mainnet: P2PKH 0x41, WIF 0xc1.
pub const TRI: Params = Params {
    address_version: 0x41,
    wif_version: 0xc1,
};

/// Bitcoin mainnet — only used to check the BIP38 spec vectors.
pub const BITCOIN: Params = Params {
    address_version: 0x00,
    wif_version: 0x80,
};

/// Result of decrypting a BIP38 record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decrypted {
    pub secret: [u8; 32],
    pub compressed: bool,
    pub address: String,
}

fn base58check_encode(data: &[u8]) -> String {
    let mut full = Vec::with_capacity(data.len() + 4);
    full.extend_from_slice(data);
    full.extend_from_slice(&sha256d(data)[..4]);
    base58(&full)
}

fn base58check_decode(s: &str) -> Result<Vec<u8>, String> {
    let full = base58_decode(s)?;
    if full.len() < 5 {
        return Err("base58check payload too short".into());
    }
    let (payload, checksum) = full.split_at(full.len() - 4);
    if &sha256d(payload)[..4] != checksum {
        return Err("base58check checksum mismatch".into());
    }
    Ok(payload.to_vec())
}

fn address_from_secret(
    secret: &[u8; 32],
    compressed: bool,
    address_version: u8,
) -> Result<String, String> {
    let secp = secp256k1::Secp256k1::signing_only();
    let sk = secp256k1::SecretKey::from_slice(secret)
        .map_err(|e| format!("bad secret: {e}"))?;
    let pk = secp256k1::PublicKey::from_secret_key(&secp, &sk);
    let bytes = if compressed {
        pk.serialize().to_vec()
    } else {
        pk.serialize_uncompressed().to_vec()
    };
    let h = hash160(&bytes);
    let mut payload = Vec::with_capacity(21);
    payload.push(address_version);
    payload.extend_from_slice(&h);
    Ok(base58check_encode(&payload))
}

/// addresshash = first 4 bytes of SHA256d(ASCII address).
fn address_hash(address: &str) -> [u8; 4] {
    let h = sha256d(address.as_bytes());
    let mut out = [0u8; 4];
    out.copy_from_slice(&h[..4]);
    out
}

fn scrypt_key(password: &[u8], salt: &[u8], log_n: u8, r: u32, p: u32, len: usize) -> Result<Vec<u8>, String> {
    let params = scrypt::Params::new(log_n, r, p, len)
        .map_err(|e| format!("scrypt params: {e}"))?;
    let mut out = vec![0u8; len];
    scrypt::scrypt(password, salt, &params, &mut out)
        .map_err(|e| format!("scrypt: {e}"))?;
    Ok(out)
}

fn aes256_ecb_encrypt(key: &[u8; 32], block: &[u8; 16]) -> [u8; 16] {
    let cipher = Aes256::new_from_slice(key).expect("AES-256 key is 32 bytes");
    let mut b = aes::Block::clone_from_slice(block);
    cipher.encrypt_block(&mut b);
    let mut out = [0u8; 16];
    out.copy_from_slice(&b);
    out
}

fn aes256_ecb_decrypt(key: &[u8; 32], block: &[u8; 16]) -> [u8; 16] {
    let cipher = Aes256::new_from_slice(key).expect("AES-256 key is 32 bytes");
    let mut b = aes::Block::clone_from_slice(block);
    cipher.decrypt_block(&mut b);
    let mut out = [0u8; 16];
    out.copy_from_slice(&b);
    out
}

/// True when the string decodes as a BIP38 record (either mode).
pub fn is_bip38(key: &str) -> bool {
    match base58check_decode(key) {
        Ok(p) => p.len() == 39 && p[0] == 0x01 && (p[1] == 0x42 || p[1] == 0x43),
        Err(_) => false,
    }
}

fn nfc(passphrase: &str) -> String {
    passphrase.nfc().collect()
}

/// Encrypt a private key with a passphrase (non-EC-multiply mode).
pub fn encrypt(
    secret: &[u8; 32],
    compressed: bool,
    passphrase: &str,
    params: Params,
) -> Result<String, String> {
    let address = address_from_secret(secret, compressed, params.address_version)?;
    let ahash = address_hash(&address);
    let pass = nfc(passphrase);

    let derived = scrypt_key(pass.as_bytes(), &ahash, 14, 8, 8, 64)?;
    let (dh1, dh2) = derived.split_at(32);
    let mut key = [0u8; 32];
    key.copy_from_slice(dh2);

    let mut block1 = [0u8; 16];
    let mut block2 = [0u8; 16];
    for i in 0..16 {
        block1[i] = secret[i] ^ dh1[i];
        block2[i] = secret[16 + i] ^ dh1[16 + i];
    }
    let enc1 = aes256_ecb_encrypt(&key, &block1);
    let enc2 = aes256_ecb_encrypt(&key, &block2);

    let flagbyte: u8 = if compressed { 0xe0 } else { 0xc0 };
    let mut payload = Vec::with_capacity(39);
    payload.push(0x01);
    payload.push(0x42);
    payload.push(flagbyte);
    payload.extend_from_slice(&ahash);
    payload.extend_from_slice(&enc1);
    payload.extend_from_slice(&enc2);
    Ok(base58check_encode(&payload))
}

/// Decrypt a BIP38 record (both modes) with the passphrase.
pub fn decrypt(key: &str, passphrase: &str, params: Params) -> Result<Decrypted, String> {
    let payload = base58check_decode(key)?;
    if payload.len() != 39 || payload[0] != 0x01 {
        return Err("not a BIP38 record (expected 39-byte payload starting 0x01)".into());
    }
    let pass = nfc(passphrase);
    match payload[1] {
        0x42 => decrypt_non_ec(&payload, &pass, params),
        0x43 => decrypt_ec(&payload, &pass, params),
        other => Err(format!("unsupported BIP38 mode byte {:#04x}", other)),
    }
}

fn decrypt_non_ec(payload: &[u8], pass: &str, params: Params) -> Result<Decrypted, String> {
    let flagbyte = payload[2];
    let compressed = flagbyte & 0x20 != 0;
    let ahash = &payload[3..7];
    let enc1 = &payload[7..23];
    let enc2 = &payload[23..39];

    let derived = scrypt_key(pass.as_bytes(), ahash, 14, 8, 8, 64)?;
    let (dh1, dh2) = derived.split_at(32);
    let mut key = [0u8; 32];
    key.copy_from_slice(dh2);

    let mut b1 = [0u8; 16];
    let mut b2 = [0u8; 16];
    b1.copy_from_slice(enc1);
    b2.copy_from_slice(enc2);
    let d1 = aes256_ecb_decrypt(&key, &b1);
    let d2 = aes256_ecb_decrypt(&key, &b2);

    let mut secret = [0u8; 32];
    for i in 0..16 {
        secret[i] = d1[i] ^ dh1[i];
        secret[16 + i] = d2[i] ^ dh1[16 + i];
    }

    let address = address_from_secret(&secret, compressed, params.address_version)?;
    if address_hash(&address)[..] != ahash[..] {
        return Err("passphrase is incorrect (addresshash mismatch)".into());
    }
    Ok(Decrypted {
        secret,
        compressed,
        address,
    })
}

fn decrypt_ec(payload: &[u8], pass: &str, params: Params) -> Result<Decrypted, String> {
    let flagbyte = payload[2];
    let compressed = flagbyte & 0x20 != 0;
    let has_lot = flagbyte & 0x04 != 0;
    let ahash = &payload[3..7];
    let ownerentropy = &payload[7..15];
    let encryptedpart1 = &payload[15..23]; // first 8 bytes of the 16-byte encryptedpart1
    let encryptedpart2 = &payload[23..39];

    let ownersalt: &[u8] = if has_lot {
        &ownerentropy[..4]
    } else {
        ownerentropy
    };
    let prefactor = scrypt_key(pass.as_bytes(), ownersalt, 14, 8, 8, 32)?;
    let passfactor: [u8; 32] = if has_lot {
        let mut buf = Vec::with_capacity(40);
        buf.extend_from_slice(&prefactor);
        buf.extend_from_slice(ownerentropy);
        sha256d(&buf)
    } else {
        let mut out = [0u8; 32];
        out.copy_from_slice(&prefactor);
        out
    };

    // passpoint = G * passfactor (compressed, 33 bytes)
    let secp = secp256k1::Secp256k1::signing_only();
    let pass_sk = secp256k1::SecretKey::from_slice(&passfactor)
        .map_err(|e| format!("invalid passfactor: {e}"))?;
    let passpoint = secp256k1::PublicKey::from_secret_key(&secp, &pass_sk)
        .serialize()
        .to_vec();

    let mut salt = Vec::with_capacity(12);
    salt.extend_from_slice(ahash);
    salt.extend_from_slice(ownerentropy);
    let derived = scrypt_key(&passpoint, &salt, 10, 1, 1, 64)?;
    let (dh1, dh2) = derived.split_at(32);
    let mut key = [0u8; 32];
    key.copy_from_slice(dh2);

    let mut b2 = [0u8; 16];
    b2.copy_from_slice(encryptedpart2);
    let d2 = aes256_ecb_decrypt(&key, &b2);
    let mut decryptedpart2 = [0u8; 16];
    for i in 0..16 {
        decryptedpart2[i] = d2[i] ^ dh1[16 + i];
    }

    // encryptedpart1 = encryptedpart1[0..8] || decryptedpart2[0..8]
    let mut enc1_full = [0u8; 16];
    enc1_full[..8].copy_from_slice(encryptedpart1);
    enc1_full[8..].copy_from_slice(&decryptedpart2[..8]);
    let d1 = aes256_ecb_decrypt(&key, &enc1_full);
    let mut seedb = [0u8; 24];
    for i in 0..16 {
        seedb[i] = d1[i] ^ dh1[i];
    }
    seedb[16..].copy_from_slice(&decryptedpart2[8..]);

    let factorb = sha256d(&seedb);
    let factorb_sk = secp256k1::SecretKey::from_slice(&factorb)
        .map_err(|e| format!("invalid factorb: {e}"))?;
    let secret_sk = pass_sk
        .mul_tweak(&secp256k1::Scalar::from(factorb_sk))
        .map_err(|e| format!("EC multiply failed: {e}"))?;
    let secret = secret_sk.secret_bytes();

    let address = address_from_secret(&secret, compressed, params.address_version)?;
    if address_hash(&address)[..] != ahash[..] {
        return Err("passphrase is incorrect (addresshash mismatch)".into());
    }
    Ok(Decrypted {
        secret,
        compressed,
        address,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex32(s: &str) -> [u8; 32] {
        let b = crate::p2p::hex_decode(s).expect("hex");
        let mut out = [0u8; 32];
        out.copy_from_slice(&b);
        out
    }

    #[test]
    fn bitcoin_spec_vector_non_ec_uncompressed() {
        let d = decrypt(
            "6PRVWUbkzzsbcVac2qwfssoUJAN1Xhrg6bNk8J7Nzm5H7kxEbn2Nh2ZoGg",
            "TestingOneTwoThree",
            BITCOIN,
        )
        .unwrap();
        assert_eq!(d.secret, hex32("CBF4B9F70470856BB4F40F80B87EDB90865997FFEE6DF315AB166D713AF433A5"));
        assert!(!d.compressed);
    }

    #[test]
    fn bitcoin_spec_vector_non_ec_compressed() {
        let d = decrypt(
            "6PYNKZ1EAgYgmQfmNVamxyXVWHzK5s6DGhwP4J5o44cvXdoY7sRzhtpUeo",
            "TestingOneTwoThree",
            BITCOIN,
        )
        .unwrap();
        assert_eq!(d.secret, hex32("CBF4B9F70470856BB4F40F80B87EDB90865997FFEE6DF315AB166D713AF433A5"));
        assert!(d.compressed);
    }

    #[test]
    fn bitcoin_spec_vector_ec_multiply() {
        let d = decrypt(
            "6PfQu77ygVyJLZjfvMLyhLMQbYnu5uguoJJ4kMCLqWwPEdfpwANVS76gTX",
            "TestingOneTwoThree",
            BITCOIN,
        )
        .unwrap();
        assert_eq!(d.secret, hex32("A43A940577F4E97F5C4D39EB14FF083A98187C64EA7C99EF7CE460833959A519"));
        assert!(!d.compressed);
        assert_eq!(d.address, "1PE6TQi6HTVNz5DLwB1LcpMBALubfuN2z2");
    }

    #[test]
    fn bitcoin_spec_vector_ec_multiply_lot_sequence() {
        let d = decrypt(
            "6PgNBNNzDkKdhkT6uJntUXwwzQV8Rr2tZcbkDcuC9DZRsS6AtHts4Ypo1j",
            "MOLON LABE",
            BITCOIN,
        )
        .unwrap();
        assert_eq!(d.secret, hex32("44EA95AFBF138356A05EA32110DFD627232D0F2991AD221187BE356F19FA8190"));
        assert_eq!(d.address, "1Jscj8ALrYu2y9TD8NrpvDBugPedmbj4Yh");
    }

    #[test]
    fn triangles_roundtrip_compressed_and_uncompressed() {
        let secret = hex32("1111111111111111111111111111111111111111111111111111111111111111");
        for compressed in [true, false] {
            let enc = encrypt(&secret, compressed, "correct horse battery staple", TRI).unwrap();
            assert!(is_bip38(&enc));
            assert!(enc.starts_with("6P"));
            let d = decrypt(&enc, "correct horse battery staple", TRI).unwrap();
            assert_eq!(d.secret, secret);
            assert_eq!(d.compressed, compressed);
            assert!(d.address.starts_with('T'));
            assert!(decrypt(&enc, "wrong passphrase", TRI).is_err());
        }
    }

    #[test]
    fn wrong_network_is_rejected() {
        let secret = hex32("2222222222222222222222222222222222222222222222222222222222222222");
        let enc = encrypt(&secret, true, "pass", TRI).unwrap();
        // A Bitcoin-parameter decrypt must fail the addresshash check.
        assert!(decrypt(&enc, "pass", BITCOIN).is_err());
    }
}
