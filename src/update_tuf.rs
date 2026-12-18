//! Authenticated desktop update verification using The Update Framework
//! (TUF 1.x) via the maintained `tough` client library.
//!
//! Trust model: the client ships one trusted root metadata file out-of-band
//! (installed build resource). Metadata is fetched from a configured TUF
//! repository; `tough` verifies root rotation, role thresholds, expiration,
//! metadata rollback (durable datastore) and target length/SHA256.
//!
//! This module never falls back to release notes, GitHub API JSON, tags or
//! SHA256SUMS. If no trusted root is installed the client reports managed
//! updates as unavailable and stages nothing.
//!
//! Synthetic test keys/fixtures live under `tests/update_tuf/fixtures` and are
//! NOT production trust roots.

use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use tough::{ExpirationEnforcement, Limits, RepositoryLoader, TargetName};
use url::Url;

pub const PRODUCT: &str = "tri7";
pub const CHANNEL: &str = "stable";
pub const SCHEMA: i64 = 1;
/// Upper bound for a single update payload. Metadata length must not exceed it.
pub const MAX_TARGET_BYTES: u64 = 512 * 1024 * 1024;
/// Production metadata/targets endpoints. They are inert until a trusted root
/// is installed in the build (offline root ceremony, not yet performed).
pub const DEFAULT_METADATA_URL: &str =
    "https://updates.cryptographic-triangles.org/tri7/metadata/";
pub const DEFAULT_TARGETS_URL: &str =
    "https://updates.cryptographic-triangles.org/tri7/targets/";
/// Restart-install remains disabled until signing, platform packaging and
/// clean-shutdown behavior are independently reviewed and validated.
pub const RESTART_INSTALL_APPROVED: bool = false;

fn insecure_update_config_allowed() -> bool {
    // Test harnesses (including `cargo test --release`) use file:// fixtures;
    // release/installed binaries must stay HTTPS-only.
    cfg!(test) || cfg!(debug_assertions)
}

pub(crate) fn env_override(name: &str, enabled: bool) -> Option<String> {
    if !enabled {
        return None;
    }
    std::env::var(name)
        .ok()
        .filter(|s| !s.trim().is_empty())
}

/// Resolve the installed trust root. Never fetched from the network.
/// Production builds install `trust/tri7-update-root.json` next to the binary;
/// `TRI7_UPDATE_TRUST_ROOT` is available only in debug/test builds.
pub fn default_trust_root_path() -> Option<PathBuf> {
    if let Some(p) = env_override("TRI7_UPDATE_TRUST_ROOT", insecure_update_config_allowed()) {
        return Some(PathBuf::from(p));
    }
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let candidate = dir.join("trust").join("tri7-update-root.json");
    candidate.exists().then_some(candidate)
}

pub fn metadata_url() -> String {
    env_override(
        "TRI7_UPDATE_METADATA_URL",
        insecure_update_config_allowed(),
    )
    .unwrap_or_else(|| DEFAULT_METADATA_URL.to_string())
}

pub fn targets_url() -> String {
    env_override(
        "TRI7_UPDATE_TARGETS_URL",
        insecure_update_config_allowed(),
    )
    .unwrap_or_else(|| DEFAULT_TARGETS_URL.to_string())
}

#[derive(Debug, Clone)]
pub struct TufSettings {
    pub trust_root: PathBuf,
    pub metadata_url: String,
    pub targets_url: String,
    /// Durable TUF datastore directory (rollback protection).
    pub datastore_dir: PathBuf,
    /// Enforce payload format sanity (PE/ELF/Mach-O/tarball) after download.
    /// Tests with synthetic fixture bytes set this false.
    pub validate_format: bool,
}

impl TufSettings {
    pub fn from_profile(profile_dir: &Path, trust_root: Option<PathBuf>) -> Option<TufSettings> {
        let trust_root = trust_root?;
        Some(TufSettings {
            trust_root,
            metadata_url: metadata_url(),
            targets_url: targets_url(),
            datastore_dir: profile_dir.join("update").join("tuf"),
            validate_format: true,
        })
    }
}

// ===========================================================================
// Canonical version + target custom policy
// ===========================================================================

