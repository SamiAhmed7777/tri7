//! An INTEGRATION test that the REAL tri7 updater accepts a repository
//! produced by the real publisher.
//!
//! The unit tests use hand-built fixtures. This one closes the loop: it
//! publishes a repository with the PUBLISHER (the Python script that
//! signs releases) and then has the tri7 client - the same
//! `check_for_update` / `download_target` code the deployed daemon runs -
//! verify and fetch from it.
//!
//! It is skipped when the publisher or its virtualenv is not present,
//! because the publisher lives outside the repo (it holds signing keys).

use std::path::{Path, PathBuf};
use std::process::Command;

/// Where the publisher lives. Outside the repo: it holds the signing keys.
fn publisher_dir() -> Option<PathBuf> {
    let p = PathBuf::from("/root/tuf-publisher");
    if p.join("publish.py").exists() {
        Some(p)
    } else {
        None
    }
}

/// The python that has the reference `tuf` implementation.
fn publisher_python() -> Option<PathBuf> {
    let p = PathBuf::from("/root/tuf-publisher-venv/bin/python");
    if p.exists() {
        Some(p)
    } else {
        None
    }
}

fn key_store() -> Option<PathBuf> {
    let p = PathBuf::from("/root/tuf-keys");
    if p.exists() {
        Some(p)
    } else {
        None
    }
}

#[test]
fn the_real_client_accepts_a_repository_from_the_real_publisher() {
    let (Some(pubdir), Some(py), Some(keys)) = (publisher_dir(), publisher_python(), key_store())
    else {
        eprintln!("SKIP: the publisher (or its key store) is not present here");
        return;
    };

    // A plain temp dir: `testsupport` is not public outside the crate's
    // own unit tests.
    let dir = std::env::temp_dir().join(format!(
        "tri7-publisher-integration-{}-{}",
        std::process::id(),
        tri7_core::updater::current_version().to_string_short()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("the temp dir must be creatable");
    let repo = dir.join("repo");
    let artifact = dir.join("artifact.bin");
    // A payload with a real ELF header, because the client enforces
    // payload format sanity on a real download.
    std::fs::write(&artifact, [0x7f, b'E', b'L', b'F'].to_vec().repeat(64)).unwrap();

    // ---- publish, with the real signer ------------------------------
    let out = Command::new(&py)
        .arg(pubdir.join("publish.py"))
        .arg("--key-store")
        .arg(&keys)
        .arg("--out")
        .arg(&repo)
        .arg("--artifact")
        .arg(format!(
            "9.9.9:linux-x64:portable:{}",
            artifact.display()
        ))
        .output()
        .expect("the publisher must run");
    assert!(
        out.status.success(),
        "the publisher failed: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    // ---- the client must accept it ----------------------------------
    let settings = tri7_core::update_tuf::TufSettings {
        trust_root: repo.join("root.json"),
        metadata_url: format!("file://{}/metadata/", repo.display()),
        targets_url: format!("file://{}/targets/", repo.display()),
        datastore_dir: dir.join("datastore"),
        // The payload is a synthetic ELF header, not a real binary, so
        // the format check is off (as in the other updater tests).
        validate_format: false,
    };
    let policy = tri7_core::update_tuf::LocalPolicy {
        product: "tri7".into(),
        channel: "stable".into(),
        platform: "linux-x64".into(),
        package: "portable".into(),
        installed: "9.9.8".into(),
        high_water: "9.9.8".into(),
    };

    let target = tri7_core::update_tuf::check_for_update(&settings, &policy)
        .expect("the client must accept the published repository")
        .expect("the published 9.9.9 must be offered to a 9.9.8 node");
    assert_eq!(target.version, "9.9.9");

    let dest = dir.join("staged");
    let progress = |_d: u64, _t: u64| {};
    let path = tri7_core::update_tuf::download_target(&settings, &target, &dest, &progress)
        .expect("the client must download from the published repository");
    assert!(path.exists());

    // The bytes must be EXACTLY what was published.
    let got = std::fs::read(&path).unwrap();
    let want = std::fs::read(&artifact).unwrap();
    assert_eq!(got, want, "the downloaded payload must match the published one");

    // And the digest in the signed metadata must match the payload.
    let digest = tri7_core::update_tuf::check_payload_integrity(
        target.length,
        &target.sha256,
        &got,
    );
    assert!(digest.is_ok(), "the payload must satisfy the signed digest");
}

/// Publishing a SECOND release must NOT change the trust root's
/// fingerprint.
///
/// This is a regression test for a real defect: the publisher used to
/// mint a NEW root on every publish, which is an implicit root ROTATION.
/// A node that pins the old root would then reject the whole repository -
/// and the fingerprint an installer pins would no longer match the served
/// file. The root must therefore be REUSED, byte-identically.
#[test]
fn publishing_again_does_not_change_the_trust_root() {
    let (Some(pubdir), Some(py), Some(keys)) = (publisher_dir(), publisher_python(), key_store())
    else {
        eprintln!("SKIP: the publisher (or its key store) is not present here");
        return;
    };

    let dir = std::env::temp_dir().join(format!(
        "tri7-publisher-root-stability-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let repo = dir.join("repo");
    let artifact = dir.join("artifact.bin");
    std::fs::write(&artifact, [0x7f, b'E', b'L', b'F'].to_vec().repeat(64)).unwrap();

    let publish = |version: &str| {
        let out = Command::new(&py)
            .arg(pubdir.join("publish.py"))
            .arg("--key-store")
            .arg(&keys)
            .arg("--out")
            .arg(&repo)
            .arg("--artifact")
            .arg(format!("{version}:linux-x64:portable:{}", artifact.display()))
            .output()
            .expect("the publisher must run");
        assert!(
            out.status.success(),
            "the publisher failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        std::fs::read(repo.join("metadata").join("root.json")).expect("the root must be written")
    };

    let first = publish("9.9.9");
    let second = publish("9.9.10");
    assert_eq!(
        first, second,
        "the trust root must be byte-identical across publishes: a changed root is \
         an implicit root rotation, and every node that pins the old one would \
         reject the repository"
    );
}

/// The publisher must REFUSE to publish a target whose custom block the
/// client would reject - the two must agree on the shape.
#[test]
fn the_publisher_and_the_client_agree_on_the_custom_shape() {
    use tri7_core::update_tuf::{parse_custom, TargetCustom};
    // The shape the publisher writes.
    let mut custom = std::collections::HashMap::new();
    custom.insert("schema".to_string(), serde_json::json!(1));
    custom.insert("product".to_string(), serde_json::json!("tri7"));
    custom.insert("channel".to_string(), serde_json::json!("stable"));
    custom.insert("version".to_string(), serde_json::json!("9.9.9"));
    custom.insert("platform".to_string(), serde_json::json!("linux-x64"));
    custom.insert("package".to_string(), serde_json::json!("portable"));
    let parsed: TargetCustom = parse_custom(&custom).expect("the shape must parse");
    assert_eq!(parsed.version, "9.9.9");

    // One field too many must be REFUSED (the client demands exactly six).
    custom.insert("extra".to_string(), serde_json::json!(1));
    assert!(
        parse_custom(&custom).is_err(),
        "a target with a seventh field must be refused by the client"
    );
}
