//! A LIVE end-to-end test: the real tri7 client, over real HTTPS, against
//! the real published repository.
//!
//! The unit tests use a file:// repository and the integration test uses a
//! file:// one too. This one uses the ACTUAL https endpoint with the ACTUAL
//! trust root, which is the only thing that proves the published
//! repository is reachable, TLS-valid, and acceptable to the client.
//!
//! It is skipped when the endpoint is not reachable (an offline CI must
//! not fail on a network dependency), but it RUNS wherever the network
//! is available - which is exactly where it matters.

use tri7_core::update_tuf::{self, LocalPolicy, TufSettings};

const METADATA_URL: &str = "https://updates.cryptographic-triangles.org/tri7/metadata/";
const TARGETS_URL: &str = "https://updates.cryptographic-triangles.org/tri7/targets/";

/// The trust root's fingerprint, as published. This is the value an
/// installer pins: it is what makes the fetch authenticated rather than
/// merely TLS-protected.
const ROOT_FINGERPRINT: &str =
    "db6bbdf9d239af02080ca202f3e08aa8f2bd3d10577169c2f44b77e2db19d604";

fn reachable() -> bool {
    // A cheap GET on the timestamp: if the endpoint is not there at all,
    // there is nothing to test.
    std::process::Command::new("curl")
        .args([
            "-s",
            "--fail",
            "--max-time",
            "20",
            "-o",
            "/dev/null",
            "-w",
            "%{http_code}",
            "https://updates.cryptographic-triangles.org/tri7/metadata/timestamp.json",
        ])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim() == "200")
        .unwrap_or(false)
}

#[test]
fn the_live_repository_is_reachable_over_https() {
    if !reachable() {
        eprintln!("SKIP: updates.cryptographic-triangles.org is not reachable here");
        return;
    }
    // Fetch the root over real HTTPS and check its fingerprint against the
    // pinned value.
    let Some(body) = fetch(METADATA_URL, "root.json") else {
        eprintln!("SKIP: the root could not be fetched right now");
        return;
    };
    let fingerprint = sha256_hex(&body);
    assert_eq!(
        fingerprint, ROOT_FINGERPRINT,
        "the published root must match the pinned fingerprint"
    );
    // And it must be parseable as TUF root metadata.
    let parsed: serde_json::Value =
        serde_json::from_slice(&body).expect("the root must be valid JSON");
    assert!(parsed.get("signed").is_some(), "the root must be signed metadata");
    let keys = parsed
        .pointer("/signed/keys")
        .and_then(|k| k.as_object())
        .expect("the root must carry the public keys");
    assert!(
        keys.len() >= 4,
        "the root must carry the root/targets/snapshot/timestamp keys, found {}",
        keys.len()
    );
}

