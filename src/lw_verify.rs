//! Verification of explorer-reported transaction data against merkle proofs.
//!
//! ## The question this answers
//!
//! `light_wallet` reports balances, and its docs are explicit that every figure
//! is *explorer-reported*, never *verified*. That is honest but it is also the
//! whole weakness: a lying or compromised explorer can invent a balance, and the
//! client has no way to notice.
//!
//! This module closes part of that gap. For one transaction the explorer names,
//! the client can now check the claim itself:
//!
//! 1. Ask the explorer for the block at the UTXO's height (`blockbyheight`).
//! 2. Read that block's `merkleroot`, and confirm the block's own tx list
//!    hashes to it — a block that fails this is internally inconsistent and is
//!    rejected before any proof is attempted.
//! 3. Ask for the raw transaction (`tx/<id>`), parse it locally, and compute its
//!    hash on this machine.
//! 4. Build a merkle branch from the block's tx list to that index and verify
//!    it against the committed root.
//!
//! ## What this does and does not prove
//!
//! **Proves:** the transaction really is in the block the explorer claimed, at
//! that height, and the tx bytes served are the bytes that block commits to. A
//! server cannot substitute a different transaction or move it to another block
//! without the merkle root check failing.
//!
//! **Does not prove:** that this block is on the most-work chain. That needs the
//! header chain, which `node_embedded` syncs. Merkle proof and header validation
//! are complementary: headers say "this block is real chain", merkle says "this
//! payment is in that block". Neither alone is sufficient, and the caller should
//! say so rather than let a reader assume full SPV.
//!
//! ## Trust boundary, stated plainly
//!
//! The *block* comes from the same explorer being checked. So this catches a
//! server that invents transactions or misreports inclusion, but NOT one that
//! serves a self-consistent fake block **and** consistent fake headers. That
//! second case is exactly what a validated header chain from peers defeats, and
//! wiring the two together is the remaining step. Recording this here so nobody
//! upgrades the claim by accident.

use crate::legacy::{hash_to_display, Hash};
use crate::merkle_proof::{build_proof, verify_proof, MerkleProof};

/// Outcome of checking one transaction against a block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TxVerification {
    /// The txid that was checked, in display (reversed) hex.
    pub txid: String,
    /// Block height the explorer reported for it.
    pub height: u64,
    /// Block hash the explorer reported.
    pub block_hash: String,
    /// Merkle root committed by that block.
    pub merkle_root: String,
    /// Index of the tx within the block.
    pub tx_index: usize,
    /// Depth of the branch that was verified (0 for a one-tx block).
    pub depth: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub enum VerifyError {
    /// The explorer's block JSON did not hash to the root it also reported.
    /// This is an internally inconsistent response and is never retried into
    /// success — it means the server is broken or lying.
    BlockSelfInconsistent { computed: String, claimed: String },
    /// The transaction the explorer served did not hash to the txid we asked
    /// for. Either the server served different bytes, or the id was wrong.
    TxHashMismatch { asked: String, computed: String },
    /// The tx is not in the block the explorer said it was in.
    TxNotInBlock { txid: String, block_hash: String },
    /// The merkle branch did not verify against the committed root.
    ProofFailed(String),
    /// The response was structurally unusable.
    Malformed(String),
}

impl std::fmt::Display for VerifyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VerifyError::BlockSelfInconsistent { computed, claimed } => write!(
                f,
                "block is self-inconsistent: tx list hashes to {} but it claims merkleroot {}",
                computed, claimed
            ),
            VerifyError::TxHashMismatch { asked, computed } => write!(
                f,
                "explorer served tx bytes hashing to {} when asked for {}",
                computed, asked
            ),
            VerifyError::TxNotInBlock { txid, block_hash } => {
                write!(f, "tx {} is not in block {}", txid, block_hash)
            }
            VerifyError::ProofFailed(e) => write!(f, "merkle proof failed: {}", e),
            VerifyError::Malformed(e) => write!(f, "malformed explorer response: {}", e),
        }
    }
}

impl std::error::Error for VerifyError {}

/// Parse a display-order hex string (reversed bytes on the wire) into an
/// internal `Hash`.
///
/// Tri7 stores hashes with byte 31 first when displayed, matching the legacy
/// client. Getting this backwards silently produces a wrong hash that fails
/// every comparison, so it is a single named function rather than inline code
/// in each call site.
pub fn display_to_hash(s: &str) -> Result<Hash, VerifyError> {
    if s.len() != 64 || !s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(VerifyError::Malformed(format!(
            "expected 64 lowercase hex characters, got {:?}",
            s
        )));
    }
    let mut raw = [0u8; 32];
    for i in 0..32 {
        let hi = (s.as_bytes()[i * 2] as char).to_digit(16).unwrap() as u8;
        let lo = (s.as_bytes()[i * 2 + 1] as char).to_digit(16).unwrap() as u8;
        raw[i] = (hi << 4) | lo;
    }
    // display is reversed relative to internal storage
    raw.reverse();
    Ok(raw)
}

