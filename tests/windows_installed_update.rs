#![cfg(target_os = "windows")]
// This fixture runs only in the existing Windows release-build job, with
// the exact built NSIS package and a pinned public 7.0.4 portable archive.
// It never opens a real wallet, starts a node, or contacts a payment service.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::time::{Duration, Instant};
use std::os::windows::fs::OpenOptionsExt;
use tri7_core::updater::{build_install_plan_for, preflight_windows_staged_installer, sha256_hex, DownloadedUpdate, UpdateFlavor, Version};

fn copy_dir(source: &Path, dest: &Path) {
    fs::create_dir_all(dest).unwrap();
    for entry in fs::read_dir(source).unwrap() {
        let entry = entry.unwrap();
        let target = dest.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() { copy_dir(&entry.path(), &target); }
        else { fs::copy(entry.path(), target).unwrap(); }
    }
}

fn digest(path: &Path) -> String { sha256_hex(&fs::read(path).unwrap()) }

fn report_args(root: &Path, report: &Path) -> Vec<String> {
    vec![
        "--selfcheck".into(), "--report".into(), report.display().to_string(),
        "--wallet".into(), root.join("missing wallet.dat").display().to_string(),
        "--profile-dir".into(), root.join("test profile").display().to_string(),
        "--state-dir".into(), root.join("empty state").display().to_string(),
        "--rpc".into(), "none".into(),
    ]
}

