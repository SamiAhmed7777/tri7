//! tri7 desktop updater — authenticated TUF metadata, policy, durable
//! high-water mark, background download, explicit install approval, rollback
//! and data-preserving replacement.
//!
//! SECURITY CONTRACT (UPDATE-SECURITY.md):
//! - Update metadata comes only from The Update Framework (TUF 1.x) verified
//!   by the maintained `tough` client (`src/update_tuf.rs`). No fallback to
//!   GitHub Releases, release notes, SHA256SUMS or tags.
//! - The trusted root is an installed build resource (never fetched from the
//!   release response). With no root installed, managed updates are disabled.
//! - The verified target must match product/channel/platform/package, be
//!   strictly newer than the running build, and not be older than the durable
//!   high-water mark. The high-water mark is fsynced before staging; a failed
//!   save blocks the update.
//! - Downloads stage in an application-private directory outside wallet and
//!   blockchain data. Failed partials are deleted. Explicit install approval
//!   is the default; restart-install is compiled off until independently
//!   reviewed.
//! - Installation replaces only the executable (with a verified previous
//!   backup) and never touches wallet, chainstate, block or settings files.
//! - A local rollback restores the previous executable and does not reset the
//!   network update high-water mark.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub use crate::update_tuf::{check_authenticated_target, version_tuple, LocalPolicy, TufSettings};

pub const CHECK_INTERVAL: Duration = Duration::from_secs(6 * 3600);
/// Size floor for real platform payloads (synthetic test fixtures disable the
/// format sanity path explicitly via `TufSettings::validate_format`).
pub const MIN_PAYLOAD_SIZE: u64 = 1024 * 1024;
pub const USER_AGENT_PREFIX: &str = "tri7-updater";

// ===========================================================================
// Version — semver subset (MAJOR.MINOR.PATCH[-PRERELEASE])
// ===========================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Option<String>,
}

impl Version {
    pub fn parse(s: &str) -> Result<Version, String> {
        let bad = || format!("not a tri7 version: {s:?}");
        let t = s.trim().trim_start_matches('v');
        let (core, pre) = match t.split_once('-') {
            Some((c, p)) if !p.is_empty() => (c, Some(p.to_string())),
            Some(_) => return Err(bad()),
            None => (t, None),
        };
        let mut it = core.split('.');
        let major = it.next().ok_or_else(bad)?;
        let minor = it.next().ok_or_else(bad)?;
        let patch = it.next().ok_or_else(bad)?;
        if it.next().is_some() {
            return Err(bad());
        }
        let num = |x: &str| -> Result<u64, String> {
            if x.is_empty() || !x.bytes().all(|b| b.is_ascii_digit()) {
                return Err(bad());
            }
            x.parse::<u64>().map_err(|_| bad())
        };
        Ok(Version {
            major: num(major)?,
            minor: num(minor)?,
            patch: num(patch)?,
            pre,
        })
    }

    pub fn is_newer_than(&self, other: &Version) -> bool {
        let (a, b) = (self, other);
        let cmp_fields = a
            .major
            .cmp(&b.major)
            .then(a.minor.cmp(&b.minor))
            .then(a.patch.cmp(&b.patch));
        if cmp_fields != std::cmp::Ordering::Equal {
            return cmp_fields == std::cmp::Ordering::Greater;
        }
        match (&a.pre, &b.pre) {
            (None, None) => false,
            (None, Some(_)) => true,
            (Some(_), None) => false,
            (Some(x), Some(y)) => pre_release_gt(x, y),
        }
    }

    pub fn to_string_short(&self) -> String {
        match &self.pre {
            Some(p) => format!("{}.{}.{}-{}", self.major, self.minor, self.patch, p),
            None => format!("{}.{}.{}", self.major, self.minor, self.patch),
        }
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.to_string_short())
    }
}

impl Default for Version {
    fn default() -> Self {
        Version::parse(env!("CARGO_PKG_VERSION")).expect("CARGO_PKG_VERSION is valid")
    }
}

pub fn current_version() -> Version {
    Version::default()
}

fn pre_release_gt(a: &str, b: &str) -> bool {
    let ident = |s: &str| -> Vec<(bool, u64, String)> {
        s.split('.')
            .map(|p| match p.parse::<u64>() {
                Ok(n) => (true, n, String::new()),
                Err(_) => (false, 0, p.to_string()),
            })
            .collect()
    };
    let (va, vb) = (ident(a), ident(b));
    for (x, y) in va.iter().zip(vb.iter()) {
        if x.0 && y.0 {
            if x.1 != y.1 {
                return x.1 > y.1;
            }
        } else if !x.0 && !y.0 {
            if x.2 != y.2 {
                return x.2 > y.2;
            }
        } else {
            return y.0;
        }
    }
    va.len() > vb.len()
}

// ===========================================================================
// Platform flavor / allowlist
// ===========================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateFlavor {
    WindowsInstaller,
    WindowsPortable,
    LinuxTarball,
    MacOsTarball,
}

impl UpdateFlavor {
    /// Local allowlist package field for this installed flavor.
    pub fn package(self) -> &'static str {
        match self {
            UpdateFlavor::WindowsInstaller => "installer",
            UpdateFlavor::WindowsPortable
            | UpdateFlavor::LinuxTarball
            | UpdateFlavor::MacOsTarball => "portable",
        }
    }

    pub fn platform(self) -> &'static str {
        match self {
            UpdateFlavor::WindowsInstaller | UpdateFlavor::WindowsPortable => "windows-x64",
            UpdateFlavor::LinuxTarball => "linux-x64",
            UpdateFlavor::MacOsTarball => "macos-arm64",
        }
    }

    pub fn is_windows(self) -> bool {
        matches!(
            self,
            UpdateFlavor::WindowsInstaller | UpdateFlavor::WindowsPortable
        )
    }
}

pub fn flavor_for(exe: &Path, windows_install_root: Option<&Path>) -> UpdateFlavor {
    if cfg!(target_os = "windows") {
        match windows_install_root {
            Some(root) => {
                if exe.starts_with(root) {
                    UpdateFlavor::WindowsInstaller
                } else {
                    UpdateFlavor::WindowsPortable
                }
            }
            None => UpdateFlavor::WindowsPortable,
        }
    } else if cfg!(target_os = "macos") {
        UpdateFlavor::MacOsTarball
    } else {
        UpdateFlavor::LinuxTarball
    }
}

// ===========================================================================
// Authenticated release + payload sanity
// ===========================================================================

/// An authenticated, policy-approved release from TUF targets metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    pub target_name: String,
    pub length: u64,
    pub sha256: String,
    pub product: String,
    pub channel: String,
    pub platform: String,
    pub package: String,
}

impl Release {
    pub fn from_target(t: &crate::update_tuf::TufTarget) -> Result<Release, String> {
        Ok(Release {
            version: Version::parse(&t.version)?,
            target_name: t.target_name.clone(),
            length: t.length,
            sha256: t.sha256.clone(),
            product: t.product.clone(),
            channel: t.channel.clone(),
            platform: t.platform.clone(),
            package: t.package.clone(),
        })
    }

    pub fn to_tuf_target(&self) -> crate::update_tuf::TufTarget {
        crate::update_tuf::TufTarget {
            version: self.version.to_string_short(),
            target_name: self.target_name.clone(),
            length: self.length,
            sha256: self.sha256.clone(),
            product: self.product.clone(),
            channel: self.channel.clone(),
            platform: self.platform.clone(),
            package: self.package.clone(),
        }
    }
}

impl Default for Release {
    fn default() -> Self {
        Release {
            version: Version::default(),
            target_name: String::new(),
            length: 0,
            sha256: String::new(),
            product: crate::update_tuf::PRODUCT.to_string(),
            channel: crate::update_tuf::CHANNEL.to_string(),
            platform: String::new(),
            package: String::new(),
        }
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// Re-verify a staged file's exact length and SHA256 before installation.
pub fn verify_file(path: &Path, expected_len: u64, expected_sha256: &str) -> Result<(), String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("staged payload missing: {e}"))?;
    if !meta.is_file() || meta.len() != expected_len {
        return Err(format!(
            "staged payload length mismatch: expected {expected_len}, got {}",
            meta.len()
        ));
    }
    use std::io::Read as _;
    let mut f = std::fs::File::open(path).map_err(|e| format!("open staged payload: {e}"))?;
    let mut h = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf).map_err(|e| format!("read staged payload: {e}"))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    let actual: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if actual != expected_sha256.to_ascii_lowercase() {
        return Err("staged payload SHA256 mismatch at install time — refusing to install".into());
    }
    Ok(())
}

/// Verify downloaded bytes against the AUTHENTICATED TUF target digest.
pub fn verify_digest(bytes: &[u8], pinned_hex: Option<&str>) -> Result<(), String> {
    let Some(pin) = pinned_hex else {
        return Err(
            "update rejected: no authenticated SHA256 digest (verification fails closed)".into(),
        );
    };
    if pin.len() != 64 || !pin.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!(
            "update rejected: malformed authenticated SHA256 {pin:?}"
        ));
    }
    let actual = sha256_hex(bytes);
    if actual == pin.to_lowercase() {
        Ok(())
    } else {
        Err(format!(
            "SHA256 mismatch: expected {pin}, got {actual} — update rejected"
        ))
    }
}

pub fn pe_header_sanity(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() < 64 {
        return Err(format!("payload too small for PE ({})", bytes.len()));
    }
    if &bytes[0..2] != b"MZ" {
        return Err("payload missing MZ (DOS) magic".into());
    }
    let lfanew = u32::from_le_bytes([bytes[0x3c], bytes[0x3d], bytes[0x3e], bytes[0x3f]]) as usize;
    if lfanew < 0x40 || lfanew + 4 > bytes.len() {
        return Err(format!("PE header offset out of range ({lfanew})"));
    }
    if &bytes[lfanew..lfanew + 4] != b"PE\0\0" {
        return Err("payload missing PE\\0\\0 signature".into());
    }
    Ok(())
}

pub fn gzip_magic_sanity(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() >= 2 && bytes[0] == 0x1f && bytes[1] == 0x8b {
        Ok(())
    } else {
        Err("payload missing gzip magic".into())
    }
}

pub fn elf_header_sanity(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() < 20 {
        return Err(format!("payload too small for ELF ({})", bytes.len()));
    }
    if &bytes[0..4] != b"\x7fELF" {
        return Err("payload missing ELF magic".into());
    }
    Ok(())
}

pub fn macho_header_sanity(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() < 8 {
        return Err(format!("payload too small for Mach-O ({})", bytes.len()));
    }
    let le = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let be = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    const MH_MAGIC: u32 = 0xfeedface;
    const MH_CIGAM: u32 = 0xcefaedfe;
    const MH_MAGIC_64: u32 = 0xfeedfacf;
    const MH_CIGAM_64: u32 = 0xcffaedfe;
    const FAT_MAGIC: u32 = 0xcafebabe;
    const FAT_CIGAM: u32 = 0xbebafeca;
    let ok = matches!(
        le,
        MH_MAGIC | MH_CIGAM | MH_MAGIC_64 | MH_CIGAM_64 | FAT_MAGIC | FAT_CIGAM
    ) || matches!(
        be,
        MH_MAGIC | MH_CIGAM | MH_MAGIC_64 | MH_CIGAM_64 | FAT_MAGIC | FAT_CIGAM
    );
    if ok {
        Ok(())
    } else {
        Err("payload missing Mach-O magic".into())
    }
}

pub fn unix_image_sanity(bytes: &[u8]) -> Result<(), String> {
    if cfg!(target_os = "macos") {
        macho_header_sanity(bytes)
    } else {
        elf_header_sanity(bytes)
    }
}

pub fn extract_tarball_payload(archive: &Path, dest_dir: &Path) -> Result<PathBuf, String> {
    let f = std::fs::File::open(archive).map_err(|e| format!("open archive: {e}"))?;
    extract_image(f, dest_dir).map(|(path, _, _)| path)
}

// Pin the image from the decompressed bytes before writing it to disk.
// The signed archive's digest and length apply only to the archive.
fn extract_image(
    source: impl std::io::Read,
    dest_dir: &Path,
) -> Result<(PathBuf, u64, String), String> {
    let gz = flate2::read::GzDecoder::new(source);
    let mut ar = tar::Archive::new(gz);
    ar.set_overwrite(true);
    let out = dest_dir.join("tri7_wallet_gui");
    for entry in ar.entries().map_err(|e| format!("read archive: {e}"))? {
        let mut e = entry.map_err(|e| format!("archive entry: {e}"))?;
        if !e.header().entry_type().is_file() {
            continue;
        }
        let mut bytes = Vec::new();
        use std::io::Read as _;
        // Bound decompressed size: an authenticated gzip bomb must not be able
        // to exhaust memory (compressed target size is already capped).
        let limit = crate::update_tuf::MAX_TARGET_BYTES.saturating_add(1);
        (&mut e)
            .take(limit)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("archive read: {e}"))?;
        if bytes.len() as u64 > crate::update_tuf::MAX_TARGET_BYTES {
            return Err("extracted payload exceeds size bound".into());
        }
        if (bytes.len() as u64) < MIN_PAYLOAD_SIZE {
            return Err(format!(
                "extracted payload below size floor ({} < {} bytes)",
                bytes.len(),
                MIN_PAYLOAD_SIZE
            ));
        }
        unix_image_sanity(&bytes)?;
        let digest = sha256_hex(&bytes);
        std::fs::write(&out, &bytes).map_err(|e| format!("write payload: {e}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&out, std::fs::Permissions::from_mode(0o755));
        }
        return Ok((out, bytes.len() as u64, digest));
    }
    Err("archive carries no payload file".into())
}

pub fn check_payload(flavor: UpdateFlavor, bytes: &[u8]) -> Result<(), String> {
    if (bytes.len() as u64) < MIN_PAYLOAD_SIZE {
        return Err(format!(
            "payload below size floor ({} < {} bytes) — update rejected",
            bytes.len(),
            MIN_PAYLOAD_SIZE
        ));
    }
    if flavor.is_windows() {
        pe_header_sanity(bytes)
    } else {
        gzip_magic_sanity(bytes)
    }
}

/// NEVER update while a send/broadcast is in flight.
pub fn update_allowed(broadcast_busy: bool) -> Result<(), String> {
    if broadcast_busy {
        Err("a send/broadcast is in flight — update deferred until it completes".into())
    } else {
        Ok(())
    }
}

// ===========================================================================
// State machine
// ===========================================================================

#[derive(Debug, Clone, PartialEq)]
pub enum UpdatePhase {
    Idle,
    Checking,
    UpToDate,
    Available,
    Downloading { received: u64, total: u64 },
    ReadyToInstall,
    InstallPending,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckResult {
    Available(Release),
    UpToDate { current: Version },
}

#[derive(Debug, Clone)]
pub enum UpdateEvent {
    Checked(Result<CheckResult, String>),
    DownloadProgress { received: u64, total: u64 },
    DownloadDone(Result<DownloadedUpdate, String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadedUpdate {
    pub flavor: UpdateFlavor,
    pub version: Version,
    pub path: PathBuf,
    pub size: u64,
    /// Authenticated TUF target SHA256 recorded for the log.
    pub pinned_digest: Option<String>,
}

/// Durable record of the release currently on offer.
///
/// A restart lands in a fresh process: nothing survives except the state
/// file. Persisting the authenticated release is what lets an opted-in
/// install-on-restart complete from durable state alone, instead of
/// trusting a caller that is gone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct PendingRelease {
    version: String,
    target_name: String,
    length: u64,
    sha256: String,
    product: String,
    channel: String,
    platform: String,
    package: String,
}

impl PendingRelease {
    fn from_release(rel: &Release) -> PendingRelease {
        PendingRelease {
            version: rel.version.to_string_short(),
            target_name: rel.target_name.clone(),
            length: rel.length,
            sha256: rel.sha256.clone(),
            product: rel.product.clone(),
            channel: rel.channel.clone(),
            platform: rel.platform.clone(),
            package: rel.package.clone(),
        }
    }

