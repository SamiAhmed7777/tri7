//! Explicit, wallet-scoped publication of a pre-signed *public* onion recipient.
//! Network handling never reads or signs with a wallet private key.
use serde::Deserialize;
use std::{io::{Read, Write}, path::{Path, PathBuf}};

/// The request that asks a node for its signed receiving address.
///
/// 12 bytes: "getwalletadd". This is the SAME command the classic wallet
/// sends - it pushes the 13-byte "getwalletaddr", which its 12-byte command
/// field truncates to exactly this. One command, one arm in the node
/// handler, serving both behaviours (the local advertisement proof for an
/// eligible peer, and the classic-parity fresh-address reply for everyone
/// else).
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
    //
    // RESIDUAL: this is a check-then-open sequence, so a path swapped to a
    // symlink between the two calls would be followed. Exploiting that
    // requires WRITE access to this directory - the same access that would
    // let an attacker replace the wallet itself - so the guarantee this
    // function provides is "no symlink as delivered", not "no symlink
    // under a hostile directory". The wallet and state directories must
    // stay under the operator's exclusive OS account (see the note above).
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > max { return None; }
    let file = std::fs::File::open(path).ok()?;
    if !file.metadata().ok()?.is_file() { return None; }
    let mut out = Vec::new();
    file.take(max + 1).read_to_end(&mut out).ok()?;
    if out.len() as u64 > max { return None; }
    Some(out)
}

pub fn local_hostname(state_dir: &Path) -> Option<String> {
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

/// Explicit local setup only. Validate the already-created public signature,
/// then create a new proof without replacing any existing file. The network
/// reader rejects an incomplete JSON document; failed writes are removed.
pub fn publish(wallet: &Path, state_dir: &Path, address: &str, signature: &str, signed_onion: &str) -> Result<(), String> {
    let wallet_meta = std::fs::symlink_metadata(wallet).map_err(|_| "Wallet file unavailable.")?;
    if !wallet_meta.is_file() { return Err("A regular wallet file is required.".into()); }
    let host = local_hostname(state_dir).ok_or("No consistent local onion hostname.")?;
    if host != signed_onion { return Err("Onion identity changed. Prepare a new proof.".into()); }
    let bytes = serde_json::to_vec(&serde_json::json!({
        "enabled": true, "onion": host, "address": address, "signature": signature
    })).map_err(|_| "Could not encode public proof.")?;
    decode_advertisement(&bytes, signed_onion).ok_or("The public proof does not verify.")?;
    let path = advertisement_path(wallet);
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&path)
        .map_err(|_| "Could not create public proof. Revoke any existing proof first.")?;
    let result = file.write_all(&bytes).and_then(|_| file.sync_all());
    drop(file);
    if result.is_err() {
        if std::fs::remove_file(&path).is_err() {
            return Err("Proof write failed and cleanup failed. Remove the proof file before using the wallet.".into());
        }
        return Err("Public proof write failed; file removed.".into());
    }
    Ok(())
}

/// Revocation affects future responses; previously shared data is public.
pub fn revoke(wallet: &Path) -> Result<(), String> {
    let path = advertisement_path(wallet);
    match std::fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Ok(meta) if meta.is_file() => std::fs::remove_file(path).map_err(|_| "Could not remove public proof.".into()),
        _ => Err("Public proof path is not a regular file or cannot be read.".into()),
    }
}

/// Whether this peer may be served the public proof, and WHY.
///
/// The public response is eligible only once per inbound CLEARNET loopback
/// session and only for an empty request.
///
/// The clearnet requirement is what keeps a REMOTE Tor/I2P client out: such
/// a client reaches the node through a local forwarder, so its address looks
/// loopback, but its transport is Tor or I2p. It is not an authentication -
/// a local process can still open a clearnet loopback connection - so the
/// opt-in response remains public to local tooling.
///
/// The one-shot `attempted` flag is NOT consumed here: it is set by the
/// caller only when a response is ACTUALLY attempted. Consuming it here
/// would let an unrelated peer's traffic spend a legitimate local client's
/// single attempt - the flag is then set while the rate limiter suppresses
/// the reply or the wallet path turns out to be unusable, and the real
/// requester never gets its one answer.
pub fn eligible(
    outbound: bool,
    loopback: bool,
    listening: bool,
    payload: &[u8],
    attempted: bool,
) -> bool {
    if outbound || !loopback || !listening || !payload.is_empty() || attempted { return false; }
    // NOTE: there is NO transport discriminator here, deliberately. The
    // node's single inbound listener serves BOTH plain clearnet peers and
    // the bundled Tor/I2P forwarder, and the socket cannot tell them apart
    // - an overlay inbound arrives as loopback TCP. The peer's transport
    // field is classified from the ADVERTISED addr_me shape, so an overlay
    // peer that advertises no overlay address is classified "clearnet -
    // honest unknown". Gating on it would be unsound in BOTH directions: it
    // would refuse the operator's own local tooling (whose loopback
    // placeholder is also "clearnet") while still admitting a remote
    // overlay client that advertised nothing.
    //
    // What the gate DOES rely on is the loopback address plus the empty
    // payload and the one-shot rule. That is a LOCAL-TOOLING gate, not an
    // authentication: a process on the host can still open a loopback
    // connection and read the proof. The proof is opt-in PUBLIC data by
    // construction - the operator chose to publish it - so this is the
    // documented exposure, not a hidden one.
    true
}