/// Canonical numeric version: exactly `components` dot-separated decimal
/// fields, each `0` or `[1-9][0-9]{0,8}`. Mirrors the shared offline policy
/// tests (`tests/update_policy/test_target_policy.py`).
pub fn version_tuple(components: usize, value: &str) -> Result<Vec<u64>, String> {
    let parts: Vec<&str> = value.split('.').collect();
    if parts.len() != components {
        return Err("noncanonical version".into());
    }
    let mut out = Vec::with_capacity(components);
    for p in parts {
        if p.is_empty() || p.len() > 9 || !p.bytes().all(|b| b.is_ascii_digit()) {
            return Err("noncanonical version".into());
        }
        if p.len() > 1 && p.starts_with('0') {
            return Err("noncanonical version".into());
        }
        out.push(p.parse::<u64>().map_err(|_| "noncanonical version".to_string())?);
    }
    Ok(out)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalPolicy {
    pub product: String,
    pub channel: String,
    pub platform: String,
    pub package: String,
    pub installed: String,
    pub high_water: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetCustom {
    pub schema: i64,
    pub product: String,
    pub channel: String,
    pub version: String,
    pub platform: String,
    pub package: String,
}

/// Parse and validate the target `custom` object. Exactly the six documented
/// fields must be present; `schema` must be the JSON integer 1.
pub fn parse_custom(
    custom: &std::collections::HashMap<String, Value>,
) -> Result<TargetCustom, String> {
    const FIELDS: [&str; 6] = ["schema", "product", "channel", "version", "platform", "package"];
    if custom.len() != FIELDS.len() || !FIELDS.iter().all(|f| custom.contains_key(*f)) {
        return Err("unsupported schema".into());
    }
    let schema = match custom.get("schema") {
        Some(Value::Number(n)) if n.is_i64() || n.is_u64() => {
            n.as_i64().ok_or_else(|| "unsupported schema".to_string())?
        }
        _ => return Err("unsupported schema".into()),
    };
    if schema != SCHEMA {
        return Err("unsupported schema".into());
    }
    let s = |k: &str| -> Result<String, String> {
        custom
            .get(k)
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| "unsupported schema".to_string())
    };
    Ok(TargetCustom {
        schema,
        product: s("product")?,
        channel: s("channel")?,
        version: s("version")?,
        platform: s("platform")?,
        package: s("package")?,
    })
}

/// Post-authentication policy check for the target's custom fields and
/// canonical version (no payload bytes needed).
pub fn check_target_metadata(
    local: &LocalPolicy,
    custom: &TargetCustom,
    length: u64,
    digest_hex: &str,
) -> Result<Vec<u64>, String> {
    if local.channel != CHANNEL {
        return Err("unsupported channel".into());
    }
    for (field, got, want) in [
        ("product", custom.product.as_str(), local.product.as_str()),
        ("channel", custom.channel.as_str(), local.channel.as_str()),
        ("platform", custom.platform.as_str(), local.platform.as_str()),
        ("package", custom.package.as_str(), local.package.as_str()),
    ] {
        if got != want {
            return Err(format!("incompatible target ({field})"));
        }
    }
    let components = if local.product == "triangles_v5" { 4 } else { 3 };
    let candidate = version_tuple(components, &custom.version)?;
    let installed = version_tuple(components, &local.installed)?;
    let high_water = version_tuple(components, &local.high_water)?;
    if candidate <= installed {
        return Err("not newer".into());
    }
    if candidate < high_water {
        return Err("below high-water".into());
    }
    if length == 0 || length > MAX_TARGET_BYTES {
        return Err("incorrect length".into());
    }
    if digest_hex.len() != 64 || !digest_hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("invalid digest".into());
    }
    Ok(candidate)
}

/// Payload length + SHA256 verification (mirrors the shared conformance
/// policy; `tough` enforces the same during download).
pub fn check_payload_integrity(length: u64, digest_hex: &str, payload: &[u8]) -> Result<(), String> {
    if length == 0 || length != payload.len() as u64 {
        return Err("incorrect length".into());
    }
    if digest_hex.len() != 64 || !digest_hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("invalid digest".into());
    }
    let actual = sha256_hex(payload);
    if actual != digest_hex.to_ascii_lowercase() {
        return Err("hash mismatch".into());
    }
    Ok(())
}