    /// Rebuild the release, or report why the record cannot be trusted.
    fn to_release(&self) -> Result<Release, String> {
        let bad = |what: &str| format!("pending release {what} is unusable");
        let required = |s: &String, what: &str| -> Result<String, String> {
            if s.is_empty() {
                return Err(bad(what));
            }
            Ok(s.clone())
        };
        // target_name is joined onto the staging directory, so it must stay a
        // single safe component: a traversal segment would escape that
        // directory. The state file is a cache, not authority, so re-derive
        // this instead of trusting what was written.
        let target_name = required(&self.target_name, "target_name")?;
        if target_name == "."
            || target_name == ".."
            || target_name.contains('/')
            || target_name.contains('\\')
            || target_name.contains('\0')
            || Path::new(&target_name).file_name().and_then(|s| s.to_str())
                != Some(target_name.as_str())
        {
            return Err(bad("target_name is not a single path component"));
        }
        // The digest is pinned by the authenticated repository, so it must at
        // least be a well-formed SHA256 hex digest before it is compared.
        let sha256 = required(&self.sha256, "sha256")?;
        if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(bad("sha256 is not a 64-character hex digest"));
        }
        // A length of 0 or beyond the size cap can never describe a real
        // target, so it must not be able to authorize one.
        if self.length == 0 || self.length > crate::update_tuf::MAX_TARGET_BYTES {
            return Err(bad("length is outside the allowed range"));
        }
        Ok(Release {
            version: Version::parse(&self.version).map_err(|_| bad("version"))?,
            target_name,
            length: self.length,
            sha256,
            product: required(&self.product, "product")?,
            channel: required(&self.channel, "channel")?,
            platform: required(&self.platform, "platform")?,
            package: required(&self.package, "package")?,
        })
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdatePersist {
    #[serde(default)]
    pub product: String,
    #[serde(default)]
    pub highest_verified_version: Option<String>,
    #[serde(default)]
    pub skipped_version: Option<String>,
    #[serde(default)]
    pub last_check_epoch: Option<u64>,
    #[serde(default)]
    pub background_download: bool,
    #[serde(default)]
    pub install_on_restart: bool,
    /// The authenticated release on offer, so a restart can finish it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_release: Option<PendingRelease>,
}

pub struct UpdateState {
    pub phase: UpdatePhase,
    pub release: Option<Release>,
    pub current: Version,
    skipped: Option<Version>,
    last_check: Option<Instant>,
    inflight: bool,
    check_manual: bool,
    pub downloaded: Option<DownloadedUpdate>,
    persist_path: Option<PathBuf>,
    work_dir: PathBuf,
    pub windows_install_root: Option<PathBuf>,
    pub flavor_override: Option<UpdateFlavor>,
    /// Durable highest authenticated release version.
    high_water: Option<Version>,
    /// True when the persisted state file exists but cannot be trusted.
    state_corrupt: bool,
    pub background_download: bool,
    pub tuf: Option<TufSettings>,
    /// Opt-in install-on-restart, persisted so it survives the restart.
    pub install_on_restart: bool,
}

impl UpdateState {
    pub fn new(profile_dir: &Path) -> UpdateState {
        let trust_root = crate::update_tuf::default_trust_root_path();
        let tuf = TufSettings::from_profile(profile_dir, trust_root);
        let mut st = UpdateState {
            phase: UpdatePhase::Idle,
            release: None,
            current: current_version(),
            skipped: None,
            last_check: None,
            inflight: false,
            check_manual: false,
            downloaded: None,
            persist_path: Some(profile_dir.join("updater.json")),
            work_dir: profile_dir.join("update"),
            windows_install_root: None,
            flavor_override: None,
            high_water: None,
            state_corrupt: false,
            background_download: false,
            tuf,
            install_on_restart: false,
        };
        st.load_persist();
        st
    }

    #[cfg(test)]
    pub fn in_memory() -> (UpdateState, crate::testsupport::TestDir) {
        let work_dir = crate::testsupport::test_dir("tri7-update-test");
        (
            UpdateState {
                phase: UpdatePhase::Idle,
                release: None,
                current: current_version(),
                skipped: None,
                last_check: None,
                inflight: false,
                check_manual: false,
                downloaded: None,
                persist_path: None,
                work_dir: work_dir.path().to_path_buf(),
                windows_install_root: None,
                flavor_override: None,
                high_water: None,
                state_corrupt: false,
                background_download: false,
                tuf: None,
                install_on_restart: false,
            },
            work_dir,
        )
    }

    pub fn resolve_flavor(&self) -> UpdateFlavor {
        if let Some(f) = self.flavor_override {
            return f;
        }
        if managed_installer_available() {
            return UpdateFlavor::WindowsInstaller;
        }
        flavor_for(
            &std::env::current_exe().unwrap_or_default(),
            self.windows_install_root.as_deref(),
        )
    }

    pub fn local_policy(&self) -> Result<LocalPolicy, String> {
        let flavor = self.resolve_flavor();
        let installed = self.current.to_string_short();
        let high_water = self
            .effective_high_water()
            .map(|v| v.to_string_short())
            .unwrap_or_else(|| installed.clone());
        Ok(LocalPolicy {
            product: crate::update_tuf::PRODUCT.to_string(),
            channel: crate::update_tuf::CHANNEL.to_string(),
            platform: flavor.platform().to_string(),
            package: flavor.package().to_string(),
            installed,
            high_water,
        })
    }

    fn load_persist(&mut self) {
        let Some(p) = &self.persist_path else { return };
        let text = match std::fs::read_to_string(p) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(_) => {
                self.state_corrupt = true;
                return;
            }
        };
        // Pre-TUF TRI7 releases wrote precisely these two preference fields.
        // They never recorded authenticated history. Recognize only that
        // exact legacy format; never treat a damaged modern file as legacy.
        if let Ok(serde_json::Value::Object(fields)) =
            serde_json::from_str::<serde_json::Value>(&text)
        {
            if fields.len() == 2
                && fields.contains_key("skipped_version")
                && fields.contains_key("last_check_epoch")
            {
                #[derive(Deserialize)]
                struct LegacyPreferences {
                    skipped_version: Option<String>,
                    last_check_epoch: Option<u64>,
                }
                match serde_json::from_str::<LegacyPreferences>(&text) {
                    Ok(legacy) => {
                        self.skipped = legacy.skipped_version.and_then(|s| Version::parse(&s).ok());
                        let _ = legacy.last_check_epoch;
                        return;
                    }
                    Err(_) => {
                        self.state_corrupt = true;
                        return;
                    }
                }
            }
        }
        match serde_json::from_str::<UpdatePersist>(&text) {
            Ok(u) if u.product == crate::update_tuf::PRODUCT => {
                let high_water = match u.highest_verified_version {
                    Some(s) => {
                        let parsed = crate::update_tuf::version_tuple(3, &s)
                            .and_then(|_| Version::parse(&s));
                        match parsed {
                            Ok(v) => Some(v),
                            Err(_) => {
                                self.state_corrupt = true;
                                return;
                            }
                        }
                    }
                    None => None,
                };
                self.skipped = u.skipped_version.and_then(|s| Version::parse(&s).ok());
                self.high_water = high_water;
                self.background_download = u.background_download;
                // Both preferences must survive the restart, and the offered
                // release must be recoverable from durable state alone.
                //
                // The install-on-restart preference is honored only when the
                // build opted into the independently-reviewed restart-install
                // gate. A stale true in the state file is clamped to false on
                // gate-off builds (defense in depth: the compiled gate is the
                // sole authority, never the persisted value alone).
                self.install_on_restart = u.install_on_restart
                    && crate::update_tuf::RESTART_INSTALL_APPROVED;
                match u.pending_release {
                    Some(pr) => match pr.to_release() {
                        Ok(rel) => self.release = Some(rel),
                        Err(_) => {
                            // A damaged release record is not fatal to the
                            // rest of the durable state.
                            self.release = None;
                        }
                    },
                    None => self.release = None,
                }
            }
            Ok(_) => {
                // State from another product: refuse to trust it.
                self.state_corrupt = true;
            }
            Err(_) => {
                self.state_corrupt = true;
            }
        }
    }

    fn persist_snapshot(&self) -> UpdatePersist {
        UpdatePersist {
            product: crate::update_tuf::PRODUCT.to_string(),
            highest_verified_version: self.high_water.as_ref().map(|v| v.to_string_short()),
            skipped_version: self.skipped.as_ref().map(|v| v.to_string_short()),
            last_check_epoch: Some(
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0),
            ),
            background_download: self.background_download,
            install_on_restart: self.install_on_restart,
            pending_release: self.release.as_ref().map(PendingRelease::from_release),
        }
    }

    /// Persist state. Returns Err when durability cannot be guaranteed.
    pub fn save_persist(&self) -> Result<(), String> {
        if self.state_corrupt {
            return Err("update state is unreadable; refusing to overwrite it".into());
        }
        let Some(p) = &self.persist_path else {
            return Ok(());
        };
        crate::update_tuf::save_json_durable(p, &self.persist_snapshot())
    }

    pub fn effective_high_water(&self) -> Option<Version> {
        match (&self.high_water, &self.current) {
            (Some(h), c) if h.is_newer_than(c) => Some(h.clone()),
            _ => Some(self.current.clone()),
        }
    }

    pub fn high_water(&self) -> Option<&Version> {
        self.high_water.as_ref()
    }

    pub fn state_corrupt(&self) -> bool {
        self.state_corrupt
    }

    fn record_high_water(&mut self, candidate: &Version) -> Result<(), String> {
        if self.state_corrupt {
            return Err(
                "update state is unreadable or belongs to another product; refusing managed updates"
                    .into(),
            );
        }
        let previous = self.high_water.clone();
        if let Some(h) = self.effective_high_water() {
            if candidate.is_newer_than(&h) {
                self.high_water = Some(candidate.clone());
            } else if candidate != &h && !candidate.is_newer_than(&h) {
                return Err("candidate is below the durable high-water mark".into());
            } else if self.high_water.is_none() {
                self.high_water = Some(candidate.clone());
            }
        } else {
            self.high_water = Some(candidate.clone());
        }
        if let Err(e) = self.save_persist() {
            self.high_water = previous;
            return Err(e);
        }
        Ok(())
    }

    pub fn is_skipped(&self, rel: &Release) -> bool {
        self.skipped.as_ref() == Some(&rel.version)
    }

    pub fn needs_check(&self) -> bool {
        match self.last_check {
            None => true,
            Some(t) => t.elapsed() >= CHECK_INTERVAL,
        }
    }

    pub fn last_check_age_secs(&self) -> Option<u64> {
        self.last_check.map(|t| t.elapsed().as_secs())
    }

    pub fn request_check(&mut self) -> Result<(), String> {
        if self.inflight {
            return Err("an update check/download is already running".into());
        }
        self.inflight = true;
        self.check_manual = false;
        self.phase = UpdatePhase::Checking;
        Ok(())
    }

    pub fn request_check_manual(&mut self) -> Result<(), String> {
        self.request_check()?;
        self.check_manual = true;
        Ok(())
    }

    pub fn handle_event(&mut self, ev: UpdateEvent) {
        match ev {
            UpdateEvent::Checked(r) => {
                self.inflight = false;
                self.last_check = Some(Instant::now());
                let _ = self.save_persist();
                match r {
                    Ok(CheckResult::Available(rel)) => {
                        if self.state_corrupt {
                            self.phase = UpdatePhase::Failed(
                                "update state is unreadable; refusing managed updates".into(),
                            );
                            return;
                        }
                        if let Some(h) = self.effective_high_water() {
                            if !rel.version.is_newer_than(&h) && rel.version != h {
                                self.phase = UpdatePhase::Failed(
                                    "authenticated target is below the high-water mark".into(),
                                );
                                return;
                            }
                        }
                        if let Err(e) = self.record_high_water(&rel.version) {
                            self.phase = UpdatePhase::Failed(format!(
                                "cannot persist update high-water mark: {e}"
                            ));
                            return;
                        }
                        self.release = Some(rel.clone());
                        if rel.version.is_newer_than(&self.current) {
                            if self.is_skipped(&rel) {
                                self.phase = UpdatePhase::Idle;
                            } else {
                                self.phase = UpdatePhase::Available;
                            }
                        } else {
                            self.phase = UpdatePhase::UpToDate;
                        }
                    }
                    Ok(CheckResult::UpToDate { current }) => {
                        self.current = current;
                        self.phase = UpdatePhase::UpToDate;
                    }
                    Err(e) => {
                        if matches!(self.phase, UpdatePhase::Checking) && self.check_manual {
                            self.phase = UpdatePhase::Failed(e);
                        } else {
                            self.phase = UpdatePhase::Idle;
                        }
                        self.check_manual = false;
                    }
                }
            }
            UpdateEvent::DownloadProgress { received, total } => {
                if matches!(self.phase, UpdatePhase::Downloading { .. }) {
                    self.phase = UpdatePhase::Downloading { received, total };
                }
            }
            UpdateEvent::DownloadDone(r) => {
                self.inflight = false;
                match r {
                    Ok(d) => {
                        self.downloaded = Some(d);
                        self.phase = UpdatePhase::ReadyToInstall;
                    }
                    Err(e) => self.phase = UpdatePhase::Failed(e),
                }
            }
        }
    }

    pub fn request_download(&mut self, broadcast_busy: bool) -> Result<(), String> {
        update_allowed(broadcast_busy)?;
        if self.inflight {
            return Err("an update operation is already running".into());
        }
        if self.state_corrupt {
            return Err("update state is unreadable; refusing to stage".into());
        }
        let Some(rel) = &self.release else {
            return Err("no authenticated release available".into());
        };
        if self.phase != UpdatePhase::Available {
            return Err("no update is currently offered".into());
        }
        // High-water must already be durable before staging.
        let durable = self
            .high_water
            .as_ref()
            .map(|h| rel.version.is_newer_than(h) || h == &rel.version)
            .unwrap_or(false);
        if !durable {
            return Err("high-water mark is not durably recorded; refusing to stage".into());
        }
        let _ = std::fs::create_dir_all(&self.work_dir);
        self.inflight = true;
        self.phase = UpdatePhase::Downloading {
            received: 0,
            total: rel.length,
        };
        Ok(())
    }

    /// Staging destination + flavor for the download worker.
    pub fn download_started_meta(&self) -> (PathBuf, UpdateFlavor, Option<String>) {
        let flavor = self.resolve_flavor();
        let rel = self.release.clone().unwrap_or_default();
        let staging = self.work_dir.join("staging");
        (
            staging.join(&rel.target_name),
            flavor,
            Some(rel.sha256.clone()),
        )
    }

    pub fn staging_dir(&self) -> PathBuf {
        self.work_dir.join("staging")
    }

    pub fn request_install(&mut self, broadcast_busy: bool) -> Result<InstallPlan, String> {
        update_allowed(broadcast_busy)?;
        let Some(rel) = self.release.clone() else {
            return Err("no authenticated release is on offer".into());
        };
        let Some(d) = self.downloaded.clone() else {
            return Err("no verified update payload is ready".into());
        };
        if d.version != rel.version
            || d.size != rel.length
            || d.pinned_digest.as_deref() != Some(rel.sha256.as_str())
        {
            return Err("staged payload does not match the authenticated release".into());
        }
        let staging = self.staging_dir();
        let asset = staging.join(&rel.target_name);
        let canon_staging = std::fs::canonicalize(&staging)
            .map_err(|e| format!("staging dir unavailable: {e}"))?;
        let canon_asset = std::fs::canonicalize(&asset)
            .map_err(|e| format!("staged asset vanished: {e}"))?;
        if canon_asset.parent() != Some(canon_staging.as_path()) {
            return Err("staged asset escapes the private staging directory".into());
        }
        let mut verified = d;
        match verified.flavor {
            UpdateFlavor::LinuxTarball | UpdateFlavor::MacOsTarball => {
                // Re-extract the verified archive into a fresh directory at
                // install time so a modified extracted file cannot be used.
                let fresh = staging.join(".verified-install");
                let _ = std::fs::remove_dir_all(&fresh);
                std::fs::create_dir_all(&fresh)
                    .map_err(|e| format!("create verified extract dir: {e}"))?;
                // Extract only from the exact bytes that passed the archive check.
                use std::io::Read as _;
                if rel.length == 0 || rel.length > crate::update_tuf::MAX_TARGET_BYTES {
                    return Err("invalid authenticated archive length".into());
                }
                let mut archive = Vec::new();
                std::fs::File::open(&asset)
                    .and_then(|f| f.take(rel.length + 1).read_to_end(&mut archive))
                    .map_err(|e| format!("read staged archive: {e}"))?;
                if archive.len() as u64 != rel.length {
                    return Err("staged archive length mismatch".into());
                }
                verify_digest(&archive, Some(&rel.sha256))?;
                let (path, size, digest) = extract_image(archive.as_slice(), &fresh)?;
                verified.path = path;
                verified.size = size;
                verified.pinned_digest = Some(digest);
            }
            _ => {
                verify_file(&asset, rel.length, &rel.sha256)?;
                let canon_d = std::fs::canonicalize(&verified.path)
                    .map_err(|e| format!("staged payload vanished: {e}"))?;
                if canon_d != canon_asset {
                    return Err(
                        "staged payload path does not match the authenticated target".into(),
                    );
                }
                verified.path = asset;
            }
        }
        #[cfg(target_os = "windows")]
        if verified.flavor == UpdateFlavor::WindowsInstaller {
            let exe = std::env::current_exe().map_err(|e| format!("current exe: {e}"))?;
            preflight_windows_staged_installer(&verified, &exe)?;
        }
        let plan = build_install_plan(&verified);
        self.phase = UpdatePhase::InstallPending;
        Ok(plan)
    }

