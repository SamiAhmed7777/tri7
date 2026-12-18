//! Native TRI ENS record adapter. This checks a record obtained by an explicitly
//! configured, trusted ENS resolver; it does not perform lookups or authenticate
//! name ownership. No network access, signing, broadcasting or consensus changes.
use crate::address::{payload_to_address, script_to_dest, ScriptDest};

pub const COIN_TYPE: u32 = 2223;
pub const ETHEREUM_MAINNET: u64 = 1;

/// Decode only the exact EIP-2304 mainnet P2PKH / P2SH script forms.
/// Never interpret an Ethereum address, a bare public key or a testnet record
/// as a TRI recipient.
pub fn decode_record(record: &str, chain_id: u64, coin_type: u32, testnet: bool) -> Result<ScriptDest, String> {
    if testnet || chain_id != ETHEREUM_MAINNET || coin_type != COIN_TYPE {
        return Err("TRI ENS requires Ethereum mainnet and TRI mainnet coin type 2223".into());
    }
    let bytes = record.as_bytes();
    if !matches!(bytes.len(), 48 | 52) || bytes[0] != b'0' || !matches!(bytes[1], b'x' | b'X') {
        return Err("unsupported ENS script record".into());
    }
    fn nibble(c: u8) -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    }
    let mut script = Vec::with_capacity((bytes.len() - 2) / 2);
    for pair in bytes[2..].chunks_exact(2) {
        let hi = nibble(pair[0]).ok_or("malformed ENS record hex")?;
        let lo = nibble(pair[1]).ok_or("malformed ENS record hex")?;
        script.push((hi << 4) | lo);
    }
    match script_to_dest(&script) {
        Some(dest @ (ScriptDest::PubkeyHash(_) | ScriptDest::ScriptHash(_))) => Ok(dest),
        _ => Err("unsupported ENS script record".into()),
    }
}

/// Verify that the resolver's displayed literal address matches the native
/// decoded record, and that the existing GUI send validator accepts it.
/// P2SH is recognized by the decoder but deliberately NOT accepted by this
/// gate because the current GUI's ordinary send path is P2PKH-only.
/// The caller must separately recheck the name and block with the resolver
/// and ask for explicit recipient confirmation before filling the send form.
pub fn validate_send_candidate(
    record: &str,
    proposed_address: &str,
    chain_id: u64,
    coin_type: u32,
    testnet: bool,
) -> Result<String, String> {
    let dest = decode_record(record, chain_id, coin_type, testnet)?;
    let address = payload_to_address(&dest.payload());
    if address != proposed_address {
        return Err("ENS record and displayed TRI address differ".into());
    }
    crate::gui::state::validate_address(&address)?;
    Ok(address)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Same public synthetic fixtures as triangles-sdk/ens.test.js;
    // never send funds to these addresses.
    const P2PKH: &str = "0x76a914e52ad667f06016fd1e318eb99fed679aacbe300f88ac";
    const P2SH: &str = "0xa914000102030405060708090a0b0c0d0e0f1011121387";
    const ADDRESS: &str = "TWrw4PfBWQkanfBfEVrAhLkhjyJaMQLNE6";
    const SCRIPT_ADDRESS: &str = "CGTun4vhDQ21E6xykS3MAwGSiowvr8QjBH";

    #[test]
    fn native_matches_sdk_vectors() {
        assert_eq!(COIN_TYPE, 2223);
        for (record, address) in [(P2PKH, ADDRESS), (P2SH, SCRIPT_ADDRESS)] {
            let decoded = decode_record(record, 1, 2223, false).unwrap();
            assert_eq!(payload_to_address(&decoded.payload()), address);
            assert_eq!(decode_record(&record.to_uppercase(), 1, 2223, false).unwrap(), decoded);
        }
        assert_eq!(validate_send_candidate(P2PKH, ADDRESS, 1, 2223, false).unwrap(), ADDRESS);
        assert!(validate_send_candidate(P2SH, SCRIPT_ADDRESS, 1, 2223, false).is_err());
    }

    #[test]
    fn mismatched_and_foreign_candidates_fail_closed() {
        assert!(validate_send_candidate(P2PKH, SCRIPT_ADDRESS, 1, 2223, false).is_err());
        assert!(validate_send_candidate(P2PKH, &format!(" {ADDRESS}"), 1, 2223, false).is_err());
        for (chain, coin, testnet) in [(1, 2222, false), (1, 60, false), (11155111, 2223, false), (1, 2223, true)] {
            assert!(decode_record(P2PKH, chain, coin, testnet).is_err());
        }
    }

    #[test]
    fn malformed_or_unsupported_records_are_rejected() {
        for invalid in [
            String::new(),
            "0x".into(),
            format!("0x{}", "11".repeat(20)),
            format!("0x0014{}", "11".repeat(20)),
            format!("{P2PKH}00"),
            P2SH[..P2SH.len() - 2].into(),
            P2PKH.replace("76a914", "76a913"),
            P2SH.replace("a914", "a915"),
            P2PKH.replace("88ac", "87ac"),
            P2PKH.replace("e5", "zz"),
            format!("{P2PKH}\n"),
            format!(" {P2SH}"),
            format!("0x{}", "ab".repeat(5000)),
        ] {
            assert!(decode_record(&invalid, 1, 2223, false).is_err(), "accepted invalid record");
        }
    }
}
