//! Explicit, read-only desktop bridge. No wallet keys or payment data leave the process.
use serde::{Deserialize, Serialize};
use std::{
    io::{Read, Write},
    path::PathBuf,
    process::{Command, Stdio},
    sync::{atomic::{AtomicBool, Ordering}, mpsc, Arc},
    time::{Duration, Instant},
};

const MAX_REPLY: u64 = 4096;
const DEADLINE: Duration = Duration::from_secs(70);

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Candidate {
    pub name: String,
    pub address: String,
    pub record: String,
    pub chain_id: u64,
    pub coin_type: u32,
    pub block_number: String,
    pub block_hash: String,
}

fn canonical(name: &str) -> Option<String> {
    if name.len() > 253 || !name.is_ascii() { return None; }
    let name = name.to_ascii_lowercase();
    let labels: Vec<_> = name.split('.').collect();
    if labels.len() < 2 || labels.last() != Some(&"eth") || labels.iter().any(|l| {
        l.is_empty() || l.len() > 63 || l.starts_with('-') || l.ends_with('-')
            || l.starts_with("xn--") || !l.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
    }) { return None; }
    Some(name)
}

fn valid_block(n: &str) -> bool {
    const MAX: &str = "115792089237316195423570985008687907853269984665640564039457584007913129639935";
    !n.is_empty() && n.len() <= MAX.len() && (n.len() == 1 || !n.starts_with('0'))
        && n.bytes().all(|x| x.is_ascii_digit()) && (n.len() < MAX.len() || n <= MAX)
}