/// Combined post-authentication check, matching the shared offline tests.
pub fn check_authenticated_target(
    local: &LocalPolicy,
    custom: &serde_json::Map<String, Value>,
    length: u64,
    digest_hex: &str,
    payload: &[u8],
) -> Result<Vec<u64>, String> {
    let hm: std::collections::HashMap<String, Value> =
        custom.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let parsed = parse_custom(&hm)?;
    let version = check_target_metadata(local, &parsed, length, digest_hex)?;
    check_payload_integrity(length, digest_hex, payload)?;
    Ok(version)
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn hex_decode(s: &str) -> Result<Vec<u8>, String> {
    if s.len() % 2 != 0 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("invalid hex".into());
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(|_| "invalid hex".to_string()))
        .collect()
}

// ===========================================================================
// TUF repository refresh + target selection
// ===========================================================================

/// An authenticated, policy-approved target ready to download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TufTarget {
    pub version: String,
    pub target_name: String,
    pub length: u64,
    pub sha256: String,
    pub product: String,
    pub channel: String,
    pub platform: String,
    pub package: String,
}

pub(crate) fn repository_scheme_allowed(scheme: &str, allow_file: bool) -> bool {
    scheme == "https" || (allow_file && scheme == "file")
}

#[cfg(unix)]
pub(crate) fn secure_datastore_permissions(dir: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
        .map_err(|e| format!("secure update datastore: {e}"))
}

pub fn load_repository(settings: &TufSettings) -> Result<tough::Repository, String> {
    let meta_url = Url::parse(&settings.metadata_url).map_err(|e| format!("metadata url: {e}"))?;
    let targets_url =
        Url::parse(&settings.targets_url).map_err(|e| format!("targets url: {e}"))?;
    for u in [&meta_url, &targets_url] {
        if !repository_scheme_allowed(u.scheme(), insecure_update_config_allowed()) {
            return Err(format!("refusing non-https update repository: {}", u.scheme()));
        }
    }
    let root_meta = std::fs::metadata(&settings.trust_root)
        .map_err(|e| format!("trusted update root unavailable: {e}"))?;
    if !root_meta.is_file() || root_meta.len() == 0 || root_meta.len() > 1024 * 1024 {
        return Err("trusted update root is missing or malformed".into());
    }
    let root_bytes = std::fs::read(&settings.trust_root)
        .map_err(|e| format!("read trusted update root: {e}"))?;
    std::fs::create_dir_all(&settings.datastore_dir)
        .map_err(|e| format!("create update datastore: {e}"))?;
    #[cfg(unix)]
    secure_datastore_permissions(&settings.datastore_dir)?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("tokio runtime: {e}"))?;
    rt.block_on(async {
        RepositoryLoader::new(&root_bytes, meta_url, targets_url)
            .datastore(&settings.datastore_dir)
            .limits(Limits::default())
            .expiration_enforcement(ExpirationEnforcement::Safe)
            .load()
            .await
            .map_err(|e| format!("TUF metadata verification failed: {e}"))
    })
}

