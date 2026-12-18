//! Explicit, wallet-scoped publication of a pre-signed *public* onion recipient.
//! Network handling never reads or signs with a wallet private key.
use serde::Deserialize;
use std::{io::Read, path::{Path, PathBuf}};

pub const REQUEST: &str = "getwalletadd";
const MAX_PUBLIC_FILE: u64 = 4096;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Advertisement {
    enabled: bool,
    onion: String,
    address: String,
    signature: String,
}

/// Append to the exact wallet filename rather than replacing its extension.
/// This avoids silently reusing an unrelated wallet's advertisement.
pub fn advertisement_path(wallet: &Path) -> PathBuf {
    let mut name = wallet.as_os_str().to_os_string();
    name.push(".onion-payment.json");
    PathBuf::from(name)
}

fn read_regular(path: &Path, max: u64) -> Option<Vec<u8>> {
    // Refuse nonregular files and symlinks. The operator still needs to keep
    // the wallet and state directories under their exclusive OS account.
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > max { return None; }
    let file = std::fs::File::open(path).ok()?;
    if !file.metadata().ok()?.is_file() { return None; }
    let mut out = Vec::new();
    file.take(max + 1).read_to_end(&mut out).ok()?;
    if out.len() as u64 > max { return None; }
    Some(out)
}

fn local_hostname(state_dir: &Path) -> Option<String> {
    // Read public hostname files only. Never open Tor's secret key files or
    // onion-state.json. If multiple local identity sources disagree, fail closed.
    let mut selected: Option<String> = None;
    for relative in ["onion_address.txt", "hidden_service/hostname", "tor/hostname"] {
        let path = state_dir.join(relative);
        match std::fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return None,
            Ok(_) => {}
        }
        let bytes = read_regular(&path, 128)?;
        let text = std::str::from_utf8(&bytes).ok()?;
        let host = crate::onion_recipient::canonical_onion(text.trim()).ok()?;
        if selected.as_ref().map(|s| s != &host).unwrap_or(false) { return None; }
        selected = Some(host);
    }
    selected
}

fn decode_advertisement(bytes: &[u8], local_onion: &str) -> Option<Vec<u8>> {
    if bytes.len() as u64 > MAX_PUBLIC_FILE { return None; }
    let advert: Advertisement = serde_json::from_slice(bytes).ok()?;
    if !advert.enabled || advert.onion != local_onion || !(25..=35).contains(&advert.address.len())
        || advert.signature.len() != 88 {
        return None;
    }
    let sig = crate::gui::state::base64_decode(&advert.signature).ok()?;
    if sig.len() != 65 || crate::gui::state::base64_encode(&sig) != advert.signature { return None; }
    let mut response = vec![advert.address.len() as u8];
    response.extend_from_slice(advert.address.as_bytes());
    response.push(65);
    response.extend_from_slice(&sig);
    // Reuse the native verification rule for the static signature and literal
    // mainnet address. The remote sender separately authenticates Tor.
    crate::onion_recipient::verify_response(local_onion, &advert.onion, &response, false).ok()?;
    Some(response)
}

/// Public response is eligible only once per inbound loopback session and
/// only for an empty request. This does not authenticate Tor on the inbound
/// side: the opt-in response is public to local forwarding clients.
pub fn eligible(outbound: bool, loopback: bool, listening: bool, payload: &[u8], attempted: &mut bool) -> bool {
    if outbound || !loopback || !listening || !payload.is_empty() || *attempted { return false; }
    *attempted = true;
    true
}

/// Default is off: no manifest means no response. An explicitly enabled
/// manifest must match both this wallet's filename and current public onion.
/// Local deletion, disable, rotation or switching wallets refuses new requests.
pub fn load_response(wallet: &Path, state_dir: &Path) -> Option<Vec<u8>> {
    let bytes = read_regular(&advertisement_path(wallet), MAX_PUBLIC_FILE)?;
    let host = local_hostname(state_dir)?;
    decode_advertisement(&bytes, &host)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn host(n: u8) -> String { format!("{}.onion", crate::p2p::onion_v3_label(&[n; 32])) }
    fn fixture(enabled: bool) -> serde_json::Value {
        let secret = [9; 32];
        let sk = secp256k1::SecretKey::from_slice(&secret).unwrap();
        let pk = secp256k1::PublicKey::from_secret_key(&secp256k1::Secp256k1::new(), &sk);
        let address = crate::address::payload_to_address(&crate::address::pubkey_payload(&pk.serialize()));
        serde_json::json!({"enabled":enabled,"onion":host(7),"address":address,
            "signature":crate::gui::state::sign_message(&secret,&host(7)).unwrap()})
    }
    #[test]
    fn explicit_public_proof_and_host_required() {
        let mut value = fixture(true);
        let bytes = serde_json::to_vec(&value).unwrap();
        let payload = decode_advertisement(&bytes, &host(7)).unwrap();
        assert_eq!(crate::onion_recipient::decode_response(&payload).unwrap().0, value["address"].as_str().unwrap());
        assert!(decode_advertisement(&bytes, &host(8)).is_none());
        value["enabled"] = false.into();
        assert!(decode_advertisement(&serde_json::to_vec(&value).unwrap(), &host(7)).is_none());
        value = fixture(true);
        value["signature"] = "invalid".into();
        assert!(decode_advertisement(&serde_json::to_vec(&value).unwrap(), &host(7)).is_none());
        value = fixture(true);
        value["unexpected"] = true.into();
        assert!(decode_advertisement(&serde_json::to_vec(&value).unwrap(), &host(7)).is_none());
        assert!(decode_advertisement(&vec![0;4097], &host(7)).is_none());
    }
    #[test]
    fn one_empty_inbound_loopback_request_per_session() {
        let mut attempted = false;
        assert!(!eligible(true, true, true, &[], &mut attempted));
        assert!(!eligible(false, false, true, &[], &mut attempted));
        assert!(!eligible(false, true, false, &[], &mut attempted));
        assert!(!eligible(false, true, true, &[1], &mut attempted));
        assert!(eligible(false, true, true, &[], &mut attempted));
        assert!(!eligible(false, true, true, &[], &mut attempted));
    }
    #[test]
    fn wallet_scoped_path_preserves_extension() {
        assert_eq!(advertisement_path(Path::new("wallet.dat")), PathBuf::from("wallet.dat.onion-payment.json"));
        assert_ne!(advertisement_path(Path::new("wallet.dat")), advertisement_path(Path::new("wallet.sqlite")));
    }
    #[test]
    fn default_off_revocation_switch_and_identity_conflict() {
        let dir = crate::testsupport::test_dir("onion-advertisement");
        let wallet = dir.path().join("wallet.dat");
        let state = dir.path().join("state");
        std::fs::create_dir(&state).unwrap();
        assert!(load_response(&wallet, &state).is_none());
        std::fs::write(state.join("onion_address.txt"), host(7)).unwrap();
        let manifest = advertisement_path(&wallet);
        std::fs::write(&manifest, serde_json::to_vec(&fixture(true)).unwrap()).unwrap();
        assert!(load_response(&wallet, &state).is_some());
        assert!(load_response(&dir.path().join("other.dat"), &state).is_none());
        std::fs::create_dir(state.join("tor")).unwrap();
        std::fs::write(state.join("tor/hostname"), host(8)).unwrap();
        assert!(load_response(&wallet, &state).is_none());
        std::fs::remove_file(state.join("tor/hostname")).unwrap();
        std::fs::remove_file(&manifest).unwrap();
        assert!(load_response(&wallet, &state).is_none());
    }
}
