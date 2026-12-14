//! Merkle inclusion proofs — the missing half of SPV.
//!
//! ## Why this exists
//!
//! `legacy::Block::merkle_root()` can compute a root, but computed-and-trusted
//! is not verification. To prove that a specific transaction was in a specific
//! block, a light client needs the *sibling path* from that transaction's hash up
//! to the root: 32 bytes per level, about 32 * log2(n) per proof. That is the
//! whole of SPV's cryptography — headers prove the chain's weight, and a merkle
//! branch proves one payment inside it.
//!
//! Without this, `light_wallet.rs` can only report what an explorer claims. With
//! it, a client holding nothing but block headers can check the claim itself.
//!
//! ## What is deliberately absent
//!
//! The Bitcoin `CPartialMerkleTree` wire format (the serialised
//! `merkleblock` message with its flag bits and tx-index varint) is **not**
//! implemented here. That format exists to amortise many proofs in one message;
//! a single-tx branch needs none of it. Emitting it would add a binary encoding
//! to get wrong for no verification benefit. If an Electrum or `merkleblock`
//! client is built later, that encoding goes on top of this — the math below is
//! what such a client must agree with either way.
//!
//! ## The one rule that matters
//!
//! Odd levels duplicate the last node. That is not a convention we chose; it is
//! what `BuildMerkleTree()` does, and any disagreement produces a proof that
//! fails against real blocks. The duplication is tested explicitly at every
//! tree size from 1 to 9.

use crate::legacy::{sha256d, Hash};

/// One step of a merkle branch: a sibling hash and the side it sits on.
///
/// The side is carried explicitly rather than inferred, because inference goes
/// wrong exactly at the duplicated-odd-node boundary — the case that breaks
/// most hand-rolled verifiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProofStep {
    /// The sibling node at this level.
    pub sibling: Hash,
    /// True when this node's own hash is on the right, i.e. the sibling is the
    /// left operand of the concatenation.
    pub sibling_is_left: bool,
}

/// An inclusion proof for one transaction in one block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MerkleProof {
    /// Index of the transaction within the block.
    pub index: usize,
    /// Number of transactions in the block, so the verifier knows the tree size.
    pub total: usize,
    /// The transaction hash being proven.
    pub tx_hash: Hash,
    /// Sibling path, leaf level first.
    pub steps: Vec<ProofStep>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ProofError {
    /// The index is not inside the block.
    IndexOutOfRange { index: usize, total: usize },
    /// The block had no transactions — nothing to prove.
    EmptyBlock,
    /// The branch did not reconstruct the expected root.
    RootMismatch,
    /// The proof is internally inconsistent: a step count that cannot belong to
    /// this index/total pair. Catches a truncated or padded proof, which would
    /// otherwise verify by accident in some tree shapes.
    MalformedBranch,
}

impl std::fmt::Display for ProofError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProofError::IndexOutOfRange { index, total } => {
                write!(f, "tx index {} is outside a block of {} transactions", index, total)
            }
            ProofError::EmptyBlock => write!(f, "cannot prove a transaction in an empty block"),
            ProofError::RootMismatch => write!(f, "merkle branch does not reconstruct the root"),
            ProofError::MalformedBranch => write!(f, "merkle branch length is inconsistent"),
        }
    }
}

impl std::error::Error for ProofError {}

/// Build an inclusion proof for `index` given that block's transaction hashes.
///
/// Takes the leaf hashes rather than the transactions so it can be exercised
/// without constructing a whole block, and so a caller that already holds the
/// hashes does not pay to recompute them.
pub fn build_proof(tx_hashes: &[Hash], index: usize) -> Result<MerkleProof, ProofError> {
    let total = tx_hashes.len();
    if total == 0 {
        return Err(ProofError::EmptyBlock);
    }
    if index >= total {
        return Err(ProofError::IndexOutOfRange { index, total });
    }

    let tx_hash = tx_hashes[index];
    let mut level: Vec<Hash> = tx_hashes.to_vec();
    let mut pos = index;
    let mut steps = Vec::new();

    while level.len() > 1 {
        // The sibling of `pos`, with odd-node duplication: a trailing node has
        // no partner, so it is paired with itself.
        let sibling_pos = if pos % 2 == 0 {
            if pos + 1 < level.len() { pos + 1 } else { pos }
        } else {
            pos - 1
        };
        // `sibling_is_left` is true when WE are on the right half of the pair.
        // Under duplication the leftover node is both halves, so it is treated
        // as the left operand — which is what BuildMerkleTree does by feeding
        // the same hash as `b`.
        let sibling_is_left = pos % 2 == 1;
        steps.push(ProofStep {
            sibling: level[sibling_pos],
            sibling_is_left,
        });

        // Ascend, rebuilding the level exactly as merkle_root does.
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
        pos /= 2;
    }

    Ok(MerkleProof {
        index,
        total,
        tx_hash,
        steps,
    })
}