    pub fn skip_version(&mut self) {
        if let Some(rel) = &self.release {
            self.skipped = Some(rel.version.clone());
            let _ = self.save_persist();
        }
        self.phase = UpdatePhase::Idle;
    }

    pub fn dismiss(&mut self) {
        if matches!(
            self.phase,
            UpdatePhase::Available | UpdatePhase::ReadyToInstall | UpdatePhase::Failed(_)
        ) {
            self.phase = UpdatePhase::Idle;
        }
    }

    pub fn retry(&mut self, broadcast_busy: bool) -> Result<(), String> {
        if !matches!(self.phase, UpdatePhase::Failed(_)) {
            return Err("nothing to retry".into());
        }
        if self.release.is_some() {
            self.phase = UpdatePhase::Available;
            self.request_download(broadcast_busy)
        } else {
            Err("check failed — trigger a new check".into())
        }
    }

    pub fn abort_inflight(&mut self) {
        self.inflight = false;
        self.phase = UpdatePhase::Idle;
    }

    pub fn is_inflight(&self) -> bool {
        self.inflight
    }

    pub fn skipped_version(&self) -> Option<&Version> {
        self.skipped.as_ref()
    }

    pub fn work_dir(&self) -> &Path {
        &self.work_dir
    }

    /// Background download preference. It never enables installation.
    pub fn set_background_download(&mut self, enabled: bool) -> Result<(), String> {
        self.background_download = enabled;
        self.save_persist()
    }

    /// Optional restart-install mode. Disabled until independently reviewed.
    ///
    /// The preference is durable: a restart is exactly when an opted-in
    /// install has to run, so it must survive the process boundary.
    pub fn set_install_on_restart(&mut self, enabled: bool) -> Result<(), String> {
        if enabled && !crate::update_tuf::RESTART_INSTALL_APPROVED {
            return Err(
                "install-on-restart is disabled until signing, packaging and clean-shutdown \
                 behavior are independently reviewed and validated"
                    .into(),
            );
        }
        self.install_on_restart = enabled;
        self.save_persist()
    }

    /// Finish an install-on-restart from durable state alone.
    ///
    /// A restart lands in a fresh process: nothing is carried over except the
    /// state file, so the staged payload is recovered from the persisted
    /// release instead of trusting a caller that is gone.
    pub fn apply_pending_restart_install(&self) -> Result<Option<DownloadedUpdate>, String> {
        self.apply_pending_restart_install_gated(
            crate::update_tuf::RESTART_INSTALL_APPROVED,
        )
    }

    /// Body of [`Self::apply_pending_restart_install`], split out so the test
    /// harness can drive the recovery branches while the compiled gate stays
    /// `false` in production. `approved` is the only thing the public wrapper
    /// contributes.
    fn apply_pending_restart_install_gated(
        &self,
        approved: bool,
    ) -> Result<Option<DownloadedUpdate>, String> {
        if !approved {
            return Ok(None);
        }
        if !self.install_on_restart {
            return Ok(None);
        }
        let rel = match self.release.clone() {
            Some(r) => r,
            None => return Err("no pending release survived the restart".into()),
        };
        let staged = self.staging_dir().join(&rel.target_name);
        if !staged.is_file() {
            return Err("staged payload is gone after the restart".into());
        }
        // The release in hand came back from a mutable state file, whatever
        // handed it to us. Re-run TUF authentication against the CURRENT
        // metadata before anything is replaced, so neither a tampered state
        // file nor a planted payload can authorize an install the
        // authenticated repository no longer backs.
        self.reauthenticate_pending_release(&rel)?;
        verify_file(&staged, rel.length, &rel.sha256)?;
        Ok(Some(DownloadedUpdate {
            flavor: self.resolve_flavor(),
            version: rel.version,
            path: staged,
            size: rel.length,
            pinned_digest: Some(rel.sha256.clone()),
        }))
    }

    /// Re-verify a persisted release against the current authenticated TUF
    /// metadata.
    ///
    /// The state file is a cache, not authority: whoever can write it
    /// controls the digest, the length and the target name. Verifying the
    /// staged file against a digest that came from that same file would be
    /// circular, so the release must still be backed by the live repository
    /// before a restart is allowed to install it. Fails closed when the
    /// trusted root is unavailable or the release is no longer authenticated.
    fn reauthenticate_pending_release(&self, rel: &Release) -> Result<(), String> {
        let settings = self.tuf.as_ref().ok_or_else(|| {
            "pending release cannot be re-authenticated: no trusted update root is configured"
                .to_string()
        })?;
        crate::update_tuf::reauthenticate_target(settings, &rel.to_tuf_target())
    }

    /// If the user opted into background downloads and an authenticated update
    /// is offered, start staging it. Installation still requires approval.
    pub fn maybe_start_background_download(
        &mut self,
        broadcast_busy: bool,
    ) -> Result<bool, String> {
        if !self.background_download
            || self.phase != UpdatePhase::Available
            || self.inflight
            || broadcast_busy
        {
            return Ok(false);
        }
        self.request_download(false)?;
        Ok(true)
    }
}

// ===========================================================================
// Install plans (pure builders)
// ===========================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallPlan {
    pub describe: String,
    pub windows_script: Option<(PathBuf, String)>,
    pub posix: Option<(PathBuf, PathBuf)>,
    pub relaunch: PathBuf,
    pub relaunch_args: Vec<String>,
    pub backup: PathBuf,
    /// Authenticated expected payload length + SHA256 for install-time
    /// re-verification (None for tests/rollback plans that are not new payloads).
    pub expected: Option<(u64, String)>,
}

// Quote one Windows argv token according to the CreateProcess/MS CRT
// convention. Paths can contain spaces, quotes or trailing backslashes.
fn windows_quote_arg(arg: &str) -> String {
    let mut out = String::from("\"");
    let mut slashes = 0;
    for ch in arg.chars() {
        if ch == '\\' {
            slashes += 1;
            continue;
        }
        if ch == '"' {
            out.extend(std::iter::repeat('\\').take(slashes * 2 + 1));
        } else {
            out.extend(std::iter::repeat('\\').take(slashes));
        }
        slashes = 0;
        out.push(ch);
    }
    out.extend(std::iter::repeat('\\').take(slashes * 2));
    out.push('"');
    out
}

impl InstallPlan {
    /// Preserve the explicitly selected wallet/profile on relaunch. Only
    /// the new literal PowerShell wrapper accepts these arguments; never
    /// interpolate them into a cmd.exe script.
    pub fn set_relaunch_args(&mut self, args: Vec<String>) -> Result<(), String> {
        if let Some((path, script)) = &mut self.windows_script {
            if path.extension().and_then(|v| v.to_str()) != Some("ps1") {
                return Err("relaunch arguments unavailable for legacy wrapper".into());
            }
            let anchor = "    Start-Process -FilePath $target";
            if !script.contains(anchor) {
                return Err("relaunch point missing from update wrapper".into());
            }
            let quoted = args.iter().map(|a| windows_quote_arg(a)).collect::<Vec<_>>().join(" ");
            let replacement = format!(
                "    $launch = New-Object System.Diagnostics.ProcessStartInfo\n    $launch.FileName = $target\n    $launch.Arguments = '{}'\n    $launch.UseShellExecute = $false\n    $null = [System.Diagnostics.Process]::Start($launch)",
                quoted.replace('\'', "''")
            );
            *script = script.replace(anchor, &replacement);
        }
        self.relaunch_args = args;
        Ok(())
    }
}

pub fn build_install_plan_for(d: &DownloadedUpdate, exe: &Path) -> InstallPlan {
    let backup = backup_path_for(exe);
    let exe: PathBuf = exe.to_path_buf();
    match d.flavor {
        UpdateFlavor::WindowsInstaller => {
            let relaunch = exe.clone();
            let script_path = d
                .path
                .parent()
                .unwrap_or(Path::new("."))
                .join("tri7-update.ps1");
            let script = windows_staged_install_script(&d.path, &relaunch, &d.version.to_string_short(), d.pinned_digest.as_deref().unwrap_or(""), std::process::id());
            InstallPlan {
                describe: format!(
                    "apply authenticated staged package {} after GUI exit, relaunch {}",
                    d.path.display(),
                    relaunch.display()
                ),
                windows_script: Some((script_path, script)),
                posix: None,
                relaunch,
                backup,
                relaunch_args: Vec::new(),
                expected: Some((d.size, d.pinned_digest.clone().unwrap_or_default())),
            }
        }
        UpdateFlavor::WindowsPortable => {
            let script_path = d
                .path
                .parent()
                .unwrap_or(Path::new("."))
                .join("tri7-update.ps1");
            let script = windows_wait_replace_script(&d.path, &exe, &backup, d.pinned_digest.as_deref().unwrap_or(""));
            InstallPlan {
                describe: format!(
                    "replace {} with {} after GUI exit (backup {})",
                    exe.display(),
                    d.path.display(),
                    backup.display()
                ),
                windows_script: Some((script_path, script)),
                posix: None,
                relaunch: exe.clone(),
                backup,
                relaunch_args: Vec::new(),
                expected: Some((d.size, d.pinned_digest.clone().unwrap_or_default())),
            }
        }
        UpdateFlavor::LinuxTarball | UpdateFlavor::MacOsTarball => {
            let new_bin = d.path.clone();
            InstallPlan {
                describe: format!(
                    "replace {} with {} (backup {}), relaunch",
                    exe.display(),
                    new_bin.display(),
                    backup.display()
                ),
                windows_script: None,
                posix: Some((new_bin, exe.clone())),
                relaunch: exe.clone(),
                backup,
                relaunch_args: Vec::new(),
                expected: Some((d.size, d.pinned_digest.clone().unwrap_or_default())),
            }
        }
    }
}

pub fn build_install_plan(d: &DownloadedUpdate) -> InstallPlan {
    build_install_plan_for(
        d,
        &std::env::current_exe().unwrap_or_else(|_| PathBuf::from("tri7_wallet_gui")),
    )
}

pub fn backup_path_for(exe: &Path) -> PathBuf {
    let mut s = exe.as_os_str().to_owned();
    s.push(".bak");
    PathBuf::from(s)
}

pub fn backup_digest_path(backup: &Path) -> PathBuf {
    let mut s = backup.as_os_str().to_owned();
    s.push(".sha256");
    PathBuf::from(s)
}

// PowerShell's literal quoting is independent of cmd.exe expansion, so
// paths containing apostrophes, percent signs, and shell metacharacters
// stay data. These scripts are launched directly via -File, never via cmd.
fn ps_literal(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', "''"))
}

fn windows_update_script(
    payload: &Path,
    target: &Path,
    backup: &Path,
    expected_sha256: &str,
    parent_pid: u32,
    installer: bool,
) -> String {
    let marker = r#"
$ErrorActionPreference = 'Stop'
$marker = Join-Path $PSScriptRoot 'install-failed.marker'
# Windows PowerShell can run without its utility module (e.g. a sanitized
# app/test environment). Use the standard .NET streaming SHA256 API rather
# than depending on Get-FileHash; exactly the same hash is still required.
function Get-UpdateSha256([string]$path) {
    $stream = [System.IO.File]::OpenRead($path)
    try {
        $hasher = [System.Security.Cryptography.SHA256]::Create()
        try {
            $digest = $hasher.ComputeHash($stream)
            return [System.BitConverter]::ToString($digest).Replace('-', '').ToLowerInvariant()
        } finally { $hasher.Dispose() }
    } finally { $stream.Dispose() }
}
try {
    # Retain the specific process object/handle while waiting. A recycled
    # PID can at worst delay the update; nothing is terminated.
    $p = Get-Process -Id $parentPid -ErrorAction SilentlyContinue
    if ($null -ne $p) {
        try {
            $null = $p.Handle
            if (-not $p.WaitForExit(60000)) { throw 'GUI exit timed out' }
        } finally { $p.Dispose() }
    }
    # A separately launched legacy node is not owned by this updater.
    # Refuse rather than stop a service, scheduled job, or other wallet.
    if (Get-Process -Name 'follow_tip' -ErrorAction SilentlyContinue) {
        throw 'A separate legacy node is running; update deferred'
    }
    if ($expected -notmatch '^[0-9a-fA-F]{64}$') { throw 'Invalid authenticated hash' }
    if ((Get-UpdateSha256 $payload) -ine $expected) {
        throw 'Update payload hash mismatch'
    }
    # Restoring uses the existing verified previous executable as input.
    # Never overwrite that input or its digest with the current executable.
    $oldHash = (Get-UpdateSha256 $target)
    if ($restoring) {
        $recorded = [System.IO.File]::ReadAllText($backup + '.sha256').Trim()
        if ($recorded -ine $expected) { throw 'Previous executable digest changed before restore' }
    } else {
        Copy-Item -LiteralPath $target -Destination $backup -Force
        if ((Get-UpdateSha256 $backup) -ine $oldHash) {
            throw 'Previous executable backup failed verification'
        }
        Set-Content -LiteralPath ($backup + '.sha256') -Value ($oldHash.ToLowerInvariant()) -Encoding ASCII
    }
    if ($installer) {
        # Execute the exact authenticated image, independent of filename
        # extension or shell file association (TUF target names may be .bin).
        $info = New-Object System.Diagnostics.ProcessStartInfo
        $info.FileName = $payload
        $info.Arguments = '/S'
        $info.UseShellExecute = $false
        $setup = [System.Diagnostics.Process]::Start($info)
        try {
            $setup.WaitForExit()
            if ($setup.ExitCode -ne 0) { throw "Installer failed: $($setup.ExitCode)" }
        } finally { $setup.Dispose() }
        if (-not (Test-Path -LiteralPath $target -PathType Leaf)) { throw 'Installed executable missing' }
    } else {
        # Copy to a new file in the destination directory, reverify, then
        # atomically replace on the same filesystem. Never delete the old
        # target first or mistake a failed copy/move for a completed update.
        $staged = $target + '.new'
        if (Test-Path -LiteralPath $staged) { throw 'Existing replacement staging file; update deferred' }
        Copy-Item -LiteralPath $payload -Destination $staged
        if ((Get-UpdateSha256 $staged) -ine $expected) {
            throw 'Staged executable hash mismatch'
        }
        # PowerShell 5 coerces $null passed to a .NET string parameter to
        # an empty path. Supply a real, unique, same-directory atomic backup
        # path instead. The separately verified .bak and digest remain intact.
        $replaceBackup = $target + '.replace-backup-' + [System.Guid]::NewGuid().ToString('N')
        if (Test-Path -LiteralPath $replaceBackup) { throw 'Atomic backup path already exists' }
        [System.IO.File]::Replace($staged, $target, $replaceBackup)
        if ((Get-UpdateSha256 $replaceBackup) -ine $oldHash) {
            throw 'Atomic previous executable hash mismatch; verified backup retained'
        }
        if ((Get-UpdateSha256 $target) -ine $expected) {
            throw 'Replaced executable hash mismatch; verified backup retained'
        }
        # This is the unique duplicate created by File.Replace above, not
        # the persistent rollback backup. Cleanup failure cannot undo success.
        try { [System.IO.File]::Delete($replaceBackup) } catch { }
    }
    Start-Process -FilePath $target
    exit 0
} catch {
    Set-Content -LiteralPath $marker -Value $_.Exception.Message -Encoding UTF8
    exit 1
}
"#;
    // Only numeric process IDs and a boolean are emitted as executable
    // syntax. The authenticated hash is a quoted value and validated again.
    format!(
        "$parentPid = {}\n$payload = {}\n$target = {}\n$backup = {}\n$expected = '{}'\n$installer = {}\n$restoring = {}\n{}",
        parent_pid,
        ps_literal(payload),
        ps_literal(target),
        ps_literal(backup),
        expected_sha256.replace('\'', "''"),
        if installer { "$true" } else { "$false" },
        if payload == backup { "$true" } else { "$false" },
        marker
    )
}