fn wait_report(path: &Path) {
    let start = Instant::now();
    loop {
        if let Ok(bytes) = fs::read(path) {
            if let Ok(report) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                assert_eq!(report["result"], "FAIL");
                assert!(report["error"].as_str().unwrap().contains("wallet load"), "{report}");
                return;
            }
        }
        assert!(start.elapsed() < Duration::from_secs(30), "no disposable selfcheck report: {}", path.display());
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn wait_status(child: &mut std::process::Child) -> ExitStatus {
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait().unwrap() { return status; }
        if start.elapsed() > Duration::from_secs(120) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("disposable process timed out");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn acquire_lock(path: &Path) -> fs::File {
    let start = Instant::now();
    loop {
        if let Ok(lock) = fs::OpenOptions::new().read(true).write(true).create(true).share_mode(0).open(path) { return lock; }
        assert!(start.elapsed() < Duration::from_secs(30), "installed GUI didn't release root lock");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
#[ignore = "requires exact built installer and pinned prior release from windows-build"]
fn real_installed_gui_upgrade_and_interrupted_relaunch() {
    let prior = PathBuf::from(std::env::var_os("TRI7_TEST_PRIOR").expect("pinned prior archive extraction"));
    let installer = PathBuf::from(std::env::var_os("TRI7_TEST_INSTALLER").expect("exact candidate installer"));
    let candidate = PathBuf::from(std::env::var_os("TRI7_TEST_CANDIDATE").expect("candidate GUI"));
    let version = Version::parse(&std::env::var("TRI7_TEST_VERSION").unwrap()).unwrap();
    let sandbox = tempfile::Builder::new().prefix("tri7 GUI lifecycle ").tempdir().unwrap();
    let root = sandbox.path().join("installed root");
    let bin = root.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let exe = bin.join("tri7_wallet_gui.exe");
    fs::copy(prior.join("tri7_wallet_gui.exe"), &exe).unwrap();
    copy_dir(&prior.join("trust"), &bin.join("trust"));
    copy_dir(&prior.join("tor"), &root.join("tor"));
    copy_dir(&prior.join("i2pd"), &root.join("i2pd"));
    let wallet_marker = root.join("wallet.dat");
    fs::write(&wallet_marker, b"untouched disposable wallet marker").unwrap();
    let old_hash = digest(&exe);
    let candidate_hash = digest(&candidate);
    assert_ne!(old_hash, candidate_hash, "candidate must be distinct from released prior");
    let previous_report = root.join("prior report.json");
    let mut prior_process = Command::new(&exe).args(report_args(&root, &previous_report)).spawn().unwrap();
    let prior_pid = prior_process.id();
    assert_eq!(wait_status(&mut prior_process).code(), Some(1));
    wait_report(&previous_report);

    let update = DownloadedUpdate {
        flavor: UpdateFlavor::WindowsInstaller, version,
        size: fs::metadata(&installer).unwrap().len(),
        pinned_digest: Some(digest(&installer)), path: installer.clone(),
    };
    preflight_windows_staged_installer(&update, &exe).expect("authenticated staged PE preflight");
    let old_as_installer = DownloadedUpdate {
        flavor: UpdateFlavor::WindowsInstaller, version: update.version.clone(),
        size: fs::metadata(&exe).unwrap().len(),
        pinned_digest: Some(old_hash.clone()), path: exe.clone(),
    };
    assert!(preflight_windows_staged_installer(&old_as_installer, &exe).is_err(), "old direct image must fail preflight before shutdown");
    let next_report = root.join("candidate report.json");
    let mut plan = build_install_plan_for(&update, &exe);
    plan.set_relaunch_args(report_args(&root, &next_report)).unwrap();
    let (_, script) = plan.windows_script.unwrap();
    // Run the production plan with the actual disposable prior GUI's PID
    // (not the Rust fixture process PID, which must remain alive to assert).
    let anchor = format!("$parentPid = {}", std::process::id());
    assert!(script.starts_with(&anchor));
    let script = script.replacen(&anchor, &format!("$parentPid = {prior_pid}"), 1);
    let wrapper = sandbox.path().join("real update.ps1");
    fs::write(&wrapper, script).unwrap();
    let mut wrapper_process = Command::new("powershell.exe").args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"]).arg(&wrapper).spawn().unwrap();
    assert!(wait_status(&mut wrapper_process).success(), "staged update wrapper failed");
    assert_eq!(digest(&exe), candidate_hash);
    wait_report(&next_report);
    assert_eq!(fs::read(&wallet_marker).unwrap(), b"untouched disposable wallet marker");
    let lock_path = bin.join(".tri7-package.lock");
    let lock = acquire_lock(&lock_path);
    let blocked_report = root.join("blocked report.json");
    let mut blocked = Command::new(&exe).args(report_args(&root, &blocked_report)).spawn().unwrap();
    assert_eq!(wait_status(&mut blocked).code(), Some(1));
    assert!(!blocked_report.exists(), "locked startup opened a wallet");
    drop(lock);

    // Reconstitute the real interrupted transaction boundary, using the
    // exact records and retained previous bytes from the completed updater.
    let stage = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap()).join("Tri7PackageStaging");
    let matching = fs::read_dir(stage).unwrap().filter_map(Result::ok).filter_map(|e| {
        let path = e.path().join("transaction.json");
        let bytes = fs::read(&path).ok()?;
        let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
        value["root"].as_str()?.eq_ignore_ascii_case(&root.to_string_lossy()).then_some(bytes)
    }).collect::<Vec<_>>();
    assert_eq!(matching.len(), 1, "exact single prior package transaction");
    let active = bin.join(".tri7-package-active.json");
    assert!(!active.exists());
    fs::write(&active, &matching[0]).unwrap();
    let recovery_report = root.join("recovery report.json");
    let mut recovering = Command::new(&exe).args(report_args(&root, &recovery_report)).spawn().unwrap();
    assert_eq!(wait_status(&mut recovering).code(), Some(0), "GUI must exit before opening wallet and hand recovery to helper");
    wait_report(&recovery_report);
    assert!(!active.exists(), "previous image opened before journal cleared");
    assert_eq!(digest(&exe), old_hash, "exact previously released GUI restored");
    assert_eq!(fs::read(&wallet_marker).unwrap(), b"untouched disposable wallet marker");
    println!("PASS: real prior GUI -> authenticated staged candidate -> actual candidate startup lock -> actual interrupted startup restore and prior GUI restart with the same explicit report/profile/state arguments");
}
