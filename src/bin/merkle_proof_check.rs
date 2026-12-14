//! merkle_proof_check — verify inclusion proofs against real blocks on disk.
//!
//! The unit tests in `merkle_proof` prove the module agrees with a folding
//! oracle inside this crate. That is necessary and not sufficient: the real
//! question is whether a proof verifies against the root a **block header
//! commits to**, on **real transactions**. If those disagree, the module is
//! internally consistent and wrong.
//!
//! So this reads actual blocks out of the on-disk block file and, for every
//! transaction in each, builds a proof and checks it against the header's own
//! merkle_root field. Any single failure means the implementation does not
//! match the chain.
//!
//! Usage: merkle_proof_check <blk-file> [max-blocks] [max-tx-per-block]

use std::process::ExitCode;

use tri7_core::blkfile::BlkFileReader;
use tri7_core::merkle_proof::{build_proof, verify_proof};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("usage: merkle_proof_check <blk-file> [max-blocks] [max-tx-per-block]");
        return ExitCode::from(2);
    }
    let path = &args[0];
    let max_blocks: usize = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(50);
    let max_tx: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(200);

    let mut reader = match BlkFileReader::open(path) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("merkle_proof_check: cannot open {}: {}", path, e);
            return ExitCode::from(1);
        }
    };

    let mut blocks = 0usize;
    let mut proofs = 0usize;
    let mut failures = 0usize;
    let mut max_tx_seen = 0usize;
    let mut max_depth_seen = 0usize;

    loop {
        if blocks >= max_blocks {
            break;
        }
        let frame = match reader.next_frame() {
            Ok(Some(f)) => f,
            Ok(None) => break,
            Err(e) => {
                eprintln!("merkle_proof_check: frame read error after {} blocks: {}", blocks, e);
                break;
            }
        };
        let block = match frame.block() {
            Ok(b) => b,
            Err(e) => {
                eprintln!("merkle_proof_check: block {} parse error: {}", blocks, e);
                failures += 1;
                break;
            }
        };
        blocks += 1;

        // The header's committed root — this is the value a light client
        // would already trust, having validated the header chain. `Block`
        // carries the header fields flat (version, prev_hash, merkle_root...).
        let header_root = block.merkle_root;

        // Sanity: recomputing from the tx list must reproduce the header field,
        // or we are proving against the wrong thing entirely.
        let computed = block.merkle_root();
        if computed != header_root {
            eprintln!(
                "merkle_proof_check: block {} header merkle_root mismatch: computed {} vs header {}",
                blocks - 1,
                hex(&computed),
                hex(&header_root)
            );
            failures += 1;
            continue;
        }

        let hashes: Vec<_> = block.vtx.iter().map(|t| t.hash()).collect();
        if hashes.len() > max_tx_seen {
            max_tx_seen = hashes.len();
        }
        let n = hashes.len().min(max_tx);

        for i in 0..n {
            let proof = match build_proof(&hashes, i) {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("merkle_proof_check: build failed block {} tx {}: {}", blocks - 1, i, e);
                    failures += 1;
                    continue;
                }
            };
            match verify_proof(&proof, &header_root) {
                Ok(()) => {
                    proofs += 1;
                    if proof.steps.len() > max_depth_seen {
                        max_depth_seen = proof.steps.len();
                    }
                }
                Err(e) => {
                    eprintln!(
                        "merkle_proof_check: VERIFY FAILED block {} tx {}/{}: {}",
                        blocks - 1,
                        i,
                        hashes.len(),
                        e
                    );
                    failures += 1;
                }
            }
        }
    }

    println!(
        "blocks={} proofs_verified={} failures={} max_tx_in_block={} max_proof_depth={}",
        blocks, proofs, failures, max_tx_seen, max_depth_seen
    );
    if failures == 0 && proofs > 0 {
        println!("OK: every proof verified against the header's committed merkle root");
        ExitCode::SUCCESS
    } else if proofs == 0 {
        println!("NO DATA: nothing was verified");
        ExitCode::from(1)
    } else {
        ExitCode::from(1)
    }
}

fn hex(h: &[u8]) -> String {
    h.iter().map(|b| format!("{:02x}", b)).collect()
}