/// On startup, an interrupted managed package must recover before any wallet
/// or embedded node opens. Recovery is a separate process because Windows
/// cannot atomically replace the executable currently running.
// Set only by the installed executable's early startup guard after taking
// the installation-root lifetime lock, never by update metadata or config.
#[cfg(target_os = "windows")]
static MANAGED_INSTALLER_READY: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub fn managed_installer_available() -> bool {
    #[cfg(target_os = "windows")]
    { MANAGED_INSTALLER_READY.load(std::sync::atomic::Ordering::Acquire) }
    #[cfg(not(target_os = "windows"))]
    { false }
}

#[cfg(target_os = "windows")]
pub enum WindowsPackageStartup {
    Proceed(Option<std::fs::File>),
    Exit,
}
#[cfg(target_os = "windows")]
pub fn recover_interrupted_windows_package(args: &[String]) -> Result<WindowsPackageStartup, String> {
    use std::io::Write as _;
    use std::os::windows::{fs::OpenOptionsExt, process::CommandExt};
    let executable = std::env::current_exe().map_err(|e| format!("current exe: {e}"))?;
    let Some(bin) = executable.parent() else { return Ok(WindowsPackageStartup::Proceed(None)); };
    if !bin.file_name().is_some_and(|v| v.to_string_lossy().eq_ignore_ascii_case("bin")) ||
        !executable.file_name().is_some_and(|v| v.to_string_lossy().eq_ignore_ascii_case("tri7_wallet_gui.exe")) {
        return Ok(WindowsPackageStartup::Proceed(None));
    }
    let Some(root) = bin.parent() else { return Ok(WindowsPackageStartup::Proceed(None)); };
    // Keep an exclusive root lock for the entire GUI lifetime. An updater
    // cannot apply files while a second GUI of this installation is running.
    let lock_path = bin.join(".tri7-package.lock");
    let lock = std::fs::OpenOptions::new().read(true).write(true).create(true)
        .share_mode(0).open(&lock_path)
        .map_err(|e| format!("installation is locked or updating: {e}"))?;
    let active = bin.join(".tri7-package-active.json");
    match std::fs::symlink_metadata(&active) {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if bin.join("trust/tri7-update-root.json").is_file() &&
                root.join("tor/tor.exe").is_file() &&
                root.join("i2pd/i2pd.exe").is_file() {
                MANAGED_INSTALLER_READY.store(true, std::sync::atomic::Ordering::Release);
            }
            return Ok(WindowsPackageStartup::Proceed(Some(lock)));
        },
        Err(e) => return Err(format!("inspect package recovery journal: {e}")),
    }
    let script_path = bin.join(format!(".tri7-package-recover-{}.ps1", std::process::id()));
    let launch_args = args.iter().map(|v| windows_quote_arg(v)).collect::<Vec<_>>().join(" ");
    let script = format!(
        "$root = {}\n$target = {}\n$parentPid = {}\n$launchArgs = '{}'\n$headless = {}\n{}\n{}",
        ps_literal(root), ps_literal(&executable), std::process::id(),
        launch_args.replace('\'', "''"),
        if args.iter().any(|arg| arg == "--selfcheck" || arg == "--history-probe") { "$true" } else { "$false" },
        include_str!("../scripts/windows-staged-package.ps1"),
        r#"
$ErrorActionPreference = 'Stop'
try {
    $p = Get-Process -Id $parentPid -ErrorAction SilentlyContinue
    if ($null -ne $p) {
        try {
            $null = $p.Handle
            if (!$p.WaitForExit(60000)) { throw 'Recovery GUI exit timed out' }
        } finally { $p.Dispose() }
    }
    if (Get-Process -Name 'follow_tip' -ErrorAction SilentlyContinue) { throw 'Separate legacy node is running' }
    $lock = Open-Tri7PackageLock $root
    try { $recovered = Restore-Tri7ActiveJournal $root }
    finally { $lock.Dispose() }
    if ($recovered) {
        $launch = New-Object System.Diagnostics.ProcessStartInfo
        $launch.FileName = $target
        $launch.Arguments = $launchArgs
        $launch.UseShellExecute = $false
        $null = [System.Diagnostics.Process]::Start($launch)
    }
    exit 0
} catch {
    $message = 'TRI7 package recovery did not complete. Wallet and node were not opened. ' + $_.Exception.Message
    [IO.File]::WriteAllText([IO.Path]::Combine($root, 'bin', '.tri7-package-recovery-failed.txt'), $message)
    if (!$headless) {
        try {
            Add-Type -AssemblyName System.Windows.Forms
            [void][System.Windows.Forms.MessageBox]::Show($message, 'TRI7 update recovery')
        } catch { }
    }
    exit 1
}
"#
    );
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&script_path)
        .map_err(|e| format!("create package recovery script: {e}"))?;
    file.write_all(script.as_bytes()).and_then(|_| file.sync_all())
        .map_err(|e| format!("write package recovery script: {e}"))?;
    drop(file);
    let system_root = std::env::var_os("SystemRoot").ok_or("Windows system root missing")?;
    let powershell = PathBuf::from(system_root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    std::process::Command::new(powershell)
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(&script_path)
        .creation_flags(0x0800_0000)
        .spawn().map_err(|e| format!("start package recovery: {e}"))?;
    Ok(WindowsPackageStartup::Exit)
}