fn lower_hex(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn validate(c: &Candidate, name: &str, previous: Option<&Candidate>) -> Result<(), String> {
    if c.name != name || canonical(&c.name).as_deref() != Some(name) || !valid_block(&c.block_number)
        || c.block_hash.len() != 66 || !c.block_hash.starts_with("0x") || !lower_hex(&c.block_hash[2..])
        || c.block_hash[2..].bytes().all(|x| x == b'0')
        || !c.record.starts_with("0x") || !lower_hex(&c.record[2..]) {
        return Err("Invalid or mismatched ENS evidence.".into());
    }
    crate::ens_record::validate_send_candidate(&c.record, &c.address, c.chain_id, c.coin_type, false)?;
    if let Some(p) = previous {
        let order = (c.block_number.len(), &c.block_number).cmp(&(p.block_number.len(), &p.block_number));
        if c.name != p.name || c.address != p.address || c.record != p.record
            || order.is_lt() || (order.is_eq() && c.block_hash != p.block_hash) {
            return Err("ENS recipient or block changed. Look up and confirm again.".into());
        }
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    ok: bool,
    candidate: Option<Candidate>,
    error: Option<String>,
}

fn decode_reply(bytes: &[u8], name: &str, previous: Option<&Candidate>) -> Result<Candidate, String> {
    if bytes.len() as u64 > MAX_REPLY { return Err("ENS response too large.".into()); }
    let r: Reply = serde_json::from_slice(bytes).map_err(|_| "Invalid ENS bridge response.")?;
    if !r.ok || r.error.is_some() { return Err("ENS lookup failed. Check trusted resolver configuration.".into()); }
    let c = r.candidate.ok_or("Missing ENS candidate.")?;
    validate(&c, name, previous)?;
    Ok(c)
}

#[derive(Clone, PartialEq, Eq)]
struct Config {
    node: PathBuf,
    script: PathBuf,
    endpoint: String,
    bundled_pins: Option<(&'static str, &'static str)>,
}

fn valid_pin(pin: &str) -> bool { pin.len() == 64 && lower_hex(pin) }

fn verify_bundle_file(path: &std::path::Path, pin: &str, max: u64) -> Result<(), String> {
    use sha2::{Digest, Sha256};
    let error = || "Bundled ENS runtime is missing, modified or invalid.".to_string();
    // NOT CACHED. The hash is re-read on every lookup, which costs up to
    // 256 MiB of hashing per lookup - acceptable, because a lookup is an
    // explicit operator action, not a per-frame operation. Caching it keyed
    // on (path, size, mtime) would be cheaper, but an attacker who can
    // replace the file can also restore its mtime, so the cache would let a
    // modified binary pass the pin. Re-hashing is the guarantee.
    let meta = std::fs::symlink_metadata(path).map_err(|_| error())?;
    if !valid_pin(pin) || !meta.is_file() || meta.len() == 0 || meta.len() > max {
        return Err(error());
    }
    let file = std::fs::File::open(path).map_err(|_| error())?;
    if !file.metadata().map_err(|_| error())?.is_file() { return Err(error()); }
    let mut reader = file.take(max + 1);
    let mut hash = Sha256::new();
    let mut buf = [0u8; 65536];
    let mut total = 0u64;
    loop {
        let n = reader.read(&mut buf).map_err(|_| error())?;
        if n == 0 { break; }
        total += n as u64;
        if total > max { return Err(error()); }
        hash.update(&buf[..n]);
    }
    if total != meta.len() || format!("{:x}", hash.finalize()) != pin {
        return Err(error());
    }
    Ok(())
}

impl Config {
    fn read() -> Result<Self, String> {
        let error = "Configure an explicit HTTPS ENS RPC endpoint and a trusted runtime.";
        let (node, script, bundled_pins) = match (
            std::env::var_os("TRI_ENS_NODE"), std::env::var_os("TRI_ENS_BRIDGE")
        ) {
            (Some(node), Some(script)) => (PathBuf::from(node), PathBuf::from(script), None),
            (None, None) => {
                let pins = match (option_env!("TRI_ENS_NODE_SHA256"), option_env!("TRI_ENS_BRIDGE_SHA256")) {
                    (Some(n), Some(s)) if valid_pin(n) && valid_pin(s) => (n, s),
                    _ => return Err("No build-pinned ENS runtime; configure the explicit development paths.".into()),
                };
                let exe = std::env::current_exe().map_err(|_| error)?;
                let dir = exe.parent().ok_or(error)?.join("ens-runtime");
                (dir.join(if cfg!(windows) { "node.exe" } else { "node" }),
                    dir.join("ens-desktop.mjs"), Some(pins))
            }
            _ => return Err("Set both explicit ENS development paths or neither.".into()),
        };
        let endpoint = std::env::var("TRI_ENS_RPC_URL").map_err(|_| error)?;
        if !node.is_absolute() || !script.is_absolute() || !node.is_file() || !script.is_file()
            || !matches!(node.file_name().and_then(|s| s.to_str()), Some("node" | "nodejs" | "node.exe"))
            || script.extension().and_then(|s| s.to_str()) != Some("mjs")
            || !endpoint.starts_with("https://") || endpoint.len() > 2048 {
            return Err(error.into());
        }
        Ok(Self { node, script, endpoint, bundled_pins })
    }
}

fn run(config: Config, request: Vec<u8>, cancel: &AtomicBool) -> Result<Vec<u8>, String> {
    if cancel.load(Ordering::Relaxed) { return Err("ENS lookup cancelled.".into()); }
    if let Some((node_pin, script_pin)) = config.bundled_pins {
        verify_bundle_file(&config.node, node_pin, 256 * 1024 * 1024)?;
        verify_bundle_file(&config.script, script_pin, 64 * 1024 * 1024)?;
        if cancel.load(Ordering::Relaxed) { return Err("ENS lookup cancelled.".into()); }
    }
    let mut cmd = Command::new(&config.node);
    cmd.arg(&config.script).env_clear().env("TRI_ENS_RPC_URL", &config.endpoint);
    #[cfg(windows)]
    if let Some(root) = std::env::var_os("SystemRoot") { cmd.env("SystemRoot", root); }
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null())
        .spawn().map_err(|_| "Could not start the configured ENS bridge.")?;
    let mut input = child.stdin.take().expect("piped stdin");
    let output = child.stdout.take().expect("piped stdout");
    // The writer thread must not linger on a dead child's pipe. The request
    // is handed to the writer over a channel whose sender is dropped
    // immediately, so the writer takes it and writes it; if the child has
    // already exited, the write ends with an error or a zero-length write
    // instead of hanging.
    //
    // The HANG-SAFETY comes from the caller, not from this thread: the
    // lookup loop kills the child at the deadline and the child's pipe
    // closes, which ends the write. This thread is detached, so it is the
    // child's death - not the channel - that unblocks it.
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut input = input;
        // Take at most ONE request: the channel carries the whole request.
        let request = match rx.recv() {
            Ok(r) => r,
            Err(_) => return,
        };
        let mut written = 0usize;
        while written < request.len() {
            match input.write(&request[written..]) {
                Ok(0) => return,
                Ok(n) => written += n,
                Err(_) => return,
            }
        }
    });
    // Hand the request over. The sender is dropped immediately after, but
    // note what that does and does NOT do: a message already sent on an
    // mpsc channel stays receivable after the sender is dropped, so the
    // writer DOES receive and write the request. The sender is dropped so
    // that a writer which has ALREADY finished cannot be left waiting for a
    // second request.
    let _ = tx.send(request);
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let result = output.take(MAX_REPLY + 1).read_to_end(&mut bytes).map(|_| bytes);
        let _ = tx.send(result);
    });
    let start = Instant::now();
    let mut reply = None;
    let mut exited = false;
    loop {
        if cancel.load(Ordering::Relaxed) || start.elapsed() >= DEADLINE {
            let _ = child.kill(); let _ = child.wait();
            return Err("ENS lookup cancelled or timed out.".into());
        }
        if !exited {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => exited = true,
                Ok(Some(_)) => return Err("ENS bridge failed. Check trusted resolver configuration.".into()),
                Ok(None) => {},
                Err(_) => { let _ = child.kill(); let _ = child.wait(); return Err("ENS bridge failed.".into()); }
            }
        }
        if reply.is_none() {
            match rx.try_recv() {
                Ok(Ok(bytes)) if bytes.len() as u64 <= MAX_REPLY => reply = Some(bytes),
                Ok(_) | Err(mpsc::TryRecvError::Disconnected) => {
                    let _ = child.kill(); let _ = child.wait(); return Err("Invalid ENS bridge output.".into());
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if exited && reply.is_some() { return Ok(reply.take().unwrap()); }
        std::thread::sleep(Duration::from_millis(25));
    }
}

struct Pending {
    cancel: Arc<AtomicBool>,
    rx: mpsc::Receiver<Result<Candidate, String>>,
    recheck: bool,
}
impl Drop for Pending {
    fn drop(&mut self) { self.cancel.store(true, Ordering::Relaxed); }
}

#[derive(Default)]
pub struct Flow {
    pub name: String,
    pub candidate: Option<Candidate>,
    pub checked: bool,
    pub error: Option<String>,
    checked_at: Option<Instant>,
    config: Option<Config>,
    context: Option<(String, String, String, String)>,
    pending: Option<Pending>,
}

impl Flow {
    pub fn clear(&mut self) { *self = Self::default(); }

    /// Disable the flow WITHOUT discarding the operator's typed input.
    ///
    /// `clear()` wipes the name the operator typed, which is destructive:
    /// the flow becomes unavailable for a reason outside the operator's
    /// control (an external daemon attached, a broadcast in flight), and
    /// then their work is gone the moment they look away. This keeps the
    /// input and drops only the derived state, so the flow can be resumed.
    pub fn disable(&mut self) {
        self.candidate = None;
        self.checked = false;
        self.error = None;
        self.checked_at = None;
        self.pending = None;
    }
    pub fn sync_context(&mut self, context: (String, String, String, String)) {
        if self.context.as_ref() != Some(&context) {
            self.clear();
            self.context = Some(context);
        }
    }
    pub fn invalidate(&mut self) {
        self.pending = None;
        self.candidate = None;
        self.checked = false;
        self.checked_at = None;
        self.config = None;
        self.error = None;
    }
    pub fn busy(&self) -> bool { self.pending.is_some() }
    pub fn start(&mut self, recheck: bool) {
        if self.busy() { return; }
        let previous = if recheck {
            match self.candidate.clone() { Some(c) => Some(c), None => return }
        } else { None };
        let previous_config = self.config.clone();
        self.invalidate();
        let Some(name) = canonical(&self.name) else {
            self.error = Some("Enter a supported ASCII .eth name.".into()); return;
        };
        let config = match Config::read() {
            Ok(c) => c, Err(e) => { self.error = Some(e); return; }
        };
        if recheck && previous_config.as_ref() != Some(&config) {
            self.error = Some("ENS resolver configuration changed. Look up again.".into()); return;
        }
        self.config = Some(config.clone());
        let request = if let Some(ref c) = previous {
            serde_json::json!({"action":"recheck","candidate":c})
        } else { serde_json::json!({"action":"lookup","name":name}) };
        let request = match serde_json::to_vec(&request) {
            Ok(r) => r, Err(_) => { self.error = Some("Invalid ENS request.".into()); return; }
        };
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        std::thread::spawn(move || {
            let result = run(config, request, &worker_cancel)
                .and_then(|bytes| decode_reply(&bytes, &name, previous.as_ref()));
            let _ = tx.send(result);
        });
        self.pending = Some(Pending { cancel, rx, recheck });
    }
    pub fn poll(&mut self) {
        let Some(pending) = &self.pending else { return; };
        let result = match pending.rx.try_recv() {
            Ok(r) => r,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err("ENS bridge unavailable.".into()),
        };
        let recheck = pending.recheck;
        self.pending = None;
        match result {
            Ok(c) => { self.checked = recheck; self.checked_at = recheck.then(Instant::now); self.candidate = Some(c); }
            Err(e) => { self.invalidate(); self.error = Some(e); }
        }
    }
    pub fn accept(&mut self) -> Option<String> {
        if !self.checked || self.busy() || self.checked_at.map(|t| t.elapsed() > Duration::from_secs(60)).unwrap_or(true) { return None; }
        let c = self.candidate.as_ref()?;
        let name = canonical(&self.name)?;
        validate(c, &name, None).ok()?;
        let address = c.address.clone();
        self.clear();
        Some(address)
    }
}

/// One synchronous, bounded resolver call for the daemon RPC surface.
///
/// The GUI and the RPC path use the SAME configured bridge and the SAME
/// native validation; this is the bridge call the GUI worker already makes,
/// exposed without the GUI's asynchronous state machine.
pub(crate) fn resolve_once(
    name: &str,
    previous: Option<&Candidate>,
) -> Result<Candidate, String> {
    let canonical_name = canonical(name).ok_or("Not a valid ENS name.")?;
    let config = Config::read()?;
    let request = if let Some(c) = previous {
        serde_json::json!({"action": "recheck", "candidate": c})
    } else {
        serde_json::json!({"action": "lookup", "name": canonical_name})
    };
    let request = serde_json::to_vec(&request).map_err(|_| "Invalid ENS request.")?;
    let cancel = AtomicBool::new(false);
    let bytes = run(config, request, &cancel)?;
    decode_reply(&bytes, &canonical_name, previous)
}

/// Resolve, then re-check the same name before a caller may use the
/// destination. This is the same two-call discipline the classic send path
/// uses and refuses a changed recipient or a backwards block.
pub(crate) fn resolve_with_recheck(name: &str) -> Result<Candidate, String> {
    let first = resolve_once(name, None)?;
    resolve_once(name, Some(&first))
}

// NOTE: the shared ENS rules now live in `crate::ens_resolver`, which is
// the copy BOTH wallets implement. This module keeps its own `validate`
// for the GUI's in-flight candidate (it also carries the GUI's block
// monotonicity rule), but the shared-vector test asserts against
// `ens_resolver::validate` — the code the classic wallet mirrors.

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Candidate {
        Candidate { name: "example.eth".into(), address: "TWrw4PfBWQkanfBfEVrAhLkhjyJaMQLNE6".into(),
            record: "0x76a914e52ad667f06016fd1e318eb99fed679aacbe300f88ac".into(),
            chain_id: 1, coin_type: 2223, block_number: "123".into(), block_hash: format!("0x{}", "12".repeat(32)) }
    }
    #[test]
    fn bundled_runtime_file_requires_exact_build_pin() {
        let dir = crate::testsupport::test_dir("ens-runtime-pin");
        let path = dir.path().join("fixture.mjs");
        let pin = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        std::fs::write(&path, b"abc").unwrap();
        assert!(verify_bundle_file(&path, pin, 3).is_ok());
        assert!(verify_bundle_file(&path, pin, 2).is_err());
        assert!(verify_bundle_file(&path, &pin.to_ascii_uppercase(), 3).is_err());
        std::fs::write(&path, b"abd").unwrap();
        assert!(verify_bundle_file(&path, pin, 3).is_err());
        assert!(verify_bundle_file(dir.path(), pin, 3).is_err());
    }
    #[test]
    fn reply_and_recheck_are_native_validated() {
        let c = fixture();
        let wire = serde_json::to_vec(&serde_json::json!({"ok":true,"candidate":c})).unwrap();
        assert_eq!(decode_reply(&wire, "example.eth", None).unwrap(), c);
        let mut changed = c.clone(); changed.block_number = "122".into();
        assert!(validate(&changed, "example.eth", Some(&c)).is_err());
        changed = c.clone(); changed.block_hash = format!("0x{}", "34".repeat(32));
        assert!(validate(&changed, "example.eth", Some(&c)).is_err());
        changed = c.clone(); changed.address = "other".into();
        assert!(validate(&changed, "example.eth", None).is_err());
        assert!(decode_reply(&wire, "other.eth", None).is_err());
        assert!(decode_reply(&vec![b' '; 4097], "example.eth", None).is_err());
    }
    #[test]
    fn fill_requires_recheck_and_context_not_changed() {
        let mut flow = Flow::default();
        let context = ("wallet".into(), "profile".into(), "from".into(), "destination".into());
        flow.sync_context(context);
        flow.name = "Example.ETH".into(); flow.candidate = Some(fixture());
        assert!(flow.accept().is_none());
        flow.checked = true; flow.checked_at = Some(Instant::now());
        assert_eq!(flow.accept().as_deref(), Some("TWrw4PfBWQkanfBfEVrAhLkhjyJaMQLNE6"));
        flow.name = "example.eth".into(); flow.candidate = Some(fixture()); flow.checked = true;
        flow.sync_context(("other".into(), "profile".into(), "from".into(), "destination".into()));
        assert!(flow.accept().is_none());
        assert!(canonical("xn--foo.eth").is_none());
        assert!(!valid_block("001"));
    }
    static ENS_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn mock_bridge(dir: &crate::testsupport::TestDir, changed: bool) -> (std::path::PathBuf, std::path::PathBuf) {
        let node = dir.path().join("node");
        let bridge = dir.path().join("ens-desktop.mjs");
        let c = fixture();
        let ok = serde_json::to_string(&serde_json::json!({"ok": true, "candidate": c})).unwrap();
        let mut bad = c.clone();
        bad.block_number = "122".into();
        let changed_json = serde_json::to_string(&serde_json::json!({"ok": true, "candidate": bad})).unwrap();
        let script = if changed {
            format!("#!/bin/sh\nreq=$(cat)\ncase \"$req\" in *recheck*) printf '%s' '{}';; *) printf '%s' '{}';; esac\n", changed_json, ok)
        } else {
            format!("#!/bin/sh\ncat >/dev/null\nprintf '%s' '{}'\n", ok)
        };
        std::fs::write(&node, script).unwrap();
        std::fs::write(&bridge, b"// fixture\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        (node, bridge)
    }

    #[test]
    fn resolve_once_uses_the_configured_bridge_and_validates_the_reply() {
        let _guard = ENS_ENV_LOCK.lock().unwrap();
        let dir = crate::testsupport::test_dir("ens-resolve-once");
        let (node, bridge) = mock_bridge(&dir, false);
        let old = ["TRI_ENS_NODE", "TRI_ENS_BRIDGE", "TRI_ENS_RPC_URL"];
        let prev: Vec<_> = old.iter().map(|k| std::env::var_os(k)).collect();
        std::env::set_var("TRI_ENS_NODE", &node);
        std::env::set_var("TRI_ENS_BRIDGE", &bridge);
        std::env::set_var("TRI_ENS_RPC_URL", "https://127.0.0.1:1/");
        let got = resolve_once("example.eth", None).unwrap();
        assert_eq!(got.address, fixture().address);
        assert_eq!(got.name, "example.eth");
        for (k, v) in old.iter().zip(prev) {
            match v { Some(v) => std::env::set_var(k, v), None => std::env::remove_var(k) }
        }
    }

    #[test]
    fn resolve_once_recheck_rejects_a_changed_candidate() {
        let _guard = ENS_ENV_LOCK.lock().unwrap();
        let dir = crate::testsupport::test_dir("ens-resolve-recheck");
        let (node, bridge) = mock_bridge(&dir, true);
        let old = ["TRI_ENS_NODE", "TRI_ENS_BRIDGE", "TRI_ENS_RPC_URL"];
        let prev: Vec<_> = old.iter().map(|k| std::env::var_os(k)).collect();
        std::env::set_var("TRI_ENS_NODE", &node);
        std::env::set_var("TRI_ENS_BRIDGE", &bridge);
        std::env::set_var("TRI_ENS_RPC_URL", "https://127.0.0.1:1/");
        let first = fixture();
        assert!(resolve_once("example.eth", Some(&first)).is_err());
        for (k, v) in old.iter().zip(prev) {
            match v { Some(v) => std::env::set_var(k, v), None => std::env::remove_var(k) }
        }
    }

}