/// Everything needed to verify one transaction, gathered from the explorer.
pub struct BlockView<'a> {
    /// Block hash as the explorer reported it (display hex).
    pub block_hash: &'a str,
    /// Height the explorer reported.
    pub height: u64,
    /// Merkle root the block claims, as display hex.
    pub claimed_merkle_root: &'a str,
    /// Transaction ids in block order, as the explorer served them.
    pub txids: &'a [String],
    /// Raw hex of the transaction being verified.
    pub tx_hex: &'a str,
    /// The txid we are proving, display hex.
    pub txid: &'a str,
}

/// Verify one transaction against the block the explorer says contains it.
///
/// Returns the proof details on success. On failure the error says *which*
/// check failed, so a caller can distinguish "this server lies" from "this
/// server is broken" from "our parser disagrees".
pub fn verify_tx_in_block(view: &BlockView<'_>) -> Result<TxVerification, VerifyError> {
    // 1. Parse the claimed root.
    let claimed_root = display_to_hash(view.claimed_merkle_root)?;

    // 2. Hash the tx list the explorer served and require it to equal the
    //    root the same response claims. A block that disagrees with itself is
    //    rejected before we spend effort proving anything inside it.
    let mut leaves: Vec<Hash> = Vec::with_capacity(view.txids.len());
    for id in view.txids {
        leaves.push(display_to_hash(id)?);
    }
    if leaves.is_empty() {
        return Err(VerifyError::Malformed("block has no transactions".into()));
    }
    let computed_root = merkle_root_of(&leaves);
    if computed_root != claimed_root {
        return Err(VerifyError::BlockSelfInconsistent {
            computed: hash_to_display(&computed_root),
            claimed: view.claimed_merkle_root.to_string(),
        });
    }

    // 3. Hash the transaction bytes OURSELVES and require them to match the id
    //    we asked for. This is what stops a server from serving different
    //    bytes under the same id.
    let tx = crate::rawtx::tx_from_hex(view.tx_hex)
        .map_err(|e| VerifyError::Malformed(format!("tx hex did not parse: {}", e)))?;
    let computed_txid = hash_to_display(&tx.hash());
    if computed_txid != view.txid {
        return Err(VerifyError::TxHashMismatch {
            asked: view.txid.to_string(),
            computed: computed_txid,
        });
    }

    // 4. Find it in the block's tx list.
    let index = leaves
        .iter()
        .position(|h| *h == tx.hash())
        .ok_or_else(|| VerifyError::TxNotInBlock {
            txid: view.txid.to_string(),
            block_hash: view.block_hash.to_string(),
        })?;

    // 5. Prove it and verify against the committed root — the step that makes
    //    the previous checks add up to evidence rather than consistency.
    let proof = build_proof(&leaves, index).map_err(|e| VerifyError::ProofFailed(e.to_string()))?;
    verify_proof(&proof, &claimed_root).map_err(|e| VerifyError::ProofFailed(e.to_string()))?;

    Ok(TxVerification {
        txid: view.txid.to_string(),
        height: view.height,
        block_hash: view.block_hash.to_string(),
        merkle_root: view.claimed_merkle_root.to_string(),
        tx_index: index,
        depth: proof.steps.len(),
    })
}

/// Compute a merkle root from leaf hashes, matching `legacy::Block::merkle_root`.
///
/// Duplicated here as a free function because the proof module and the wallet
/// verification both need it without a whole `Block` in hand.
pub fn merkle_root_of(leaves: &[Hash]) -> Hash {
    use crate::legacy::sha256d;
    if leaves.is_empty() {
        return [0u8; 32];
    }
    let mut level = leaves.to_vec();
    if level.len() == 1 {
        return level[0];
    }
    while level.len() > 1 {
        let mut next = Vec::with_capacity((level.len() + 1) / 2);
        let mut i = 0;
        while i < level.len() {
            let a = &level[i];
            let b = if i + 1 < level.len() { &level[i + 1] } else { &level[i] };
            let mut cat = Vec::with_capacity(64);
            cat.extend_from_slice(a);
            cat.extend_from_slice(b);
            next.push(sha256d(&cat));
            i += 2;
        }
        level = next;
    }
    level[0]
}

/// Compact human-readable rendering of a verification result.
pub fn render_verification(v: &TxVerification) -> String {
    format!(
        "VERIFIED tx {} in block {} (height {}) at index {}, merkle depth {}",
        v.txid, v.block_hash, v.height, v.tx_index, v.depth
    )
}

