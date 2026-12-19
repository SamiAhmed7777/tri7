//! The ENS resolver bridge: shared by every wallet surface.
//!
//! The wallet never speaks the resolver protocol. It runs an explicitly
//! configured, trusted bridge process and validates the reply against the
//! CURRENT chain state. The rules implemented here are the SAME rules the
//! classic wallet implements in C++ — both sides validate against the
//! shared vector file `docs/reference/ens-vectors.json`, so the two
//! implementations cannot drift.
//!
//! Why the rules are what they are (ENS spec, EIP-181 / EIP-2304 / ENSIP-11):
//!
//! * A forward record is bytes in the chain's NATIVE format. For TRI that
//!   is the 25-byte P2PKH script (`76 a9 14 <hash160> 88 ac`). The base58
//!   ADDRESS is `base58(0x41 || hash160 || checksum4)` — the address
//!   payload carries a VERSION byte (65 for P2PKH, 28 for P2SH) that is
//!   NOT part of the record.
//! * Resolution always starts on Ethereum Mainnet (chain id 1); the
//!   destination chain is chosen by SLIP-44 coin type. TRI is 2223.
//! * "Anyone can configure a name to resolve to an address, regardless of
//!   ownership of that address" (EIP-181). A record therefore proves
//!   NOTHING about ownership — the forward direction is a lookup, not a
//!   proof. Only the reverse direction can be a claim, and only the
//!   wallet's own local records make that claim (see `ens_reverse`).
//! * A reverse record alone is never enough: it must be forward-checked.
use serde::{Deserialize, Serialize};
use std::{
    io::{Read, Write},
    path::PathBuf,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

/// The bridge reply is bounded. A resolver that streams more than this is
/// refused rather than buffered.
pub const MAX_REPLY: u64 = 4096;
/// The whole lookup is bounded, including retries.
pub const DEADLINE: Duration = Duration::from_secs(70);
/// Ethereum Mainnet — resolution always starts here.
pub const ETH_CHAIN_ID: u64 = 1;
/// SLIP-44 coin type for TRI.
pub const TRI_COIN_TYPE: u32 = 2223;
/// The suffixes this wallet resolves. Deliberately narrow: every suffix
/// here is a promise that the resolver protocol handles it.
pub const SUPPORTED_SUFFIXES: &[&str] = &["eth"];

/// One resolved candidate.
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

/// The canonical form of a name, or None if it is not a name we resolve.
///
/// Lowercase, ASCII, at least two labels, a supported suffix, and no
/// label that is empty, over 63 chars, starts or ends with `-`, is a
/// punycode `xn--` label, or holds a character outside `[a-z0-9-]`.
pub fn canonical(name: &str) -> Option<String> {
    if name.len() > 253 || !name.is_ascii() {
        return None;
    }
    let name = name.to_ascii_lowercase();
    let labels: Vec<&str> = name.split('.').collect();
    if labels.len() < 2
        || !SUPPORTED_SUFFIXES.contains(&labels.last().copied().unwrap_or(""))
        || labels.iter().any(|l| {
            l.is_empty()
                || l.len() > 63
                || l.starts_with('-')
                || l.ends_with('-')
                || l.starts_with("xn--")
                || !l.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
    {
        return None;
    }
    Some(name)
}

/// True when the text is a canonical ENS name — the thing `sendtoaddress`
/// resolves. A base58 address is NOT a name and is used as-is.
pub fn looks_like_a_name(text: &str) -> bool {
    // A base58 TRI address is 25-35 chars of base58 and never has a dot.
    // A name always has a dot. Keep the test to the dot: that is what
    // separates "resolve this" from "use this address".
    text.contains('.')
}

fn valid_block(n: &str) -> bool {
    const MAX: &str = "115792089237316195423570985008687907853269984665640564039457584007913129639935";
    !n.is_empty()
        && n.len() <= MAX.len()
        && (n.len() == 1 || !n.starts_with('0'))
        && n.bytes().all(|x| x.is_ascii_digit())
        && (n.len() < MAX.len() || n <= MAX)
}

fn lower_hex(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The TRI destination a record decodes to, or None.
///
/// ONLY the exact P2PKH and P2SH script forms decode. A bare public key,
/// a bare 20-byte Ethereum address, a testnet form, or anything else is
/// refused — a mis-decoded record would send money to the wrong place.
pub fn destination_from_record(record: &str) -> Option<String> {
    let hex = record.strip_prefix("0x")?;
    if hex.len() % 2 != 0 || !lower_hex(hex) {
        return None;
    }
    let bytes = hex_decode(hex)?;
    let (version, hash) = match bytes.len() {
        // P2PKH: 76 a9 14 <20> 88 ac
        25 if bytes[0] == 0x76 && bytes[1] == 0xa9 && bytes[2] == 0x14 && bytes[23] == 0x88 && bytes[24] == 0xac => {
            (65u8, &bytes[3..23])
        }
        // P2SH: a9 14 <20> 87
        23 if bytes[0] == 0xa9 && bytes[1] == 0x14 && bytes[21] == 0x87 => (28u8, &bytes[2..22]),
        _ => return None,
    };
    let mut h = [0u8; 20];
    h.copy_from_slice(hash);
    Some(tri7_core::address::payload_to_address(&{
        let mut p = [0u8; 21];
        p[0] = version;
        p[1..].copy_from_slice(&h);
        p
    }))
}

fn hex_decode(hex: &str) -> Option<Vec<u8>> {
    let b = hex.as_bytes();
    let mut out = Vec::with_capacity(b.len() / 2);
    let mut i = 0;
    while i < b.len() {
        let hi = hex_val(b[i])?;
        let lo = hex_val(b[i + 1])?;
        out.push((hi << 4) | lo);
        i += 2;
    }
    Some(out)
}

fn hex_val(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        _ => None,
    }
}

/// Validate a candidate against the current rules.
///
/// The rules are the shared ones — see
/// `docs/ens-wallet-surface-spec.md` §5. The `previous` argument applies
/// rule 8: a later candidate must not change the recipient and must not
/// go backwards in block height.
pub fn validate(c: &Candidate, name: &str, previous: Option<&Candidate>) -> Result<(), String> {
    let canonical_name = canonical(name).ok_or("Not a valid ENS name.")?;
    if c.name != canonical_name {
        return Err("The resolver returned a different name.".into());
    }
    if c.chain_id != ETH_CHAIN_ID {
        return Err("ENS resolution must start on Ethereum Mainnet.".into());
    }
    if c.coin_type != TRI_COIN_TYPE {
        return Err("That ENS record is not for TRI.".into());
    }
    if !valid_block(&c.block_number) {
        return Err("The resolver returned an invalid block number.".into());
    }
    let bh = c
        .block_hash
        .strip_prefix("0x")
        .ok_or("The resolver returned an invalid block hash.")?;
    if bh.len() != 64 || !lower_hex(bh) || bh.bytes().all(|b| b == b'0') {
        return Err("The resolver returned an invalid block hash.".into());
    }
    // The record must decode to a real TRI destination...
    let decoded = destination_from_record(&c.record)
        .ok_or("The ENS record is not a valid TRI address.")?;
    // ...and it must be the address that was displayed. A resolver that
    // shows one address and records another is the exact attack the
    // record/address pairing exists to catch.
    if decoded != c.address {
        return Err("ENS record and displayed TRI address differ".into());
    }
    if tri7_core::gui::state::validate_address(&c.address).is_err() {
        return Err("The resolver returned an invalid TRI address.".into());
    }
    if let Some(p) = previous {
        if p.name != c.name || p.address != c.address || p.record != c.record {
            return Err("The ENS record changed. Look up again and confirm.".into());
        }
        if p.block_number.parse::<u128>().ok() > c.block_number.parse::<u128>().ok() {
            return Err("The ENS record went backwards. Look up again and confirm.".into());
        }
    }
    Ok(())
}

/// The bridge's reply envelope.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Reply {
    ok: bool,
    candidate: Option<Candidate>,
    error: Option<String>,
}

/// Where the bridge lives and how to reach it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bridge {
    /// The bridge binary. Pinned by the caller (build hash) — this struct
    /// does not trust a path it was handed without the pin.
    pub program: PathBuf,
    /// The endpoint argument the bridge takes.
    pub endpoint: String,
}

/// Wait for the child to exit, but never past the deadline.
///
/// A bridge that prints its reply and then hangs would otherwise block
/// the wallet forever. On expiry the child is killed.
fn wait_child_until(child: &mut std::process::Child, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) => {}
            Err(_) => {
                // try_wait failed: we cannot know whether the child is
                // alive, so KILL it rather than fall into an unbounded
                // wait. Every path out of this function is bounded.
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Join the reader thread, or give up at the deadline.
///
/// A thread cannot be killed in Rust, so on timeout the reader is
/// DETACHED and left to end when the pipe closes. The child is killed by
/// the caller, which closes the pipe and ends the thread.
fn reader_join_with_timeout(
    reader: std::thread::JoinHandle<(std::io::Result<usize>, Vec<u8>)>,
    timeout: Duration,
) -> Option<(std::io::Result<usize>, Vec<u8>)> {
    // A channel handshake, not a join: the sender gives up after the
    // timeout and the receiver stops waiting.
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let v = reader.join();
        let _ = tx.send(v);
    });
    // The sender sends the JOIN RESULT, which is itself a Result: a
    // panic in the reader thread must read as "no value", not as a
    // panic propagating out of here.
    match rx.recv_timeout(timeout) {
        Ok(Ok(v)) => Some(v),
        _ => None,
    }
}

