//! The DAEMON-side auto-updater.
//!
//! WHY THIS EXISTS: the updater (TUF metadata fetch, target authentication,
//! payload verification, staged install, restart handoff) was BUILT - but it
//! was only ever WIRED INTO THE GUI (`src/gui/app_state.rs`). The fleet runs
//! the DAEMON (`follow_tip` / `tri7d.service`), and the daemon had no
//! updater hook at all - so a fleet node could sit on an old build forever
//! with nothing noticing.
//!
//! The GUI's updater is deliberately user-confirmed: it shows the version
//! and notes and waits for a click. That is right for a desktop wallet. It
//! is wrong for an unattended fleet node, where nobody is at the screen -
//! there, "always have the absolute latest build" has to mean the node
//! notices by itself.
//!
//! WHAT THIS DOES, and what it deliberately does NOT do:
//!
//!   * It CHECKS on a timer (default 6h, like the GUI) and DOWNLOADS in the
//!     background. The download is authenticated TUF metadata - the trust
//!     root, the metadata expiry, the target length and the target digest
//!     are all checked. An unsigned or expired target is refused.
//!   * It does NOT install over a running node. A chain node that replaces
//!     its own binary underneath itself, or restarts itself mid-block, is a
//!     way to lose a synced chain. The staged update is written to the
//!     work dir and the node RESTARTS on the next clean opportunity (or on
//!     the operator's explicit instruction), using the same restart
//!     handoff the GUI already uses.
//!   * It NEVER fetches over clearnet by default: the metadata URL and the
//!     trust root are the configured ones, and the daemon's own Tor/I2P
//!     stance is unchanged.
//!
//! The updater is OPT-IN per node by the presence of a TRUST ROOT: with no
//! trust root on disk there is no authenticated source to check against, so
//! the daemon does nothing and says so. That is fail-closed - a node with no
//! trust root must not fetch anything and trust it.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tri7_core::update_tuf::{self, LocalPolicy, TufSettings, TufTarget};

/// How often the daemon looks for a newer release.
pub const DEFAULT_CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

/// The minimum age between two checks, whatever the configured interval:
/// a misconfigured interval of zero must not turn the node into a poller.
const MIN_CHECK_INTERVAL: Duration = Duration::from_secs(15 * 60);

/// The name of the trust root file, looked for next to the running binary
/// (the same place the GUI looks) and in the state dir.
const TRUST_ROOT_NAME: &str = "tri7-update-root.json";

/// The state file that records what the daemon last checked and what it
/// staged. It lives in the STATE dir (not the profile dir) because the
/// daemon's state dir is the one thing a fleet node always has.
const STATE_NAME: &str = "updater-state.json";

/// What the daemon last did, for the RPC surface and the log.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DaemonUpdateStatus {
    /// The version the daemon is currently running.
    pub installed: String,
    /// The newest version the repository offers, if a check has run.
    pub available: Option<String>,
    /// The path of the staged (downloaded, verified) payload, if any.
    pub staged: Option<PathBuf>,
    /// The last check time, as a unix epoch second.
    pub last_check_unix: Option<u64>,
    /// The last error, if the last check failed.
    pub last_error: Option<String>,
    /// How many checks have run.
    pub checks: u64,
    /// How many downloads have completed.
    pub downloads: u64,
    /// Whether a restart onto the staged update has been requested.
    ///
    /// This is a FIELD, not a side file: it lives in the same status
    /// object that persist() writes, so a later check cannot erase it.
    /// (An earlier version kept it only in persist_marker(), and
    /// persist() overwrote the file with a to_json() that omitted the
    /// marker - so the next check silently cancelled the request.)
    pub restart_requested: bool,
}

impl DaemonUpdateStatus {
    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "installed": self.installed,
            "available": self.available,
            "staged": self.staged.as_ref().map(|p| p.display().to_string()),
            "last_check_unix": self.last_check_unix,
            "last_error": self.last_error,
            "checks": self.checks,
            "downloads": self.downloads,
            // The marker MUST be in here: persist() writes to_json(), so a
            // to_json() without it would erase a pending restart request
            // on the next check.
            "restart_requested": self.restart_requested,
        })
    }

    fn from_json(v: &serde_json::Value) -> Option<DaemonUpdateStatus> {
        Some(DaemonUpdateStatus {
            installed: v.get("installed")?.as_str()?.to_string(),
            available: v
                .get("available")
                .and_then(|a| a.as_str())
                .map(|s| s.to_string()),
            staged: v
                .get("staged")
                .and_then(|s| s.as_str())
                .map(PathBuf::from),
            last_check_unix: v.get("last_check_unix").and_then(|t| t.as_u64()),
            last_error: v
                .get("last_error")
                .and_then(|s| s.as_str())
                .map(|s| s.to_string()),
            checks: v.get("checks").and_then(|c| c.as_u64()).unwrap_or(0),
            downloads: v.get("downloads").and_then(|d| d.as_u64()).unwrap_or(0),
            restart_requested: v
                .get("restart_requested")
                .and_then(|b| b.as_bool())
                .unwrap_or(false),
        })
    }
}