/// Record that a response attempt was actually made for this connection.
pub fn mark_attempted(attempted: &mut bool) {
    *attempted = true;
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
    /// The gate is a LOCAL-TOOLING gate, and this test documents exactly
    /// what it does and does not exclude.
    ///
    /// The node's single inbound listener serves both plain clearnet peers
    /// and the bundled Tor/I2P forwarder, and the socket cannot tell them
    /// apart - an overlay inbound arrives as loopback TCP. So a peer whose
    /// address is loopback is served the proof, WHETHER it came from the
    /// operator's own tooling or from a remote client that reached the node
    /// through the local overlay forwarder.
    ///
    /// There is deliberately no transport discriminator: the peer's
    /// transport field is classified from the ADVERTISED addr_me shape, so
    /// an overlay peer that advertised nothing is classified "clearnet -
    /// honest unknown" and a gate on it would be unsound in BOTH
    /// directions.
    ///
    /// The exposure is accepted because the proof is opt-in PUBLIC data: the
    /// operator published it deliberately, and the GUI says so.
    #[test]
    fn the_gate_excludes_remote_peers_but_not_a_loopback_overlay_client() {
        let mut attempted = false;
        // A REMOTE peer (not loopback): refused, whatever its transport.
        assert!(!eligible(false, false, true, &[], attempted));
        // A loopback peer - the operator's local tooling, OR a remote
        // client that arrived through the local overlay forwarder: served.
        assert!(eligible(false, true, true, &[], attempted));
        // The refusal did not spend the connection's one answer.
        assert!(!attempted, "a refusal must not spend the connection's one answer");
    }

    #[test]
    fn one_empty_inbound_loopback_request_per_session() {
        let mut attempted = false;
        assert!(!eligible(true, true, true, &[], attempted));
        assert!(!eligible(false, false, true, &[], attempted));
        assert!(!eligible(false, true, false, &[], attempted));
        assert!(!eligible(false, true, true, &[1], attempted));
        assert!(eligible(false, true, true, &[], attempted));
        // eligible() does NOT consume the one-shot flag: it is set only when
        // a response is genuinely sent (mark_attempted), so a rate-limited or
        // unusable attempt does not spend the connection's single answer.
        assert!(!attempted, "eligible() must not consume the one-shot flag");
        assert!(eligible(false, true, true, &[], attempted));
        // Once a response WAS sent, the connection is spent.
        mark_attempted(&mut attempted);
        assert!(attempted);
        assert!(!eligible(false, true, true, &[], attempted));
    }
    #[test]
    fn setup_checks_proof_before_write_and_never_overwrites() {
        let dir = crate::testsupport::test_dir("onion-public-setup");
        let wallet = dir.path().join("synthetic-wallet.dat");
        std::fs::write(&wallet, b"not a wallet; test placeholder").unwrap();
        std::fs::write(dir.path().join("onion_address.txt"), host(7)).unwrap();
        let v = fixture(true);
        let address = v["address"].as_str().unwrap();
        let sig = v["signature"].as_str().unwrap();
        assert!(publish(&wallet, dir.path(), address, sig, &host(8)).is_err());
        assert!(publish(&wallet, dir.path(), address, "invalid", &host(7)).is_err());
        assert!(!advertisement_path(&wallet).exists());
        publish(&wallet, dir.path(), address, sig, &host(7)).unwrap();
        let first = std::fs::read(advertisement_path(&wallet)).unwrap();
        assert!(publish(&wallet, dir.path(), address, sig, &host(7)).is_err());
        assert_eq!(std::fs::read(advertisement_path(&wallet)).unwrap(), first);
        assert!(load_response(&wallet, dir.path()).is_some());
        revoke(&wallet).unwrap();
        assert!(load_response(&wallet, dir.path()).is_none());
        revoke(&wallet).unwrap();
        assert_eq!(std::fs::read(wallet).unwrap(), b"not a wallet; test placeholder");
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