/// Verify a proof against a merkle root.
///
/// This is the function a light client runs. It touches no chain data: given a
/// root it already trusts (from a validated header) and a claimed branch, it
/// decides whether that branch really commits to `tx_hash`.
pub fn verify_proof(proof: &MerkleProof, expected_root: &Hash) -> Result<(), ProofError> {
    if proof.total == 0 {
        return Err(ProofError::EmptyBlock);
    }
    if proof.index >= proof.total {
        return Err(ProofError::IndexOutOfRange {
            index: proof.index,
            total: proof.total,
        });
    }

    // A branch for a tree of `total` leaves has exactly the height the tree
    // has. Accepting a shorter one would let an attacker omit trailing levels;
    // accepting a longer one would let them add noise. Both are rejected here
    // rather than left to chance in the fold.
    let expected_len = tree_height(proof.total);
    if proof.steps.len() != expected_len {
        return Err(ProofError::MalformedBranch);
    }

    let mut cur = proof.tx_hash;
    for step in &proof.steps {
        let mut cat = Vec::with_capacity(64);
        if step.sibling_is_left {
            cat.extend_from_slice(&step.sibling);
            cat.extend_from_slice(&cur);
        } else {
            cat.extend_from_slice(&cur);
            cat.extend_from_slice(&step.sibling);
        }
        cur = sha256d(&cat);
    }

    if cur != *expected_root {
        return Err(ProofError::RootMismatch);
    }
    Ok(())
}