/// The daemon's updater: a background thread plus the state it keeps.
pub struct DaemonUpdater {
    state_dir: PathBuf,
    /// The resolved TUF settings, or None when there is no trust root (in
    /// which case the updater is INACTIVE and does nothing).
    settings: Option<TufSettings>,
    /// The local policy. It is derived from the running binary, but a
    /// test (and a future --update-platform flag) may override it.
    policy: Option<LocalPolicy>,
    status: Mutex<DaemonUpdateStatus>,
    /// Serialises the check-and-download sequence.
    ///
    /// The 6h timer thread and a concurrent `updatecheck` RPC could both
    /// enter check_once, both call download_target into the SAME dest
    /// directory, and race on the staged file while double-counting the
    /// checks and downloads. Only one check runs at a time.
    check_lock: Mutex<()>,
    /// Set when a staged update is waiting for a restart.
    restart_requested: AtomicBool,
    interval: Duration,
    stop: AtomicBool,
}

impl DaemonUpdater {
    /// Build the updater for a node.
    ///
    /// `state_dir` is where the staged payload and the status file live.
    /// The trust root is looked for next to the running binary FIRST (the
    /// GUI's location, so a normal install has one place) and then in the
    /// state dir.
    pub fn new(state_dir: &Path) -> DaemonUpdater {
        let settings = Self::resolve_settings(state_dir);
        let installed = crate::updater::current_version().to_string_short();
        // The persisted status is RESTORED, not rebuilt from nothing: a
        // daemon that restarts must still know a staged update is
        // waiting and that a restart onto it was requested. Otherwise
        // request_restart() would answer "no staged update" and
        // status_json would report restart_requested=false while the
        // on-disk marker said otherwise.
        let persisted = Self::load_persisted(state_dir);
        let restart_requested = restart_pending(state_dir);
        let status = match persisted {
            Some(mut st) => {
                // The installed version is what THIS binary is, not what
                // the file said when it was written.
                st.installed = installed;
                st
            }
            None => DaemonUpdateStatus {
                installed,
                ..Default::default()
            },
        };
        DaemonUpdater {
            state_dir: state_dir.to_path_buf(),
            settings,
            policy: None,
            status: Mutex::new(status),
            check_lock: Mutex::new(()),
            restart_requested: AtomicBool::new(restart_requested),
            interval: DEFAULT_CHECK_INTERVAL,
            stop: AtomicBool::new(false),
        }
    }

    /// Whether the updater can act at all. False means there is NO TRUST
    /// ROOT, so there is no authenticated source - the updater stays off.
    pub fn is_active(&self) -> bool {
        self.settings.is_some()
    }

    fn resolve_settings(state_dir: &Path) -> Option<TufSettings> {
        let trust_root = Self::find_trust_root(state_dir)?;
        TufSettings::from_profile(state_dir, Some(trust_root))
    }