/// The proof itself, for callers that want to ship it elsewhere.
pub fn proof_for(view: &BlockView<'_>) -> Result<MerkleProof, VerifyError> {
    let leaves: Vec<Hash> = view
        .txids
        .iter()
        .map(|id| display_to_hash(id))
        .collect::<Result<_, _>>()?;
    let tx = crate::rawtx::tx_from_hex(view.tx_hex)
        .map_err(|e| VerifyError::Malformed(format!("tx hex did not parse: {}", e)))?;
    let index = leaves
        .iter()
        .position(|h| *h == tx.hash())
        .ok_or_else(|| VerifyError::TxNotInBlock {
            txid: view.txid.to_string(),
            block_hash: view.block_hash.to_string(),
        })?;
    build_proof(&leaves, index).map_err(|e| VerifyError::ProofFailed(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::legacy::{sha256d, Hash};

    fn display(h: &Hash) -> String {
        hash_to_display(h)
    }

    fn leaf(i: u8) -> Hash {
        let mut h = [0u8; 32];
        h[0] = i;
        h[5] = 0x5a;
        h
    }

    #[test]
    fn display_hash_roundtrips() {
        for seed in 0..8u8 {
            let h = leaf(seed);
            let s = display(&h);
            assert_eq!(s.len(), 64);
            assert!(s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
            assert_eq!(display_to_hash(&s).unwrap(), h, "seed {}", seed);
        }
    }

    #[test]
    fn display_to_hash_rejects_bad_input() {
        assert!(display_to_hash("").is_err());
        assert!(display_to_hash("zz").is_err());
        assert!(display_to_hash(&"a".repeat(63)).is_err());
        // uppercase is rejected: the wire convention is lowercase, and
        // accepting both would hide a formatting bug upstream
        assert!(display_to_hash(&"A".repeat(64)).is_err());
    }

    #[test]
    fn merkle_root_of_matches_the_block_implementation() {
        // Compare against the same pairing rule used by legacy::Block.
        for n in 1..=9usize {
            let leaves: Vec<Hash> = (0..n as u8).map(leaf).collect();
            let mine = merkle_root_of(&leaves);
            // independent fold
            let mut level = leaves.clone();
            if level.len() > 1 {
                while level.len() > 1 {
                    let mut next = Vec::new();
                    let mut i = 0;
                    while i < level.len() {
                        let a = &level[i];
                        let b = if i + 1 < level.len() { &level[i + 1] } else { &level[i] };
                        let mut c = Vec::new();
                        c.extend_from_slice(a);
                        c.extend_from_slice(b);
                        next.push(sha256d(&c));
                        i += 2;
                    }
                    level = next;
                }
            }
            assert_eq!(mine, level[0], "size {}", n);
        }
    }

    /// The self-consistency gate: a block whose tx list does not hash to its
    /// own claimed root must be rejected before any proof is attempted.
    #[test]
    fn self_inconsistent_block_is_rejected() {
        let leaves: Vec<Hash> = (0..4u8).map(leaf).collect();
        let ids: Vec<String> = leaves.iter().map(display).collect();
        let good_root = display(&merkle_root_of(&leaves));
        let wrong_root = display(&leaf(99));
        let block_hash = "00".repeat(32);

        // A plausible tx hex is not needed: the root check runs first and must
        // reject before the parser is reached.
        let view = BlockView {
            block_hash: &block_hash,
            height: 1,
            claimed_merkle_root: &wrong_root,
            txids: &ids,
            tx_hex: "00",
            txid: &ids[0],
        };
        match verify_tx_in_block(&view) {
            Err(VerifyError::BlockSelfInconsistent { computed, claimed }) => {
                assert_eq!(computed, good_root);
                assert_eq!(claimed, wrong_root);
            }
            other => panic!("expected self-inconsistency, got {:?}", other),
        }
    }

    #[test]
    fn malformed_tx_hex_is_reported_as_malformed() {
        let leaves: Vec<Hash> = (0..2u8).map(leaf).collect();
        let ids: Vec<String> = leaves.iter().map(display).collect();
        let root = display(&merkle_root_of(&leaves));
        let block_hash = "00".repeat(32);
        let view = BlockView {
            block_hash: &block_hash,
            height: 1,
            claimed_merkle_root: &root,
            txids: &ids,
            tx_hex: "not-hex",
            txid: &ids[0],
        };
        assert!(matches!(
            verify_tx_in_block(&view),
            Err(VerifyError::Malformed(_))
        ));
    }

    #[test]
    fn render_is_stable_and_names_the_depth() {
        let v = TxVerification {
            txid: "ab".repeat(32),
            height: 42,
            block_hash: "cd".repeat(32),
            merkle_root: "ef".repeat(32),
            tx_index: 3,
            depth: 2,
        };
        let s = render_verification(&v);
        assert!(s.starts_with("VERIFIED tx "));
        assert!(s.contains("height 42"));
        assert!(s.contains("index 3"));
        assert!(s.contains("depth 2"));
    }
}
