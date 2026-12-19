//! Read-only validation boundary for the classic wallet's onion recipient
//! response. The caller must establish an authenticated Tor connection to the
//! explicitly requested v3 hostname; a wallet signature alone is not proof
//! that the peer controls a Tor hidden service. No networking or signing here.
use crate::gui::state::{base64_encode, validate_address, verify_message};
use crate::p2p::WireAddr;

/// Accept only a canonical, checksum-valid v3 onion hostname, not a URL,
/// endpoint with port, v2 name, or peer on another transport.
pub fn canonical_onion(host: &str) -> Result<String, String> {
    if host.len() != 62 || !host.ends_with(".onion") {
        return Err("expected a canonical Tor v3 onion hostname".into());
    }
    let wire = WireAddr::from_onion_label(host, 0, 0)?;
    let canonical = wire.onion_hostname().ok_or("not a Tor v3 hostname")?;
    if canonical != host {
        return Err("expected canonical lowercase onion hostname".into());
    }
    Ok(canonical)
}

/// A classic walletaddr response contains a short receiving-address string and
/// a 65-byte compact wallet-message signature. Both lengths are strictly
/// bounded, and extra data or noncanonical lengths are rejected.
pub fn decode_response(payload: &[u8]) -> Result<(&str, &[u8]), String> {
    let Some(&length) = payload.first() else {
        return Err("empty recipient response".into());
    };
    let len = usize::from(length);
    if !(25..=35).contains(&len) || payload.len() != len + 67 || payload[len + 1] != 65 {
        return Err("invalid recipient response framing".into());
    }
    let address = std::str::from_utf8(&payload[1..=len]).map_err(|_| "invalid recipient address text")?;
    Ok((address, &payload[len + 2..]))
}

/// Verify a response from the actual authenticated outbound Tor connection.
/// Reject cross-peer responses, bad wallet signatures and unsupported literal
/// recipients. Never fill the send form or create a transaction here.
pub fn verify_response(
    requested_onion: &str,
    connected_onion: &str,
    payload: &[u8],
    testnet: bool,
) -> Result<String, String> {
    if testnet {
        return Err("classic onion recipient lookup is mainnet only".into());
    }
    let requested = canonical_onion(requested_onion)?;
    let connected = canonical_onion(connected_onion)?;
    if requested != connected {
        return Err("recipient response came from a different onion".into());
    }
    let (address, signature) = decode_response(payload)?;
    let native = validate_address(address)?;
    if crate::address::payload_to_address(&native) != address {
        return Err("recipient address is not canonical".into());
    }
    if !verify_message(address, &requested, &base64_encode(signature))? {
        return Err("recipient wallet signature did not verify".into());
    }
    Ok(address.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::state::{base64_decode, sign_message};
    use crate::p2p::onion_v3_label;

    fn fixture() -> (String, String, Vec<u8>) {
        // Deliberately synthetic wallet and host fixtures only.
        let host = format!("{}.onion", onion_v3_label(&[7; 32]));
        let secret = [9; 32];
        let sk = secp256k1::SecretKey::from_slice(&secret).unwrap();
        let pk = secp256k1::PublicKey::from_secret_key(&secp256k1::Secp256k1::new(), &sk);
        let address = crate::address::payload_to_address(&crate::address::pubkey_payload(&pk.serialize()));
        let sig = base64_decode(&sign_message(&secret, &host).unwrap()).unwrap();
        let mut payload = vec![address.len() as u8];
        payload.extend_from_slice(address.as_bytes());
        payload.push(sig.len() as u8);
        payload.extend_from_slice(&sig);
        (host, address, payload)
    }

    #[test]
    fn signed_classic_response_matches_literal_address() {
        let (host, address, bytes) = fixture();
        assert_eq!(verify_response(&host, &host, &bytes, false).unwrap(), address);
        assert!(verify_response(&host, &host, &bytes, true).is_err());
    }

    #[test]
    fn reject_mismatched_peer_invalid_hostname_and_signature() {
        let (host, _, mut bytes) = fixture();
        let other = format!("{}.onion", onion_v3_label(&[8; 32]));
        assert!(verify_response(&host, &other, &bytes, false).is_err());
        assert!(verify_response(&other, &other, &bytes, false).is_err());
        for invalid in [host.to_uppercase(), format!("http://{host}"), format!("{host}:24112"), "example.com".into()] {
            assert!(canonical_onion(&invalid).is_err());
        }
        *bytes.last_mut().unwrap() ^= 1;
        assert!(verify_response(&host, &host, &bytes, false).is_err());
    }

    #[test]
    fn reject_truncation_trailing_data_noncanonical_lengths() {
        let (_, _, bytes) = fixture();
        for n in 0..bytes.len() {
            assert!(decode_response(&bytes[..n]).is_err());
        }
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert!(decode_response(&trailing).is_err());
        let mut bad = bytes;
        bad[0] = 253;
        assert!(decode_response(&bad).is_err());
    }
}