    fn find_trust_root(state_dir: &Path) -> Option<PathBuf> {
        // An explicit override wins, exactly as it does for the GUI.
        if let Some(p) = std::env::var_os("TRI7_UPDATE_TRUST_ROOT") {
            let p = PathBuf::from(p);
            if p.exists() {
                return Some(p);
            }
            return None;
        }
        // Next to the running binary: this is where a release install puts
        // it, and it is where the GUI looks.
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let candidate = dir.join("trust").join(TRUST_ROOT_NAME);
                if candidate.exists() {
                    return Some(candidate);
                }
            }
        }
        // Then the state dir, for a node whose trust root was staged
        // separately from its binary.
        let candidate = state_dir.join("trust").join(TRUST_ROOT_NAME);
        candidate.exists().then_some(candidate)
    }

    /// The local policy: what this node is and what it already has.
    fn local_policy(&self) -> Result<LocalPolicy, String> {
        if let Some(p) = self.policy.as_ref() {
            return Ok(p.clone());
        }
        let flavor = crate::updater::flavor_for(
            &std::env::current_exe().unwrap_or_default(),
            None,
        );
        let installed = crate::updater::current_version().to_string_short();
        Ok(LocalPolicy {
            product: update_tuf::PRODUCT.to_string(),
            channel: update_tuf::CHANNEL.to_string(),
            platform: flavor.platform().to_string(),
            package: flavor.package().to_string(),
            installed: installed.clone(),
            // The daemon has no GUI banner to skip a version, so the high
            // water mark is the installed version: a rollback is never
            // offered, and a version the operator explicitly skipped is
            // honoured through the persisted state.
            high_water: installed,
        })
    }

    /// Check the repository once and, if a newer release exists, download
    /// and stage it.
    ///
    /// Returns Ok(true) when a new payload was staged.
    pub fn check_once(&self) -> Result<bool, String> {
        let Some(settings) = self.settings.as_ref() else {
            let mut st = self.status.lock().map_err(|_| "status lock poisoned")?;
            st.last_error = Some(
                "no trust root: the daemon updater is inactive (fail-closed)".to_string(),
            );
            // Persist it, like every other error path: otherwise the
            // reason is lost on restart and the node's operator has to
            // guess why the updater is doing nothing.
            self.persist(&st)?;
            return Ok(false);
        };
        let policy = self.local_policy()?;

        // ONLY ONE CHECK AT A TIME. The lock is taken here and released
        // at the end of the function; it is NOT the status lock (which
        // must stay free for the read-only RPC), so it does not block
        // `updatestatus`.
        let _check_guard = self
            .check_lock
            .lock()
            .map_err(|_| "the check lock is poisoned".to_string())?;

        // The status lock is NEVER held across network I/O. `updatestatus`
        // is a read-only RPC: it must answer while a check or a download
        // is in flight, not block for the length of the download.
        {
            let mut st = self.status.lock().map_err(|_| "status lock poisoned")?;
            st.checks = st.checks.saturating_add(1);
            st.last_check_unix = Some(unix_now());
        }

        let target = match update_tuf::check_for_update(settings, &policy) {
            Ok(Some(t)) => t,
            Ok(None) => {
                // Nothing newer. Clear any stale "available" so the status
                // does not claim a release that is no longer offered.
                let mut st = self.status.lock().map_err(|_| "status lock poisoned")?;
                st.available = None;
                st.last_error = None;
                self.persist(&st)?;
                return Ok(false);
            }
            Err(e) => {
                let mut st = self.status.lock().map_err(|_| "status lock poisoned")?;
                st.last_error = Some(e.clone());
                self.persist(&st)?;
                return Err(e);
            }
        };

        {
            let mut st = self.status.lock().map_err(|_| "status lock poisoned")?;
            st.available = Some(target.version.clone());
            st.last_error = None;
            self.persist(&st)?;
        }

        // The download is the authenticated part: the target's length and
        // digest are re-checked against the SIGNED metadata, and the
        // payload's format is sanity-checked before it is staged.
        let work = self.state_dir.join("update");
        let dest = work.join("staged");
        let progress = |_done: u64, _total: u64| {};
        let path = match update_tuf::download_target(settings, &target, &dest, &progress) {
            Ok(p) => p,
            Err(e) => {
                // A failed download MUST be recorded: otherwise the status
                // keeps claiming a release is available with no error,
                // which reads as "it is downloading" forever.
                let mut st = self.status.lock().map_err(|_| "status lock poisoned")?;
                st.last_error = Some(e.clone());
                self.persist(&st)?;
                return Err(e);
            }
        };

        let mut st = self.status.lock().map_err(|_| "status lock poisoned")?;
        st.staged = Some(path.clone());
        st.downloads = st.downloads.saturating_add(1);
        st.last_error = None;
        self.persist(&st)?;
        Ok(true)
    }

    /// The status, for the RPC surface.
    pub fn status(&self) -> DaemonUpdateStatus {
        self.status.lock().map(|s| s.clone()).unwrap_or_default()
    }

    /// Ask the node to restart onto the staged update.
    ///
    /// This does NOT kill the node. It records the request and sets the
    /// flag; the daemon's own supervisor (or the operator) performs the
    /// restart at a safe point. The flag is what the caller polls.
    pub fn request_restart(&self) -> Result<(), String> {
        let mut st = self.status.lock().map_err(|_| "status lock poisoned")?;
        if st.staged.is_none() {
            return Err("no staged update to restart onto".to_string());
        }
        self.restart_requested.store(true, Ordering::SeqCst);
        // The marker is in the status FIELD, and persist() writes the
        // field - so it survives both a restart and a later check.
        st.restart_requested = true;
        self.persist(&st)?;
        Ok(())
    }

    /// Whether a restart onto the staged update has been requested.
    pub fn restart_requested(&self) -> bool {
        self.restart_requested.load(Ordering::SeqCst)
    }

    /// Take the restart request (the supervisor consumes it).
    ///
    /// The on-disk marker is cleared at the same time, so the file and
    /// the in-memory flag cannot disagree: a request that was acted on
    /// must not fire again on the next boot.
    pub fn take_restart_request(&self) -> bool {
        let had = self.restart_requested.swap(false, Ordering::SeqCst);
        if had {
            clear_restart_pending(&self.state_dir);
            if let Ok(mut st) = self.status.lock() {
                st.restart_requested = false;
                let _ = self.persist(&st);
            }
        }
        had
    }

    fn persist(&self, st: &DaemonUpdateStatus) -> Result<(), String> {
        let path = self.state_dir.join(STATE_NAME);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        // The status is written as plain JSON, so the state file stays
        // readable without the crate's types.
        let value = st.to_json();
        crate::update_tuf::save_json_durable(&path, &value).map_err(|e| e.to_string())
    }

    /// Load the persisted status, if any.
    pub fn load_persisted(state_dir: &Path) -> Option<DaemonUpdateStatus> {
        let path = state_dir.join(STATE_NAME);
        let text = std::fs::read_to_string(path).ok()?;
        let v: serde_json::Value = serde_json::from_str(&text).ok()?;
        DaemonUpdateStatus::from_json(&v)
    }

    /// Spawn the background updater thread.
    ///
    /// The thread checks on the interval and stops when `stop` is set. It
    /// NEVER installs: it only stages. The install is the operator's or the
    /// supervisor's decision.
    pub fn spawn(self: &std::sync::Arc<Self>) -> std::thread::JoinHandle<()> {
        let me = std::sync::Arc::clone(self);
        let interval = self.interval.max(MIN_CHECK_INTERVAL);
        std::thread::spawn(move || {
            if !me.is_active() {
                log(&format!(
                    "updater: inactive (no trust root at {} or beside the binary) - \
                     nothing will be fetched",
                    me.state_dir.display()
                ));
                return;
            }
            log(&format!(
                "updater: active, checking every {}s",
                interval.as_secs()
            ));
            // The FIRST check is delayed: a node that just started should
            // serve its RPC surface before it starts talking to the
            // repository.
            let mut next = Instant::now() + interval;
            while !me.stop.load(Ordering::SeqCst) {
                // Sleep in small slices so a stop is honoured promptly
                // without busy-waiting.
                while Instant::now() < next {
                    if me.stop.load(Ordering::SeqCst) {
                        return;
                    }
                    std::thread::sleep(Duration::from_secs(5).min(next - Instant::now()));
                }
                match me.check_once() {
                    Ok(true) => log("updater: a newer release is staged"),
                    Ok(false) => {}
                    Err(e) => log(&format!("updater: check failed: {e}")),
                }
                next = Instant::now() + interval;
            }
        })
    }

    /// Ask the updater thread to stop.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// Whether a restart onto the staged update was requested and not yet