/// The full client path against the live repository: check, then download.
#[test]
fn the_real_client_checks_and_downloads_from_the_live_repository() {
    if !reachable() {
        eprintln!("SKIP: updates.cryptographic-triangles.org is not reachable here");
        return;
    }
    let dir = std::env::temp_dir().join(format!("tri7-live-tuf-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // The trust root, fetched the way an installer fetches it.
    let Some(root_bytes) = fetch(METADATA_URL, "root.json") else {
        eprintln!("SKIP: the root could not be fetched right now");
        return;
    };
    let root_path = dir.join("root.json");
    std::fs::write(&root_path, &root_bytes).unwrap();

    let settings = TufSettings {
        trust_root: root_path,
        metadata_url: METADATA_URL.to_string(),
        targets_url: TARGETS_URL.to_string(),
        datastore_dir: dir.join("datastore"),
        validate_format: true,
    };

    // A node that is BEHIND the published release must be offered it.
    let policy = LocalPolicy {
        product: "tri7".into(),
        channel: "stable".into(),
        platform: "linux-x64".into(),
        package: "portable".into(),
        installed: "7.0.0".into(),
        high_water: "7.0.0".into(),
    };
    let target = update_tuf::check_for_update(&settings, &policy)
        .expect("the client must accept the LIVE repository")
        .expect("a node on 7.0.0 must be offered the published release");
    // Compare as VERSIONS, not as strings: "10.0.0" > "7.0.0" is FALSE
    // lexically, so a string compare would silently break the moment the
    // published version reaches 10.x.
    assert!(
        version_is_newer(&target.version, "7.0.0"),
        "the offered version {} must be newer than 7.0.0",
        target.version
    );

    // And the download must produce a payload whose bytes match the signed
    // digest.
    let dest = dir.join("staged");
    let progress = |_d: u64, _t: u64| {};
    let path = update_tuf::download_target(&settings, &target, &dest, &progress)
        .expect("the client must download from the LIVE repository");
    let payload = std::fs::read(&path).expect("the staged payload must be readable");
    assert!(!payload.is_empty());
    update_tuf::check_payload_integrity(target.length, &target.sha256, &payload)
        .expect("the downloaded payload must match the signed digest");
}

/// A node already on the published version must be offered NOTHING.
#[test]
fn a_current_node_is_offered_nothing_by_the_live_repository() {
    if !reachable() {
        eprintln!("SKIP: updates.cryptographic-triangles.org is not reachable here");
        return;
    }
    let dir = std::env::temp_dir().join(format!("tri7-live-tuf-cur-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let Some(root_bytes) = fetch(METADATA_URL, "root.json") else {
        eprintln!("SKIP: the root could not be fetched right now");
        return;
    };
    let root_path = dir.join("root.json");
    std::fs::write(&root_path, &root_bytes).unwrap();
    let settings = TufSettings {
        trust_root: root_path,
        metadata_url: METADATA_URL.to_string(),
        targets_url: TARGETS_URL.to_string(),
        datastore_dir: dir.join("datastore"),
        validate_format: true,
    };
    // Find the newest published version first.
    let probe = LocalPolicy {
        product: "tri7".into(),
        channel: "stable".into(),
        platform: "linux-x64".into(),
        package: "portable".into(),
        installed: "0.0.1".into(),
        high_water: "0.0.1".into(),
    };
    let newest = update_tuf::check_for_update(&settings, &probe)
        .expect("the check must succeed")
        .expect("the repository must offer something");
    let policy = LocalPolicy {
        installed: newest.version.clone(),
        high_water: newest.version.clone(),
        ..probe
    };
    let target = update_tuf::check_for_update(&settings, &policy).expect("the check must succeed");
    assert!(
        target.is_none(),
        "a node already on {} must be offered nothing",
        newest.version
    );
}

// ---------------------------------------------------------------------------
// A minimal HTTPS fetcher.
//
// The point of this test is that the TRI7 CLIENT accepts the LIVE
// repository - not that we can hand-roll a TLS client. So the fetch is
// delegated to curl (which is what every installer uses) and the
// VERIFICATION is done by the real client code.
// ---------------------------------------------------------------------------

/// Fetch a URL over HTTPS with curl. Returns None if it cannot be
/// fetched, so an offline run skips instead of failing.
fn fetch(base: &str, name: &str) -> Option<Vec<u8>> {
    let url = format!("{base}{name}");
    let out = std::process::Command::new("curl")
        .args([
            "-sL",
            "--fail",
            "--max-time",
            "45",
            "-H",
            "User-Agent: tri7-live-test",
            "-o",
            "/dev/stdout",
            "-w",
            "\n%{http_code}",
            &url,
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    // The status code was appended after a newline.
    let mut text = out.stdout;
    let split = text.iter().rposition(|b| *b == b'\n')?;
    let code = String::from_utf8_lossy(&text[split + 1..]).trim().to_string();
    if code != "200" {
        return None;
    }
    text.truncate(split);
    Some(text)
}

/// Compare two dotted numeric versions. Returns true when `a` is
/// strictly newer than `b`. A non-numeric component makes the version
/// un-orderable, and an un-orderable version is NOT newer.
fn version_is_newer(a: &str, b: &str) -> bool {
    let pa: Vec<u64> = a.split('.').map(|p| p.parse().ok()).collect::<Option<Vec<_>>>().unwrap_or_default();
    let pb: Vec<u64> = b.split('.').map(|p| p.parse().ok()).collect::<Option<Vec<_>>>().unwrap_or_default();
    if pa.len() != 3 || pb.len() != 3 {
        return false;
    }
    pa > pb
}

fn sha256_hex(data: &[u8]) -> String {
    // The crate already depends on sha2 through `tough`.
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(data);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}