fn target_sha256(t: &tough::schema::Target) -> String {
    t.hashes
        .sha256
        .clone()
        .into_vec()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Refresh TUF metadata and select the highest-version target that matches the
/// local allowlist and downgrade policy. Returns `Ok(None)` when the
/// authenticated repository has no newer compatible target. A candidate is
/// returned only after its high-water mark has been durably recorded.
pub fn check_for_update(
    settings: &TufSettings,
    local: &LocalPolicy,
) -> Result<Option<TufTarget>, String> {
    let repo = load_repository(settings)?;
    let mut best: Option<(Vec<u64>, TufTarget)> = None;
    let mut ambiguous: BTreeMap<Vec<u64>, (String, u64, String)> = BTreeMap::new();
    for (name, target) in repo.all_targets() {
        let Ok(custom) = parse_custom(&target.custom) else {
            continue; // foreign/incompatible targets are ignored, not trusted
        };
        let digest = target_sha256(target);
        if check_target_metadata(local, &custom, target.length, &digest).is_err() {
            continue;
        }
        let key = version_tuple(
            if local.product == "triangles_v5" { 4 } else { 3 },
            &custom.version,
        )?;
        let t = TufTarget {
            version: custom.version.clone(),
            target_name: name.raw().to_string(),
            length: target.length,
            sha256: digest,
            product: custom.product,
            channel: custom.channel,
            platform: custom.platform,
            package: custom.package,
        };
        if let Some(prev) = ambiguous.get(&key) {
            if prev.0 != t.target_name || prev.1 != t.length || prev.2 != t.sha256 {
                return Err("ambiguous authenticated targets for one version".into());
            }
        }
        ambiguous.insert(
            key.clone(),
            (t.target_name.clone(), t.length, t.sha256.clone()),
        );
        if best.as_ref().map(|(v, _)| &key > v).unwrap_or(true) {
            best = Some((key, t));
        }
    }
    let Some((_, target)) = best else {
        return Ok(None);
    };
    let hw_path = settings.datastore_dir.join("high-water.json");
    let components = if local.product == "triangles_v5" { 4 } else { 3 };
    let candidate_tuple = version_tuple(components, &target.version).unwrap_or_default();
    let mut hw = target.version.clone();
    if let Ok(prev_raw) = std::fs::read_to_string(&hw_path) {
        if let Ok(prev) = serde_json::from_str::<String>(&prev_raw) {
            if let Ok(pv) = version_tuple(components, &prev) {
                if pv > candidate_tuple {
                    hw = prev;
                }
            }
        }
    }
    save_json_durable(&hw_path, &hw).map_err(|e| format!("persist update high-water mark: {e}"))?;
    Ok(Some(target))
}

// ===========================================================================
// Verified download into a private staging directory
// ===========================================================================

fn ensure_private_dir(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("create staging dir: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("secure staging dir: {e}"))?;
    }
    Ok(())
}

fn safe_target_name(name: &str) -> bool {
    !name.is_empty()
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains("..")
        && !name.contains('\0')
}

/// Re-verify a persisted release against the CURRENT authenticated TUF
/// metadata, without downloading anything.
///
/// The state file that carries a pending release is a cache, not authority:
/// whoever can write it controls `sha256`, `length` and `target_name`. So
/// before a restart is allowed to install anything, the release must be
/// re-authenticated against the live repository — the target must still be
/// present in the authenticated targets metadata, still carry the same
/// length and digest, and still carry the same version/product/channel/
/// platform/package metadata. Mirrors the checks `download_target` performs,
/// so a release that can no longer be downloaded cannot be installed.
///
/// Returns the authenticated target on success. Fails closed otherwise.
pub fn reauthenticate_target(
    settings: &TufSettings,
    target: &TufTarget,
) -> Result<(), String> {
    if !safe_target_name(&target.target_name) {
        return Err("unsafe target name".into());
    }
    if target.length == 0 || target.length > MAX_TARGET_BYTES {
        return Err("target length exceeds bound".into());
    }
    if target.sha256.len() != 64 || !target.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("target digest is not a 64-character hex digest".into());
    }
    let repo = load_repository(settings)?;
    let name = TargetName::new(&target.target_name).map_err(|e| format!("target name: {e}"))?;
    let entry = repo
        .targets()
        .signed
        .find_target(&name, false)
        .map_err(|_| "authenticated target missing".to_string())?;
    if entry.length != target.length || target_sha256(entry) != target.sha256 {
        return Err("authenticated target changed between check and install".into());
    }
    let custom = parse_custom(&entry.custom)?;
    if custom.version != target.version
        || custom.product != target.product
        || custom.channel != target.channel
        || custom.platform != target.platform
        || custom.package != target.package
    {
        return Err("authenticated target metadata mismatch".into());
    }
    Ok(())
}