/// Number of pairing levels above `n` leaves.
fn tree_height(n: usize) -> usize {
    if n <= 1 {
        return 0;
    }
    let mut h = 0;
    let mut width = n;
    while width > 1 {
        width = (width + 1) / 2;
        h += 1;
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic leaf hashes so failures are reproducible.
    fn leaves(n: usize) -> Vec<Hash> {
        (0..n)
            .map(|i| {
                let mut h = [0u8; 32];
                h[0] = i as u8;
                h[1] = (i >> 8) as u8;
                h[7] = 0xa5;
                h
            })
            .collect()
    }

    /// Fold the leaves with the identical pairing rule as
    /// `legacy::Block::merkle_root()` — the oracle this module must agree with.
    fn root_of(hashes: &[Hash]) -> Hash {
        let mut level = hashes.to_vec();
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

    #[test]
    fn every_leaf_in_every_tree_size_verifies() {
        // sizes 1..=9 cover: single leaf, exact powers of two, and odd sizes
        // that force duplication at multiple levels.
        for n in 1..=9usize {
            let hs = leaves(n);
            let root = root_of(&hs);
            for i in 0..n {
                let p = build_proof(&hs, i).expect("proof must build");
                assert_eq!(p.index, i);
                assert_eq!(p.total, n);
                verify_proof(&p, &root)
                    .unwrap_or_else(|e| panic!("size {} index {}: {}", n, i, e));
            }
        }
    }

    #[test]
    fn single_leaf_block_needs_no_branch() {
        let hs = leaves(1);
        let p = build_proof(&hs, 0).unwrap();
        assert!(p.steps.is_empty(), "a one-tx block needs no siblings");
        verify_proof(&p, &hs[0]).expect("root equals the only leaf");
    }

    #[test]
    fn odd_node_duplication_is_handled_at_every_odd_size() {
        // Sizes 3,5,7,9 leave a trailing node unpaired at one or more levels.
        // A verifier that instead paired with zero, or dropped the node, would
        // fail these while passing the power-of-two sizes.
        for n in [3usize, 5, 7, 9] {
            let hs = leaves(n);
            let root = root_of(&hs);
            // the LAST index is the duplicated one at the leaf level
            let p = build_proof(&hs, n - 1).expect("last leaf must prove");
            verify_proof(&p, &root).unwrap_or_else(|e| panic!("size {} last leaf: {}", n, e));
        }
    }

    #[test]
    fn wrong_tx_hash_is_rejected() {
        let hs = leaves(4);
        let root = root_of(&hs);
        let mut p = build_proof(&hs, 1).unwrap();
        p.tx_hash = [0xffu8; 32];
        assert_eq!(verify_proof(&p, &root), Err(ProofError::RootMismatch));
    }

    #[test]
    fn wrong_root_is_rejected() {
        let hs = leaves(4);
        let p = build_proof(&hs, 2).unwrap();
        let bogus = [0x11u8; 32];
        assert_eq!(verify_proof(&p, &bogus), Err(ProofError::RootMismatch));
    }

    #[test]
    fn tampered_sibling_is_rejected() {
        let hs = leaves(4);
        let root = root_of(&hs);
        let mut p = build_proof(&hs, 0).unwrap();
        p.steps[0].sibling = [0x77u8; 32];
        assert_eq!(verify_proof(&p, &root), Err(ProofError::RootMismatch));
    }

    #[test]
    fn flipped_side_is_rejected() {
        // The sibling is correct but placed on the wrong side. Only verifiers
        // that actually honour the side flag catch this.
        let hs = leaves(4);
        let root = root_of(&hs);
        let mut p = build_proof(&hs, 0).unwrap();
        p.steps[0].sibling_is_left = !p.steps[0].sibling_is_left;
        assert_eq!(verify_proof(&p, &root), Err(ProofError::RootMismatch));
    }

    #[test]
    fn truncated_branch_is_rejected_not_silently_accepted() {
        let hs = leaves(8);
        let root = root_of(&hs);
        let mut p = build_proof(&hs, 3).unwrap();
        p.steps.pop();
        assert_eq!(verify_proof(&p, &root), Err(ProofError::MalformedBranch));
    }

    #[test]
    fn padded_branch_is_rejected() {
        let hs = leaves(4);
        let root = root_of(&hs);
        let mut p = build_proof(&hs, 1).unwrap();
        p.steps.push(ProofStep {
            sibling: [0u8; 32],
            sibling_is_left: false,
        });
        assert_eq!(verify_proof(&p, &root), Err(ProofError::MalformedBranch));
    }

    #[test]
    fn proof_for_one_index_does_not_verify_another() {
        // A branch built for tx 0 must not authenticate tx 1 by relabelling.
        let hs = leaves(4);
        let root = root_of(&hs);
        let mut p = build_proof(&hs, 0).unwrap();
        p.tx_hash = hs[1];
        assert_eq!(verify_proof(&p, &root), Err(ProofError::RootMismatch));
    }

    #[test]
    fn empty_block_and_out_of_range_are_errors() {
        assert_eq!(build_proof(&[], 0), Err(ProofError::EmptyBlock));
        let hs = leaves(3);
        assert_eq!(
            build_proof(&hs, 3),
            Err(ProofError::IndexOutOfRange { index: 3, total: 3 })
        );
    }

    #[test]
    fn branch_length_matches_tree_height() {
        for n in 1..=16usize {
            let hs = leaves(n);
            let p = build_proof(&hs, 0).unwrap();
            assert_eq!(p.steps.len(), tree_height(n), "size {}", n);
        }
    }

    #[test]
    fn basic_merkle_math_matches_bitcoin_construction() {
        // Two leaves: root = dsha256(a || b). Spelled out rather than folded,
        // so this test depends on no other code path in this module.
        let a = [0x01u8; 32];
        let b = [0x02u8; 32];
        let mut cat = Vec::new();
        cat.extend_from_slice(&a);
        cat.extend_from_slice(&b);
        let expect = sha256d(&cat);
        let p = build_proof(&[a, b], 1).unwrap();
        assert_eq!(p.steps.len(), 1);
        assert!(p.steps[0].sibling_is_left, "index 1 sits on the right");
        verify_proof(&p, &expect).expect("two-leaf proof must verify");
    }
}