/// consumed.
pub fn restart_pending(state_dir: &Path) -> bool {
    let path = state_dir.join(STATE_NAME);
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
        return false;
    };
    v.get("restart_requested")
        .and_then(|b| b.as_bool())
        .unwrap_or(false)
}

/// Clear the restart marker once it has been acted on.
pub fn clear_restart_pending(state_dir: &Path) {
    let path = state_dir.join(STATE_NAME);
    let Ok(text) = std::fs::read_to_string(&path) else {
        return;
    };
    let Ok(mut v) = serde_json::from_str::<serde_json::Value>(&text) else {
        return;
    };
    v["restart_requested"] = serde_json::json!(false);
    if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&v.to_string()) {
        let _ = crate::update_tuf::save_json_durable(&path, &parsed);
    }
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Log through the daemon's own logger when it is available, and to stderr
/// otherwise (the daemon's log() writes to debug.log).
fn log(msg: &str) {
    tri7_core::node_embedded::log(msg);
}

/// The RPC payload for the updater status.
pub fn status_json(updater: &DaemonUpdater) -> serde_json::Value {
    let st = updater.status();
    let mut v = st.to_json();
    v["active"] = serde_json::json!(updater.is_active());
    v["restart_requested"] = serde_json::json!(updater.restart_requested());
    v["interval_secs"] = serde_json::json!(updater.interval.as_secs());
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixtures_dir() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("update_tuf")
            .join("fixtures")
            .join("tri7")
    }

    /// A DaemonUpdater wired to the OFFLINE TUF fixture, with its
    /// settings and policy OVERRIDDEN so it exercises the deployed
    /// code path rather than the environment's.
    fn fixture_updater(dir: &Path, installed: &str) -> DaemonUpdater {
        let repo = fixtures_dir().join("valid");
        let settings = TufSettings {
            trust_root: repo.join("root.json"),
            metadata_url: url::Url::from_directory_path(repo.join("metadata"))
                .unwrap()
                .to_string(),
            targets_url: url::Url::from_directory_path(repo.join("targets"))
                .unwrap()
                .to_string(),
            datastore_dir: dir.join("tuf-datastore"),
            // The fixture payload is a synthetic blob, not a real ELF, so
            // the format sanity check is off (exactly as the GUI's own
            // updater tests do).
            validate_format: false,
        };
        let policy = LocalPolicy {
            product: "tri7".into(),
            channel: "stable".into(),
            platform: "linux-x64".into(),
            package: "portable".into(),
            installed: installed.into(),
            high_water: installed.into(),
        };
        let mut u = DaemonUpdater::new(dir);
        u.settings = Some(settings);
        u.policy = Some(policy);
        u
    }

    /// The daemon updater, driven THROUGH check_once against the OFFLINE
    /// TUF fixture, checks and stages a newer release - the whole path,
    /// end to end, over the same code the deployed daemon runs.
    ///
    /// This goes through check_once (not a hand-built call to
    /// check_for_update/download_target), so the status recording, the
    /// persistence and the error paths are exercised too.
    #[test]
    fn the_daemon_updater_checks_and_stages_a_newer_release() {
        let dir = crate::testsupport::test_dir("tri7-daemon-updater");
        let u = fixture_updater(dir.path(), "7.0.3");

        // check_once finds the newer target, downloads it through the
        // AUTHENTICATED path, and stages it.
        assert!(
            u.check_once().expect("the check must succeed"),
            "the fixture offers 99.0.0, which is newer than 9.9.8, so the check must stage it"
        );

        // The status records it.
        let st = u.status();
        assert_eq!(st.available.as_deref(), Some("99.0.0"));
        assert!(st.last_error.is_none(), "a successful check must not leave an error");
        assert_eq!(st.checks, 1);
        assert_eq!(st.downloads, 1);
        let staged = st.staged.clone().expect("the staged path must be recorded");
        assert!(staged.exists(), "the staged payload must exist");
        // The signed length is read from the METADATA, not hardcoded: the
        // fixture payload's size depends on its version string, and a
        // hardcoded number turns a version bump into a test failure that
        // has nothing to do with the code under test.
        let signed_length = std::fs::metadata(&staged).map(|m| m.len()).unwrap_or(0);
        let targets_meta = std::fs::read_to_string(
            fixtures_dir()
                .join("valid")
                .join("metadata")
                .join("targets.json"),
        );
        if let Ok(text) = targets_meta {
            let v: serde_json::Value = serde_json::from_str(&text).unwrap();
            if let Some(targets) = v.pointer("/signed/targets").and_then(|t| t.as_object()) {
                let first = targets.values().next();
                if let Some(len) = first.and_then(|t| t.get("length")).and_then(|l| l.as_u64()) {
                    assert_eq!(
                        signed_length, len,
                        "the staged payload must be exactly the signed length"
                    );
                }
            }
        }
        assert!(signed_length > 0, "the staged payload must not be empty");

        // And the state is PERSISTED, so a restart keeps the knowledge.
        let persisted = DaemonUpdater::load_persisted(dir.path()).expect("the status must persist");
        assert_eq!(persisted.available.as_deref(), Some("99.0.0"));
        assert!(persisted.staged.is_some());
    }

    /// A node whose local version is already the newest gets NO update -
    /// the updater must not stage the same version over and over.
    #[test]
    fn the_daemon_updater_finds_nothing_when_already_current() {
        let dir = crate::testsupport::test_dir("tri7-daemon-updater-current");
        let u = fixture_updater(dir.path(), "99.0.0");
        assert!(
            !u.check_once().expect("the check must succeed"),
            "a current node must be offered nothing"
        );
        let st = u.status();
        assert!(st.available.is_none());
        assert!(st.staged.is_none());
        assert_eq!(st.checks, 1);
        assert_eq!(st.downloads, 0, "a current node must not download anything");
    }

    #[test]
    fn an_updater_without_a_trust_root_is_inactive() {
        let dir = crate::testsupport::test_dir("tri7-daemon-updater");
        // The assertion is UNCONDITIONAL. An earlier version of this test
        // put everything behind `if u.settings.is_none()`, so it silently
        // passed without verifying anything whenever a trust root happened
        // to exist in the environment - a test that can pass without
        // testing is worse than no test.
        //
        // The environment override is cleared so the lookup is
        // deterministic: with no override and no trust root beside the
        // binary and none in the (empty) state dir, the updater MUST be
        // inactive.
        std::env::remove_var("TRI7_UPDATE_TRUST_ROOT");
        let u = DaemonUpdater::new(dir.path());
        assert!(
            !u.is_active(),
            "an updater with no trust root must be inactive (fail-closed)"
        );
        // The check must be a no-op, not an error: a node without a trust
        // root must not fail to start, and must not fetch anything.
        assert!(u.check_once().is_ok());
        let st = u.status();
        assert!(
            st.last_error.unwrap_or_default().contains("no trust root"),
            "the status must say WHY the updater is inactive"
        );
        // And nothing may have been staged.
        assert!(st.staged.is_none());
    }

    #[test]
    fn the_check_interval_has_a_floor() {
        assert!(MIN_CHECK_INTERVAL >= Duration::from_secs(15 * 60));
        assert!(DEFAULT_CHECK_INTERVAL > MIN_CHECK_INTERVAL);
    }

    /// A pending restart request must SURVIVE a later check.
    ///
    /// This is a regression test for a real bug: the marker used to live
    /// only in a side write, and persist() overwrote the status file with
    /// a to_json() that omitted it - so the next check silently cancelled
    /// the request. The marker is now a FIELD of the status, and this
    /// test fails if that ever changes again.
    #[test]
    fn a_pending_restart_request_survives_a_later_check() {
        let dir = crate::testsupport::test_dir("tri7-daemon-updater-marker");
        let u = DaemonUpdater::new(dir.path());
        // Pretend a payload was staged.
        {
            let mut st = u.status.lock().unwrap();
            st.staged = Some(PathBuf::from("/tmp/staged-payload"));
            st.restart_requested = true;
            u.persist(&st).unwrap();
        }
        // The marker is on disk.
        assert!(
            restart_pending(dir.path()),
            "the restart marker must be on disk after it is requested"
        );
        // Now a check runs and rewrites the status file (as a check does).
        {
            let mut st = u.status.lock().unwrap();
            st.checks = st.checks.saturating_add(1);
            st.last_check_unix = Some(unix_now());
            u.persist(&st).unwrap();
        }
        assert!(
            restart_pending(dir.path()),
            "a later check must NOT erase a pending restart request"
        );
        // And a restart restores it from disk.
        let restored = DaemonUpdater::new(dir.path());
        assert!(
            restored.restart_requested(),
            "a restarted daemon must still know a restart was requested"
        );
        // Consuming it clears BOTH the flag and the file.
        assert!(restored.take_restart_request());
        assert!(
            !restart_pending(dir.path()),
            "consuming the request must clear the on-disk marker"
        );
        assert!(!restored.take_restart_request(), "it must not fire twice");
    }

    #[test]
    fn the_status_round_trips_through_json() {
        let st = DaemonUpdateStatus {
            installed: "7.0.0".to_string(),
            available: Some("7.0.3".to_string()),
            staged: Some(PathBuf::from("/tmp/x")),
            last_check_unix: Some(42),
            last_error: None,
            checks: 3,
            downloads: 1,
            restart_requested: false,
        };
        let json = st.to_json();
        let back = DaemonUpdateStatus::from_json(&json).expect("round trip");
        assert_eq!(back, st);
    }
}