/// Refuse an old-style or corrupt NSIS payload before stopping the owned node
/// or closing the wallet. Metadata is part of the authenticated PE; the
/// actual package transaction repeats the hash/resource checks after exit.
#[cfg(target_os = "windows")]
pub fn preflight_windows_staged_installer(d: &DownloadedUpdate, target: &Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    if d.flavor != UpdateFlavor::WindowsInstaller {
        return Err("not a managed Windows installer".into());
    }
    let hash = d.pinned_digest.as_deref().ok_or("authenticated installer hash missing")?;
    verify_file(&d.path, d.size, hash)?;
    let bin = target.parent().ok_or("installed executable parent missing")?;
    if !target.is_file() ||
        !bin.file_name().is_some_and(|v| v.to_string_lossy().eq_ignore_ascii_case("bin")) ||
        !target.file_name().is_some_and(|v| v.to_string_lossy().eq_ignore_ascii_case("tri7_wallet_gui.exe")) ||
        bin.join(".tri7-package-active.json").exists() {
        return Err("managed installation layout or recovery state invalid".into());
    }
    let system_root = std::env::var_os("SystemRoot").ok_or("Windows system root missing")?;
    let powershell = PathBuf::from(system_root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let script = r#"
$ErrorActionPreference = 'Stop'
$m = [Diagnostics.FileVersionInfo]::GetVersionInfo($env:TRI7_PREFLIGHT_PACKAGE)
if ($m.Comments -cne 'TRI7 update-stage-v1' -or $m.ProductVersion -cne $env:TRI7_PREFLIGHT_VERSION -or
    $m.PrivateBuild -notmatch '^[a-f0-9]{64}$' -or $m.SpecialBuild -notmatch '^[a-f0-9]{64}$') { exit 1 }
exit 0
"#;
    let mut p = std::process::Command::new(powershell)
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("TRI7_PREFLIGHT_PACKAGE", &d.path)
        .env("TRI7_PREFLIGHT_VERSION", d.version.to_string_short())
        .creation_flags(0x0800_0000).spawn()
        .map_err(|e| format!("start package preflight: {e}"))?;
    let start = std::time::Instant::now();
    loop {
        match p.try_wait().map_err(|e| format!("package preflight: {e}"))? {
            Some(status) => return if status.success() { Ok(()) } else { Err("installer has no authenticated staged package contract".into()) },
            None if start.elapsed() >= std::time::Duration::from_secs(15) => {
                let _ = p.kill();
                let _ = p.wait();
                return Err("installer package preflight timed out".into());
            }
            None => std::thread::sleep(std::time::Duration::from_millis(25)),
        }
    }
}

/// Managed NSIS updates use only the authenticated payload-only contract.
/// The GUI gate remains closed until its complete interruption/relaunch
/// lifecycle is verified on Windows, including initial legacy bootstrap.
fn windows_staged_install_script(
    installer: &Path,
    target: &Path,
    version: &str,
    expected: &str,
    parent_pid: u32,
) -> String {
    format!(
        "$parentPid = {}\n$payload = {}\n$target = {}\n$version = '{}'\n$expected = '{}'\n{}\n{}",
        parent_pid, ps_literal(installer), ps_literal(target),
        version.replace('\'', "''"), expected.replace('\'', "''"),
        include_str!("../scripts/windows-staged-package.ps1"),
        r#"
$ErrorActionPreference = 'Stop'
$marker = Join-Path $PSScriptRoot 'install-failed.marker'
try {
    $p = Get-Process -Id $parentPid -ErrorAction SilentlyContinue
    if ($null -ne $p) {
        try {
            $null = $p.Handle
            if (!$p.WaitForExit(60000)) { throw 'GUI exit timed out' }
        } finally { $p.Dispose() }
    }
    if (Get-Process -Name 'follow_tip' -ErrorAction SilentlyContinue) { throw 'Separate legacy node is running' }
    $stage = [IO.Path]::Combine([Environment]::GetFolderPath('LocalApplicationData'), 'Tri7PackageStaging')
    $journal = Invoke-Tri7StagedPackage -Installer $payload -ExpectedSha256 $expected -ExpectedVersion $version -RunningExe $target -PrivateStageRoot $stage
    Write-Output ('TRI7_PACKAGE_JOURNAL=' + $journal)
    Start-Process -FilePath $target
    exit 0
} catch {
    Set-Content -LiteralPath $marker -Value $_.Exception.Message -Encoding UTF8
    exit 1
}
"#
    )
}

pub fn windows_wait_install_script(
    installer: &Path,
    relaunch: &Path,
    backup: &Path,
    expected_sha256: &str,
) -> String {
    windows_update_script(installer, relaunch, backup, expected_sha256, std::process::id(), true)
}

pub fn windows_wait_replace_script(
    new_payload: &Path,
    target: &Path,
    backup: &Path,
    expected_sha256: &str,
) -> String {
    windows_update_script(new_payload, target, backup, expected_sha256, std::process::id(), false)
}

/// One-click rollback plan ("Restore previous version"). Does not touch the
/// update high-water mark.
pub fn restore_previous_plan(exe: &Path) -> Result<InstallPlan, String> {
    let backup = backup_path_for(exe);
    if !backup.exists() {
        return Err(format!("no previous version kept at {}", backup.display()));
    }
    // Verify the kept previous executable against its recorded digest. The
    // sidecar is REQUIRED on every platform: an unverified backup is not a
    // verified rollback.
    let expected_hash = verified_backup_hash(&backup)?;
    let expected_size = std::fs::metadata(&backup)
        .map_err(|e| format!("backup metadata: {e}"))?.len();
    if cfg!(target_os = "windows") {
        let script_path = exe
            .parent()
            .unwrap_or(Path::new("."))
            .join("tri7-restore.ps1");
        let script = windows_wait_replace_script(&backup, exe, &backup, &expected_hash);
        Ok(InstallPlan {
            describe: format!(
                "restore {} from {} and relaunch",
                exe.display(),
                backup.display()
            ),
            windows_script: Some((script_path, script)),
            posix: None,
            relaunch: exe.to_path_buf(),
            backup,
            relaunch_args: Vec::new(),
            expected: Some((expected_size, expected_hash.clone())),
        })
    } else {
        Ok(InstallPlan {
            describe: format!(
                "restore {} from {} and relaunch",
                exe.display(),
                backup.display()
            ),
            windows_script: None,
            posix: Some((backup.clone(), exe.to_path_buf())),
            relaunch: exe.to_path_buf(),
            backup,
            relaunch_args: Vec::new(),
            expected: Some((expected_size, expected_hash.clone())),
        })
    }
}

fn verified_backup_hash(backup: &Path) -> Result<String, String> {
    let expected = std::fs::read_to_string(backup_digest_path(backup))
        .map_err(|e| format!("read backup digest: {e}"))?;
    let bytes = std::fs::read(backup).map_err(|e| format!("read backup: {e}"))?;
    let actual = sha256_hex(&bytes);
    if actual != expected.trim().to_ascii_lowercase() {
        return Err("previous executable backup failed its SHA256 check".into());
    }
    Ok(actual)
}

fn verify_backup_digest(backup: &Path) -> Result<(), String> {
    verified_backup_hash(backup).map(|_| ())
}

/// Replace a POSIX executable atomically after keeping a verified backup.
/// Only the target executable and its `.bak`/`.bak.sha256` companions are
/// written; wallet and chainstate paths are never touched.
pub fn apply_posix_install(new_bin: &Path, target: &Path, backup: &Path) -> Result<(), String> {
    apply_posix_install_verified(new_bin, target, backup, None)
}

/// Like `apply_posix_install`, but when `expected` is provided the new binary
/// is re-verified (exact length + SHA256) immediately before it is copied.
pub fn apply_posix_install_verified(
    new_bin: &Path,
    target: &Path,
    backup: &Path,
    expected: Option<(u64, &str)>,
) -> Result<(), String> {
    if let Some((len, sha)) = expected {
        verify_file(new_bin, len, sha)?;
    }
    // A restore uses the backup as its input. Never overwrite that input with
    // the current executable before copying it. Recheck integrity at execution.
    let restoring = new_bin == backup;
    if restoring {
        verify_backup_digest(backup)?;
    }
    if !restoring && target.exists() {
        std::fs::copy(target, backup).map_err(|e| format!("backup current binary: {e}"))?;
        let backup_bytes = std::fs::read(backup).map_err(|e| format!("read backup: {e}"))?;
        let digest = sha256_hex(&backup_bytes);
        let dpath = backup_digest_path(backup);
        std::fs::write(&dpath, format!("{digest}\n"))
            .map_err(|e| format!("write backup digest: {e}"))?;
    }
    let parent = target
        .parent()
        .ok_or_else(|| "target has no parent directory".to_string())?;
    let staged = parent.join(format!(
        ".{}.new",
        target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("tri7")
    ));
    std::fs::copy(new_bin, &staged).map_err(|e| format!("stage new binary: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755));
    }
    #[cfg(target_os = "windows")]
    {
        // std::fs::rename does not replace an existing file on Windows.
        let _ = std::fs::remove_file(target);
    }
    std::fs::rename(&staged, target).map_err(|e| {
        let _ = std::fs::remove_file(&staged);
        format!("replace binary: {e}")
    })?;
    Ok(())
}

// ===========================================================================
// Network + process plumbing
// ===========================================================================

#[cfg(feature = "gui")]
pub mod runtime {
    use super::*;
    use std::sync::mpsc::Sender;

    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub(crate) fn path_is_public_staging(path: &Path) -> bool {
        let s = path.to_string_lossy().replace('/', "\\").to_lowercase();
        s.starts_with("c:\\users\\public\\") || s.contains("\\users\\public\\")
    }

    /// Blocking authenticated metadata refresh + policy selection.
    pub fn fetch_update(
        settings: Option<&TufSettings>,
        local: &LocalPolicy,
    ) -> Result<CheckResult, String> {
        let Some(settings) = settings else {
            return Err(
                "managed updates unavailable: no trusted update root installed in this build"
                    .into(),
            );
        };
        match crate::update_tuf::check_for_update(settings, local)? {
            Some(t) => {
                let rel = Release::from_target(&t)?;
                Ok(CheckResult::Available(rel))
            }
            None => Ok(CheckResult::UpToDate {
                current: Version::parse(&local.installed).unwrap_or_default(),
            }),
        }
    }

    /// Blocking verified download into `dest_dir`.
    pub fn download_release(
        settings: &TufSettings,
        rel: &Release,
        flavor: UpdateFlavor,
        dest_dir: &Path,
        progress: &dyn Fn(u64, u64),
    ) -> Result<DownloadedUpdate, String> {
        let target = rel.to_tuf_target();
        let staged = crate::update_tuf::download_target(settings, &target, dest_dir, progress)?;
        let payload_path = if settings.validate_format {
            let bytes = std::fs::read(&staged).map_err(|e| format!("read staged payload: {e}"))?;
            if flavor.is_windows() {
                check_payload(flavor, &bytes)?;
                staged.clone()
            } else {
                gzip_magic_sanity(&bytes)?;
                extract_tarball_payload(&staged, dest_dir)?
            }
        } else {
            staged.clone()
        };
        Ok(DownloadedUpdate {
            flavor,
            version: rel.version.clone(),
            path: payload_path,
            size: rel.length,
            pinned_digest: Some(rel.sha256.clone()),
        })
    }

    pub fn spawn_check(
        tx: Sender<UpdateEvent>,
        settings: Option<TufSettings>,
        local: LocalPolicy,
    ) -> std::io::Result<()> {
        std::thread::Builder::new()
            .name("tri7-update-check".into())
            .spawn(move || {
                let r = fetch_update(settings.as_ref(), &local);
                let _ = tx.send(UpdateEvent::Checked(r));
            })
            .map(|_| ())
    }

    pub fn spawn_download(
        tx: Sender<UpdateEvent>,
        settings: TufSettings,
        rel: Release,
        flavor: UpdateFlavor,
        dest_dir: PathBuf,
    ) -> std::io::Result<()> {
        std::thread::Builder::new()
            .name("tri7-update-dl".into())
            .spawn(move || {
                let r = download_release(&settings, &rel, flavor, &dest_dir, &|received, total| {
                    let _ = tx.send(UpdateEvent::DownloadProgress { received, total });
                });
                let _ = tx.send(UpdateEvent::DownloadDone(r));
            })
            .map(|_| ())
    }

    /// Execute an InstallPlan. Caller exits afterwards.
    pub fn execute_install(plan: &InstallPlan) -> Result<(), String> {
        if let Some((script_path, script)) = &plan.windows_script {
            #[cfg(target_os = "windows")]
            {
                if path_is_public_staging(script_path) {
                    return Err(format!(
                        "update refused: the install script would run from the public \
                         staging dir ({}); the wallet profile must live under the user's \
                         own profile",
                        script_path.display()
                    ));
                }
                std::fs::write(script_path, script)
                    .map_err(|e| format!("write update script: {e}"))?;
                let written = std::fs::read(script_path)
                    .map_err(|e| format!("re-read update script: {e}"))?;
                if written != script.as_bytes() {
                    let _ = std::fs::remove_file(script_path);
                    return Err(format!(
                        "update refused: {} changed between write and spawn ({} vs {} bytes)",
                        script_path.display(),
                        written.len(),
                        script.len()
                    ));
                }
                use std::os::windows::process::CommandExt;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                if script_path.extension().and_then(|v| v.to_str()) != Some("ps1") {
                    return Err("refusing legacy command-shell update wrapper".into());
                }
                let mut command = std::process::Command::new("powershell");
                command.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"]);
                command.arg(script_path);
                command.creation_flags(CREATE_NO_WINDOW)
                    .spawn()
                    .map_err(|e| format!("spawn installer wrapper: {e}"))?;
                Ok(())
            }
            #[cfg(not(target_os = "windows"))]
            {
                let _ = (script_path, script);
                Err("windows script on non-windows host".into())
            }
        } else if let Some((new_bin, target)) = &plan.posix {
            let exp = plan
                .expected
                .as_ref()
                .map(|(len, sha)| (*len, sha.as_str()));
            apply_posix_install_verified(new_bin, target, &plan.backup, exp)?;
            std::process::Command::new(target)
                .args(&plan.relaunch_args)
                .arg("--relaunched-after-update")
                .spawn()
                .map_err(|e| format!("relaunch: {e}"))?;
            Ok(())
        } else {
            Err("empty install plan".into())
        }
    }

    pub fn open_url(url: &str) -> Result<(), String> {
        if url.is_empty() {
            return Err("no release url".into());
        }
        #[cfg(target_os = "windows")]
        let ok = std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .spawn()
            .is_ok();
        #[cfg(target_os = "macos")]
        let ok = std::process::Command::new("open").arg(url).spawn().is_ok();
        #[cfg(all(unix, not(target_os = "macos")))]
        let ok = std::process::Command::new("xdg-open")
            .arg(url)
            .spawn()
            .is_ok();
        if ok {
            Ok(())
        } else {
            Err("failed to open browser".into())
        }
    }
}

// ===========================================================================
// Tests
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Map, Value};

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    fn fixtures_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("update_tuf")
            .join("fixtures")
            .join("tri7")
    }

    fn test_settings(case: &str, base: &Path) -> TufSettings {
        let repo = fixtures_dir().join(case);
        TufSettings {
            trust_root: repo.join("root.json"),
            metadata_url: url::Url::from_directory_path(repo.join("metadata"))
                .unwrap()
                .to_string(),
            targets_url: url::Url::from_directory_path(repo.join("targets"))
                .unwrap()
                .to_string(),
            datastore_dir: base.join("tuf-datastore"),
            validate_format: false,
        }
    }

    fn local() -> LocalPolicy {
        LocalPolicy {
            product: "tri7".into(),
            channel: "stable".into(),
            platform: "linux-x64".into(),
            package: "portable".into(),
            installed: "7.0.3".into(),
            high_water: "7.0.3".into(),
        }
    }

    fn payload() -> Vec<u8> {
        let p = fixtures_dir()
            .join("valid")
            .join("targets")
            .join("tri7-99.0.0-linux-x64-portable.bin");
        std::fs::read(p).unwrap()
    }

    fn digest_of(p: &[u8]) -> String {
        crate::update_tuf::sha256_hex(p)
    }

    fn payload_fixture() -> Vec<u8> {
        payload()
    }

    #[test]
    fn update_env_overrides_require_debug_config() {
        let key = "TRI7_UPDATE_TEST_DEBUG_ONLY_OVERRIDE";
        std::env::set_var(key, "test-override");
        assert_eq!(crate::update_tuf::env_override(key, false), None);
        assert_eq!(
            crate::update_tuf::env_override(key, true).as_deref(),
            Some("test-override")
        );
        std::env::remove_var(key);
    }

    #[test]
    fn file_repository_scheme_requires_debug_config() {
        assert!(crate::update_tuf::repository_scheme_allowed("https", false));
        assert!(crate::update_tuf::repository_scheme_allowed("https", true));
        assert!(!crate::update_tuf::repository_scheme_allowed("file", false));
        assert!(crate::update_tuf::repository_scheme_allowed("file", true));
        assert!(!crate::update_tuf::repository_scheme_allowed("http", true));
    }

    // ---- version comparison ----

    #[test]
    fn version_parses_and_compares() {
        assert_eq!(v("v7.0.2").to_string_short(), "7.0.2");
        assert!(v("7.0.4").is_newer_than(&v("7.0.3")));
        assert!(v("7.0.10").is_newer_than(&v("7.0.9")));
        assert!(!v("7.0.3").is_newer_than(&v("7.0.3")));
        assert!(v("7.0.2").is_newer_than(&v("7.0.2-rc1")));
        for s in ["", "7", "7.0", "7.0.0.1", "seven.0.0", "7.x.0", "7.0.0-"] {
            assert!(Version::parse(s).is_err(), "should reject {s:?}");
        }
    }

    // ---- shared offline policy conformance (mirrors tests/update_policy) ----

    fn custom_obj(overrides: &[(&str, Value)]) -> Map<String, Value> {
        let mut m = json!({
            "schema": 1,
            "product": "tri7",
            "channel": "stable",
            "platform": "linux-x64",
            "package": "portable",
            "version": "7.0.4"
        })
        .as_object()
        .unwrap()
        .clone();
        for (k, val) in overrides {
            m.insert(k.to_string(), val.clone());
        }
        m
    }

    #[test]
    fn policy_retry_same_high_water() {
        let l = LocalPolicy {
            high_water: "7.0.4".into(),
            ..local()
        };
        let p = payload();
        let d = digest_of(&p);
        let got = check_authenticated_target(&l, &custom_obj(&[]), p.len() as u64, &d, &p).unwrap();
        assert_eq!(got, vec![7, 0, 4]);
    }

    #[test]
    fn policy_numeric_order_and_classic_four_component() {
        let p = payload();
        let d = digest_of(&p);
        let mut c = custom_obj(&[("version", json!("7.0.10"))]);
        let l = local();
        assert_eq!(
            check_authenticated_target(&l, &c, p.len() as u64, &d, &p).unwrap(),
            vec![7, 0, 10]
        );
        c.insert("version".into(), json!("6.2.6.9"));
        c.insert("product".into(), json!("triangles_v5"));
        let lc = LocalPolicy {
            product: "triangles_v5".into(),
            installed: "6.2.6.8".into(),
            high_water: "6.2.6.8".into(),
            ..local()
        };
        assert_eq!(
            check_authenticated_target(&lc, &c, p.len() as u64, &d, &p).unwrap(),
            vec![6, 2, 6, 9]
        );
    }

    #[test]
    fn policy_rejects_wrong_product_channel_platform_package() {
        let p = payload();
        let d = digest_of(&p);
        for (k, val) in [
            ("product", json!("triangles_v5")),
            ("channel", json!("preview")),
            ("platform", json!("macos-arm64")),
            ("package", json!("installer")),
        ] {
            let r = check_authenticated_target(
                &local(),
                &custom_obj(&[(k, val)]),
                p.len() as u64,
                &d,
                &p,
            );
            assert!(r.is_err(), "{k} must be rejected");
        }
    }

    #[test]
    fn policy_rejects_same_older_and_high_water() {
        let p = payload();
        let d = digest_of(&p);
        for val in ["7.0.3", "7.0.2"] {
            assert!(check_authenticated_target(
                &local(),
                &custom_obj(&[("version", json!(val))]),
                p.len() as u64,
                &d,
                &p
            )
            .is_err());
        }
        let l = LocalPolicy {
            high_water: "7.0.9".into(),
            ..local()
        };
        assert!(check_authenticated_target(
            &l,
            &custom_obj(&[("version", json!("7.0.8"))]),
            p.len() as u64,
            &d,
            &p
        )
        .is_err());
    }

    #[test]
    fn policy_rejects_malformed_versions_and_schema() {
        let p = payload();
        let d = digest_of(&p);
        for val in [
            json!("v7.0.4"),
            json!("7.00.4"),
            json!("7.0.4-rc1"),
            json!("7.0.4.1"),
            json!("7.0.1000000000"),
            json!("7.0.٤"),
            Value::Null,
        ] {
            assert!(
                check_authenticated_target(
                    &local(),
                    &custom_obj(&[("version", val.clone())]),
                    p.len() as u64,
                    &d,
                    &p
                )
                .is_err(),
                "version {val:?}"
            );
        }
        for val in [json!(true), json!(2), json!("1")] {
            assert!(check_authenticated_target(
                &local(),
                &custom_obj(&[("schema", val)]),
                p.len() as u64,
                &d,
                &p
            )
            .is_err());
        }
    }

    #[test]
    fn policy_rejects_missing_and_extra_fields() {
        let p = payload();
        let d = digest_of(&p);
        let mut missing = custom_obj(&[]);
        missing.remove("version");
        let extra = custom_obj(&[("unexpected", json!(true))]);
        for c in [missing, extra] {
            assert!(check_authenticated_target(&local(), &c, p.len() as u64, &d, &p).is_err());
        }
    }

    #[test]
    fn policy_rejects_bad_length_and_digest_and_payload() {
        let p = payload();
        let d = digest_of(&p);
        let c = custom_obj(&[]);
        let mut tampered = p.clone();
        tampered[0] ^= 0xff;
        for (len, dig, body) in [
            (p.len() as u64 + 1, d.clone(), p.clone()),
            (p.len() as u64, "0".repeat(64), p.clone()),
            (p.len() as u64, "not-hex".into(), p.clone()),
            (p.len() as u64, d.clone(), tampered),
        ] {
            assert!(check_authenticated_target(&local(), &c, len, &dig, &body).is_err());
        }
    }

    // ---- TUF integration (offline synthetic fixtures) ----

    #[test]
    fn tuf_valid_repo_selects_newer_target() {
        let dir = crate::testsupport::test_dir("tuf-valid");
        let settings = test_settings("valid", dir.path());
        let t = crate::update_tuf::check_for_update(&settings, &local())
            .unwrap()
            .expect("newer target");
        assert_eq!(t.version, "99.0.0");
        assert_eq!(t.platform, "linux-x64");
        assert_eq!(t.package, "portable");
        assert_eq!(t.length, payload().len() as u64);
        let high_water: String = serde_json::from_str(
            &std::fs::read_to_string(settings.datastore_dir.join("high-water.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(high_water, "99.0.0");
    }

    #[cfg(unix)]
    #[test]
    fn tuf_datastore_chmod_failure_is_fatal() {
        let invalid = Path::new("invalid\0datastore");
        let e = crate::update_tuf::secure_datastore_permissions(invalid).unwrap_err();
        assert!(e.contains("secure update datastore"), "got: {e}");
    }

    #[test]
    fn tuf_high_water_save_failure_blocks_staging() {
        let dir = crate::testsupport::test_dir("tuf-high-water-save-failure");
        let settings = test_settings("valid", dir.path());
        std::fs::create_dir_all(settings.datastore_dir.join("high-water.json")).unwrap();
        let e = crate::update_tuf::check_for_update(&settings, &local()).unwrap_err();
        assert!(
            e.contains("persist update high-water mark"),
            "no candidate may be offered when the high-water save fails: {e}"
        );
    }

    #[test]
    fn tuf_rejects_expired_metadata() {
        let dir = crate::testsupport::test_dir("tuf-expired");
        let settings = test_settings("expired", dir.path());
        let e = crate::update_tuf::check_for_update(&settings, &local()).unwrap_err();
        assert!(e.to_lowercase().contains("expired"), "got: {e}");
    }

    #[test]
    fn tuf_rejects_root_rotation_missing_old_signature() {
        let dir = crate::testsupport::test_dir("tuf-badrot");
        let settings = test_settings("bad-rotation", dir.path());
        assert!(crate::update_tuf::check_for_update(&settings, &local()).is_err());
    }

    #[test]
    fn tuf_rejects_root_below_signature_threshold() {
        let dir = crate::testsupport::test_dir("tuf-threshold");
        let settings = test_settings("bad-threshold", dir.path());
        assert!(crate::update_tuf::check_for_update(&settings, &local()).is_err());
    }

    #[test]
    fn tuf_accepts_valid_root_rotation() {
        let dir = crate::testsupport::test_dir("tuf-rotated");
        let settings = test_settings("rotated", dir.path());
        let t = crate::update_tuf::check_for_update(&settings, &local())
            .unwrap()
            .expect("rotated target");
        assert_eq!(t.version, "99.0.0");
        let repo = crate::update_tuf::load_repository(&settings).unwrap();
        assert_eq!(repo.root().signed.version.get(), 2);
    }

    #[test]
    fn tuf_rejects_metadata_rollback_with_durable_datastore() {
        let dir = crate::testsupport::test_dir("tuf-rollback");
        let mut settings = test_settings("valid", dir.path());
        assert!(crate::update_tuf::check_for_update(&settings, &local())
            .unwrap()
            .is_some());
        let old = fixtures_dir().join("rollback-old");
        settings.trust_root = old.join("root.json");
        settings.metadata_url = url::Url::from_directory_path(old.join("metadata"))
            .unwrap()
            .to_string();
        settings.targets_url = url::Url::from_directory_path(old.join("targets"))
            .unwrap()
            .to_string();
        let e = crate::update_tuf::check_for_update(&settings, &local()).unwrap_err();
        assert!(
            e.contains("OlderMetadata")
                || e.to_lowercase().contains("rollback")
                || e.contains("previously fetched"),
            "got: {e}"
        );
    }

    #[test]
    fn tuf_rejects_tampered_metadata_signature() {
        let dir = crate::testsupport::test_dir("tuf-tamper-meta");
        let mut settings = test_settings("valid", dir.path());
        let repo_copy = dir.path().join("repo");
        copy_dir(&fixtures_dir().join("valid"), &repo_copy);
        let ts = repo_copy.join("metadata").join("timestamp.json");
        let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&ts).unwrap()).unwrap();
        let sig = v["signatures"][0]["sig"].as_str().unwrap().to_string();
        let flipped = format!(
            "{}{}",
            if &sig[..1] == "a" { "b" } else { "a" },
            &sig[1..]
        );
        v["signatures"][0]["sig"] = Value::String(flipped);
        std::fs::write(&ts, serde_json::to_vec(&v).unwrap()).unwrap();
        settings.trust_root = repo_copy.join("root.json");
        settings.metadata_url = url::Url::from_directory_path(repo_copy.join("metadata"))
            .unwrap()
            .to_string();
        settings.targets_url = url::Url::from_directory_path(repo_copy.join("targets"))
            .unwrap()
            .to_string();
        assert!(crate::update_tuf::check_for_update(&settings, &local()).is_err());
    }

    #[test]
    fn tuf_download_verifies_and_cleans_partial_on_tamper() {
        let dir = crate::testsupport::test_dir("tuf-download");
        let settings = test_settings("valid", dir.path());
        let t = crate::update_tuf::check_for_update(&settings, &local())
            .unwrap()
            .unwrap();
        let staging = dir.path().join("staging");
        let progress = std::cell::Cell::new(0u64);
        let path = crate::update_tuf::download_target(&settings, &t, &staging, &|r, _| {
            progress.set(r);
        })
        .unwrap();
        assert_eq!(progress.get(), t.length);
        assert_eq!(std::fs::read(&path).unwrap(), payload());
        assert!(path.exists());

        let bad_dir = dir.path().join("bad-staging");
        let mut bad_repo = dir.path().join("bad-repo");
        copy_dir(&fixtures_dir().join("valid"), &bad_repo);
        let target_file = bad_repo.join("targets").join(&t.target_name);
        let mut bytes = std::fs::read(&target_file).unwrap();
        bytes[0] ^= 0xff;
        std::fs::write(&target_file, bytes).unwrap();
        let mut bad_settings = settings.clone();
        bad_settings.trust_root = bad_repo.join("root.json");
        bad_settings.metadata_url = url::Url::from_directory_path(bad_repo.join("metadata"))
            .unwrap()
            .to_string();
        bad_settings.targets_url = url::Url::from_directory_path(bad_repo.join("targets"))
            .unwrap()
            .to_string();
        bad_settings.datastore_dir = dir.path().join("bad-ds");
        let r = crate::update_tuf::download_target(&bad_settings, &t, &bad_dir, &|_, _| {});
        assert!(r.is_err(), "tampered target must be rejected");
        let leftovers: Vec<_> = std::fs::read_dir(&bad_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .collect();
        assert!(leftovers.is_empty(), "no failed partial may remain");
    }

    fn copy_dir(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let e = entry.unwrap();
            let dst = to.join(e.file_name());
            if e.file_type().unwrap().is_dir() {
                copy_dir(&e.path(), &dst);
            } else {
                std::fs::copy(e.path(), dst).unwrap();
            }
        }
    }

    // ---- state machine, high-water, background download, restart-install ----

    fn fixture_release() -> Release {
        let dir = crate::testsupport::test_dir("release-fixture");
        let settings = test_settings("valid", dir.path());
        let t = crate::update_tuf::check_for_update(&settings, &local())
            .unwrap()
            .unwrap();
        Release::from_target(&t).unwrap()
    }

    #[test]
    fn state_machine_offers_authenticated_release_and_records_high_water() {
        let dir = crate::testsupport::test_dir("upd-state");
        let (mut st, _wd) = UpdateState::in_memory();
        st.persist_path = Some(dir.path().join("updater.json"));
        st.flavor_override = Some(UpdateFlavor::LinuxTarball);
        st.request_check().unwrap();
        st.handle_event(UpdateEvent::Checked(Ok(CheckResult::Available(
            fixture_release(),
        ))));
        assert_eq!(st.phase, UpdatePhase::Available);
        let persisted: UpdatePersist = serde_json::from_str(
            &std::fs::read_to_string(st.persist_path.as_ref().unwrap()).unwrap(),
        )
        .unwrap();
        assert_eq!(persisted.highest_verified_version.as_deref(), Some("99.0.0"));
        assert_eq!(persisted.product, "tri7");
        st.request_download(false).unwrap();
        assert!(matches!(st.phase, UpdatePhase::Downloading { .. }));
        let (dest, flavor, digest) = st.download_started_meta();
        assert_eq!(flavor, UpdateFlavor::LinuxTarball);
        assert_eq!(digest.as_deref(), Some(fixture_release().sha256.as_str()));
        assert!(dest.starts_with(st.staging_dir()));
    }

    #[test]
    fn high_water_save_failure_blocks_staging() {
        let dir = crate::testsupport::test_dir("upd-hw-fail");
        let (mut st, _wd) = UpdateState::in_memory();
        let bad_path = dir.path().join("updater.json");
        std::fs::create_dir_all(&bad_path).unwrap();
        st.persist_path = Some(bad_path);
        st.flavor_override = Some(UpdateFlavor::LinuxTarball);
        st.request_check().unwrap();
        st.handle_event(UpdateEvent::Checked(Ok(CheckResult::Available(
            fixture_release(),
        ))));
        assert!(matches!(st.phase, UpdatePhase::Failed(_)));
        assert!(st.release.is_none(), "no release offered when high-water not durable");
        assert!(st.high_water().is_none(), "failed persistence must not advance in-memory state");
        assert!(st.request_download(false).is_err());
    }

    #[test]
    fn corrupt_state_fails_closed() {
        let dir = crate::testsupport::test_dir("upd-corrupt");
        let p = dir.path().join("updater.json");
        std::fs::write(&p, b"not json").unwrap();
        let (mut st, _wd) = UpdateState::in_memory();
        st.persist_path = Some(p.clone());
        st.load_persist();
        assert!(st.state_corrupt());
        st.flavor_override = Some(UpdateFlavor::LinuxTarball);
        st.request_check().unwrap();
        st.handle_event(UpdateEvent::Checked(Ok(CheckResult::Available(
            fixture_release(),
        ))));
        assert!(matches!(st.phase, UpdatePhase::Failed(_)));
        assert!(st.save_persist().is_err());
        assert_eq!(std::fs::read(&p).unwrap(), b"not json");
        let (mut reopened, _reopened_dir) = UpdateState::in_memory();
        reopened.persist_path = Some(p);
        reopened.load_persist();
        assert!(reopened.state_corrupt());
    }

    #[test]
    fn legacy_preferences_preserve_skip_and_migrate_to_authenticated_state() {
        let dir = crate::testsupport::test_dir("upd-legacy-preferences");
        let p = dir.path().join("updater.json");
        std::fs::write(&p, br#"{"skipped_version":"7.0.4","last_check_epoch":123}"#).unwrap();
        let (mut st, _wd) = UpdateState::in_memory();
        st.persist_path = Some(p.clone());
        st.load_persist();
        assert!(!st.state_corrupt());
        assert!(st.high_water().is_none());
        assert_eq!(st.skipped_version(), Some(&v("7.0.4")));
        st.flavor_override = Some(UpdateFlavor::LinuxTarball);
        st.request_check().unwrap();
        st.handle_event(UpdateEvent::Checked(Ok(CheckResult::Available(
            fixture_release(),
        ))));
        let persisted: UpdatePersist =
            serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(persisted.product, "tri7");
        assert_eq!(persisted.highest_verified_version.as_deref(), Some("99.0.0"));
        assert_eq!(persisted.skipped_version.as_deref(), Some("7.0.4"));
    }

    #[test]
    fn malformed_high_water_is_not_treated_as_missing() {
        let dir = crate::testsupport::test_dir("upd-invalid-high-water");
        let p = dir.path().join("updater.json");
        let original = br#"{"product":"tri7","highest_verified_version":"07.0.4"}"#;
        std::fs::write(&p, original).unwrap();
        let (mut st, _wd) = UpdateState::in_memory();
        st.persist_path = Some(p.clone());
        st.load_persist();
        assert!(st.state_corrupt());
        assert!(st.save_persist().is_err());
        assert_eq!(std::fs::read(&p).unwrap(), original);
    }

    #[test]
    fn unreadable_update_state_is_not_treated_as_missing() {
        let dir = crate::testsupport::test_dir("upd-unreadable-state");
        let p = dir.path().join("updater.json");
        std::fs::create_dir(&p).unwrap();
        let (mut st, _wd) = UpdateState::in_memory();
        st.persist_path = Some(p);
        st.load_persist();
        assert!(st.state_corrupt());
        assert!(st.save_persist().is_err());
    }

    #[test]
    fn background_download_preference_starts_download_only_when_enabled() {
        let dir = crate::testsupport::test_dir("upd-bg");
        let (mut st, _wd) = UpdateState::in_memory();
        st.persist_path = Some(dir.path().join("updater.json"));
        st.flavor_override = Some(UpdateFlavor::LinuxTarball);
        st.request_check().unwrap();
        st.handle_event(UpdateEvent::Checked(Ok(CheckResult::Available(
            fixture_release(),
        ))));
        assert_eq!(st.phase, UpdatePhase::Available);
        assert!(!st.maybe_start_background_download(false).unwrap());
        assert_eq!(st.phase, UpdatePhase::Available);
        st.set_background_download(true).unwrap();
        assert!(st.maybe_start_background_download(false).unwrap());
        assert!(matches!(st.phase, UpdatePhase::Downloading { .. }));
    }

    #[test]
    fn a_stale_install_on_restart_true_is_clamped_on_load() {
        // Defense in depth: the persisted preference is never the authority.
        // On a gate-off build a stale true in the state file must be clamped
        // to false when the state is loaded, exactly as the classic wallet
        // does, so a hand-edited state file cannot arm the recovery.
        let dir = crate::testsupport::test_dir("upd-restart-clamp");
        let p = dir.path().join("updater.json");
        std::fs::write(
            &p,
            br#"{"product":"tri7","install_on_restart":true}"#,
        )
        .unwrap();
        let (mut st, _wd) = UpdateState::in_memory();
        st.persist_path = Some(p);
        st.load_persist();
        if crate::update_tuf::RESTART_INSTALL_APPROVED {
            assert!(st.install_on_restart);
        } else {
            assert!(
                !st.install_on_restart,
                "a stale install_on_restart=true must be clamped on a gate-off build"
            );
        }
    }

    #[test]
    fn restart_install_is_disabled_by_default_and_cannot_be_enabled() {
        let dir = crate::testsupport::test_dir("upd-restart");
        let (mut st, _wd) = UpdateState::in_memory();
        st.persist_path = Some(dir.path().join("updater.json"));
        assert!(!st.background_download);
        let e = st.set_install_on_restart(true).unwrap_err();
        assert!(e.contains("disabled"), "got: {e}");
    }

    // ---- restart-install recovery (drives the gate directly: the compiled
    // ---- gate stays `false` in production, so these call the _gated body) ----

    /// Stage a payload, persist the preference + release, then reopen from the
    /// durable file alone: the post-restart process must complete the install.
    /// BOTH TestDir guards are returned: the post-restart process's own staging
    /// dir lives in its guard, and dropping it would delete the payload.
    ///
    /// The reopened state gets the SAME live fixture TUF settings the release
    /// was authenticated from, so the recovery path performs a real
    /// re-authentication against the repository rather than trusting the
    /// persisted state.
    fn staged_restart_state(
        tag: &str,
    ) -> (
        UpdateState,
        crate::testsupport::TestDir,
        crate::testsupport::TestDir,
        std::path::PathBuf,
    ) {
        let dir = crate::testsupport::test_dir(tag);
        let p = dir.path().join("updater.json");
        let (mut st, wd) = UpdateState::in_memory();
        st.persist_path = Some(p.clone());
        st.flavor_override = Some(UpdateFlavor::LinuxTarball);
        st.tuf = Some(test_settings("valid", wd.path()));
        st.request_check().unwrap();
        st.handle_event(UpdateEvent::Checked(Ok(CheckResult::Available(
            fixture_release(),
        ))));
        st.install_on_restart = true;
        st.save_persist().unwrap();

        let (mut reopened, rd) = UpdateState::in_memory();
        reopened.persist_path = Some(p);
        reopened.tuf = Some(test_settings("valid", rd.path()));
        reopened.load_persist();
        assert!(!reopened.state_corrupt());
        // On a gate-off build the load-time clamp clears a stale true (the
        // compiled gate is the sole authority). The post-restart process is
        // then the one that opts in, so re-assert the preference here.
        reopened.install_on_restart = true;
        assert!(reopened.install_on_restart, "preference must survive the restart");
        assert!(reopened.release.is_some(), "release must survive the restart");
        let staging = reopened.staging_dir();
        std::fs::create_dir_all(&staging).unwrap();
        let payload = staging.join(fixture_release().target_name);
        std::fs::write(&payload, payload_fixture()).unwrap();
        (reopened, wd, rd, payload)
    }

    #[test]
    fn restart_install_completes_from_durable_state_alone() {
        let (reopened, _wd, _rd, payload) = staged_restart_state("upd-restart-complete");
        let got = reopened
            .apply_pending_restart_install_gated(true)
            .unwrap()
            .expect("a staged, authenticated payload must install");
        assert_eq!(got.path, payload);
        assert_eq!(got.version, fixture_release().version);
        assert_eq!(got.pinned_digest.as_deref(), Some(fixture_release().sha256.as_str()));
        // Gate off in production: the same state must be inert, not installed.
        assert!(reopened.apply_pending_restart_install().is_ok());
        assert!(reopened.apply_pending_restart_install().unwrap().is_none());
    }

    #[test]
    fn restart_install_reports_a_gone_staged_payload() {
        let (reopened, _wd, _rd, payload) = staged_restart_state("upd-restart-gone");
        std::fs::remove_file(&payload).unwrap();
        let e = reopened
            .apply_pending_restart_install_gated(true)
            .unwrap_err();
        assert!(e.contains("staged payload is gone"), "got: {e}");
    }

    #[test]
    fn restart_install_refuses_a_tampered_staged_payload() {
        let (reopened, _wd, _rd, payload) = staged_restart_state("upd-restart-tampered");
        let mut bytes = std::fs::read(&payload).unwrap();
        bytes[0] ^= 0xff;
        std::fs::write(&payload, &bytes).unwrap();
        let e = reopened
            .apply_pending_restart_install_gated(true)
            .unwrap_err();
        assert!(e.contains("SHA256") || e.contains("sha256"), "got: {e}");
    }

    // ---- the durable-state-tamper branches ----

    /// Rewrite the persisted pending_release in the state file, then reopen.
    /// The tampered record is what the post-restart process will trust, so
    /// this is the branch a state-file writer can reach.
    ///
    /// The genuine payload IS staged, so the recovery reaches its
    /// authentication step rather than stopping at "the payload is gone" —
    /// the point of these tests is that a tampered RECORD is rejected even
    /// when a matching payload is sitting there.
    fn tampered_state(
        tag: &str,
        mutate: impl FnOnce(&mut serde_json::Value),
    ) -> (
        UpdateState,
        crate::testsupport::TestDir,
        crate::testsupport::TestDir,
        std::path::PathBuf,
    ) {
        let dir = crate::testsupport::test_dir(tag);
        let p = dir.path().join("updater.json");
        let (mut st, wd) = UpdateState::in_memory();
        st.persist_path = Some(p.clone());
        st.flavor_override = Some(UpdateFlavor::LinuxTarball);
        st.tuf = Some(test_settings("valid", wd.path()));
        st.request_check().unwrap();
        st.handle_event(UpdateEvent::Checked(Ok(CheckResult::Available(
            fixture_release(),
        ))));
        st.install_on_restart = true;
        st.save_persist().unwrap();

        // Tamper with the durable record itself.
        let mut obj: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        mutate(&mut obj);
        std::fs::write(&p, serde_json::to_vec_pretty(&obj).unwrap()).unwrap();

        let (mut reopened, rd) = UpdateState::in_memory();
        reopened.persist_path = Some(p);
        reopened.tuf = Some(test_settings("valid", rd.path()));
        reopened.load_persist();
        // On a gate-off build the load-time clamp clears a stale true; the
        // post-restart process re-asserts the opted-in preference.
        reopened.install_on_restart = true;
        // Stage the genuine payload under the REAL target name, so the
        // recovery finds a payload and has to reject the tampered record.
        let staging = reopened.staging_dir();
        std::fs::create_dir_all(&staging).unwrap();
        let payload = staging.join(fixture_release().target_name);
        std::fs::write(&payload, payload_fixture()).unwrap();
        (reopened, wd, rd, payload)
    }

    #[test]
    fn restart_install_refuses_a_state_tampered_digest() {
        // An attacker-chosen digest in the state file must not authorize the
        // recovery. A well-formed but wrong digest survives the load-time
        // shape check, so it must be caught by the re-authentication against
        // the current repository: the pinned digest no longer matches the
        // authenticated target, so the recovery fails closed.
        let (reopened, _wd, _rd, _payload) = tampered_state("upd-restart-state-digest", |o| {
            o["pending_release"]["sha256"] = serde_json::Value::String("0".repeat(64));
        });
        // The digest is well-formed hex, so the load-time shape check accepts
        // it: the release survives the restart and the recovery must be
        // stopped by the re-authentication against the repository, because the
        // pinned digest no longer matches the authenticated target.
        assert!(
            reopened.release.is_some(),
            "a well-formed wrong digest must survive the load-time shape check"
        );
        let e = reopened
            .apply_pending_restart_install_gated(true)
            .unwrap_err();
        assert!(
            e.contains("authenticated target changed"),
            "the re-authentication must be what refuses it; got: {e}"
        );
    }

    #[test]
    fn restart_install_refuses_a_state_tampered_length() {
        // A persisted length of 0 (or beyond the cap) must not be able to
        // authorize a replacement.
        let (reopened, _wd, _rd, _payload) = tampered_state("upd-restart-state-length", |o| {
            o["pending_release"]["length"] = serde_json::Value::from(0u64);
        });
        assert!(
            reopened.release.is_none(),
            "a tampered length must not yield a usable release"
        );
        let e = reopened
            .apply_pending_restart_install_gated(true)
            .unwrap_err();
        assert!(
            e.contains("no pending release survived the restart"),
            "got: {e}"
        );
    }

    #[test]
    fn restart_install_refuses_a_traversal_target_name() {
        // A traversal segment in the persisted target name must never point
        // the recovery at a file outside the staging directory.
        let (reopened, _wd, _rd, _payload) = tampered_state("upd-restart-state-traversal", |o| {
            o["pending_release"]["target_name"] =
                serde_json::Value::String("../../etc/passwd".to_string());
        });
        assert!(
            reopened.release.is_none(),
            "a traversal target name must not yield a usable release"
        );
        let e = reopened
            .apply_pending_restart_install_gated(true)
            .unwrap_err();
        assert!(
            e.contains("no pending release survived the restart"),
            "got: {e}"
        );
    }

    #[test]
    fn restart_install_fails_closed_without_a_trusted_root() {
        // No trusted root means no way to re-authenticate the persisted
        // release: the recovery must fail closed, not trust the state file.
        let (mut reopened, _wd, _rd, _payload) = staged_restart_state("upd-restart-no-root");
        reopened.tuf = None;
        let e = reopened
            .apply_pending_restart_install_gated(true)
            .unwrap_err();
        assert!(e.contains("no trusted update root"), "got: {e}");
    }

    #[test]
    fn a_state_tampered_target_name_is_rejected_as_a_single_path_component() {
        // The load-time rejection must be the traversal check specifically,
        // not an accident of another field.
        let mut pr = crate::updater::PendingRelease {
            version: "7.0.4".into(),
            target_name: "../../etc/passwd".into(),
            length: 10,
            sha256: "a".repeat(64),
            product: "tri7".into(),
            channel: "stable".into(),
            platform: "linux-x64".into(),
            package: "portable".into(),
        };
        let e = pr.to_release().unwrap_err();
        assert!(
            e.contains("single path component"),
            "got: {e}"
        );
        // A legitimate single component is still accepted.
        pr.target_name = "tri7-7.0.4-linux-x64-portable.bin".into();
        assert!(pr.to_release().is_ok());
    }

    #[test]
    fn restart_install_without_a_persisted_release_fails_closed() {
        let dir = crate::testsupport::test_dir("upd-restart-norelease");
        let (mut st, _wd) = UpdateState::in_memory();
        st.persist_path = Some(dir.path().join("updater.json"));
        st.install_on_restart = true;
        let e = st.apply_pending_restart_install_gated(true).unwrap_err();
        assert!(
            e.contains("no pending release survived the restart"),
            "got: {e}"
        );
    }

    #[test]
    fn download_completion_and_install_guard() {
        let dir = crate::testsupport::test_dir("upd-flow");
        let (mut st, _wd) = UpdateState::in_memory();
        st.persist_path = Some(dir.path().join("updater.json"));
        st.flavor_override = Some(UpdateFlavor::LinuxTarball);
        st.request_check().unwrap();
        let rel = fixture_release();
        let staging = st.staging_dir();
        std::fs::create_dir_all(&staging).unwrap();
        let payload = staging.join(&rel.target_name);
        std::fs::write(&payload, payload_fixture()).unwrap();
        st.handle_event(UpdateEvent::Checked(Ok(CheckResult::Available(rel.clone()))));
        st.request_download(false).unwrap();
        assert!(st.request_install(true).is_err());
        // The version comes from the OFFERED release, not from a literal:
        // a hardcoded version that drifts from the release is a mismatch
        // the install guard rejects, and the failure reads as a security
        // bug rather than as a stale test constant.
        let done = || DownloadedUpdate {
            flavor: UpdateFlavor::WindowsPortable,
            version: rel.version.clone(),
            path: payload.clone(),
            size: rel.length,
            pinned_digest: Some(rel.sha256.clone()),
        };
        st.handle_event(UpdateEvent::DownloadDone(Ok(done())));
        assert_eq!(st.phase, UpdatePhase::ReadyToInstall);
        // Tampering after download verification MUST be refused at install.
        let mut tampered = std::fs::read(&payload).unwrap();
        tampered[0] ^= 0xff;
        std::fs::write(&payload, &tampered).unwrap();
        let e = st.request_install(false).unwrap_err();
        assert!(e.contains("SHA256"), "got: {e}");
        assert_ne!(st.phase, UpdatePhase::InstallPending);
        // Restoring the verified bytes (same authenticated target) is accepted.
        std::fs::write(&payload, payload_fixture()).unwrap();
        let plan = st.request_install(false).unwrap();
        assert_eq!(st.phase, UpdatePhase::InstallPending);
        assert!(plan.posix.is_some() || plan.windows_script.is_some());
    }

    #[test]
    fn install_refuses_payload_outside_staging_even_with_matching_digest() {
        let dir = crate::testsupport::test_dir("upd-outside");
        let (mut st, _wd) = UpdateState::in_memory();
        st.persist_path = Some(dir.path().join("updater.json"));
        st.flavor_override = Some(UpdateFlavor::LinuxTarball);
        st.request_check().unwrap();
        let rel = fixture_release();
        st.handle_event(UpdateEvent::Checked(Ok(CheckResult::Available(rel.clone()))));
        let outside = dir.path().join(&rel.target_name);
        std::fs::write(&outside, payload_fixture()).unwrap();
        st.downloaded = Some(DownloadedUpdate {
            flavor: UpdateFlavor::WindowsPortable,
            version: v("99.0.0"),
            path: outside,
            size: rel.length,
            pinned_digest: Some(rel.sha256),
        });
        let e = st.request_install(false).unwrap_err();
        assert!(e.contains("staging"), "got: {e}");
    }

    // ---- rollback + data preservation ----

    #[test]
    fn posix_install_preserves_wallet_and_chain_data_and_rollback_keeps_high_water() {
        let dir = crate::testsupport::test_dir("upd-data");
        let app = dir.path().join("app");
        std::fs::create_dir_all(&app).unwrap();
        let exe = app.join("tri7_wallet_gui");
        std::fs::write(&exe, b"old-binary").unwrap();
        let new_bin = dir.path().join("new-binary");
        std::fs::write(&new_bin, b"new-binary").unwrap();
        let wallet = app.join("wallet.dat");
        std::fs::write(&wallet, b"seed-keys-do-not-touch").unwrap();
        let chain = app.join("chainstate");
        std::fs::create_dir_all(&chain).unwrap();
        std::fs::write(chain.join("0000000000.ldb"), b"blocks").unwrap();
        let settings = app.join("settings.json");
        std::fs::write(&settings, b"{\"keep\":true}").unwrap();

        let backup = backup_path_for(&exe);
        apply_posix_install(&new_bin, &exe, &backup).unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"new-binary");
        assert_eq!(std::fs::read(&backup).unwrap(), b"old-binary");
        assert_eq!(std::fs::read(&wallet).unwrap(), b"seed-keys-do-not-touch");
        assert_eq!(
            std::fs::read(chain.join("0000000000.ldb")).unwrap(),
            b"blocks"
        );
        assert_eq!(std::fs::read(&settings).unwrap(), b"{\"keep\":true}");

        let plan = restore_previous_plan(&exe).unwrap();
        if let Some((from, to)) = &plan.posix {
            apply_posix_install(from, to, &plan.backup).unwrap();
        } else {
            assert!(plan.windows_script.is_some());
            // Exercise the pure replacement routine on Windows too; this
            // does not claim to execute the Windows installer's wrapper.
            apply_posix_install(&plan.backup, &exe, &plan.backup).unwrap();
        }
        assert_eq!(std::fs::read(&exe).unwrap(), b"old-binary");
        assert_eq!(std::fs::read(&backup).unwrap(), b"old-binary");
        assert_eq!(std::fs::read(&wallet).unwrap(), b"seed-keys-do-not-touch");
        assert_eq!(std::fs::read(chain.join("0000000000.ldb")).unwrap(), b"blocks");
        assert_eq!(std::fs::read(&settings).unwrap(), b"{\"keep\":true}");

        let (mut st, _wd) = UpdateState::in_memory();
        st.persist_path = Some(dir.path().join("updater.json"));
        st.high_water = Some(v("7.0.4"));
        st.save_persist().unwrap();
        let (mut st2, _wd2) = UpdateState::in_memory();
        st2.persist_path = Some(dir.path().join("updater.json"));
        st2.load_persist();
        assert_eq!(st2.high_water().unwrap().to_string_short(), "7.0.4");
        let l = LocalPolicy {
            high_water: "99.0.0".into(),
            installed: "7.0.3".into(),
            ..local()
        };
        let p = payload();
        assert!(check_authenticated_target(
            &l,
            &custom_obj(&[("version", json!("7.0.3"))]),
            p.len() as u64,
            &digest_of(&p),
            &p
        )
        .is_err());
    }

    #[test]
    fn install_plan_paths_do_not_reference_data_dirs() {
        let dir = crate::testsupport::test_dir("upd-plan");
        let exe = dir.path().join("tri7_wallet_gui");
        let d = DownloadedUpdate {
            flavor: UpdateFlavor::WindowsPortable,
            version: v("7.0.4"),
            path: dir.path().join("new.exe"),
            size: 123,
            pinned_digest: None,
        };
        let plan = build_install_plan_for(&d, &exe);
        let (_, script) = plan.windows_script.as_ref().unwrap();
        assert!(!script.to_lowercase().contains("wallet.dat"));
        assert!(!script.to_lowercase().contains("chainstate"));
        assert!(!script.to_lowercase().contains("blocks"));
        assert!(script.contains(&exe.display().to_string()));
        assert_eq!(plan.backup, backup_path_for(&exe));
    }

    #[test]
    fn verify_digest_fails_closed_without_authenticated_digest() {
        assert!(verify_digest(b"abc", None).is_err());
        let h = sha256_hex(b"abc");
        assert!(verify_digest(b"abc", Some(&h)).is_ok());
        assert!(verify_digest(b"abd", Some(&h)).is_err());
    }

    #[test]
    fn payload_sanity_helpers() {
        let mut pe = vec![0u8; 0x80];
        pe[0] = b'M';
        pe[1] = b'Z';
        pe[0x3c..0x40].copy_from_slice(&0x40u32.to_le_bytes());
        pe[0x40..0x44].copy_from_slice(b"PE\0\0");
        assert!(pe_header_sanity(&pe).is_ok());
        assert!(pe_header_sanity(&pe[..30]).is_err());
        assert!(gzip_magic_sanity(&[0x1f, 0x8b]).is_ok());
        assert!(gzip_magic_sanity(b"xx").is_err());
        assert!(elf_header_sanity(b"\x7fELFxxxxxxxxxxxxxxxx").is_ok());
        assert!(elf_header_sanity(b"nope").is_err());
    }

    #[test]
    fn local_policy_matches_product_and_platform() {
        let (st, _wd) = UpdateState::in_memory();
        let l = st.local_policy().unwrap();
        assert_eq!(l.product, "tri7");
        assert_eq!(l.channel, "stable");
        assert_eq!(l.installed, env!("CARGO_PKG_VERSION"));
        assert!(
            l.platform.contains("linux")
                || l.platform.contains("windows")
                || l.platform.contains("macos")
        );
    }

    #[test]
    fn windows_install_script_pins_the_documented_flow() {
        let d = DownloadedUpdate {
            flavor: UpdateFlavor::WindowsInstaller,
            version: v("7.0.4"),
            path: PathBuf::from("C:\\u\\CryptographicTriangles-7.0.4-win64-setup.exe"),
            size: 1,
            pinned_digest: None,
        };
        let exe = Path::new("C:\\Users\\s\\AppData\\Local\\Tri7Wallet\\bin\\tri7_wallet_gui.exe");
        let plan = build_install_plan_for(&d, exe);
        let (path, script) = plan.windows_script.clone().expect("windows plan");
        assert!(path.ends_with("tri7-update.ps1"));
        assert!(script.contains("/S /TRI7STAGE=$nonce /D=$scratch"), "payload-only NSIS flag");
        assert!(script.contains("Get-Process -Id $parentPid"));
        assert!(script.contains("WaitForExit(60000)"));
        assert!(script.contains("Get-Process -Name 'follow_tip'"), "refuse active legacy node");
        assert!(!script.contains("taskkill"));
        assert!(!script.contains("Stop-ScheduledTask"));
        assert!(!script.contains("Get-ScheduledTask"));
        assert!(script.contains("$start.FileName = $Installer"));
        assert!(script.contains("$start.UseShellExecute = $false"));
        assert!(script.contains("$setup.WaitForExit(120000)"));
        assert!(script.contains("$setup.ExitCode -ne 0"));
        assert!(script.contains("install-failed.marker"));
        assert!(script.contains("Start-Process -FilePath $target"));
        assert!(script.contains("[Security.Cryptography.SHA256]::Create()"));
        assert!(script.contains("Signed installer hash mismatch"));
        assert!(script.contains("Write-Tri7ActiveJournal $active"));
        assert!(script.contains("Installed GUI identity mismatch"));
        assert_eq!(plan.relaunch, exe);
        assert!(plan.backup.to_string_lossy().ends_with(".bak"));
    }

    #[test]
    fn windows_portable_script_backs_up_stages_then_moves() {
        let d = DownloadedUpdate {
            flavor: UpdateFlavor::WindowsPortable,
            version: v("7.0.4"),
            path: PathBuf::from("C:\\u\\portable.exe"),
            size: 1,
            pinned_digest: None,
        };
        let exe = Path::new("D:\\Apps\\tri7_wallet_gui.exe");
        let plan = build_install_plan_for(&d, exe);
        let (_, script) = plan.windows_script.expect("windows plan");
        assert!(script.contains("Copy-Item -LiteralPath $payload -Destination $staged"));
        assert!(script.contains("[System.IO.File]::Replace($staged, $target, $replaceBackup)"));
        assert!(script.contains("Atomic previous executable hash mismatch"));
        assert!(!script.contains("[System.IO.File]::Replace($staged, $target, $null)"));
        assert!(script.contains("Staged executable hash mismatch"));
        assert!(script.contains("Previous executable backup failed verification"));
        assert!(script.contains("WaitForExit(60000)"));
        assert!(!script.contains("taskkill"));
        assert!(!script.contains("Stop-ScheduledTask"));
        assert_eq!(plan.relaunch, exe);
        assert_eq!(plan.backup, backup_path_for(exe));
    }

    #[test]
    fn windows_relaunch_arguments_are_quoted_and_literal() {
        assert_eq!(windows_quote_arg("C:\\Our Wallet\\"),
                   "\"C:\\Our Wallet\\\\\"");
        assert_eq!(windows_quote_arg("quote\"test"), "\"quote\\\"test\"");
        let update = DownloadedUpdate {
            flavor: UpdateFlavor::WindowsPortable,
            version: v("99.0.0"),
            path: PathBuf::from("C:\\stage\\update.exe"),
            size: 1,
            pinned_digest: Some("0".repeat(64)),
        };
        let mut plan = build_install_plan_for(&update, Path::new("C:\\Wallet\\tri7_wallet_gui.exe"));
        let args = vec!["--wallet".to_string(), "C:\\O'Brien\\100%\\wallet & data.dat".to_string()];
        plan.set_relaunch_args(args.clone()).unwrap();
        let script = &plan.windows_script.as_ref().unwrap().1;
        assert!(script.contains("\"C:\\O''Brien\\100%\\wallet & data.dat\""));
        assert!(script.contains("$launch.UseShellExecute = $false"));
        assert_eq!(plan.relaunch_args, args);
    }

    #[test]
    fn windows_powershell_paths_are_literal() {
        assert_eq!(ps_literal(Path::new("C:\\O'Brien\\100%\\wallet & data.exe")),
                   "'C:\\O''Brien\\100%\\wallet & data.exe'");
    }

    // Actual wrapper execution on disposable copies of system executables.
    // No real wallet data, no live network, no system install.
    #[cfg(target_os = "windows")]
    #[test]
    fn windows_portable_update_waits_verifies_replaces_and_preserves_data() {
        let dir = crate::testsupport::test_dir("tri7-win-update-wrapper");
        let target = dir.join("target.exe");
        let payload = dir.join("payload.exe");
        let backup = backup_path_for(&target);
        let script_path = dir.join("update.ps1");
        let wallet = dir.join("wallet.dat");
        let system = PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot"))
            .join("System32");
        std::fs::copy(system.join("where.exe"), &target).unwrap();
        std::fs::copy(system.join("whoami.exe"), &payload).unwrap();
        std::fs::write(&wallet, b"disposable wallet marker").unwrap();
        let previous = std::fs::read(&target).unwrap();
        let replacement = std::fs::read(&payload).unwrap();
        let mut parent = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", "Start-Sleep -Seconds 2"])
            .spawn().unwrap();
        std::fs::write(&script_path, windows_update_script(
            &payload, &target, &backup, &sha256_hex(&replacement), parent.id(), false,
        )).unwrap();
        let status = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(&script_path).status().unwrap();
        assert!(parent.try_wait().unwrap().is_some(), "wrapper must wait for its parent");
        assert!(status.success(), "actual PowerShell wrapper failed: {status}: {}",
                std::fs::read_to_string(dir.join("install-failed.marker")).unwrap_or_default());
        assert_eq!(std::fs::read(&target).unwrap(), replacement);
        assert_eq!(std::fs::read(&backup).unwrap(), previous);
        verify_backup_digest(&backup).unwrap();
        assert_eq!(std::fs::read(&wallet).unwrap(), b"disposable wallet marker");
        // Re-run with a deliberately incorrect pin. The new target and
        // existing verified previous copy must not be touched.
        let mut exited = std::process::Command::new("cmd")
            .args(["/C", "exit", "0"]).spawn().unwrap();
        let pid = exited.id();
        exited.wait().unwrap();
        std::fs::write(&script_path, windows_update_script(
            &payload, &target, &backup, &"0".repeat(64), pid, false,
        )).unwrap();
        let failed = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(&script_path).status().unwrap();
        assert!(!failed.success());
        assert_eq!(std::fs::read(&target).unwrap(), replacement);
        assert_eq!(std::fs::read(&backup).unwrap(), previous);
        assert_eq!(std::fs::read(&wallet).unwrap(), b"disposable wallet marker");
    }

    // The signed target name need not end in .exe. Exercise direct image
    // execution using a fixture PE whose /S option is deliberately invalid,
    // demonstrating a real checked process exit, not shell association.
    #[cfg(target_os = "windows")]
    #[test]
    fn windows_installer_executes_exact_bin_image_and_checks_exit() {
        let dir = crate::testsupport::test_dir("tri7-win-install-wrapper");
        let target = dir.join("target.exe");
        let payload = dir.join("fixture-installer.bin");
        let backup = backup_path_for(&target);
        let script_path = dir.join("update.ps1");
        let system = PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot"))
            .join("System32");
        std::fs::copy(system.join("whoami.exe"), &target).unwrap();
        std::fs::copy(system.join("where.exe"), &payload).unwrap();
        let previous = std::fs::read(&target).unwrap();
        let replacement = std::fs::read(&payload).unwrap();
        let mut exited = std::process::Command::new("cmd")
            .args(["/C", "exit", "0"]).spawn().unwrap();
        let pid = exited.id();
        exited.wait().unwrap();
        std::fs::write(&script_path, windows_update_script(
            &payload, &target, &backup, &sha256_hex(&replacement), pid, true,
        )).unwrap();
        let status = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(&script_path).status().unwrap();
        assert!(!status.success(), "fixture /S must fail");
        let marker = std::fs::read_to_string(dir.join("install-failed.marker")).unwrap();
        assert!(marker.contains("Installer failed:"), "expected a checked process exit, got {marker}");
        assert_eq!(std::fs::read(&target).unwrap(), previous);
        verify_backup_digest(&backup).unwrap();
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_restore_atomically_preserves_previous_input_and_rechecks_pin() {
        let dir = crate::testsupport::test_dir("tri7-win-restore-wrapper");
        let target = dir.join("current.exe");
        let backup = backup_path_for(&target);
        let script_path = dir.join("restore.ps1");
        let sidecar = backup_digest_path(&backup);
        let wallet = dir.join("wallet.dat");
        let high_water = dir.join("high-water.json");
        let system = PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot"))
            .join("System32");
        std::fs::copy(system.join("where.exe"), &target).unwrap();
        std::fs::copy(system.join("whoami.exe"), &backup).unwrap();
        let previous = std::fs::read(&backup).unwrap();
        let digest = format!("{}\n", sha256_hex(&previous));
        std::fs::write(&sidecar, &digest).unwrap();
        std::fs::write(&wallet, b"disposable wallet").unwrap();
        std::fs::write(&high_water, b"highest=99.0.0").unwrap();
        let plan = restore_previous_plan(&target).unwrap();
        assert!(plan.windows_script.as_ref().unwrap().0.ends_with("tri7-restore.ps1"));
        let mut parent = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", "Start-Sleep -Seconds 2"])
            .spawn().unwrap();
        let wrapper = windows_update_script(
            &backup, &target, &backup, &sha256_hex(&previous), parent.id(), false,
        );
        std::fs::write(&script_path, wrapper).unwrap();
        let status = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(&script_path).status().unwrap();
        assert!(parent.try_wait().unwrap().is_some());
        assert!(status.success(), "restore failed: {}", std::fs::read_to_string(dir.join("install-failed.marker")).unwrap_or_default());
        assert_eq!(std::fs::read(&target).unwrap(), previous);
        assert_eq!(std::fs::read(&backup).unwrap(), previous);
        assert_eq!(std::fs::read_to_string(&sidecar).unwrap(), digest);
        assert_eq!(std::fs::read(&wallet).unwrap(), b"disposable wallet");
        assert_eq!(std::fs::read(&high_water).unwrap(), b"highest=99.0.0");
        // Tamper after the restore was approved. The wrapper must reject at
        // execution time, not trust the earlier Rust-side check.
        std::fs::write(&backup, b"tampered backup").unwrap();
        let mut exited = std::process::Command::new("cmd")
            .args(["/C", "exit", "0"]).spawn().unwrap();
        let pid = exited.id(); exited.wait().unwrap();
        std::fs::write(&script_path, windows_update_script(
            &backup, &target, &backup, &sha256_hex(&previous), pid, false,
        )).unwrap();
        let failed = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(&script_path).status().unwrap();
        assert!(!failed.success());
        assert_eq!(std::fs::read(&target).unwrap(), previous);
        assert_eq!(std::fs::read(&backup).unwrap(), b"tampered backup");
        assert_eq!(std::fs::read_to_string(&sidecar).unwrap(), digest);
        assert_eq!(std::fs::read(&wallet).unwrap(), b"disposable wallet");
        assert_eq!(std::fs::read(&high_water).unwrap(), b"highest=99.0.0");
    }

    #[test]
    fn posix_plan_renames_over_target_with_backup() {
        let d = DownloadedUpdate {
            flavor: UpdateFlavor::LinuxTarball,
            version: v("7.0.4"),
            path: PathBuf::from("/home/u/.tri7_gui/update/tri7_wallet_gui"),
            size: 1,
            pinned_digest: None,
        };
        let exe = Path::new("/home/u/.tri7_gui/tri7_wallet_gui");
        let plan = build_install_plan_for(&d, exe);
        let (new_bin, target) = plan.posix.expect("posix plan");
        assert_eq!(new_bin, d.path);
        assert_eq!(target, exe);
        assert_eq!(plan.backup, backup_path_for(exe));
    }

    #[test]
    fn restore_previous_plan_requires_a_backup() {
        let _edir = crate::testsupport::test_dir("tri7-no-exe");
        let exe = _edir.join("no-exe.bin");
        assert!(restore_previous_plan(&exe).is_err());
        std::fs::write(&exe, b"old").unwrap();
        let backup = backup_path_for(&exe);
        std::fs::write(&backup, b"new").unwrap();
        // A backup without its digest sidecar is not a verified backup.
        assert!(restore_previous_plan(&exe).is_err());
        std::fs::write(backup_digest_path(&backup), format!("{}\n", sha256_hex(b"new"))).unwrap();
        let plan = restore_previous_plan(&exe).expect("restore plan");
        assert!(plan.describe.contains("restore"));
        if let Some((src, dst)) = &plan.posix {
            assert_eq!(src, &backup_path_for(&exe));
            assert_eq!(dst, &exe);
        } else {
            assert!(plan.windows_script.is_some());
        }
        let _ = std::fs::remove_file(backup_path_for(&exe));
        let _ = std::fs::remove_file(backup_digest_path(&backup_path_for(&exe)));
    }

    #[test]
    fn restore_rechecks_backup_integrity_before_replacement() {
        let dir = crate::testsupport::test_dir("upd-restore-integrity");
        let exe = dir.path().join("tri7_wallet_gui");
        let backup = backup_path_for(&exe);
        std::fs::write(&exe, b"current").unwrap();
        std::fs::write(&backup, b"previous").unwrap();
        std::fs::write(backup_digest_path(&backup), sha256_hex(b"previous")).unwrap();
        assert!(restore_previous_plan(&exe).is_ok());
        std::fs::write(&backup, b"changed").unwrap();
        assert!(restore_previous_plan(&exe).is_err());
        assert!(apply_posix_install(&backup, &exe, &backup).is_err());
        assert_eq!(std::fs::read(&exe).unwrap(), b"current");
        assert_eq!(std::fs::read(&backup).unwrap(), b"changed");
    }

    #[test]
    fn tarball_extraction_enforces_floor_and_magic_and_lands_the_binary() {
        let dir = crate::testsupport::test_dir("tri7-tar-test");
        let magic: &[u8] = if cfg!(target_os = "macos") {
            &[0xcf, 0xfa, 0xed, 0xfe]
        } else {
            b"\x7fELF\x02\x01\x01\x00"
        };
        let mut payload = magic.to_vec();
        payload.resize(MIN_PAYLOAD_SIZE as usize + 4096, 0xAB);
        let tar_path = dir.join("tri7-test.tar.gz");
        let f = std::fs::File::create(&tar_path).unwrap();
        let enc = flate2::write::GzEncoder::new(f, flate2::Compression::fast());
        let mut b = tar::Builder::new(enc);
        let mut h = tar::Header::new_gnu();
        h.set_size(payload.len() as u64);
        h.set_mode(0o755);
        h.set_cksum();
        b.append_data(&mut h, "tri7_wallet_gui", payload.as_slice())
            .unwrap();
        b.into_inner().unwrap().finish().unwrap();
        let out = extract_tarball_payload(&tar_path, &dir).expect("extract");
        assert_eq!(out, dir.join("tri7_wallet_gui"));
        assert_eq!(std::fs::read(&out).unwrap(), payload);
    }

    #[test]
    fn tarball_install_checks_archive_then_pins_extracted_image() {
        let (mut st, _wd) = UpdateState::in_memory();
        let staging = st.staging_dir();
        std::fs::create_dir_all(&staging).unwrap();
        let flavor = if cfg!(target_os = "macos") {
            UpdateFlavor::MacOsTarball
        } else {
            UpdateFlavor::LinuxTarball
        };
        st.flavor_override = Some(flavor);
        let mut image = if cfg!(target_os = "macos") {
            vec![0xcf, 0xfa, 0xed, 0xfe]
        } else {
            b"\x7fELF\x02\x01\x01\x00".to_vec()
        };
        image.resize(MIN_PAYLOAD_SIZE as usize + 4096, 0xab);
        let enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut tar = tar::Builder::new(enc);
        let mut header = tar::Header::new_gnu();
        header.set_size(image.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        tar.append_data(&mut header, "tri7_wallet_gui", image.as_slice()).unwrap();
        let archive = tar.into_inner().unwrap().finish().unwrap();
        let mut rel = fixture_release();
        rel.target_name = "fixture.tar.gz".into();
        rel.platform = flavor.platform().into();
        rel.package = flavor.package().into();
        rel.length = archive.len() as u64;
        rel.sha256 = sha256_hex(&archive);
        let asset = staging.join(&rel.target_name);
        st.request_check().unwrap();
        st.handle_event(UpdateEvent::Checked(Ok(CheckResult::Available(rel.clone()))));
        st.request_download(false).unwrap();
        st.handle_event(UpdateEvent::DownloadDone(Ok(DownloadedUpdate {
            flavor,
            version: rel.version.clone(),
            path: staging.join("tri7_wallet_gui"),
            size: rel.length,
            pinned_digest: Some(rel.sha256.clone()),
        })));
        let mut altered = archive.clone();
        altered[0] ^= 1;
        std::fs::write(&asset, altered).unwrap();
        assert!(st.request_install(false).unwrap_err().contains("SHA256"));
        std::fs::write(&asset, &archive).unwrap();
        let plan = st.request_install(false).unwrap();
        let (length, digest) = plan.expected.as_ref().unwrap();
        assert_eq!(*length, image.len() as u64);
        assert_eq!(digest, &sha256_hex(&image));
        assert_ne!(digest, &rel.sha256);
        let staged = &plan.posix.as_ref().unwrap().0;
        // Never execute the image or use the real install destination.
        let target = staging.join("disposable-app");
        let backup = backup_path_for(&target);
        std::fs::write(&target, b"original").unwrap();
        let expected = Some((*length, digest.as_str()));
        let mut changed = image.clone();
        changed[100] ^= 1;
        std::fs::write(staged, changed).unwrap();
        assert!(apply_posix_install_verified(staged, &target, &backup, expected).is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"original");
        assert!(!backup.exists());
        std::fs::write(staged, &image).unwrap();
        apply_posix_install_verified(staged, &target, &backup, expected).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), image);
        assert_eq!(std::fs::read(&backup).unwrap(), b"original");
    }
}

#[cfg(all(test, feature = "gui"))]
mod gui_runtime_tests {
    use super::runtime::*;

    #[test]
    fn public_staging_paths_are_refused() {
        assert!(path_is_public_staging(std::path::Path::new(
            r"C:\Users\Public\AppData\Local\Tri7Wallet\profile\update\tri7-update.bat"
        )));
        assert!(path_is_public_staging(std::path::Path::new(
            "c:/users/public/x/tri7-update.bat"
        )));
        assert!(!path_is_public_staging(std::path::Path::new(
            r"C:\Users\sami\AppData\Local\Tri7Wallet\profile\update\tri7-update.bat"
        )));
        assert!(!path_is_public_staging(std::path::Path::new(
            "/root/.tri7_gui/update/tri7-update.bat"
        )));
    }
}