/// Re-verify the authenticated repository and download `target` into
/// `dest_dir`, streaming with a progress callback. The temporary partial file
/// is removed on any failure; the final file appears only after exact length
/// and SHA256 verification. Returns the staged file path.
pub fn download_target(
    settings: &TufSettings,
    target: &TufTarget,
    dest_dir: &Path,
    progress: &dyn Fn(u64, u64),
) -> Result<PathBuf, String> {
    if !safe_target_name(&target.target_name) {
        return Err("unsafe target name".into());
    }
    if target.length == 0 || target.length > MAX_TARGET_BYTES {
        return Err("target length exceeds bound".into());
    }
    ensure_private_dir(dest_dir)?;
    let repo = load_repository(settings)?;
    let name = TargetName::new(&target.target_name).map_err(|e| format!("target name: {e}"))?;
    let entry = repo
        .targets()
        .signed
        .find_target(&name, false)
        .map_err(|_| "authenticated target missing".to_string())?;
    if entry.length != target.length || target_sha256(entry) != target.sha256 {
        return Err("authenticated target changed between check and download".into());
    }
    let custom = parse_custom(&entry.custom)?;
    if custom.version != target.version
        || custom.product != target.product
        || custom.channel != target.channel
        || custom.platform != target.platform
        || custom.package != target.package
    {
        return Err("authenticated target metadata mismatch".into());
    }
    let expected: Vec<u8> = hex_decode(&target.sha256)?;
    let final_path = dest_dir.join(&target.target_name);
    let tmp_path = dest_dir.join(format!(".{}.part", target.target_name));
    let _ = std::fs::remove_file(&tmp_path);

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("tokio runtime: {e}"))?;
    let result: Result<(), String> = rt.block_on(async {
        use futures_util::StreamExt;
        let stream = repo
            .read_target(&name)
            .await
            .map_err(|e| format!("TUF target fetch failed: {e}"))?
            .ok_or_else(|| "authenticated target not found".to_string())?;
        tokio::pin!(stream);
        let mut file = std::fs::File::create(&tmp_path).map_err(|e| format!("create partial: {e}"))?;
        let mut hasher = Sha256::new();
        let mut received: u64 = 0;
        while let Some(chunk) = stream.next().await {
            let bytes = chunk.map_err(|e| format!("TUF target verification failed: {e}"))?;
            received += bytes.len() as u64;
            if received > target.length {
                return Err("target exceeded authenticated length".into());
            }
            hasher.update(&bytes);
            file.write_all(&bytes).map_err(|e| format!("write partial: {e}"))?;
            progress(received, target.length);
        }
        file.sync_all().map_err(|e| format!("sync partial: {e}"))?;
        drop(file);
        if received != target.length {
            return Err("target length mismatch".into());
        }
        let actual = hasher.finalize();
        if actual.as_slice() != expected.as_slice() {
            return Err("target SHA256 mismatch".into());
        }
        Ok(())
    });
    if let Err(e) = result {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(e);
    }
    if final_path.exists() {
        let _ = std::fs::remove_file(&final_path);
    }
    std::fs::rename(&tmp_path, &final_path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp_path);
        format!("finalize staged target: {e}")
    })?;
    Ok(final_path)
}

// ===========================================================================
// Durable state writes
// ===========================================================================

/// Atomically write JSON state: temp file in the same directory, fsync file,
/// rename over target, fsync parent directory on Unix. Any failure is an
/// error so callers can refuse staging.
pub fn save_json_durable<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(value).map_err(|e| format!("serialize state: {e}"))?;
    let parent = path
        .parent()
        .ok_or_else(|| "state path has no parent".to_string())?;
    std::fs::create_dir_all(parent).map_err(|e| format!("create state dir: {e}"))?;
    let tmp = path.with_extension(format!(
        "tmp.{}",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&tmp);
    {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f: File = opts.open(&tmp).map_err(|e| format!("create state temp: {e}"))?;
        f.write_all(&bytes).map_err(|e| format!("write state: {e}"))?;
        f.sync_all().map_err(|e| format!("sync state: {e}"))?;
    }
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("replace state: {e}")
    })?;
    #[cfg(unix)]
    {
        let dir = File::open(parent).map_err(|e| format!("open state dir for sync: {e}"))?;
        dir.sync_all().map_err(|e| format!("sync state dir: {e}"))?;
    }
    Ok(())
}