/// Look up a name through the bridge and validate the reply.
///
/// The bridge is a READ-ONLY helper: it is handed a name and returns a
/// candidate. No wallet key or payment data goes to it.
pub fn resolve(bridge: &Bridge, name: &str) -> Result<Candidate, String> {
    let canonical_name = canonical(name).ok_or("Not a valid ENS name.")?;
    let deadline = Instant::now() + DEADLINE;
    let mut child = Command::new(&bridge.program)
        .arg(&bridge.endpoint)
        .arg(&canonical_name)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Could not run the ENS resolver bridge: {e}"))?;

    // Read the reply on a WORKER THREAD so the deadline is enforced while
    // the read is in progress. A bridge that never closes its stdout
    // would otherwise block the read forever, and the deadline check
    // after the read would never be reached — the wallet would hang
    // instead of timing out.
    let mut stdout = child.stdout.take().ok_or("The ENS resolver bridge produced no output.")?;
    let reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        // Bound the read: a resolver that streams forever is refused
        // rather than buffered without limit.
        let mut limited = (&mut stdout).take(MAX_REPLY + 1);
        let r = limited.read_to_end(&mut out);
        (r, out)
    });

    // Wait for the reader, but never past the deadline.
    let remaining = deadline.saturating_duration_since(Instant::now());
    let (read_result, out) = match reader_join_with_timeout(reader, remaining) {
        Some(v) => v,
        None => {
            // The deadline passed: kill the child and refuse. The reader
            // thread is detached; it ends when the pipe closes.
            let _ = child.kill();
            let _ = child.wait();
            return Err("The ENS lookup timed out.".into());
        }
    };
    if read_result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
        return Err("The ENS resolver bridge could not be read.".into());
    }
    if out.len() as u64 > MAX_REPLY {
        let _ = child.kill();
        let _ = child.wait();
        return Err("The ENS resolver bridge replied with too much data.".into());
    }
    // The child may still be alive (a bridge that printed its reply and
    // then hangs). Wait for it, but only until the deadline: an
    // UNBOUNDED wait here would block the wallet past the deadline and
    // make the deadline check below unreachable.
    //
    // This is CLEANUP, not part of the answer: a child that lingers
    // past the deadline is killed, and the reply we already read is
    // still validated and returned. The lingering child does not
    // invalidate a candidate that was read in time.
    wait_child_until(&mut child, deadline.saturating_duration_since(Instant::now()));

    let r: Reply = serde_json::from_slice(&out).map_err(|_| "Invalid ENS bridge response.")?;
    if !r.ok || r.error.is_some() {
        return Err("ENS lookup failed. Check trusted resolver configuration.".into());
    }
    let c = r.candidate.ok_or("Missing ENS candidate.")?;
    validate(&c, &canonical_name, None)?;
    if Instant::now() > deadline {
        return Err("The ENS lookup took too long.".into());
    }
    Ok(c)
}
